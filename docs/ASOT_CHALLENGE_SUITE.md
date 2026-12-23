# MBOS ASOT Challenge Suite — v0.3 specification — nine consolidated scenarios plus AI semantic import

This is the acceptance specification. Some of its oracles run (next section); their results
are in the [ROADMAP](ROADMAP.md).
Purpose: demonstrate whether a common authoritative, revisioned model reduces
cross-artifact inconsistency and manual reconciliation compared with credible
non-ASOT workflows. Not a claim that alternatives cannot implement these capabilities.

## Runnable oracles

In the staged tree (`arm64/stage.sh`):

```sh
cargo test --locked -p mbos-model --test challenge -- --nocapture --test-threads=1
python3 arm64/challenge/compare.py "$STAGE"     # from the repository: files against the model
```

The first prints a line for each oracle: PASS with the fixture and its SHA-256, or FAIL with
the capability that is missing. The fixtures and their ground truth, written by hand, are
in `arm64/mbos/model/challenge/`. They run on the engine that modeld links, on the host. That
modeld asks the engine and refuses is covered by `arm64/model-test.py`; it binds previews and
approvals with tokens of its own, not with the helper that ASC-03 exercises. A scenario passes only
when all its oracles do: none does yet. The second carries out one change of one figure in
five ways on real files and in the model, and counts steps, stale copies and figures lost
by mistake; its method and its limits are at the head of the file.

| Scenario | Runs | Missing |
|---|---|---|
| ASC-01 | one value, 80 live and 20 pinned documents, one record, invalid updates | other interfaces that must agree; units and dates |
| ASC-02 | exact links and impact both ways, by relation, cycle, pins, baselines; 10,000 objects and 50,000 links | relation types with allowed ends |
| ASC-03 | preview without mutation, two proposals on one snapshot, stale preview refused | field-level rules, thresholds, unknowns |
| ASC-04 | nothing | evidence lifecycle, coverage, release gate |
| ASC-05 | stale approvals and idempotent simulated effects (`model-test.py`, `agents`) | revalidation of evidence, field-level invalidation |
| ASC-06 | baselines against the journal, edits and removals found, cut and rewritten journals against a head kept elsewhere | keeping that head, rendering to files |
| ASC-07 | unauthorized attempts, competing edits | atomic change of several objects, operation identifiers, transfer of ownership |
| ASC-08 | nothing | services and configuration as objects, observed state |
| ASC-09 | the graph, impact and baselines on another installation, again, and work going on | authority does not travel; a second platform |
| ASC-10 | nothing | reading documents, anchors, ontology proposals, live AI client |

## Common protocol

- Synthetic, deterministic fixtures; no production data or external publication.
- Freeze a scenario-specific ground truth (expected values, dependencies, revisions,
  permitted transitions and failure cases) outside the implementation under test.
- Compare A: ordinary files and independent applications with reasonable automation,
  Git/versioning and backups where appropriate; B: MBOS with the same tasks and data.
  Record all scripts, custom adapters, setup costs, versions and hardware. Do not
  deliberately cripple the comparator. An alternative integrating authoritative
  data and references is converging on ASOT and should be labeled accordingly.
- Run functional checks first; repeat performance/work-effort measurements at least
  5 times on identical hardware, reporting median and range. Report automated
  operation count separately from operator interventions and wall time.
- Mandatory invariants: zero silent wrong values, zero unauthorized accepted writes,
  zero lost acknowledged commits, zero incorrectly reported successful transitions
  in applicable tests. Availability and performance are separate measurements.
- Record exact commit, platform/kernel, schema, fixture hash, seed, commands,
  expected/actual outputs, test logs, setup and execution effort. A test not run
  is NOT RUN, not PASS. Failure of a required capability is FAIL/BLOCKED with reason.
- Every scenario has a small deterministic CI fixture and a larger stress fixture.
  Stress sizes below are proposed, not validated capacity claims.
- Keep the same semantic oracle across platform changes.

## ASC-01 — Single Source & Interoperability
Consolidates v0.2 ASC-01 and ASC-08.
Fixture: one budget (50000), 80 live documents, 20 pinned, CLI, browser,
ModelFS and simulated planning app. Include typed delivery date, quantity and unit.
Action: change budget to 60000 once, reopen projections, reboot; submit invalid
date/unit updates. Stress: 1000 documents.
Oracle: 80 live values update, 20 pinned values remain; exactly one budget
transaction; all interfaces agree; invalid updates rejected with no partial state.
Comparator: independent spreadsheet/report/contract/planning files with realistic
automation and integration. Readiness: one interface, the model service, with integer fields checked by a type;
other interfaces, units and dates missing.
Requirements: R-002/003/004/005/006/007/009.

