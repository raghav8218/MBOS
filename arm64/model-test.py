#!/usr/bin/env python3
"""MBOS model service acceptance on QEMU (TCG, headless), production kernel and modeld.

Boots the staged tree (arm64/stage.sh) several times on one scratch data disk:
  first    authorized/hostile/concurrent/revocation checks (MBOS MODEL FIRST PASS)
  second   reboot: same object, revisions and history (MBOS MODEL SECOND PASS)
  damaged  the host flips one byte in the middle of the journal: modeld refuses every
           request (MBOS MODEL DAMAGED PASS); the original journal is then put back
  hammer   commits revisions until the host SIGKILLs QEMU (a power cut), 3 times, each
           followed by `verify`: every acknowledged revision present and intact, journal
           recovered, volume fsck clean (MBOS MODEL VERIFY PASS)
  persons  a fresh disk: accounts, shares, login (MBOS MODEL PERSONS PASS), then a
           reboot keeps them (MBOS MODEL PERSONS-AGAIN PASS)
Serial logs go to target/mbos-evidence/model-*.log. Usage: model-test.py STAGE_DIR
"""
import os, re, signal, subprocess, sys, time, shutil

stage = sys.argv[1]
out = os.path.join(stage, "target", "mbos-evidence")
os.makedirs(out, exist_ok=True)
img = os.path.join(out, "model-disk.img")
if os.path.exists(img):
    os.remove(img)
failures = []


def check(ok, what):
    print(("ok   " if ok else "FAIL ") + what, flush=True)
    if not ok:
        failures.append(what)


def xtask(*args):
    return subprocess.run(["cargo", "xtask", *args], cwd=stage, capture_output=True, text=True)


def boot(phase, tag=None, kill_after=None, timeout=900, marker=None):
    tag = tag or phase
    cmd = ["cargo", "xtask", "run", "--release", "--tcg", "--headless", "--no-net", "--gpu", "none",
           "--disk", img, "--append", f"run=/bin/mbos-test runarg={phase}", "--timeout", str(timeout)]
    lines, committed, killed = [], 0, False
    with open(os.path.join(out, f"model-{tag}.log"), "w") as log:
        p = subprocess.Popen(cmd, cwd=stage, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                             text=True, errors="replace", start_new_session=True)
        for line in p.stdout:
            log.write(line)
            lines.append(line.rstrip("\r\n"))
            if marker and marker in line:
                os.killpg(p.pid, signal.SIGKILL)
                killed = True
                break
            m = re.search(r"MBOS COMMITTED (\d+)", line)
            if m:
                committed = int(m.group(1))
                if kill_after and committed >= kill_after:
                    # Land somewhere inside the next append, then cut the power.
                    time.sleep((committed % 5) * 0.05)
                    os.killpg(p.pid, signal.SIGKILL)
                    killed = True
                    break
        p.wait()
    text = "\n".join(lines)
    check("panic" not in text.lower(), f"{tag}: no panic")
    return text, committed, killed


def phase(name):
    text, _, _ = boot(name)
    check(f"MBOS MODEL {name.upper()} PASS" in text, f"{name}: MBOS MODEL {name.upper()} PASS")
    return text


# The built-in guide: two records (create, collection) per file plus one links record
# (09-collegamenti), added on the first start.
guide = len(os.listdir(os.path.join(os.path.dirname(os.path.abspath(__file__)), "mbos/assets/share/mbos/guide")))
text = phase("first")
check("modeld: ready, 0 records" in text, "first boot: empty journal")
check(f"modeld: first start: added {guide} guide documents, 1 with links" in text, f"first boot: {guide} guide documents added, 1 with links")
check("fs: model store opened by pid" in text, "the kernel logged the store's only opener")
check("modeld: restored " in text and "init: /bin/modeld exited with 0, restarting" in text,
      "first boot: a restored backup restarts the service")
check(text.count("init: started /bin/modeld") == 2, "first boot: init started the service twice")
# The guest's wall clock starts from the PL031 RTC, whole seconds: a boot started within a
# second of the previous one's last record can stamp earlier than it (rightly marked as an
# anomaly). The check below is about a clock that moves forward, so leave a clear gap.
time.sleep(2)
text = phase("second")
want = 2 * guide + 1 + 1 + 22 + 2 + 81
check(f"modeld: ready, {want} records" in text, f"second boot: {want} records replayed (guide, 1 guide links record, the installation's identity, 5 revisions, 5 attribute changes, 5 large-document revisions, 4 semantic graph records, 5 read-delegation records, H3 notification object: 1 create + 80 revisions)")
check("guide documents" not in text, "second boot: the guide is not added again")
check("clock anomaly" not in text, "second boot: no clock anomaly (the host clock moves forward)")

