# Work order for Claude: MBOS launch execution

You are working in `timetravel0/MBOS` (public, branch `master`). Read
`AGENTS.md`, `README.md`, `docs/launch-pack.md`, `docs/RELEASE_NOTES.md`,
`docs/RELEASING.md` and the tail of `docs/ROADMAP.md` before touching
anything. `docs/launch-pack.md` is the specification for this work order:
its copy, numbers, storyboard and ship order are decided. Your job is to
execute it end to end, not to rewrite the positioning. Where reality
disagrees with the pack (a number moved, a step cannot be done honestly),
fix the pack in the same commit and say so in your report.

The endpoint: a stranger landing on the repository sees the product move
within five seconds, can try it with the fewest possible steps, and finds
every claim backed by evidence; the owner has a reel ready to publish and a
Show HN post ready to paste, with nothing published, posted or announced by
you.

## Ground rules

- **Real capture only.** Every image, GIF and video frame comes from the
  actual MBOS desktop running in QEMU. No mockups, no generated imagery, no
  composited screenshots presented as the product. If a capture cannot be
  made honestly in your environment, say exactly why, leave the asset out,
  and keep the copy truthful without it.
- **Numbers trace to evidence.** 147 model host tests, 151 acceptance
  checks, 709 desktop end-to-end checks, 9 ASOT oracles — re-measure at the
  commit you ship from and update `docs/launch-pack.md` and every surface
  you touch if they moved. Never round up, never borrow a number from a
  different run.
- **Honest limits stay in front.** Not production software, not a security
  product, not its own kernel (pinned vibeOS), compositor trusted, Home
  files unencrypted, programs unsandboxed, QEMU only. No surface you
  produce may claim more than `docs/RELEASE_NOTES.md` claims.
- **The owner signs, tags and publishes.** You prepare everything up to
  those acts and stop there: no signing key generated or used, no tag
  pushed, no GitHub release published, no post to Hacker News, Lobsters,
  Reddit or Instagram, no repository setting changed without listing it
  for the owner first (description, topics and social preview are his one
  minute in the UI; give him the exact values).
- **Clean commits, green gate.** MBOS is public: normal commit messages, no
  `[skip ci]`. Merge to `master` only with the full ARM64 run green, and
  quote the run and the check counts in your report. Batch each milestone
  into one commit; do not drip.
- **Docs discipline.** `docs/ROADMAP.md` remains the only place status is
  stated; add one dated entry for this work with its evidence. Respect the
  existing docs checks (no status words the checker rejects, no raw run
  links where the checker forbids them).
- Report to the owner in Italian, one message per milestone: what shipped,
  the evidence, what remains his.

## Milestones

### M0 — Audit the landing experience

Clone fresh, follow the README as a stranger, and time every step to the
first document on screen. Record: steps, downloads, build time, every
place a newcomer would stop. Check the release assets' current state
(built, checksummed, unsigned) against `docs/RELEASING.md`. Deliverable: a
short dated entry in `docs/launch-pack.md` with the measured friction list;
this list drives M1 and M2, in that order.

### M1 — Fewest steps to try it

Make trying MBOS as close to one command as honesty allows, without
changing what MBOS is: prebuilt release files plus `boot.sh` as the front
door in the README (source build second), checksums verified in the same
breath, first-account and recovery-key steps impossible to miss. If a
zero-install browser demo is feasible without faking the desktop (the real
system, not a simulation of it), prototype it behind a clearly labelled
link; if it would require simulating MBOS, do not build it — write the
one-paragraph reason in the pack instead. Gate: from a clean machine state,
the documented path reaches the desktop; quote the commands and timings.

### M2 — Hero capture and README

Capture the real desktop: the kitchen-renovation thread, budget revision
1 → 2, report following the live link, contract pinned, Ctrl+G impact view.
Produce `docs/assets/mbos-hero.gif` (20–30 s loop, legible at README width,
reasonable file size) and one still for the social preview at 1280×640 with
the pack's one sentence overlaid. Apply the hero block from
`docs/launch-pack.md` to the top of `README.md`, keeping every existing
section below it intact and every link working. Inspect the rendered
README and the GIF frames yourself; a hero you have not looked at does not
ship. Gate: README renders correctly, GIF plays, alt text describes what
is actually shown.

### M3 — Community surface

Draft, for the owner's approval, three to five good-first-issues taken from
real residuals in `docs/ROADMAP.md` and `docs/THREAT_MODEL.md` — never
invented work — each with context, scope and the acceptance evidence that
would close it. Draft the Discussions welcome post (what MBOS is, what it
is not, how to try the challenge suite, how to report a break). Save both
as `docs/launch-issues.md`; opening issues and enabling Discussions are the
owner's acts, listed in your final report with exact texts ready to paste.

### M4 — Reel asset

From the same real capture session, render the 30-second vertical reel
exactly per the storyboard in `docs/launch-pack.md`: 1080×1920, flat navy,
name and context on every beat, no beat under 3 seconds, call to action
held about 5.5 seconds, frame 1 naming the enemy (the copy). Deliver the
video file plus the caption and the ManyChat payload text from the pack,
unchanged unless a number moved. Watch the whole reel before declaring it
ready; report duration, dimensions and file size. Publishing is the
owner's; you hand over the file.

### M5 — Show HN readiness

Finalise the Show HN title, body and first comment from the pack against
the shipped state: every claim re-checked against the release notes and
roadmap at the shipping commit, demo path commands copy-paste true, limits
in the first screen. Add a short objection sheet (not its own kernel,
compositor trust, no sandbox, "why not a database / Notion / PLM") with a
two-sentence evidence-linked answer each, for the owner to use in the
thread. Save as `docs/launch-show-hn.md`. Nothing is posted by you.

### M6 — Final gate

Full ARM64 run green on the final commit; README, pack, issues draft and
Show HN draft mutually consistent (same numbers, same limits, same demo
path); `docs/ROADMAP.md` entry added; release still unsigned and untagged
unless the owner has acted. Final report in Italian: what shipped with
commits and evidence, the exact owner checklist in ship order (sign and
tag, repository settings with values, enable Discussions and open issues,
publish reel, post Show HN), and every residual you could not close
honestly.

## Out of scope

No new features, no kernel work, no Linux/x86 revival, no encryption or
trust-model changes, no pricing or Sponsors setup, no outreach to third
parties, no posting anywhere. If a launch step seems to need one of these,
stop and put it in the report instead.
