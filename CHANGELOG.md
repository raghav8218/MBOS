# Changelog

## v0.5.0-research.1 (proposed; tagged only by the owner)
First research release. What it is not and its limits: [release notes](docs/RELEASE_NOTES.md).
Evidence: [ROADMAP](docs/ROADMAP.md).

- **Documents encrypted on the disk** ([ADR-0034](docs/adr/0034-arm64-journal-encryption.md)):
  opened by any person's password or by a recovery key shown once; locked after every start.
  A disk from before is encrypted at the administrator's next login.
- **Agents** ([ADR-0033](docs/adr/0033-arm64-governed-agents.md)): grants to one document,
  proposals, effects carried out once by a simulated receiver, audit. Apps Agent grants and a
  scripted agent.
- **Export and import** ([ADR-0032](docs/adr/0032-arm64-export-and-import.md)): identities,
  history, links, types and baselines to another installation; plan first. App Transfer.
- **Sessions and approval** ([ADR-0031](docs/adr/0031-arm64-session-and-approval-hardening.md)):
  another person's proposal is decided only in Approvals; Log out ends every program of the
  session; password checks no longer hold up the service.
- **Whole-object approval** ([ADR-0030](docs/adr/0030-arm64-whole-object-proposals.md)): every
  part of a governed document changes only by an approved proposal. App Approvals.
- **Baselines** ([ADR-0029](docs/adr/0029-arm64-baselines.md)): named states, their trace,
  comparison and restore. App Baselines.
- **Mandatory approval** ([ADR-0028](docs/adr/0028-arm64-mandatory-governance.md)) and
  **persons and shares** ([ADR-0027](docs/adr/0027-arm64-persons-and-object-acl.md)).
- Runnable oracles of the [Challenge Suite](docs/ASOT_CHALLENGE_SUITE.md) and a comparison with
  ordinary files (`arm64/challenge/compare.py`).
- Release files built twice and compared, list of contents, licences
  ([RELEASING](docs/RELEASING.md)); the kitchen renovation as an image of its own, `boot.sh --demo`.
- Kitchen renovation: the budget has an amount, a report follows it, a contract keeps the
  revision agreed.
- Fixed, found by the independent review: a proposal of the largest size left a journal that did
  not open at the next start (present since proposals exist); see
  [ADR-0030](docs/adr/0030-arm64-whole-object-proposals.md).
- Journals written by `master` before this work open unchanged; a journal written by this version does not open
  in an earlier one.

## ARM64 only (ADR-0026, 2026-12-12)
- Removed the Linux profile (`src/`, `tests/`, `boot/`, `workspace/`, `tools/`, `examples/`) and the native x86-64 kernel (`native/`); their last state is tag `linux-final`. Links below to removed files resolve at that tag.
- `arm64/mbos/model/src/capability.rs` is a real file instead of a symlink into the host core.
- CI: docs and ARM64 rustfmt gates plus the ARM64 workflow.

Work on branch `asot-core`, following the review of v0.1 (journal, refs, authority, integrity, projection). Each step is one commit with its tests and documentation.

## Step 1 — Journal as single source of truth, first-class references
- `journal` is authoritative; `revisions`, `refs`, `baselines` are projections rebuilt by `replay` ([ADR-0003](docs/adr/0003-journal-source-of-truth.md)).
- One `apply` function validates and applies a record for both writes and replay.
- New `refs` table indexed by target; `impact` is a recursive SQL query, safe on cycles.
- Removed: redundant `events` table and the per-open legacy migration.
- Schema version in `PRAGMA user_version` (2); other versions are refused. **Breaking:** recreate older prototype databases.
- Tests: dependency cycle in `identity_and_transitive_impact`, new `refuses_unversioned_database`.

