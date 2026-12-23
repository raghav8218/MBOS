# MBOS ARM64 foundation experiment

MBOS runs only here (ADR-0026). This directory
pins the complete upstream vibeOS source as a git submodule, not a fork of the
MBOS data model. See upstream LICENSE (MIT) and assets/fonts for OFL notices.
No upstream functionality is yet claimed as MBOS semantic or security parity.

```sh
git submodule update --init arm64/vibeos
bash arm64/verify-upstream.sh
cd arm64/vibeos
cargo xtask run --release --tcg --no-net --res 1280x800
cargo xtask test --release --tcg
cargo xtask e2e --release --tcg --no-net
cargo xtask fstest --release --tcg --no-net --iterations 3
```

Install QEMU aarch64 and Rust via rustup first; the upstream toolchain file
pins the version and targets. Use disposable VM disks only. Never supply
real API keys or SSH credentials. The baseline tests may use hermetic network
fixtures; no production networking or secret storage is approved.

Architecture: reuse the upstream kernel, scheduler, memory, drivers, COW
filesystem, compositor, widget toolkit, app framework, terminal, editor and
file manager where suitable. MBOS-specific code belongs outside the upstream
submodule. Changes to upstream are reviewed, maintained patches or a dedicated
fork, not ad hoc edits in a detached checkout. The first MBOS vertical slice
is an authorized model object edited and read through separate GUI processes,
with durable revisions and recovery. See docs/ARM64_INTEGRATION.md.

## The MBOS tree

MBOS code never edits the submodule. `arm64/stage.sh` builds the MBOS tree in a
disposable worktree (`arm64/.stage`, gitignored): the pinned revision, the
versioned patches in `arm64/patches/` (kernel guard and `MODEL_STORE_OPEN`, init,
launcher grant, Editor object mode, xtask phase) and MBOS's own sources from
`arm64/mbos/`:

| Path | Role |
|---|---|
| `mbos/model` | `mbos-model`, portable `no_std` engine: identities, immutable revisions, restore, authorization (`src/capability.rs`), journal framing and recovery, wire protocol. Host-tested; linked unchanged into the guest. |
| `mbos/client` | `mbos-client`: the launcher control channel (bind/revoke principals) and the app client (requests, delegation, change notices). |
| `mbos/user/modeld` | `/bin/modeld`, the single authoritative service; the only holder of `MODEL_STORE`. Password hashes run on a thread of their own (`hasher.rs`, ADR-0031). |
| `mbos/user/objects` | `/bin/objects`, "Documents" in the launcher: list, create, history, restore, open in the Editor. |
| `mbos/user/baselines` | `/bin/baselines`, opened from Documents: named baselines, their contents, comparison and restore (ADR-0029). |
| `mbos/user/review` | `/bin/review`, "Approvals" in the launcher: what waits for this person, the whole change, approve or refuse (ADR-0030); the only app with the `approve` capability in `apps.conf` (ADR-0031). |
| `mbos/user/transfer` | `/bin/transfer`, "Transfer" in the launcher: exports what this person may read to a file, shows what importing one would do, imports it (ADR-0032). |
| `mbos/user/agents`, `mbos/user/scribe` | `/bin/agents`, "Agent grants" in the launcher: gives an agent a document, starts it, ends its grant; `/bin/scribe`, a scripted agent (ADR-0033). |
| `mbos/user/mbos-test` | `/bin/mbos-test`, guest acceptance driven by `arm64/model-test.py`. |
| `mbos/xtask/e2e_mbos.rs` | `cargo xtask e2e --only mbos`, the graphical vertical slice. |

Decision and limits: [ADR-0021](../docs/adr/0021-arm64-model-service.md).

```sh
stage=$(bash arm64/stage.sh)
(cd "$stage" && cargo test -p mbos-model -p vibe-wm --lib)
(cd "$stage" && cargo xtask test --release --tcg)          # upstream suites, patched tree
python3 arm64/model-test.py "$stage"                       # MBOS MODEL ACCEPTANCE PASS
(cd "$stage" && cargo xtask e2e --only mbos --release --tcg --no-net)
```

`model-test.py` boots the guest several times on one disk image: path isolation of
the journal, handle identity and revocation, read-only principals, concurrent
writers (exactly one commit per race), malformed and handle-carrying requests,
reboot with history, a damaged journal (the service refuses every request) and
three hard power cuts (every acknowledged revision is recovered). Logs go to
`target/mbos-evidence/`. The e2e phase drives the desktop with real input and
keeps PNG screenshots and serial logs in `target/e2e/`:

