# MBOS engineering contract

Read docs/ROADMAP.md for the sole authoritative plan and evidence; read
docs/THREAT_MODEL.md and ADR-0012 before modifying a trust boundary.
The purpose of MBOS is a usable model-native operating system, not a business
application or a feature-for-feature clone of an existing OS.

- One authoritative journal; derived views are replaceable.
- One mediated resource interface; no alternate privileged write path.
- Prefer fewer components and small stable interfaces. Remove obsolete paths
  only after migration and regression evidence. Do not duplicate model logic.
- Use stable Rust; keep unsafe code narrow, justified and reviewed.
- Deny by default; no AI self-approval; never export secrets by default.
- Prefer existing maintained security libraries over homemade cryptography.
  Zero dependencies is not a security objective.
- MBOS is ARM64 only (ADR-0026); the Linux profile and the native kernel were
  removed (tag `linux-final`). Do not implement unrelated desktop utilities
  merely for feature parity.
- Keep acceptance fixtures hermetic and independent of real provider credentials.
- Review security-sensitive diffs independently; distinguish implementation
  from verified behavior. Integrate coherent increments before final acceptance;
  do not suppress CI or conceal failures.
- Use `cargo xtask` in the staged ARM64 tree (`arm64/stage.sh`) for build/run/check;
  `bash arm64/run.sh` boots the desktop.
- Update USAGE for behavioral changes. Status and CI links belong only in ROADMAP.

## Quality and complexity discipline

- Optimize for clarity, correctness, security and maintainability, not byte
  counts or line counts. Prefer one implementation of each invariant.
- Keep footprint and timing metrics visible as advisory signals; physical
  memory/layout limits and safety checks remain mandatory. Do not change
  compiler settings solely to satisfy a cosmetic metric.
- Run Clippy correctness checks on the ARM64 model and guest crates; cognitive complexity
  warnings identify functions for review, not automatic rewrites.
- Review every new unsafe boundary for preconditions, ownership and isolation.
  Prefer small cohesive functions and explicit error paths over hidden state.
- New dependencies need a documented purpose and security/maintenance review,
  not an arbitrary zero-dependency target.
- Require positive, negative, recovery and regression evidence for each new
  behavior; investigate failures rather than suppressing checks.

## OS-first development

- Prioritize real user workflows: create/open/edit/find/organize information,
  launch and isolate applications, configure devices and system resources,
  share information safely, recover and shut down.
- Financial, project and PLM examples are semantic test fixtures only. Do not
  implement business-domain applications or domain-specific kernel primitives.
- Keep a mouse-first desktop with keyboard accessibility and common widgets.
- New functionality must satisfy a concrete OS scenario in docs/OS_SCENARIOS.md,
  with positive, negative and recovery tests and measured quality/footprint.

- Every graphical acceptance scenario must retain real emulator screenshots
  and serial logs as CI artifacts, including failure evidence when available.
  Never substitute mockups for screenshots or claim visual inspection without
  actually inspecting the captured image.

## ARM64 foundation

Read docs/ARM64_INTEGRATION.md before changing the imported
platform. Reuse upstream kernel/runtime/graphics rather than duplicate them.
Keep upstream revision pinned and license notices intact. Never put real
secrets in the experimental OS. Upstream test success is not MBOS acceptance;
protect the authoritative journal from direct VFS access before exposing it.

## Model-native invariants (owner priority)

ASOT, Traceability and Impact Analysis are mandatory OS-level capabilities.
Every semantic change must have attributable provenance, immutable revision
history, bidirectional typed dependencies and reproducible historical baselines.
Before a governed commit, validate the exact candidate and preview direct and
transitive impact. Bind approval to candidate, journal head, authenticated
principal and policy generation; reject stale approval. Never reveal hidden
vertices through trace or impact. Never treat pinned edges as live updates.
See docs/MODEL_ENGINE_CONTRACT.md for acceptance requirements; ROADMAP records
verified evidence only. Do not claim traceability from revision history alone.

## Freeze lifted (owner decision, 2026-12-08)

Functionality may grow again, following
docs/superpowers/specs/2026-12-08-asot-applications-design.md. Integrity,
authorization, recovery, resource-bound and regression defects still take
priority over features. The P0 items (durable ACL, mandatory governance) are in
(ADR-0027, ADR-0028); the H3 independent review remains an open risk.
Require full green ARM64 CI and independent review of trust boundaries;
record residual risks explicitly. Never confuse a mitigation with full closure.