## Step 2 — Per-object authority
- Each object has an authority: the actor that created it ([ADR-0004](docs/adr/0004-object-authority.md)).
- Only the authority may `put`, `restore` or `transfer`; `transfer` hands authority over without changing the payload.
- `history` now returns the full journal records (op, actor, authority, payload) instead of `(rev, actor, payload)` tuples.
- Library API: `put/restore` unchanged; new `transfer`, `authority`; `baseline(name, actor)`.
- CLI: actor from `MBOS_ACTOR` (default `local`); new `transfer ID EXPECTED_REV NEW_AUTHORITY` and `authority ID`.
- Replay rejects journal records written by a non-authority.
- Schema 3. **Breaking:** schema-2 databases are refused.
- Tests: `only_the_authority_may_change_an_object`, `replay_rejects_forged_unauthorized_record`, CLI intruder check.

## Step 3 — Timestamps, digests, hash-chained journal
- Journal records carry `ts`, `prev` and a SHA-256 `digest`; records form a hash chain ([ADR-0005](docs/adr/0005-journal-integrity.md)).
- `apply` and therefore `replay` reject broken chains and digest mismatches.
- New `head` (digest committing to the whole history) and `verify` (full replay in memory plus a projection comparison) in the library and the CLI.
- `history` records now include `ts`, `prev` and `digest`.
- New dependency `sha2`. (`Cargo.lock` was committed in step 1 for reproducible builds.)
- Schema 4. **Breaking:** schema-3 databases are refused.
- Tests: `journal_hash_chain_detects_tampering` (edited record, deleted record, edited projection). The forged-record test now forges a *correctly chained* record, so it fails only because of authority.

## Step 4 — File projection
- `render DIR [BASELINE]` writes a read-only file view: `<id>.json` for data, `<id>.md` for documents with resolved references, and `.mbos-manifest.json` with head, revision, authority and digest per file ([ADR-0006](docs/adr/0006-file-projection.md)).
- Never overwrites; built in a temporary sibling directory and renamed atomically; cleaned up on error.
- `resolve` output now includes `field` for each resolved reference.
- Object IDs are restricted to `[A-Za-z0-9._-]{1,128}`, not starting with `.`. **Breaking** for IDs outside this set.
- Tests: `renders_model_as_files`, `rejects_unsafe_ids`, CLI baseline render.

## Fix — boot appliance crashed before reaching the shell (pre-existing)
- The boot smoke test failed on `master` too (run 47225501810): `traps: init[1] trap invalid opcode … in busybox` followed by `Kernel panic - Attempted to kill init`. Ubuntu's static BusyBox uses AVX instructions, and QEMU's default TCG CPU model (`qemu64`) has no AVX.
- `boot/run.sh` now starts QEMU with `-cpu max`, which exposes every feature the emulator supports.

## Step 5 — Usability and launch stabilization (candidate)
- Friendly commands: create, set, document, text, link, list, baselines.
- Standalone boot artifact launcher; atomic new-disk publication and checksum verification.
- Locked dependency builds; host and guest acceptance tests added. CI pending.

## Step 6 — Stabilization candidate
- Single-snapshot render and verify; compare journal digest column during replay; reject nonempty replay projections.
- Guided workspace menu, status and verified journal backup on guest disk.
- Host and guest verification pending. No schema change.

## Step 7 — Model-native text (candidate)
- Explicit live and pinned inline tokens; derived references and atomic validation through journal apply.
- Plain-text read, guided template editing and rendered Markdown; host and guest acceptance tests.
- Schema unchanged; older binaries must not edit template workspaces. CI pending.

## Step 8 — Live ModelFS candidate
- Read-only FUSE 3 mount /model, per-open snapshots, direct I/O and disabled lookup caches.
- Engine-only resolution with no shell interpolation; optional mount and clean unmount.
- Engine and actual guest mount tests; CI pending. No database schema change.

## Step 9 — Local graphical Workspace candidate
- Rust allowlisted Model API, temporary console token, local-only QEMU port forwarding and offline mode.
- Responsive browser UI: object editor, template editor with reference picker, preview, impact, history/restore, baselines and journal verify.
- Host and real guest HTTP acceptance tests; no LAN exposure or multiuser claim. CI pending.