1. Documents from the launcher; type a name and press Enter to create a document;
   it opens in the Editor.
2. Type and save with Ctrl+S: a new revision through the service. The Documents
   window follows without reloading anything by hand.
3. Ctrl+O in Documents opens a second Editor on the same object. When another app
   saved first, a save is refused ("Changed by another app"): reload, or cancel and
   keep your text.
4. An editor started from a terminal has no model grant and cannot open the object.
5. After a reboot the document and its history are there. Click an older revision in the
   history list to see it; "Restore this revision" (Ctrl+R) asks first, then adds it as a
   new revision. Nothing is deleted.
6. Organize: F2 renames, the Collection field (Ctrl+M) files a document under a label, the
   place menu (Ctrl+L) shows All documents, each collection or the Trash; Ctrl+D moves to
   the Trash and back. Search (Ctrl+F) matches names and current text. Import (Ctrl+I) makes
   a document of a UTF-8 text file (titled by its first line); Export (Ctrl+E) writes the
   current text to a file. None of this changes a document's identity or history.
7. Back Up (Ctrl+B) copies every document with its history to `/data/home/Backups`
   (checked by a full replay); Restore Backup… (Ctrl+Shift+B) checks a backup, asks, backs
   up the current state, replaces it; the service starts again and Documents is reopened.
   The status bar shows the journal's room used (64 MiB at most). If the service stops (a
   crash, or ended from System Monitor) init starts it again; open apps say so and are
   reopened.

On the first start the service adds the built-in guide (collection "Guida",
`arm64/mbos/assets/share/mbos/guide/`): nine documents that teach the desktop and
Documents, opened first by Documents.

The upstream editor and files pure tests run via `bash arm64/host-app-tests.sh`,
avoiding ARM-only syscalls on x86 Linux while retaining the actual library sources.

Model core schemas: `mbos-model::schema` defines bounded declarative property rules.
A schema is a revision of an existing object, and an instance pins a schema
revision. BindSchema changes schema revision and properties atomically; a
subsequent Properties record must satisfy the pinned schema. Older document
records remain readable. Types are exposed
over IPC and in Documents (ADR-0023); no inheritance or relation endpoint rules yet.

`mbos-model::graph` derives potential transitive impact from current live
references; pinned references and schema bindings do not propagate changes.
Traversal is iterative, deduplicated and cycle-safe. Callers must provide a
trusted read predicate; hidden vertices are not traversed. Property resolution
checks both endpoints. No persistent graph index or expression evaluation.

Traceability and preventive impact: see docs/MODEL_ENGINE_CONTRACT.md.
Core helpers `journal::replay_at`, `trace::{incoming,outgoing}` and
`preview::{prepare,recheck}` share the existing store and journal. The preview
must be held by the trusted service, not accepted from an untrusted client;
service integration and independently authenticated approval remain required.

Native clients can call Client::trace, Client::impact and Client::preview_text through modeld. Reports with more than 256 entries are refused, not silently truncated. Preview is informational and bounded to 48 KiB; it does not approve or commit a change. Trace is at the current journal snapshot; historical source revisions are selectable. What a channel may read or write is decided per object for the person it is bound to (ADR-0027).

Documents delegates only the selected object to Editor using Client::delegate_object. Scoped clients can read and (if granted) change that object, not create other objects, access global journal usage, backup, or widen their scope by redelegation. Launcher-bound channels reach whatever their person may (ADR-0027); the scope of a delegated channel is not durable.

Native semantic editing: Client::properties reads an exact revision (0=current); Client::write_properties replaces the complete typed map with an expected base revision. Only broad writer channels may mutate properties for now. Scoped readers receive Denied if any reference or schema binding is hidden; trace remains filtered. Preview validation before property commit is not an independent approval.

Changes of an object that requires approval become proposals of the whole object (ADR-0030); the volatile governance channels that came first were removed with it.

Backup restoration now stages a protected sibling and publishes with filesystem rename/sync instead of truncating the active journal. Its crash testing is described next.

Restore crash acceptance is part of `python3 arm64/model-test.py "$STAGE"`: independent cloned disk per serial phase trigger, exact journal comparison before reboot, filesystem consistency, guest service verification and orphan staging cleanup. Expected `MBOS MODEL ACCEPTANCE PASS`. Serial triggers are asynchronous; only post-acknowledgement cuts require the target journal, all earlier cuts permit either complete state.
