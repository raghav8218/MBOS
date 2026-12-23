#!/usr/bin/env python3
"""One change of one figure: ordinary files against the MBOS model.

usage: compare.py [STAGE_DIR]     (the staged tree of arm64/stage.sh; needs git and cargo)

The situation is the README's: a budget of 50,000 is copied into reports, a contract and
other files. It becomes 60,000. The fixture is arm64/mbos/model/challenge/budget.txt: 80 files
follow the budget, 20 keep the approved figure on purpose, 5 hold the same digits for
another reason. Every way of working is really carried out on files in a temporary git
repository, and every file is then read and judged:

  stale        should say the new figure and says the old one
  overwritten  should have kept its figure and lost it
  known before how many of the 80 one can name before changing anything

Steps are counted, not timed: files a person edits, commands they run, lists they keep.
Setup is what must be written once for the way of working to exist at all. The time and
the mistakes of real people are not measured.

  A1  copies, edited one by one; the person stops after the files they remember. Shown for
      all 80 remembered and for 72 (one in ten forgotten): an assumption, not a measurement
  A2  copies, one search-and-replace over the folder
  A3  copies, search-and-replace over a list of the files that follow, kept by hand
  A4  one source file and a build script that fills templates. This has one source and
      references: it is already on the way to what MBOS does
  B   MBOS: one object, 80 live links, 20 pinned ones; the change is one record. Run by the
      model's own test (`comparator` in tests/challenge.rs), on the engine, not by a person
      on the desktop
"""
import os, re, shutil, subprocess, sys, tempfile

here = os.path.dirname(os.path.abspath(__file__))
fixture = os.path.join(here, "..", "mbos", "model", "challenge", "budget.txt")
N = {k: int(v) for k, v in (l.split() for l in open(fixture) if l.strip() and l[0] != "#")}
OLD, NEW = str(N["before"]), str(N["after"])
LIVE = [f"report-{i:02}.txt" for i in range(N["live"])]
KEEP = [f"contract-{i:02}.txt" for i in range(N["pinned"])]
OTHER = [f"other-{i}.txt" for i in range(N["coincidence"])]


def git(d, *a):
    env = dict(os.environ, GIT_CONFIG_GLOBAL=os.devnull)
    who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"]
    subprocess.run(["git", *who, *a], cwd=d, check=True, capture_output=True, env=env)


def write(d, name, text):
    with open(os.path.join(d, name), "w") as f:
        f.write(text)


def read(d, name):
    with open(os.path.join(d, name)) as f:
        return f.read()


def replace(d, names):
    for n in names:
        write(d, n, read(d, n).replace(OLD, NEW))


def copies(d):
    for n in LIVE + KEEP:
        write(d, n, f"Budget: {OLD}\n")
    for n in OTHER:
        write(d, n, f"Inhabitants: {OLD}\n")


def judge(d):
    stale = sum(f"Budget: {NEW}\n" != read(d, n) for n in LIVE)
    lost = sum(f"Budget: {OLD}\n" != read(d, n) for n in KEEP)
    lost += sum(f"Inhabitants: {OLD}\n" != read(d, n) for n in OTHER)
    return stale, lost


def by_hand(remembered):
    def run(d):
        copies(d)
        git(d, "init", "-q"), git(d, "add", "."), git(d, "commit", "-qm", "before")
        for n in LIVE[:remembered]:
            replace(d, [n])  # one file opened, changed and saved
        return len(LIVE) + len(KEEP), remembered, 0
    return run


def search_and_replace(d):
    copies(d)
    git(d, "init", "-q"), git(d, "add", "."), git(d, "commit", "-qm", "before")
    replace(d, [n for n in os.listdir(d) if n.endswith(".txt") and OLD in read(d, n)])
    return len(LIVE) + len(KEEP), 1, 0


def kept_list(d):
    copies(d)
    write(d, "follows.list", "\n".join(LIVE))
    git(d, "init", "-q"), git(d, "add", "."), git(d, "commit", "-qm", "before")
    follows = read(d, "follows.list").split()
    replace(d, follows)
    # The copies, and a line in the list for each that follows.
    return len(LIVE) + len(KEEP) + len(LIVE), 1, len(follows)


def build(d):
    copies(d)
    write(d, "budget.value", OLD)
    for n in LIVE:
        write(d, n + ".in", "Budget: {{budget}}\n")
    def fill():
        for n in os.listdir(d):
            if n.endswith(".in"):
                write(d, n[:-3], read(d, n).replace("{{budget}}", read(d, "budget.value")))
    fill()
    git(d, "init", "-q"), git(d, "add", "."), git(d, "commit", "-qm", "before")
    known = sum("{{budget}}" in read(d, n) for n in os.listdir(d) if n.endswith(".in"))
    write(d, "budget.value", NEW)
    fill()
    # A placeholder or a figure in each document, the source and the script.
    return len(LIVE) + len(KEEP) + 2, 2, known


def mbos(stage):
    cmd = ["cargo", "test", "--locked", "-q", "-p", "mbos-model", "--test", "challenge", "--",
           "--nocapture", "--exact", "comparator"]
    out = subprocess.run(cmd, cwd=stage, capture_output=True, text=True)
    m = re.search(r"COMPARATOR setup=(\d+) steps=(\d+) stale=(\d+) overwritten=(\d+) known_before=(\d+)", out.stdout)
    if out.returncode or not m:
        sys.exit("the model's side did not run:\n" + out.stdout + out.stderr)
    return tuple(map(int, m.groups()))


def main():
    stage = sys.argv[1] if len(sys.argv) > 1 else os.path.join(here, "..", ".stage")
    if not os.path.isdir(stage):
        sys.exit(__doc__)
    rows = []
    for name, way in [("A1 by hand, all remembered", by_hand(len(LIVE))),
                      ("A1 by hand, one in ten forgotten", by_hand(len(LIVE) * 9 // 10)),
                      ("A2 search and replace", search_and_replace),
                      ("A3 replace over a kept list", kept_list),
                      ("A4 one source and a build", build)]:
        d = tempfile.mkdtemp(prefix="mbos-compare-")
        try:
            setup, steps, known = way(d)
            rows.append((name, setup, steps, *judge(d), known))
        finally:
            shutil.rmtree(d)
    rows.append(("B  MBOS", *mbos(stage)))
    print(f"{OLD} -> {NEW}: {len(LIVE)} follow, {len(KEEP)} keep, {len(OTHER)} hold the same digits by chance")
    print(f"{'':34}{'setup':>7}{'steps':>7}{'stale':>7}{'overwritten':>13}{'known before':>14}")
    for r in rows:
        print(f"{r[0]:34}{r[1]:>7}{r[2]:>7}{r[3]:>7}{r[4]:>13}{r[5]:>14}")


main()