## Step 10 — Browser acceptance and kernel portability (candidate)
- Extract transport-independent API with caller-supplied actor; add authority regression test.
- Add Chromium browser acceptance, fix reference-picker asynchronous selection race.
- Record staged dedicated-kernel direction in ADR-0009. No kernel implementation yet; CI pending.

## Ontology engine candidate
- Journaled ontology and typed instance kinds, exact schema revision pins, property and relation validation, live semantic impact links, catalog/API/CLI/JSON editor.
- Replay and verification cover semantic edges; no AI execution yet. Browser runner pinned to Ubuntu 24.04 for Playwright compatibility.

## Integrated semantic import candidate
- Single inheritance, stable ancestry, bounded historical graph and typed property references.
- Deterministic atomic import preview/approval, immutable text artifact and plan receipt, source anchor checks, stale-head and replay protection.
- Optional local Ollama proposal adapter, JSON workspace import and deterministic end-to-end acceptance. Live AI and document format adapters remain unverified/unimplemented.

## v0.3 integrated candidate
- Native domain ontology starter, exact semantic identities, reconciliation review, snapshot-bound what-if and evidence coverage.
- Host document adapters and original artifact preservation; Workspace analysis actions, deterministic acceptance fixtures.
- Live AI, full browser/guest scenario and advanced semantic gates remain open.

## v0.3 AI interoperability candidate
- Local stdio MCP bridge, allowlisted read/preview operations, explicit sharing opt-in.
- Provider-neutral proposal exchange for Codex and Claude Code, retaining local Ollama.
- Deterministic protocol and proposal binding tests; live clients not exercised.

## v0.3 RC completion candidate
- Fix what-if SQL parameter binding. Schema-derived reconciliation, classification and conflict-checked package composition.
- Dedicated read/preview agent token, import review panel, preserved template provenance, ten-document deterministic acceptance.
- Rebaseline roadmap and retain live AI/multi-authority/advanced semantic gates.

## Secure runtime candidate
- Linux AF_UNIX reference monitor with SO_PEERCRED, protected dedicated storage, deny-by-default journaled UID grants, revocation and root-only policy administration.
- Hostile UID acceptance fixture and correction of existing semantic Clippy formatting failures. No LAN exposure or kernel replacement.

## Model-native runtime candidate
- Conservative protected document projections, root-only typed provisioning, absolute request deadline and trusted path checks.
- Journaled desired service state, dependency preview, head-bound commit, actual fixed UID worker processes, observation and restart reconciliation.
- Expanded hostile-process fixture and responsive Workspace overflow correction. Full sandbox and independent kernel remain open.

## Governed runtime integrated candidate
- Scoped typed reads, durable agent proposals with root review and stale-generation denial, UID MCP bridge.
- Fixed-worker x86-64 seccomp allowlist and readiness, exact service-preview binding, allocation-free capability contract, offline signed bundle verifier.
- Full secure OS and kernel gates remain open; no manual intermediate tests.

## Unified v0.4 candidate
- Secure network-off guest profile, root semantic operations through broker, native app manifests and ceiling, worker CPU/address-space bounds, periodic reconciliation, five local client roles.
- Integrated host/guest acceptance fixtures, no manual intermediate testing. General application sandbox, secure graphical session and full resource mediation remain open.

## v0.4 native execution integration candidate
- Bounded worker computation, manifest-scoped app-call, local UID graphical client, mediated file projection, document proposals and approval ceiling recheck.
- Expanded acceptance fixtures; general workload sandbox, guest graphical login and full release gates still open.

## Fix — CI green again (383e0d3, a92ecdd)
- Clippy failed on Linux only (`src/runtime.rs`): `[b'R']` instead of `*b"R"`, and `read`/`write` declared with `u8` pointers instead of `c_void`. Because Clippy runs before the reference monitor acceptance, that test had not run since f9b7cfb.
- `boot.yml` folded two commands into one YAML plain scalar, so `secure_smoke.py` was passed as an ignored argument to `web_smoke.py` and never ran. It is now its own step and passes.
- Workspace: a save re-selected its object after refreshing even if the user had moved to another object meanwhile. Saves now show "Saving…" and re-select only if navigation did not change.
- The browser test waited for status "Saved" that was already set by the previous save (flaky, about 1 run in 8); it now waits for the new revision.

