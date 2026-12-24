# MBOS launch pack

Everything needed to present MBOS in public, in one place: the README hero,
the launch reel, the Show HN post and the order to ship them in. Copy is
ready to use; the only missing assets are a real capture of the desktop and
the signed release. Nothing here is published until the owner says so.

The one sentence, everywhere, unchanged:

> **Your operating system stores files. MBOS knows what your information
> means, what it depends on, and who approved it.**

The enemy is the copy: the same fact pasted into a spreadsheet, a report, a
contract and a configuration file, drifting apart with no way to ask what
breaks before changing it. The numbers that carry the claim: 147 model host
tests, 151 acceptance checks, 709 desktop end-to-end checks, 9 executable
ASOT Challenge Suite oracles, one append-only hash-chained journal sealed
with ChaCha20-Poly1305. Every number traces to `docs/ROADMAP.md`; if a
number moves, this file moves with it.

## 1. README hero

Replace the top of `README.md` (title through the idea section) with the
block below once `docs/assets/mbos-hero.gif` exists. The GIF is a real
capture of the QEMU desktop, 20–30 seconds, looped: change the budget,
watch the report follow the live link, the contract stay pinned, then open
the impact view. No mockup, no generated imagery — if the capture cannot be
made honestly, the hero ships without it and says so.

```markdown
# MBOS — Model-Based Operating System

**Your operating system stores files. MBOS knows what your information
means, what it depends on, and who approved it.**

![MBOS desktop: a budget change updates the report through a live link,
leaves the pinned contract untouched, and shows the impact before the
change is made](docs/assets/mbos-hero.gif)

MBOS is a research operating environment for people tired of copies. Every
piece of information is a **model object** with an identity, an owner and a
history, kept in one append-only, hash-chained, encrypted journal — the
authoritative source of truth (ASOT).

- **Documents link to information instead of copying it.** A report follows
  the current revision; a contract pins the revision that was approved.
- **Impact before change.** Ask "what depends on this?" and see the answer,
  direct and transitive, before committing.
- **Approval is built in.** A governed document changes only through a
  proposal another person reads whole and approves. AI agents propose;
  persons decide.
- **History that adds up.** Who changed what, when, with what authority —
  and any past state can be rebuilt, compared and restored.
```

Repository settings to set with the hero (owner, one minute in the GitHub
UI): description "A research OS where documents link to data instead of
copying it — traceability, impact analysis and approval at operating-system
level"; topics `operating-system`, `rust`, `arm64`, `traceability`,
`digital-thread`, `mbse`, `local-first`; social preview image from the same
real capture, 1280×640, with the one sentence overlaid.

## 2. Launch reel (HiddenBytes Daily, 30 seconds, real capture)

Format: 1080×1920, flat navy, name and context on every beat, no beat under
3 seconds, call to action held about 5.5 seconds. Capture the real desktop
in QEMU; the kitchen-renovation thread demo is the stage.

| Time | Screen | On-screen text |
|---|---|---|
| 0–3s | Desktop, Documents open on the budget | **MBOS vs the copy** — "Your files don't know what they mean" |
| 3–8s | Budget revision 1 → 2 (50 000 → 60 000) | "One change. Every live link follows." |
| 8–13s | Report shows 60 000; contract still 50 000 | "The contract stays pinned to what was approved." |
| 13–19s | Ctrl+G impact view on the budget | "Impact before change — who depends on this?" |
| 19–25s | Proposal from an agent, approval by a person | "AI proposes. A person approves. Always." |
| 25–30s | Journal/history view, then end card | "147 tests. One journal. Zero copies." + follow reason |

Caption (hook first, full source link, exactly three hashtags):

> Your operating system stores files, so the same number gets copied into a
> spreadsheet, a report and a contract — and then they drift apart. MBOS is
> a research OS where documents link to data instead of copying it: change
> the budget and the report follows, the signed contract stays pinned, and
> the impact is shown before you commit. It runs as an ARM64 desktop in
> QEMU, with an encrypted hash-chained journal and AI agents that can
> propose but never approve. Source and evidence:
> https://github.com/timetravel0/MBOS
> #opensource #rust #operatingsystem

ManyChat, only if the DM carries what the reel withholds: keyword `MBOS`,
DM payload is the exact try-it commands, the recovery-key warning and the
two-minute demo path (open Documents, create the account, Ctrl+G on the
budget). Create the automation only after publishing, test it before
pinning the call to action. If the DM would only repeat the caption link,
skip ManyChat entirely.

## 3. Show HN

Title (pick the first; the others are spares):

1. `Show HN: MBOS – an OS where documents link to data instead of copying it`
2. `Show HN: A research OS with traceability, impact analysis and approval built in`
3. `Show HN: I built an operating system around a single source of truth`

Body:

> Hi HN. MBOS is a research operating environment built around one
> question: what if the OS knew what your information means and how it is
> connected, instead of only storing files?
>
> Every piece of information is a model object with identity, owner and
> history, kept in one append-only hash-chained journal, encrypted at rest.
> Documents link to values instead of copying them — a report follows the
> current revision, a contract pins the approved one. Before a governed
> change, the system shows direct and transitive impact; the change itself
> needs a proposal another person approves. AI agents get a grant to one
> document, propose, and decide nothing.
>
> Honest limits, up front: it is a research prototype, not production
> software and not a security product. It is not its own kernel — it runs
> as an ARM64 desktop on a pinned vibeOS in QEMU, and the compositor is
> trusted to say who is at the desk. Documents and history are encrypted;
> files in Home are not. Programs have no sandbox. The whole list, with
> exposure, is in the threat model.
>
> What I would love feedback on: the ASOT Challenge Suite — nine
> executable oracles that try to break traceability, baselines and
> approval — and whether the impact-before-change model survives contact
> with a real project. The release is reproducible: build it twice, get
> the same bytes, compare with the published checksums.
>
> Repo, release and evidence: https://github.com/timetravel0/MBOS

First comment (post it yourself, immediately): the two-minute demo path,
the three known limits most likely to be raised (not its own kernel,
compositor trust, no sandbox) with links to the ADRs, and one question back
to the thread: "Where does the copy problem hurt you most — documents,
configuration, or approvals?" Answer every technical comment with evidence
links, never with adjectives. Do not ask for stars.

Sequencing: publish the signed release first, reel the same morning,
Show HN on a weekday morning US time once the release page and README hero
are live, Lobsters and r/rust + r/osdev the following day with the same
honest limits. One channel at a time; if a thread catches fire, be in it,
not in the next one.

## 4. Ship order and gates

1. Owner signs and tags `v0.5.0-research.1`; release page carries assets,
   `SHA256SUMS`, SBOM and the release notes as written.
2. Real hero capture made and inspected; README hero and repository
   settings applied in one commit.
3. Discussions enabled; three to five good-first-issues opened from real
   residuals (never invented work), each with acceptance evidence named.
4. Reel captured from the real desktop, published, ManyChat only under the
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
