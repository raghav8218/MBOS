#!/usr/bin/env python3
"""SPDX 2.3 list of what a release contains. Called by build.sh; prints JSON.

The crates are those `cargo metadata` reaches, without development dependencies, from the
kernel, the boot loader and the programs in /bin. The build tool (xtask) is not shipped.
"""
import datetime, hashlib, json, os, sys

version, commit, upstream, when, metadata, stage, *files = sys.argv[1:]
stage = os.path.realpath(stage)
meta = json.load(open(metadata))
by_id = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}


def place(p):
    return os.path.relpath(os.path.realpath(os.path.dirname(p["manifest_path"])), stage)


todo = [i for i in meta["workspace_members"]
        if place(by_id[i]).split("/")[0] in ("kernel", "boot", "user") and by_id[i]["name"] != "tests"]
seen = set()
while todo:
    i = todo.pop()
    if i in seen:
        continue
    seen.add(i)
    todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] != "dev" for k in d["dep_kinds"])]

ours = set(os.listdir(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "mbos", "user")))
ours |= {"model", "client"}


def package(spdx, name, ver, licence, where, note=None):
    p = {"SPDXID": "SPDXRef-" + spdx, "name": name, "versionInfo": ver, "downloadLocation": where,
         "filesAnalyzed": False, "licenseConcluded": licence, "licenseDeclared": licence,
         "copyrightText": "NOASSERTION"}
    if note:
        p["comment"] = note
    return p


MBOS = "git+https://github.com/timetravel0/MBOS.git@" + commit
VIBE = "git+https://github.com/DimitriFourny/vibeOS.git@" + upstream
packages = [package("MBOS", "MBOS", version, "Apache-2.0", MBOS),
            package("vibeOS", "vibeOS", upstream, "MIT", VIBE, "with the patches in arm64/patches"),
            package("rust", "Rust core, alloc, compiler_builtins",
                    open(os.path.join(stage, "rust-toolchain.toml")).read().split('channel = "')[1].split('"')[0],
                    "(MIT OR Apache-2.0) AND Apache-2.0 WITH LLVM-exception AND Unicode-3.0",
                    "https://github.com/rust-lang/rust"),
            package("Lato", "Lato (Light, Regular)", "NOASSERTION", "OFL-1.1", VIBE + "#assets/fonts"),
            package("SourceCodePro", "Source Code Pro (Regular, Bold)", "NOASSERTION", "OFL-1.1",
                    VIBE + "#assets/fonts")]
for i in sorted(seen, key=lambda i: by_id[i]["name"]):
    p = by_id[i]
    if p["source"]:
        packages.append(package("crate-" + p["name"], p["name"], p["version"], p["license"] or "NOASSERTION", p["source"]))
        continue
    where = place(p)
    mine = where.split("/")[0] == "mbos" or (where.startswith("user/") and where.split("/")[1] in ours)
    packages.append(package("crate-" + p["name"], p["name"], p["version"], "Apache-2.0" if mine else "MIT",
                            (MBOS if mine else VIBE) + "#" + where))
listed = []
for f in files:
    data = open(f, "rb").read()
    listed.append({"SPDXID": "SPDXRef-file-" + str(len(listed)), "fileName": "./" + os.path.basename(f),
                   "checksums": [{"algorithm": a.upper(), "checksumValue": hashlib.new(a, data).hexdigest()}
                                 for a in ("sha1", "sha256")],
                   "licenseConcluded": "NOASSERTION", "copyrightText": "NOASSERTION"})
relate = [("SPDXRef-DOCUMENT", "DESCRIBES", "SPDXRef-MBOS")]
relate += [("SPDXRef-MBOS", "CONTAINS", p["SPDXID"]) for p in packages[1:]]
relate += [("SPDXRef-MBOS", "GENERATES", f["SPDXID"]) for f in listed]
print(json.dumps({
    "spdxVersion": "SPDX-2.3", "dataLicense": "CC0-1.0", "SPDXID": "SPDXRef-DOCUMENT",
    "name": "MBOS-" + version, "documentNamespace": f"https://github.com/timetravel0/MBOS/spdx/{version}/{commit}",
    "creationInfo": {"creators": ["Tool: arm64/release/sbom.py"],
                     "created": datetime.datetime.fromtimestamp(int(when), datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")},
    "packages": packages, "files": listed,
    "relationships": [{"spdxElementId": a, "relationshipType": r, "relatedSpdxElement": b} for a, r, b in relate],
}, indent=1))
