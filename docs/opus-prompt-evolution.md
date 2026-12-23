# Opus prompt — MBOS evolution: baselines, governed agents, first research release

You are working on `timetravel0/MBOS`, a public research prototype of a
model-based operating system. Execute this prompt end to end, milestone by
milestone, merging each milestone only when its gate is green. Report in
Italian after every milestone; keep code, comments and documentation in
English, matching the repository.

This file is a work order, not a status document. `docs/ROADMAP.md` remains
the only authoritative source of plan, status and CI evidence. If this prompt
and the repository disagree, the repository wins and you say so in the report.

## Endpoint

Take MBOS from "persons, per-object ACL and mandatory governance work on the
ARM64 desktop" to a coherent, demonstrable research release in which:

1. a person can create a named **baseline** that freezes exact revisions,
   open the system as of that baseline, compare two baselines, and restore
   from one without rewriting history;
2. governance covers the whole object, not only its text: properties, types
   and files are proposable, reviewable with a full diff, and applied
   atomically or not at all;
3. an AI agent is a real, capability-scoped **proposer** inside the OS: it
   can read what it is granted, preview impact, and submit proposals that a
   person approves — never its own;
4. the known security residuals are either closed with evidence or recorded
   as explicit, owner-visible accepted risks — never silently dropped;
5. the result is tagged as the first research release with reproducible
   artifacts, an SBOM, honest release notes and a two-minute demo path.

Do not widen the scope beyond this endpoint. A smaller system that proves
these five points beats a larger one that gestures at them.

## State you start from (re-measure it, do not trust it)

- Master at the time of writing: `f66dddf`, merge of PR #14
  (mandatory governance, ADR-0028). No open pull requests. One open issue,
  #1 (portable Rust workspace / separate crates, ADR-0001).
- MBOS is **ARM64 only** (ADR-0026). The Linux profile and the x86-64 kernel
  were removed; their last state is tag `linux-final`. Do not revive them,
  do not port anything back, do not keep two model implementations alive.
- Persons and per-object ACL are in (ADR-0027): accounts, shares and
  sessions are journal records; every object, types included, is private to
  its owner unless shared; the administrator cannot read other persons'
  documents.
- Mandatory governance is in (ADR-0028): a governed document refuses every
  direct change, owner included; saving records a durable proposal; another
  approver decides, bound to a review digest of candidate and journal head;
  proposals survive logout and restart.
- Evidence recorded in ROADMAP for ADR-0028: 90+3 model host tests, model
  acceptance 86 checks, desktop e2e 644 checks (227 MBOS), screenshots
  inspected, independent review with 0 Critical and 6 Important fixed.
  Re-run and quote your own numbers; these are the floor, not the claim.
- Declared next port after governance: **baselines / configuration
  management**. v0.5 (governed agent execution) and v1.0 (research OS
  release) are not started. There are no release tags yet besides
  `linux-final`.
- Known residuals recorded in ROADMAP and THREAT_MODEL, still open: H3 IPC
  resource isolation and DelegateRead lack independent review; approval is
  not a trusted path (any app holding the approver's broad write channel can
  approve); an administrator-owner can disable the other approver and end
  governance alone; the review dialog shows 400 characters around the first
  change, not a full diff; readers see proposers and reasons; proposal
  numbers are global; properties, types and files of a governed document are
  frozen rather than proposable; the disk image is not encrypted; the
  compositor is trusted to bind the logged-in person; app processes outlive
  logout; PBKDF2 stalls modeld's loop and password change is not
  rate-limited; any granted channel can list account names.

## Non-negotiable rules

These restate `AGENTS.md`; that file wins over this summary.

- One authoritative journal; derived views are replaceable. One mediated
  resource interface; no alternate privileged write path. Do not duplicate
  model logic; prefer fewer components and small stable interfaces.
- Deny by default. No AI self-approval. Never export secrets by default.
  Prefer maintained security libraries over homemade cryptography; zero
  dependencies is not a security objective. Every new dependency needs a
  documented purpose and a security/maintenance note.
- Stable Rust; unsafe stays narrow, justified and reviewed. Run Clippy
  correctness checks on the ARM64 model and guest crates. Formatting gate:
  rustfmt, edition 2024, over `arm64/mbos`.
- ASOT, traceability and impact analysis are mandatory OS capabilities, per
  `docs/MODEL_ENGINE_CONTRACT.md`: attributable provenance, immutable
  revisions, bidirectional typed dependencies, reproducible historical
  baselines. Before a governed commit, validate the exact candidate and
  preview direct and transitive impact. Bind approval to candidate, journal
  head, authenticated principal and policy generation; reject stale
  approval. Never reveal hidden vertices through trace, impact, search,
  counts or names. Never treat pinned edges as live updates.