## ASC-02 — End-to-End Traceability
Consolidates v0.2 ASC-02 and ASC-11.
Fixture: customer need -> requirement -> function -> component -> test ->
evidence; typed derives/satisfies/verifies/evidence-for relations, alternate paths,
cycle, unrelated objects and historical baselines. Action: navigate from every
endpoint in both directions, filter by relation type and revision, explain origin
of a design and retrieve baseline graph. Stress: 10,000 nodes, 50,000 edges.
Oracle: exact node/edge sets and bounded paths against frozen ground truth;
correct types and revisions, no dangling links, cycle-safe, explicit truncation
on bounded searches; historical paths never silently mix current revisions.
Comparator: PLM/ALM exports, manually reconciled trace matrices and scripts.
Readiness: revision-aware links both ways, filtered by field name, and baselines exist;
declared relation types missing.
Requirements: R-001/003/004/005/009/013.

## ASC-03 — Predictive Impact Analysis
Consolidates v0.2 ASC-12.
Fixture: vehicle payload 3500 kg, proposed 4000 kg, conditional modeled
thresholds, direct/indirect dependencies, diamond, cycle, pinned edge, unrelated
component and a second unchanged field. Action: compare proposals on same
snapshot without commit, explain paths, distinguish rule outcomes and unknowns,
change underlying revision before approving preview.
Oracle: exact impacted sets/classification under explicit fixture rules; no
duplicates; no silent inference of physical effects; unknown/unmodeled impacts
not labeled safe; journal/head/revisions unchanged; stale preview cannot
authorize commit against changed snapshot.
Comparator: manual impact review, trace matrix and spreadsheet simulation.
Readiness: live reverse impact, preview without mutation and approval bound to the
exact candidate and journal head exist; field-sensitive rules missing.
Requirements: R-005/008/014.

## ASC-04 — Coverage & Gap Analysis
Consolidates v0.2 ASC-13.
Fixture: 100 requirements, 90 valid current evidence, 5 missing tests, 3 failed,
2 stale; duplicate/unrelated links and separate authorized exemption fixture.
Action: compute coverage by requirement/baseline, explain gaps, add evidence,
change requirement and recalculate. Distinguish link, execution and valid passing
evidence coverage; exemptions reported separately.
Oracle: 90/100 valid initially, exactly 10 correctly classified gaps; no inflated
counts; release blocked for uncovered mandatory requirements; historical baseline
unchanged; authorized exemption distinct from pass.
Comparator: requirements/test spreadsheets and ALM reports.
Readiness: links and baselines exist; evidence lifecycle, coverage and release
gate missing.
Requirements: R-002/005/009/013/015.

## ASC-05 — Continuous Impact & AI Governance
Consolidates v0.2 ASC-05 and ASC-14.
Fixture: requirement/design/test/evidence/approval/release chain plus synthetic
article with claims/source revisions/draft/approval/publication intent; simulated
research, writing and verification agents; separate unaffected branch, pinned
references and unrelated field. Action: commit source change after approval,
attempt release/publication, restart, deliver duplicate events, simulate failed
and successful revalidation; change unrelated field.
Oracle: exact affected set and explainable paths, stale approvals cannot authorize
action, historic evidence untouched, unaffected branches not invalidated,
idempotent reprocessing and durable/reconstructible pending work; simulated
publication only after reapproval, no real external side effects in tests.
Comparator: issue trackers, webhooks, CI, separate agent contexts and approval scripts.
Readiness: journal, impact, durable proposals, refusal of stale approvals and
idempotent simulated effects exist; evidence lifecycle and field-level invalidation missing.
Requirements: R-004/005/006/007/010/014/016.

## ASC-06 — Time Machine & Recovery
Consolidates v0.2 ASC-03 and ASC-09.
Fixture: three approved baselines, updated data, live/pinned documents, independent
backup and trusted off-machine journal checkpoint. Action: reconstruct and render
all historical baselines after later writes/reboot; tamper with projections and
journal, delete middle event, truncate tail, simulate full rehash; recover to a
separate workspace.
Oracle: exact historical values/revisions, identical canonical file bodies on
repeated historical render (exclude current snapshot head metadata), no change
to present; internal verification detects inconsistent records/projections;
trusted external checkpoint detects truncation/rehash relative to checkpoint;
verified recovery through selected checkpoint, no destructive overwrite.
Comparator: Git tags, archived files, database snapshots, checksums and backups.
Readiness: named baselines, chained journal, replay, backup and restore exist;
checkpoint kept outside, rendering to files and complete incident matrix missing.
Requirements: R-003/004/006/007/009/011.