journal = os.path.join(out, "journal.orig")
copied = xtask("disk", "--image", img, "get", "/.model/journal", journal)
check(copied.returncode == 0 and os.path.isfile(journal), "host copy of the journal")
if copied.returncode != 0 or not os.path.isfile(journal):
    print(copied.stderr, file=sys.stderr)
    sys.exit(1)
data = bytearray(open(journal, "rb").read())
bad = os.path.join(out, "journal.damaged")
data[len(data) // 2] ^= 0x20
open(bad, "wb").write(data)
check(xtask("disk", "--image", img, "put", bad, "/.model/journal").returncode == 0, "damaged journal written by the host")
text = phase("damaged")
check("journal damaged at byte" in text, "modeld reported the damage")
check("modeld: restored " in text, "damaged boot: a backup restored over the damage")
check(xtask("disk", "--image", img, "put", journal, "/.model/journal").returncode == 0, "original journal restored")

for i, cut in enumerate([3, 5, 8]):
    _, acked, killed = boot("hammer", f"hammer-{i}", kill_after=cut)
    check(killed and acked >= cut, f"power cut {i} after revision {acked} was acknowledged")
    fsck = xtask("disk", "--image", img, "fsck")
    check(fsck.returncode == 0, f"power cut {i}: volume consistent")
    text, _, _ = boot("verify", f"verify-{i}")
    check("MBOS MODEL VERIFY PASS" in text, f"verify {i}: MBOS MODEL VERIFY PASS")
    m = re.search(r"MBOS RECOVERED REVISION (\d+)", text)
    rec = int(m.group(1)) if m else -1
    check(rec >= acked, f"verify {i}: recovered revision {rec} >= acknowledged {acked}")
    torn = re.search(r"modeld: recovered: dropped (\d+) bytes", text)
    print(f"     cut {i}: {'torn append of ' + torn.group(1) + ' bytes dropped' if torn else 'no torn append'}")

# Independent images for every restore cut: do not let a previous cut change the fixture.
# Whole-file comparison on the host *before boot* rules out a partial journal being
# truncated by replay. The guest then proves it can serve that exact state.
append_img = img
img = os.path.join(out,"restore-fixture.img")
shutil.copyfile(append_img,img)
phase("restore-prepare")
old_path=os.path.join(out,"restore-old.bin")
target_path=os.path.join(out,"restore-target.bin")
for name,path in [("old",old_path),("target",target_path)]:
    got=xtask("disk","--image",img,"get",f"/restore-{name}.mbos",path)
    check(got.returncode==0 and os.path.isfile(path),f"restore {name} snapshot extracted")
if not os.path.isfile(old_path) or not os.path.isfile(target_path):
    sys.exit(1)
with open(old_path,"rb") as f: old=f.read()
with open(target_path,"rb") as f: target=f.read()
check(bool(old) and bool(target) and old!=target,"distinct nonempty complete restore snapshots")
fixture=img
for i,(marker,allowed) in enumerate([
    ("modeld: restore staging write started", ("old","target")),
    ("modeld: restore staging durable", ("old","target")),
    ("modeld: restore publishing", ("old","target")),
    ("fs: model restore renamed", ("old","target")),
    ("MBOS RESTORE ACKNOWLEDGED", ("target",)),
]):
    img=os.path.join(out,"restore-cut.img")
    shutil.copyfile(fixture,img)
    log,_,killed=boot("restore-crash",f"restore-cut-{i}",marker=marker)
    check(killed and marker in log,f"restore cut {i}: observed {marker}")
    check(xtask("disk","--image",img,"fsck").returncode==0,f"restore cut {i}: filesystem consistent")
    actual_path=os.path.join(out,"restore-actual.bin")
    if os.path.exists(actual_path): os.remove(actual_path)
    got=xtask("disk","--image",img,"get","/.model/journal",actual_path)
    actual=None
    if got.returncode==0 and os.path.isfile(actual_path):
        with open(actual_path,"rb") as f: actual=f.read()
    state="old" if actual==old else "target" if actual==target else "invalid"
    check(state in allowed,f"restore cut {i}: exact journal before reboot = {state}")
    log,_,_=boot("restore-verify",f"restore-verify-{i}")
    check("MBOS MODEL RESTORE-VERIFY PASS" in log and
          f"MBOS RESTORE RECOVERED {state}" in log,f"restore cut {i}: same state served after boot")
    # Boot cleanup must remove the protected staging file if any.
    leftover=xtask("disk","--image",img,"get","/.model/journal.next",actual_path)
    check(leftover.returncode!=0 and "NotFound" in leftover.stderr,
          f"restore cut {i}: no abandoned staging file")
    os.remove(img)
os.remove(fixture)
for path in [old_path,target_path,actual_path]:
    if os.path.exists(path): os.remove(path)
img=append_img

# Persons (ADR-0027) on their own disk: accounts make every earlier phase's principals
# persons without accounts.
img = os.path.join(out, "persons-disk.img")
if os.path.exists(img):
    os.remove(img)
phase("persons")
text = phase("persons-again")
check(text.count("logged in") == 1, "persons-again: only the login that opens the journal")
# Mandatory governance (ADR-0028) between those persons, across a reboot.
phase("governance")
phase("governance-again")
# Whole-object proposals (ADR-0030): hostile clients, then power cuts while proposals of
# several parts are being approved: a document never shows parts of two of them.
phase("proposals")


def cuts(name, what, at):
    """Power cuts during `name`-hammer, each on its own copy of the persons' disk."""
    global img
    kept = img
    for i, cut in enumerate(at):
        img = os.path.join(out, f"{name}-cut.img")
        shutil.copyfile(kept, img)
        _, acked, killed = boot(f"{name}-hammer", f"{name}-cut-{i}", kill_after=cut)
        check(killed and acked >= cut, f"{name} cut {i} after {what} {acked} was acknowledged")
        check(xtask("disk", "--image", img, "fsck").returncode == 0, f"{name} cut {i}: volume consistent")
        text, _, _ = boot(f"{name}-verify", f"{name}-verify-{i}")
        mark = f"MBOS MODEL {name.upper()}-VERIFY PASS"
        check(mark in text, f"{name} cut {i}: {mark}")
        m = re.search(r"MBOS RECOVERED REVISION (\d+)", text)
        rec = int(m.group(1)) if m else -1
        # The guest runs ahead of the lines read here: more than `acked` may be complete.
        check(rec >= acked, f"{name} cut {i}: {what} {rec} recovered, {acked} acknowledged")
        os.remove(img)
    img = kept


cuts("proposals", "approval", [2, 5, 9])
# Baselines (ADR-0029) between the same persons, across a reboot and power cuts: a baseline
# is there whole or not at all.
phase("baselines")
phase("baselines-again")
cuts("baselines", "baseline", [2, 5])

# Hardening (ADR-0031) on a disk of its own: it fills the login delay and makes hundreds of
# documents.
img = os.path.join(out, "hardening-disk.img")
if os.path.exists(img):
    os.remove(img)
phase("hardening")

# The journal sealed on the disk (ADR-0034).
SECRETS = [b"parola-che-nessuno", b"Di Bruno", b"Segreto", b"Anna", b"Bruno"]


def journal_bytes():
    path = os.path.join(out, "journal.bin")
    if os.path.exists(path):
        os.remove(path)
    check(xtask("disk", "--image", img, "get", "/.model/journal", path).returncode == 0, "journal read from the disk")
    with open(path, "rb") as f:
        return f.read()


def is_sealed(when):
    b = journal_bytes()
    check(b.startswith(b"MBOS sealed journal 1") and not any(w in b for w in SECRETS),
          f"{when}: the journal on the disk is sealed and names nobody")


img = os.path.join(out, "sealed-disk.img")
if os.path.exists(img):
    os.remove(img)
phase("seal")
is_sealed("seal")
with open(img, "rb") as f:
    disk = f.read()
check(b"parola-che-nessuno" not in disk, "seal: the text is nowhere in the whole disk image")
del disk
phase("seal-again")
backup = {n: os.path.join(out, n) for n in ["sealed-backup.mbos", "paper.txt"]}
for n, path in backup.items():
    check(xtask("disk", "--image", img, "get", "/" + n, path).returncode == 0, f"seal: {n} carried out")
# Power cuts while a change of password writes the whole file again: the place in the header
# and the account change together or not at all.
kept = img
for i, marker in enumerate(["modeld: restore staging write started", "modeld: restore staging durable",
                            "modeld: restore publishing", "fs: model restore renamed", "MBOS PASSWORD CHANGED true"]):
    img = os.path.join(out, "sealed-cut.img")
    shutil.copyfile(kept, img)
    log, _, killed = boot("seal-crash", f"seal-cut-{i}", marker=marker)
    check(killed and marker in log, f"seal cut {i}: observed {marker}")
    check(xtask("disk", "--image", img, "fsck").returncode == 0, f"seal cut {i}: volume consistent")
    is_sealed(f"seal cut {i}")
    log, _, _ = boot("seal-verify", f"seal-verify-{i}")
    state = "OLD" if "MBOS PASSWORD OLD" in log else "NEW" if "MBOS PASSWORD NEW" in log else "none"
    check("MBOS MODEL SEAL-VERIFY PASS" in log and (state == "NEW" or i < 4), f"seal cut {i}: one password works ({state})")
    os.remove(img)
img = kept
img = os.path.join(out, "sealed-full.img")
shutil.copyfile(kept, img)
text = phase("seal-full")
check("modeld: no room to write the journal again; nothing changed (Ok" in text, "seal full: the partial copy was dropped")
os.remove(img)
img = kept
# Damage to a sealed journal: refused whole, whoever logs in.
b = bytearray(journal_bytes())
b[len(b) // 2] ^= 1
bad = os.path.join(out, "journal-bad.bin")
with open(bad, "wb") as f:
    f.write(b)
img = os.path.join(out, "sealed-bad.img")
shutil.copyfile(kept, img)
check(xtask("disk", "--image", img, "put", bad, "/.model/journal").returncode == 0, "seal damaged: written to a copy")
log, _, _ = boot("seal-again", "seal-damaged")
check("modeld: journal damaged at byte" in log and "logged in" not in log, "seal damaged: opened by nobody")
os.remove(img)
img = kept
phase("recovery")
phase("recovery-again")
is_sealed("recovery")
os.remove(img)
# The backup on another installation.
img = os.path.join(out, "sealed-other.img")
if os.path.exists(img):
    os.remove(img)
check(xtask("disk", "--image", img, "mkfs").returncode == 0, "elsewhere: a new installation's disk")
for n, path in backup.items():
    check(xtask("disk", "--image", img, "put", path, "/" + n).returncode == 0, f"elsewhere: {n} carried in")
phase("elsewhere")
os.remove(img)
# A disk from before: the journal that phase `persons` left with `master` at f66dddf
# (arm64/fixtures/before-sealing.journal, synthetic).
img = os.path.join(out, "before-disk.img")
if os.path.exists(img):
    os.remove(img)
check(xtask("disk", "--image", img, "mkfs").returncode == 0, "before: a disk")
xtask("disk", "--image", img, "mkdir", "/.model")
old = os.path.join(os.path.dirname(os.path.abspath(__file__)), "fixtures", "before-sealing.journal")
check(xtask("disk", "--image", img, "put", old, "/.model/journal").returncode == 0, "before: an open journal on it")
phase("before")
is_sealed("before")
phase("before-again")
phase("before-last")
os.remove(img)

# Agents (ADR-0033): the denial matrix, then an interrupted effect across a reboot.
img = os.path.join(out, "agents-disk.img")
if os.path.exists(img):
    os.remove(img)
phase("agents")
phase("agents-again")

# Export and import (ADR-0032): the bundle made on one disk is carried by the host to a new
# one; then power cuts while bundles of several MiB are imported.
img = os.path.join(out, "transfer-source.img")
if os.path.exists(img):
    os.remove(img)
phase("transfer-export")
carried = {p: os.path.join(out, "carried." + p) for p in ["bundle", "facts"]}
for p, path in carried.items():
    check(xtask("disk", "--image", img, "get", f"/carried.{p}", path).returncode == 0, f"transfer: {p} read from the source disk")
os.remove(img)
img = os.path.join(out, "transfer-target.img")
if os.path.exists(img):
    os.remove(img)
check(xtask("disk", "--image", img, "mkfs").returncode == 0, "transfer: a new installation's disk")
for p, path in carried.items():
    check(xtask("disk", "--image", img, "put", path, f"/carried.{p}").returncode == 0, f"transfer: {p} written to the new disk")
phase("transfer-import")
phase("transfer-again")
cuts("transfer", "import", [1, 3])
os.remove(img)

if failures:
    print(f"MBOS MODEL ACCEPTANCE FAIL ({len(failures)})")
    sys.exit(1)
print("MBOS MODEL ACCEPTANCE PASS")