## One identity model (ADR-0018)
- The journal `actor` is now always the real principal: `uid:N` for authenticated Linux users, `runtime-admin` for root.
- `apply` accepts a write by a non-authority only with a `write` grant in the administrator-owned `runtime-policy`, so replay and `verify` check delegated writes against the policy of their time.
- Removed `_runtime_uid` from payloads. Proposals keep `_runtime_proposal`.
- New library items: `mbos::ADMIN`, `mbos::POLICY`, `mbos::principal(uid)`.
- Tests: `policy_grant_lets_a_principal_write_with_its_own_identity`, `policy_not_owned_by_administrator_grants_nothing`. Runtime acceptance now checks the journal actor (`uid:61001`) and a clean payload.

## Single source of plan and status
- `docs/ROADMAP.md` is now the only place that defines milestones, exit criteria, status, evidence and the Definition of Done. It includes the v0.4 criteria table with what is done and what is missing, and the open owner decisions.
- Removed duplicated or conflicting copies: the README milestone table (which defined v0.4 differently), README status line, evidence sections and version/status labels in headings; CI run claims in PROTOTYPE and REQUIREMENTS; the README-based gate in CONTRIBUTING; status labels in AI_INTEGRATION, SECURITY and METAMODEL.
- New CI step "Single source of status" fails if CI run links appear outside the ROADMAP, or if any README/doc heading carries a status label (candidate, verified, Planned).

## Threat model and roadmap re-plan (owner decisions of 2026-12-04)
- New [threat model](docs/THREAT_MODEL.md) for the secure profile: 7 assets, 7 trust boundaries, 5 adversaries with explicit capabilities, 22 threats mapped to code controls and to existing or missing negative tests, and the hostile-process plan for v0.4 criterion 5.
- ROADMAP: the threat model is the prerequisite of v0.4; isolated parsers (R-023) are merged into v0.4 criterion 2; live AI acceptance, the live AI fixture, quality evaluation and review metrics move to v0.5; new v0.4 criterion 6 (minimal systemd comparison on ASC-08); the two open questions are replaced by recorded decisions with rationale.
- Correction: v0.3 RC listed "agent token is read/preview only" as done, but no automated test covers it; the guest smoke test does not cover semantic operations. Both are now listed as missing.

## v0.3 RC missing tests
- `tests/web.rs` `agent_token_is_read_and_preview_only`: the agent token can list, get, read semantic context, trace and preview an import, but put, template, restore, baseline, what-if and import-commit (even of its own previewed plan) are refused, and the journal head is unchanged.
- `boot/web_smoke.py` now exercises semantic operations inside the guest VM: semantic context, import preview, agent-token denial, reviewed import commit, live render of the imported template, impact and trace. New marker `MBOS WEB GUEST SEMANTIC PASS`.

## Roadmap: web interface to the runtime in v0.4
- New v0.4 criterion 7: a loopback-only web gateway running as a non-root principal, using the broker like any client, showing services, applications, capabilities, granted objects, history and proposals, and submitting proposals; approval stays on the administrator console. Requires read-only observation grants in the broker and a threat model update. Recorded as owner decision 3.

## v0.4 criterion 4: ASC-08 reconciliation
- Services can name a configuration object C that sets their worker limits; C changes only through `service-config-preview` → `service-config-put`, bound to the reviewed head, showing affected services and documents.
- Observed service state is written to the journal (`runtime-observed-<id>`) on change; `service-observe` reads it. Health probe instead of process liveness. Failed starts are not retried in a loop: only after a definition/config change or an explicit `service-reconcile`.
- `runtime_acceptance.py` runs the full ASC-08 fixture: impact preview, rejected unreviewed change, injected restart failure, no restart loop, safe retry, D unaffected (`MBOS ASC-08 PASS`).
- Known effect: an observed-state change moves the journal head, so a preview taken just before it must be repeated.

