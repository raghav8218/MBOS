# MBOS launch pack

Everything needed to present MBOS in public, in one place: the README hero,
the launch reel, the Show HN post and the order to ship them in. Copy is
ready to use; the only missing asset is the signed release. Nothing here is published until the owner says so.

The one sentence, everywhere, unchanged:

> **Your operating system stores files. MBOS knows what your information
> means, what it depends on, and who approved it.**

The enemy is the copy: the same fact pasted into a spreadsheet, a report, a
contract and a configuration file, drifting apart with no way to ask what
breaks before changing it. The numbers that carry the claim: 153 model host
tests, 223 acceptance checks, 718 desktop end-to-end checks, 9 passing oracles of the
ASOT Challenge Suite (no scenario passes as a whole), one append-only hash-chained journal sealed
with ChaCha20-Poly1305. Every number traces to `docs/ROADMAP.md`; if a
number moves, this file moves with it.

## 1. README hero

Applied: the top of [README](../README.md), from the title to the limits, is the hero. The GIF
(`docs/assets/mbos-hero.gif`, 960×696, 26 s) and the social preview come from one recording of
the demo image in QEMU, at 2560×1600 with the interface at 200%, made through QEMU's own
screen dump; cuts and enlargements only, waits left out, captions in a strip outside the picture.

What the screen could not say, and the copy no longer does:

- The budget goes from revision **2 to 3**, not 1 to 2: its links are its second revision.
- The report does not show 60 000: no text is computed on ARM64. Its link leads to revision 3,
  where the amount is 60000; the contract's leads to revision 2, where it is 50000.
- The contract is pinned to what was **agreed**, not approved: nothing in the demo approves it.
- Ctrl+G is the Thread view. The impact is the question asked before saving, and only Documents
  asks it: the Editor saves without.
- The agent is a script. "AI proposes" became "an agent proposes"; "always" is gone, because
  only documents that require approval, and agents, are bound to it.
- The limits are in the hero, before the instructions.

Repository settings to set with the hero (owner, one minute in the GitHub
UI): description "A research OS where documents link to data instead of
copying it — traceability, impact analysis and approval at operating-system
level"; topics `operating-system`, `rust`, `arm64`, `traceability`,
`digital-thread`, `mbse`, `local-first`; social preview image
`docs/assets/mbos-social-preview.png`, 1280×640, the same capture beside the one sentence.

## 2. Launch reel (HiddenBytes Daily, 30 seconds, real capture)

Format: 1080×1920, flat navy, name and context on every beat, no beat under
3 seconds, call to action held about 5.5 seconds. Capture the real desktop
in QEMU; the kitchen-renovation thread demo is the stage.

| Time | Screen | On-screen text |
|---|---|---|
| 0–3s | Documents open on the budget, 50000 | **MBOS vs the copy** — "Your files don't know what they mean." |
| 3–8s | 60000 typed, the question before saving, revision 3 | "One change. Every live link follows." |
| 8–13s | Report: live, now rev. 3; contract: pinned, rev. 2 | "The contract stays pinned to what was agreed." |
| 13–19s | The question before saving; the Thread view (Ctrl+G) | "Impact before change: who depends on this?" |
| 19–24.5s | A proposal from the agent in Approvals, approved | "An agent proposes. A person approves." — "The agent is a script: no AI model in this release." |
| 24.5–30s | History: the budget at revision 2, 50000 | "153 tests. One journal. Zero copies." — "Follow to see what breaks when others try it." |

Every beat carries the name, what it is and "Research prototype. Real desktop capture, running in
QEMU." (the agent's beat has its own line instead). The file is handed to the owner, not kept here:
30.0 s, 1080×1920, 30 frames a second, a silent audio track.

Caption (hook first, full source link, exactly three hashtags):

> Your operating system stores files, so the same number gets copied into a
> spreadsheet, a report and a contract — and then they drift apart. MBOS is
> a research OS where documents link to data instead of copying it: change
> the budget and the report's link follows, the contract stays pinned, and
> the impact is shown before you commit. It runs as an ARM64 desktop in
> QEMU, with an encrypted hash-chained journal and agents that can
> propose but never approve (today a script, no AI model). A prototype, not a
> product. Source and evidence:
> https://github.com/timetravel0/MBOS
> #opensource #rust #operatingsystem

ManyChat, only if the DM carries what the reel withholds: keyword `MBOS`,
DM payload is the exact try-it commands, the recovery-key warning and the
two-minute demo path, as below. Create the automation only after publishing, test it before
pinning the call to action. If the DM would only repeat the caption link,
skip ManyChat entirely. The payload:

