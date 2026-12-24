# Issues and welcome post, ready for the owner

Drafts. Opening the issues and enabling Discussions are the owner's acts. Each issue comes from a
residual written in [ROADMAP](ROADMAP.md) or [THREAT_MODEL](THREAT_MODEL.md), checked against
the code on 2026-12-24. Copy the title and the text below it. Labels: `good first issue` for
1 to 4, `help wanted` for 5.

## Issue 1. Does the release build give the same bytes on your machine?

**Labels:** `good first issue`, `release`

**Context.** `arm64/release/build.sh` builds the release twice and fails unless kernel and images
are the same bytes. That has been seen only on x86-64 Linux build hosts. Whether another
machine, distribution or operating system gives the same bytes is unknown (ROADMAP, final
gate: "one build machine tried for reproducibility").

**Scope.** No code. At the tag of the release, from a clean clone:

```sh
git clone --recurse-submodules https://github.com/timetravel0/MBOS.git && cd MBOS
git checkout v0.5.0-research.1 && git submodule update
bash arm64/release/build.sh v0.5.0-research.1
```

Compare the digests it prints with `SHA256SUMS` of the release.

**Closes with.** A comment with `uname -a`, the last 20 lines of the output, and "same" or
"different" for `kernel.bin`, `system.img` and `demo.img`. Different is as useful as same: then
also where the first bytes differ (`cmp -l FILE1 FILE2 | head`).

## Issue 2. Walk through the release on macOS with Apple Silicon

**Labels:** `good first issue`, `testing`

**Context.** `boot.sh` asks for hardware acceleration (`-accel hvf`) on Apple Silicon. MBOS has been
run only under software emulation on x86-64 Linux (ROADMAP: "no hardware-accelerated QEMU and no
macOS tried").

**Scope.** Follow the table "Walk through" in `docs/RELEASING.md` on a Mac with an M-series processor
and QEMU 8 or later. Use invented names only. Write down each step that does not do what the table
says; a fix is welcome and not required.

**Closes with.** The table with a result for each step, the macOS and `qemu-system-aarch64 --version`
versions, the console output up to the desktop, and a screenshot of the Thread view.

## Issue 3. Thread: two buttons that never do anything

**Labels:** `good first issue`, `ui`

**Context.** The Thread view (Ctrl+G) shows **Impact** and **Back**, always disabled: they were put
there for a later step (ROADMAP, M0 audit, discrepancy 7: "open, cosmetic"). In
`arm64/mbos/user/thread/src/main.rs` they are `Msg::Impact` and `Msg::Back`, and both are ignored.

**Scope.** Remove both buttons and their messages. Thread stays read-only (ADR-0025). Giving them a
function is another issue: propose it first.

**Closes with.** The ARM64 run green, `mbos-thread` checks included, and the screenshot
`mbos-thread-demo.png` of that run without the two buttons.

## Issue 4. Run the SPDX file through a validator

**Labels:** `good first issue`, `release`

**Context.** `arm64/release/sbom.py` writes the list of contents of a release as SPDX 2.3 JSON. It "was
not run through an SPDX validator" (ROADMAP, first research release).

**Scope.** Run an established validator (for example `spdx-tools`) on `mbos-*.spdx.json`. Correct in
`sbom.py` whatever it reports. The build must not gain a dependency: the validator is a check on
the side.

**Closes with.** The command, its version and its output without errors, on a file built from the
commit of the fix; the two builds still the same bytes.

## Issue 5. The Editor saves without saying what follows

**Labels:** `help wanted`, `model`

**Context.** When a change made in Documents affects others through live links, Documents names them
and asks first. The Editor does not: Ctrl+S commits at once (ROADMAP, applications steps 2 to 7:
"the Editor saves without it"). On a document that requires approval the text becomes a
proposal, and the approver sees what follows; the gap is in ordinary documents.

**Scope.** On the first save of an editing session, ask the model service for the impact and, if it is
not empty, name the documents and ask, with the words Documents uses. Cancel keeps the text
unsaved. The editor's channel is limited to one document: if the service does not let it learn the
names, say so in the issue before widening anything. That is a trust boundary, and it needs
`docs/THREAT_MODEL.md`, an ADR and a review.

**Closes with.** Desktop checks for: a save that affects others asks; Cancel leaves the revision as it
was; a document nobody follows saves without a question; names the person may not read never
appear. ARM64 run green, screenshots included.

## Discussions: welcome post

**Title:** Welcome: what MBOS is, what it is not, and how to break it

**Category:** Announcements, pinned

> MBOS is a research operating environment. Its question: what if the system knew what your
> information means and what it depends on, instead of only storing files? A document links to a
> value and does not copy it; Documents names what a change affects before saving; a document can
> require another person's approval; every revision is kept, with who and when.
>
> **What it is not.** Not production software and not a security product: put nothing real in it. Not
> its own kernel: it runs on a pinned vibeOS, in QEMU only. The compositor is trusted to say who is at the
> desk. Documents and their history are encrypted on the disk, files in Home are not. Programs have
> no sandbox. The cryptography was not audited. The agent is a script, without an AI model. The reviews so
> far were made by AI agents, not by people. The whole list is in the
> [release notes](https://github.com/timetravel0/MBOS/blob/master/docs/RELEASE_NOTES.md) and the
> [threat model](https://github.com/timetravel0/MBOS/blob/master/docs/THREAT_MODEL.md).
>
> **Try it.** [Try it](https://github.com/timetravel0/MBOS#try-it) in the README: one paste, then write down the
> recovery key. If a step stops you, tell us which: that is the most useful report there is.
>
> **Try the ASOT Challenge Suite.** Ten scenarios on traceability, impact, baselines and authority.
> None passes as a whole; nine single oracles do, and the others say what is missing. With Rust
> installed, in a clone:
>
> ```sh
> stage=$(bash arm64/stage.sh) && cd "$stage"
> cargo test --locked -p mbos-model --test challenge -- --nocapture --test-threads=1
> ```
>
> The fixtures and their expected answers are in `arm64/mbos/model/challenge/`. Change one, or bring your
> own, and see whether the model still tells the truth.
>
> **Report a break.** Open an issue with: the commit or release, your system and QEMU version, the
> steps, what you expected and what happened, and the console output. If it lets someone read or
> change what they should not, say so in the title. This is a prototype with invented data only, so
> public reports are fine. If a scenario itself is wrong or too kind to MBOS, that is a break too.
>
> A question to start: where does the copy problem hurt you most, in documents, configuration or
> approvals?