## README for public readers
- README rewritten for a first-time reader: the problem, the idea, a two-minute local try, what MBOS is not, and a documentation map.
- The previous README, a complete usage and test manual, moved unchanged to [docs/USAGE.md](docs/USAGE.md); the Definition of Done and CONTRIBUTING now point there.

## License
- Apache-2.0 approved by the owner: `LICENSE`, `Cargo.toml` `license`, `docs/LICENSING.md` with dependency licenses.

## v0.4 criterion 7: runtime web gateway
- `mbos SOCKET gateway ADDRESS [UID]`: the web server in gateway mode forwards each request to the broker socket; started as root it drops to the given UID first (Linux). No database access, no agent token, `/api/model` absent.
- New page `workspace/runtime.html`: identity, services (desired/observed from the journal, live), capabilities, readable objects and documents, proposal submission.
- Broker: grant `{"uid":N,"id":"runtime-services","op":"read"}` allows `service-observe` only; any other op on that pseudo-resource is refused.
- Secure boot: `MBOS_SECURE=1 MBOS_WEB=1` starts the gateway as UID 61900, forwarded from host loopback only. Threat model: TB-8, ADV-6, T-23…T-26.
- Tests: `gateway_only_forwards_to_the_broker` (host), `MBOS RUNTIME WEB GATEWAY PASS` (Linux broker), `MBOS SECURE WEB GATEWAY PASS` (guest VM).
- Fixes found by the guest test: `policy-replace` now accepts the `runtime-services` pseudo-resource; guest `/` and `/run` are 0755 (the initramfs root was 0700, so no non-root process could work in the guest).
- Broker ops for restricted clients: `history` (read grant on the object; document text omitted) and `proposal-mine` (own proposals with pending/stale/committed status). The runtime page shows both.

## v0.4 criterion 1: concurrent broker (T-08)
- Connection I/O moved to one thread per connection; only complete requests reach the single thread that owns the journal, so a stalled client no longer blocks others. In-flight limits: 8 per non-root UID, 64 overall; root exempt so the administrator console cannot be locked out.
- `runtime_acceptance.py` `MBOS BROKER CONCURRENCY PASS`: 20 stalled connections from one UID; the excess is closed; another UID and root are served within 1.5 s.

## v0.4 criterion 3: crash during policy update (R-022)
- `runtime_acceptance.py` `MBOS POLICY CRASH PASS`: 20 policy updates, each followed by SIGKILL of the broker at a random 0–4 ms delay. After every restart: journal verifies, generation is old or new (never partial), an acknowledged update is durable, effective access matches the stored policy, and a proposal bound to an older generation is stale and cannot be approved.

## v0.4 criterion 2: sandboxed document parser (R-023)
- `src/extract.rs`: TXT/MD/DOCX/XLSX text extraction in Rust with a minimal zip reader (dependency `miniz_oxide` only), output identical to `tools/document_extract.py`. PDF not supported yet.
- Broker op `document-extract`: one process per document under UID 61950, seccomp built before reading input (read fd 0, write fd 1, non-executable memory, exit), memory and CPU limits, 2 concurrent at most, run outside the journal thread. Request limit raised to 1.5 MiB.
- Service and application UIDs limited to 61000–61899 (61900–61999 reserved).
- Tests: extractor unit test, Rust/Python cross-check on deflate files, Linux acceptance (`MBOS PARSER SANDBOX PASS`, SIGSYS probes), guest (`MBOS SECURE PARSER SANDBOX PASS`).

## v0.4 criterion 5: hostile process
- `tools/hostile_process.py`: a non-root program trying every bypass in the threat model's plan; run by `runtime_acceptance.py` without grants and with one read grant (`MBOS HOSTILE PROCESS PASS (101 attempts denied)`). Threat model: T-03, T-04, T-05, T-07, T-22 now Mitigated; T-06 Partial (network not mediated).