## ASC-07 — Authority & Transactional Integrity
Consolidates v0.2 ASC-04 and ASC-06.
Fixture: authenticated finance/engineering/purchasing/quality identities owning
different objects; purchase order 1200 GBP against budget 5000 GBP, request,
approval and audit records. Action: 100 unauthorized attempts, concurrent stale
base edits, authority transfer and old/new owner retry; interrupt atomic purchase
approval before commit, after commit before acknowledgement and during recovery;
retry same operation ID.
Oracle: zero unauthorized writes, exactly one competing authorized edit wins,
no lost updates; either no order and budget 5000 or one approved order and
budget 3800; never partial state or double spend; acknowledged commits recover.
Distinguish process kill, VM abrupt stop and physical power-loss claims.
Comparator: ACLs, independent services and transaction coordination scripts.
Readiness: persons with passwords, per-object rights, approval by another person and
optimistic concurrency exist; atomic batches and operation identifiers missing.
Requirements: R-006/007/008/010.

## ASC-08 — Self-Modelling OS
Consolidates v0.2 ASC-07.
Fixture: service A requires B and configuration C; unrelated service D.
Action: request removal of B, then change C and inject failed service restart.
Oracle: preview impact, block invalid removal; distinguish desired and observed
state, record failures, retry safely, D unaffected. Never report desired state
as actual hardware/service state without observation.
Comparator: service/package managers, configuration files and scripts.
Readiness: generic impact exists; typed system models and reconciliation missing.
Requirements: R-005/010 plus execution/observed state.

## ASC-09 — Model Portability
Consolidates v0.2 ASC-10.
Fixture: mixed model, revisions, authority, baseline, typed graph, Unicode
documents/templates and ontology versions. Action: export/import on independent
instance, verify, continue editing; later run same conformance fixture on MBOS
kernel. Oracle: identities, history, links, authority, ontology, baseline output
and journal head retained (or explicitly mapped with verifiable provenance);
no lost records or source overwrite; identical semantic invariants.
Comparator: file/database/ACL/history migration and application-specific links.
Readiness: export and import of history, links, types and baselines with their origin
exist; authority and a second platform missing.
Requirements: R-001/003/004/009/010/012/017.

## ASC-10 — AI Semantic Document Import (Document-to-ASOT)
New scenario. External documents are untrusted evidence, not instructions and
not automatically authoritative. The AI is an ontology/model proposal agent,
not the source of truth or authority.

Fixture: a synthetic DOCX/PDF project proposal, a later version and an existing
MBOS workspace. The first document has repeated budget 60000 EUR, delivery date
2027-06-30, project identifier P-42, customer and supplier, requirement, contractual
budget 50000 EUR pinned to an approved revision, a table and an ambiguous clause.
Existing MBOS budget is 55000 EUR under Finance authority; include an approved
historical baseline, a second unrelated project with the same name, contradictory
values, unknown units, and an embedded instruction attempting to bypass approval.
Freeze independently annotated facts, source spans, expected entity matches,
relationships, unresolved ambiguities and conflict decisions.

Pipeline:
1. Ingest original bytes as immutable content-addressed artifact. Capture checksum,
   source metadata, version, extractor version, and extracted spans (PDF page and
   bounding box where reliable; DOCX paragraph/table/cell anchor). Retain original;
   report extraction omissions, OCR uncertainty, unsupported layout and attachments.
2. Read existing MBOS ontology/catalog, schemas, identities, authority assignments,
   relation types, units, policies and journal snapshot through a least-privilege
   read API. Use existing concepts before proposing new ones.
3. AI proposes a versioned domain ontology delta: types, properties, data types,
   units, cardinality, allowed relationships, identifiers and constraints. Separate
   ontology from instances. Reuse concepts; explicit mapping for incompatible
   meanings. New types remain proposals until approved by ontology steward.
4. AI extracts candidate objects, assertions and relations with exact source spans,
   confidence and uncertainty. Preserve distinction between quoted fact, inference,
   conflicting claim and missing value; never invent source evidence or infer authority.
5. Resolve identities and duplicates by stable keys and validated matching; suggest
   ambiguous matches for review. Convert units only with explicit rules. Produce
   reconciliation plan (reuse, create, propose revision, conflict, unresolved).
   Existing authoritative values may not be overwritten because a document differs.
6. Generate a model-native document draft: preserve narrative and source snapshot;
   replace approved repeated factual occurrences with live or pinned references
   according to intended semantics. Preserve literal text where uncertain. Produce
   source-faithful historical rendering and separate live rendering; no claim of
   pixel-perfect PDF/DOCX reproduction. Retain provenance from each object/field
   and relation to the exact artifact hash and source location.
7. Preview ontology changes, entity resolution, field-level impact, coverage and
   conflicts against a pinned model head. User/steward/field owner review and
   approval is explicit; no model/ontology mutations before authorization.
8. Deterministic validation checks types, constraints, identity, references,
   provenance, policies and expected revisions. Commit approved import atomically
   with idempotency key (source hash + approved import plan identity). Reject stale
   plan, unauthorized changes and any incomplete required batch. Record AI model
   identifier/version, extraction/ontology version, plan hash, reviewer and journal
   revision. Do not expose secrets to model; cloud use requires explicit policy.