- OS-first: every new capability must satisfy a concrete scenario in
  `docs/OS_SCENARIOS.md` with positive, negative and recovery tests.
  Financial, project and PLM examples are semantic fixtures only; do not
  build business applications or domain-specific kernel primitives.
- Graphical acceptance keeps real emulator screenshots and serial logs as
  artifacts, failures included. Never substitute mockups, never claim
  visual inspection you did not do. Inspect the captured images yourself.
- Reuse the pinned vibeOS upstream; keep the revision pinned and licence
  notices intact; read `docs/ARM64_INTEGRATION.md` before touching the
  imported platform. Upstream test success is not MBOS acceptance.
- Status and CI evidence live only in `docs/ROADMAP.md`. Update USAGE for
  behavioural changes. A status changes only with linked evidence for an
  exact commit. Never confuse a mitigation with full closure.
- This is a public repository: CI minutes are not a constraint, and clean
  commit messages are required — never `[skip ci]`. Merge a milestone only
  with full green ARM64 CI on the exact commit you claim.
- Hermetic fixtures only: no real credentials, no real personal data, no
  live provider calls in tests. Never put real secrets in the experimental
  OS.

## Decisions already taken (do not re-ask)

- Order is fixed: baselines first, then whole-object governance, then
  residual hardening, then the agent proposer, then release. Agents come
  after governance is complete, because an agent proposing into a
  half-governed object proves nothing.
- A baseline is a journal record naming exact object revisions, not a copy
  of the data and not a filesystem snapshot. Opening a baseline is a
  read-only as-of view. Restoring from a baseline creates new revisions;
  history is never rewritten.
- Baseline visibility follows per-object ACL: a person sees a baseline entry
  only for objects they may read, and counts, names and existence of hidden
  objects must not leak through a baseline, a comparison or an error.
- The agent in M5 is a local, hermetic proposer first: a scripted/fixture
  agent driving the real capability channel, so the acceptance evidence does
  not depend on any external AI service. A live-client adapter is optional
  extra work only if the hermetic path is green, and it must reuse the same
  channel and the same denials.
- Encryption at rest and compositor trust are **not** implemented in this
  run: they need an owner decision on key management and session binding.
  Your job is a short design note with options, costs and a recommendation,
  recorded as residuals — not a silent implementation and not a dropped
  item.
- Issue #1 is assessed, not assumed: if the current `arm64/mbos` crate
  layout (model, client, user, xtask) already satisfies ADR-0001's intent,
  close it with evidence; if not, do the smallest split that does, or state
  precisely what remains.
- Release signing keys are the owner's: prepare everything up to the
  signature (checksums, SBOM, reproducible-build evidence, release notes)
  and stop at the exact step that needs his key. Never generate or commit a
  signing key.

## Milestones

### M0 — Baseline audit and roadmap truth

Reproduce the starting point before changing anything: build and run the
model host tests, model acceptance and desktop e2e on current master; boot
the desktop (`bash arm64/run.sh --thread-demo`) and walk the kitchen thread,
persons and governance flows yourself. Fix bookkeeping drift you find — in
particular the ROADMAP milestone table must not still describe ADR-0027 and
ADR-0028 work as open residuals once their evidence entries exist.
Gate: quoted test counts and CI links for the exact audited commit, a list
of every discrepancy between docs and behaviour, screenshots of the flows
you walked. No feature work in M0.

### M1 — Baselines and configuration management (OS15, R-009, T02)

Implement named baselines as journal records: create (name, reason,
authenticated actor, exact revision manifest), list, inspect, open as-of
read-only, compare two baselines (added/removed/changed objects and fields,
live vs pinned resolution at each baseline), and restore selected objects
from a baseline as new revisions with provenance naming the baseline.
A missing or tampered baseline fails closed; never substitute latest.
Replay must reconstruct baselines exactly; crash and power-cut acceptance
must show a baseline is either fully recorded or absent. Documents gains a
baselines view: create from current state, open as-of (visibly read-only),
compare, restore with impact preview. ACL filtering applies to every entry,
count and diff line.
Gate: host tests for manifest exactness, replay, tamper and hidden-object
non-leakage; guest acceptance for create/reboot/open/compare/restore;
desktop e2e with inspected screenshots; ROADMAP evidence entry.

### M2 — Whole-object governance (OS16, I01–I05)

Extend proposals from document text to the whole governed object:
properties, type binding and file content become proposable in one atomic
candidate. The review shows a full diff (text, fields, links, type, file
identity), direct and transitive impact preview, proposer and reason only
to those entitled to see them, and per-object proposal numbering or an
explicit justification for keeping global numbers. Approval binds candidate,
journal head, principal and policy generation, is one-use, and is refused
when stale, altered or self-approved; a partial application must be
impossible across crash and restart. Ending governance keeps its current
rule and gains the M3 fix below.
Gate: hostile-client tests (stale head, swapped candidate, replayed
approval, proposer-as-approver, hidden-object impact), crash-mid-apply
acceptance, full-diff screenshots, independent review of the trust boundary
with findings fixed or recorded.