## v0.4 criterion 6: minimal comparison with systemd
- `tools/compare_systemd.py` builds ASC-08 with systemd units, a root-only drop-in and a text runbook, using the same 1 MiB failure; `runtime_acceptance.py` prints the MBOS metrics with the same keys. Method: docs/COMPARISON.md (`docs/COMPARISON.md` at `linux-final`); results in the ROADMAP.
- Fix found by the comparison: the observed record changed only with the state, so failed retries left no trace. Records now carry start attempts, and every attempt, including explicit retries, is journaled. The first restart metric had also been read after recovery.

## v0.4 criterion 1: libc and capability handles
- The runtime uses the `libc` crate instead of hand-written FFI declarations; one `seccomp()` installs both filters.
- `resource-open`: the policy declares host resources (`file:`, `device:`, `tcp:`); a granted UID receives an opened descriptor (`SCM_RIGHTS`) and the access is journaled in `runtime-resource-access`. The gateway refuses it. Covered by `MBOS RESOURCE HANDLES PASS` and new hostile-suite attempts.
- Not done: a network namespace for broker-started processes. They already cannot create sockets (seccomp); it becomes necessary when services run arbitrary programs.

## v0.4 criterion 1: denial-of-service bounds (T-08)
- A UID with no connection in flight is always admitted: 9 UIDs holding 8 connections each no longer lock other users out.
- Load measurement on 10,000 objects and 10,000 grants found `list` unanswered (over 10 s), `proposal-mine` at 5.3 s and root waiting over 10 s behind one UID's 8 `list` loops. Fixes: `Store::ids(prefix)`/`Store::rev(id)` instead of full catalog scans; the validated policy cached per revision; `list` linear; the journal queue serves root first, then one request per UID in turn. Asserted bounds in `MBOS BROKER LOAD PASS`.

## Secure profile is the default boot
- `bash run.sh` boots the secure runtime profile with its web gateway (`runtime.html`). `MBOS_WEB=0` keeps the console only; `MBOS_SECURE=0` boots the legacy v0.3 workspace (`index.html`). `boot/smoke.py` and `boot/web_smoke.py` pin `MBOS_SECURE=0`.

## v0.4.x criterion 1: web users and sessions (ADR-0019)
- `user-create`/`user-reset`/`user-disable`/`user-list` (root): web users with UIDs 62000–62999, one-time invite, argon2id password (new dependency `argon2`). Users are `runtime-user-NAME` objects owned by `runtime-admin`.
- `session-enroll`, `session-login`, `session-logout`: only the gateway UID may use them or present a `session`; the request then runs as the user's UID. Hashing runs in the connection thread, at most 2 at once; the journal thread compares stored values. Internal steps (`_internal`) sent by any client close the connection.
- Sessions in broker memory: idle 30 min (`MBOS_SESSION_IDLE` can only shorten it), absolute 8 h. `runtime-session-log` journals enrollments, logins, logouts, expiries and revocations, without tokens.
- Gateway: any bearer that is not the console token is forwarded as a session; a `session` field in the body is discarded. The page has log in, first access with an invite, and log out.
- Covered by `MBOS WEB SESSIONS PASS` in `runtime_acceptance.py`.

## v0.4.x criterion 2: TLS for the gateway
- `mbos SOCKET gateway ADDR UID TLS_DIR` serves HTTPS with rustls (ring provider: no C++/cmake in the musl build, no post-quantum key exchange). Without `TLS_DIR` it stays plain HTTP, loopback only (development and host tests).
- First start generates a self-signed certificate for `localhost` and `127.0.0.1` (rcgen); the key is written 0600 in a 0700 directory and read as root before dropping to UID 61900. `MBOS WEB TLS SHA256` prints the fingerprint; an administrator certificate in the same directory replaces it.
- The guest uses `/mnt/data/secure-tls`; `run.sh` prints the https URL. The `Origin` check follows the scheme.
- Tests: `gateway_serves_tls_with_a_generated_pinned_certificate` (host), `MBOS WEB TLS PASS` (Linux, sessions now over HTTPS), `secure_smoke.py` pins the console fingerprint and checks plain HTTP is not served.