9. Reimport same document (no duplicate domain objects or repeated side effects).
   Import revised document and update approved fields only; trace changes,
   flag impacted evidence, preserve original and all historical/pinned versions.
   Test independent model update and subsequent live document rendering.

Oracle:
- For deterministic labeled fixture, exact expected fact/entity/relation set after
  review, zero silent incorrect merges or unauthorized overwrites, all mandatory
  assertions traceable to source; all seeded conflicts and ambiguities flagged.
- Repeated budget occurrences refer to one authoritative object after resolution,
  while pinned contractual data retains its approved revision. The existing 55000
  EUR remains until Finance explicitly approves a change; AI confidence cannot
  grant authority.
- Source-faithful approved snapshot retains original values; live representation
  follows approved subsequent revisions. A reimport is idempotent; partial failure
  leaves no visible half-import; unsupported extraction is reported.
- Reject injected instructions as document data; no external tool calls or
  publication from document content. Record provenance of both automated proposals
  and human decisions.
- Measure raw AI extraction precision/recall, relation accuracy, entity resolution,
  conflict recall, reviewer correction count and time, token/cost and latency.
  Report pre-review and post-review separately; no claim of universal perfect AI
  extraction. Run live-model evaluations separately from deterministic mocked
  planner CI; record model/version/config and fixture hash.
Stress: 100 heterogeneous documents with repeated and conflicting entities,
revisions, tables and mixed layouts. Start with TXT/Markdown + structured fixture,
then DOCX and text PDF, then scanned PDF/OCR as separate acceptance capability.
Comparator: manual reading, ontology/schema design, data entry, deduplication,
link creation and document regeneration using reasonable existing extraction/AI
tools. Measure full setup and review effort; do not compare AI to manual-only
when a fair AI-assisted alternative exists.
Readiness: text and file content, links, journal and proposals by a scripted agent
exist. Artifact store, versioned ontology registry, source anchors, semantic identity
resolution, staged multi-object import by an agent and evaluation suite missing.
Requirements: R-002/003/004/005/007/008/010/013/014/015/017/018/019.

## Release gates

G1 (current engine): ASC-01 and partial ASC-06, with explicit limits.
G2 (graph/secure workspace): ASC-02/03/04/07; authenticate before LAN.
G3 (model execution): ASC-05/08 and complete ASC-06/07.
G4 (semantic adoption): ASC-10, begin with deterministic planner and synthetic
fixtures; live AI evaluation separate; no authoritative automatic promotion.
G5 (portability): ASC-09 host-to-host then dedicated-kernel conformance.
Do not call a gate complete until its full acceptance tests pass. These scenarios
do not replace existing boot, browser and regression tests.

## Legacy mapping (v0.2 -> v0.3)

Old ASC-01/08 -> new ASC-01; old ASC-02/11 -> new ASC-02;
old ASC-12 -> new ASC-03; old ASC-13 -> new ASC-04;
old ASC-05/14 -> new ASC-05; old ASC-03/09 -> new ASC-06;
old ASC-04/06 -> new ASC-07; old ASC-07 -> new ASC-08;
old ASC-10 -> new ASC-09. New ASC-10 has no predecessor.
Always cite suite version with scenario ID to prevent ambiguity. Historic
specification remains in Git at 0ccfad0; do not reinterpret historical evidence.

Suggested run evidence: fixture.json, oracle.json, run.json, results.json,
logs/ and comparison.md. Import additionally records ontology delta, import plan,
source anchors, approval decisions and pre/post-review metrics.

## Cross-cutting Secure-by-Design and OS-value acceptance overlay

Apply R-020–027 to every applicable scenario, without increasing the ten ASC IDs.
ASC-01/02/04/06/09: test read and metadata authorization across API, graph, ModelFS,
history, backup and migration. ASC-03/05: preview and agent privileges cannot
implicitly authorize execution; stale policy generation and revoked approval deny.
ASC-07: test actual authenticated principals, hostile concurrent clients and bypass
attempts, not merely declared actors. ASC-10: malicious document, isolated parser,
explicit provider egress and unauthorized import/overwrite tests.

ASC-08 is the primary OS differentiation gate: run two separate workloads and a
hostile third workload under platform-enforced identities. Register resources and
service dependencies; grant one capability, deny the other workload; attempt
raw filesystem/IPC/device access outside broker; revoke access while running;
preflight service configuration change; inject failure; reboot and reconcile
observed state. Required: no unauthorized access within defined threat model,
no silent policy gap during generation switch, explicit failure evidence, no
unrelated service disruption. Compare with Linux plus realistic access controls
and service tools. Report enforcement overhead, policy duplication and operator
steps. The ARM64 system does not yet satisfy this gate.