> Try MBOS on macOS or Linux. 1) Install QEMU: brew install qemu
> 2) Paste the block under "Try it" here (35 MB, checksums included):
> https://github.com/timetravel0/MBOS#try-it
> 3) Open Documents, invent a name and a password. WRITE DOWN THE RECOVERY KEY: it is shown
> once, and without it and the password the documents are gone.
> 4) Select Budget cucina, press Ctrl+G: that is what depends on it. Close it, click "importo",
> write 60000, press Set: MBOS names who follows before saving.
> A research prototype: no real data in it.

## 3. Show HN

Title, body, first comment and answers to likely objections, checked against the shipped state:
[launch-show-hn.md](launch-show-hn.md). It replaces the draft that was here, so that there is one
text to paste.

Sequencing: publish the signed release first, reel the same morning,
Show HN on a weekday morning US time once the release page and README hero
are live, Lobsters and r/rust + r/osdev the following day with the same
honest limits. One channel at a time; if a thread catches fire, be in it,
not in the next one.

## 4. Ship order and gates

1. Owner signs and tags `v0.5.0-research.1`; release page carries assets,
   `SHA256SUMS`, SBOM and the release notes as written.
2. Real hero capture made and inspected, README hero applied: in the repository. The owner sets
   description, topics and social preview.
3. Discussions enabled; the good-first-issues of [launch-issues.md](launch-issues.md) opened, from
   real residuals (never invented work), each with acceptance evidence named.
4. Reel, made from the same capture, published, ManyChat only under the
   rule above.
5. Show HN, then Lobsters and subreddits, one per day, owner present in
   each thread.
6. GitHub Sponsors / FUNDING only after first real traction. Before that,
   the ask is feedback and challenge-suite attempts, not money.

What success looks like in week one, in order: the demo path completed by
strangers without help, challenge-suite attempts or issues from people the
owner does not know, and only then stars. If the demo path breaks for
strangers, fixing that outranks every other item in this pack.

## 5. Audit of the landing experience (2026-12-24)

Commit `35a2403`, a stranger's path: clean clone, empty toolchain directory, README followed to
the letter. Host: x86-64 Linux, 2 CPUs, QEMU 8.2.2 without hardware acceleration, a data-centre
connection. Keyboard and mouse were injected through QEMU, the screens inspected; nobody sat in
front of it, so reading and hesitating are not in the times.

| Step | Time | Download or disk |
|---|---|---|
| Clone with submodule | 2 s | 73 MB on disk |
| Rust toolchain, installed by the first build | 20 s | 2.0 GB on disk |
| `bash arm64/run.sh --thread-demo` until the desktop | 221 s | one command, nothing asked |
| Documents, first account, recovery key, first document | 19 s | |
| **Total** | **about 4 min 25 s** | git, rustup and QEMU to install first |

Where a newcomer stops, worst first:

1. **No way to try it without compiling.** No release is published: the files are built and
   checksummed, not signed ([RELEASING](RELEASING.md)). Rebuilding them gave the digests in the
   [ROADMAP](ROADMAP.md).
2. **The release files did not carry the demo.** `boot.sh` opened the Italian guide; the kitchen
   thread this pack is built on needed the source tree and the toolchain.
3. **The demo did not contain the story.** No document had an amount, nothing pinned the budget,
   there was no report and no contract. The storyboard could not be filmed.
4. **The recovery key was not in the README.** It is shown once, and losing it can lose the
   documents. The first account was half a sentence.
5. **Nothing moves on the page.** Text only, above the fold and below.
6. **"Ctrl+G impact view" is not what the screen shows.** Ctrl+G opens the Thread view: what a
   document rests on and what depends on it. The impact is in Details and in the question asked
   before a change. The Thread view has an **Impact** button that is disabled.
7. **The demo's texts are Italian**, the interface is English. Not said anywhere.
8. **The numbers of this pack were one milestone old** (147, 151, 709: before encryption).
9. **`master` was red**: the last ARM64 run failed in the job that tests the unmodified upstream,
   on a timing check of its scheduler. The job that tests MBOS was green.

### After the change

The release now carries the kitchen thread as an image of its own (`boot.sh --demo`), and the
README opens with it. The same host, an empty directory, the README's commands with the files
served locally because the release is not published:

| Step | Time |
|---|---|
| Download (35 MB, local), `shasum -a 256 -c` with 7 files OK, boot to the desktop | 0.7 s |
| Documents, first account, recovery key, first document | 14 s |
| **Total** | **about 15 s and one paste**, plus the real download; only QEMU to install |

Until the owner publishes the release that command answers 404; the README says so and gives the
build from source, which works today. The compiled path was not tried on macOS or on ARM.

**No demo in the browser.** QEMU itself has been built for the browser, AArch64 guests included,
so running the real system there is not ruled out. It was not built and nothing was measured: the
demonstrations known to us are of text consoles, while MBOS needs QEMU's graphical display and
pointer; the page needs hosting with cross-origin isolation, which is a repository setting and
the owner's; and each login hashes the password 600 000 times on an emulated processor inside
another. A page that only imitated the desktop would be a mockup and is excluded.