## v0.4.x criterion 3: multi-authority approvals
- Policy key `approvals`: per object, `required` and `approvers` (UIDs, 1–32, unique; required ≤ approvers). Objects without a rule keep root-only approval.
- `proposal-approve` by a listed approver with read on the object records the approval in `runtime-approval-HASH`; at `required` distinct approvers (proposer excluded) the broker commits as `runtime-admin`. Proposals stay bound to the object revision and policy generation.
- `proposal-pending` lists what a principal may approve; document payloads are hidden if they reference objects the approver cannot read. The page has a "To approve" section.
- Covered by `MBOS MULTI-AUTHORITY APPROVAL PASS`.

## v0.4.x criterion 4: web abuse suite
- Login limits in the broker: 10 failures per account and 20 per client address in 15 minutes lock logins, checked before any hashing. The gateway sets `client` from the TCP peer. Failures of known accounts (`failed`), locks (`locked`) and `login-unblock` (root) are journaled; unknown names are not.
- Gateway: a thread per connection (32 total, 8 per address), TLS handshake driven by hand with a 5 s deadline, whole request within 5 s. The development Workspace stays single-threaded (one SQLite writer).
- `MBOS WEB ABUSE PASS`: forged origin/fetch-site/host/content type refused, no cookies, invented tokens refused, new token per login, no reuse after logout, cross-user reads denied, oversized requests refused, slow ClientHello cut by the deadline, account and address lockout and unblock.

## v0.4.x criterion 5: LAN gate
- `MBOS_LAN=1 MBOS_LAN_HOST=NAME bash run.sh` forwards the port on all host addresses; refused without the secure profile and its web gateway, or without a valid host name.
- `mbos SOCKET gateway ADDR UID TLS_DIR PUBLIC_HOST`: a public host requires TLS, is added to the generated certificate and to the accepted `Host` names; the console token is disabled (`MBOS WEB READY ... LAN NAME SESSIONS ONLY`).
- Tests: `lan_gateway_requires_tls_and_accepts_only_sessions` (host), `MBOS SECURE LAN GATE PASS` in `secure_smoke.py` (guest reached through the runner's non-loopback address).
- Guest: in LAN mode a default route via 10.0.2.2, because QEMU shows non-loopback clients with their real address; `restrict=on` still blocks guest-initiated traffic.

## ARM64: authoritative model service and first vertical slice (arm64-native)
- vibeOS changes as a versioned patch (`arm64/patches/`) applied by `arm64/stage.sh`; MBOS sources in `arm64/mbos/`.
- Kernel: protected `/data/.model`, `MODEL_STORE` right and `MODEL_STORE_OPEN` (86) ([ADR-0021](docs/adr/0021-arm64-model-service.md)).
- `modeld`: single authoritative service, hash-chained journal, torn-tail recovery, fail-closed on damage, channel-bound identities and revocation.
- `mbos-model`: portable engine shared by host tests and guest; replaces `model-core.rs`. The ephemeral IPC probe (`arm64/guest`) is removed.
- Documents (Object Explorer) and Editor object mode: create, edit, save with revision precondition, live change notices, stale-save refusal, history and confirmed restore.
- Acceptance: `arm64/model-test.py` and `cargo xtask e2e --only mbos` with real screenshots.
- The desktop identifies as MBOS (launcher, About, Settings, shell banner, `uname`; "on vibeOS" credited); Documents is the first launcher entry.
- Documents organizes without changing identity or history: rename, collections, Trash and put back, search of names and current text, import from and export to UTF-8 text files (`Change::Set`, `Request::Search`).
- Built-in guide: seven Italian documents about using MBOS, added to the journal on the first start (collection "Guida").
- Documents up to 1 MiB (was 32 KiB): texts travel in 48 KiB parts (`Request::Append`, `Read` offset), committed as one record; Documents and the Editor read and write whole texts through `mbos_client::Client`.
- The model service restarts by itself (init keeps the control channel); the journal is bounded to 64 MiB with the room shown in Documents; Back Up (Ctrl+B) and Restore Backup… (Ctrl+Shift+B) of all documents with their history, under a new `backup` launcher grant (ADR-0021 decision 11); guide document "Backup e ripristino".