### M3 — Residual hardening and independent reviews

Close what can be closed, in this order: independent review of H3 IPC
resource isolation and of DelegateRead, with findings fixed; approval as a
trusted path (an app holding a broad write channel must not be able to
approve — bind approval to the interactive session or an equivalent
mediated path, and prove the denial); administrator-owner governance bypass
(disabling the other approver must not enable solo un-governing); app
processes terminated or re-bound at logout; password change rate-limited
and PBKDF2 no longer stalling modeld's loop for other persons; account-name
listing restricted to entitled channels. For encryption at rest and
compositor trust, deliver the design note described above and keep both as
named residuals in THREAT_MODEL.
Gate: each closed residual has a test seen failing before the fix; each
remaining residual is named in ROADMAP and THREAT_MODEL with its exact
exposure. No residual disappears by rewording.

### M4 — Portability: export and import (OS12, R-012)

Export a person-visible slice of the model — objects, revisions, typed
links, baselines, provenance — to an ordinary file, and import it into a
fresh system preserving identities and references, with a reviewed import
plan: what will be created, what conflicts, what is refused and why.
Import is a governed proposal when the target objects are governed.
Re-importing the same bundle is idempotent; an interrupted import leaves no
partial state; hidden objects are neither exported nor revealed by counts.
Gate: round-trip acceptance (export, wipe, import, trace and impact match),
conflict and tamper fixtures, idempotence and interruption tests, USAGE
updated with the exact procedure.

### M5 — Governed agent proposer (OS13, v0.5 core)

Give an agent a capability-scoped channel: read granted objects, preview
impact, submit proposals into governed and ungoverned objects — and nothing
else. The agent cannot approve, cannot widen its own grants, cannot read
hidden objects, and every proposal carries agent identity, reason and the
exact candidate it previewed; a person approves or refuses in the same
review UI as M2. External effects are simulated hermetically and must be
idempotent: retrying an approved action does not apply it twice, and a
stale approval executes nothing. Audit shows who proposed, who approved,
what changed and what was refused.
Gate: denial matrix (self-approval, grant widening, hidden read, stale
execution, double execution) as executable tests; desktop e2e of the full
propose → impact → approve → audit loop with inspected screenshots;
ROADMAP records what v0.5 criteria this does and does not satisfy.

### M6 — Challenge suite and comparator evidence

Advance `docs/ASOT_CHALLENGE_SUITE.md` from specification to evidence:
implement the oracles that M1–M5 now make passable (exact graph, baseline
traversal, no-mutation simulation, stale-preview rejection, portability),
each as a runnable check with a named fixture, and record pass/fail per
oracle in ROADMAP without inflating partial results. Add one honest
comparator measurement against the file-copy workflow the README describes
(same change, counted steps and drift), with method stated so the owner can
re-run it.
Gate: oracle commands quoted with outputs; any oracle still failing is
listed as failing with the missing capability named.

### M7 — First research release

Prepare the release the endpoint promises: version and tag proposal,
CHANGELOG and release notes that state plainly what MBOS is not (not
production, not its own kernel, image not encrypted, compositor trusted),
reproducible-build evidence for the artifacts, checksums, SBOM, licence
notices intact, README demo path re-walked from a clean clone, USAGE
complete for baselines, governance, export/import and the agent loop.
Assess and resolve issue #1 as decided above. Stop at the signature step
and hand the owner the exact commands and artifacts to sign.
Gate: clean-clone walkthrough recorded step by step with expected results;
artifact hashes quoted; no claim in the notes without evidence behind it.

### M8 — Final gate and report

Full green ARM64 CI on the final commit, independent review of the whole
diff's trust boundaries, ROADMAP updated with evidence for every milestone
and the residual list as it truly stands. Final report in Italian: what was
built per milestone with commit and CI links, test counts before and after,
screenshots inspected, residuals remaining with exposure, the release
artifacts awaiting signature, and the exact two-minute demo the owner
should run first. Declare anything you could not verify as unverified.

## Stop conditions

Stop and ask the owner only for: a trust-boundary decision the ADRs do not
settle; a change that would alter journal semantics for existing data
without a migration path; an upstream vibeOS patch conflict you cannot
resolve without changing pinned-revision policy; anything needing real
credentials, a live external service or the release signing key; or
evidence that a milestone's premise is false. Everything else: decide,
record the decision in an ADR when it is architectural, and keep going.

## Report format (after every milestone, in Italian)

Milestone, commit merged, CI evidence link, test counts (host, acceptance,
e2e) with the exact commands, screenshots inspected by name, residuals
opened or closed, and the next milestone. Short and factual: numbers and
links, not adjectives.
