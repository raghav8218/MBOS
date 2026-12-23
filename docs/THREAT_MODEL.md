# MBOS threat model — ARM64

Required by [ADR-0012](adr/0012-secure-model-native-os.md) and [SECURITY](SECURITY.md). It
defines which adversaries the system must resist, so that negative tests target real
capabilities rather than what is already known to be blocked. Milestone status lives only in
the [ROADMAP](ROADMAP.md); this file states controls and gaps.

Update this file in the same change whenever a trust boundary, adversary capability or control
changes.

Scope: the ARM64 desktop on pinned vibeOS: kernel, launcher, `modeld`, its journal under
`/data/.model`, and applications talking to `modeld` over channels. Trusted: the kernel, the
launcher's grant table (`apps.conf`), the person at the console, and everything outside the
guest: the host, QEMU, the hardware, the build host and its toolchain. Anyone with the host
can read and change the disk image (the acceptance tests themselves write `/.model/journal`
through `cargo xtask disk put`). The threat model of the
removed Linux profile (ADR-0026) is in this file at tag `linux-final`.

## Trust boundaries, controls and tests

Decision and controls in [ADR-0021](adr/0021-arm64-model-service.md), evidence in the ROADMAP.

| ID | Boundary | Crossing | Control | Negative test |
|---|---|---|---|---|
| TA-1 | Any process ↔ journal file | path syscalls under `/data` | kernel refuses every path into `/data/.model` (normalised), listings hide it; only `MODEL_STORE_OPEN` with `rights::MODEL_STORE` opens it, handle not duplicable/transferable/mappable | `mbos-test first`: open/stat/create/mkdir/unlink/rename/rmdir variants refused, `MODEL_STORE_OPEN` without the right refused |
| TA-2 | Session, apps ↔ store authority | handle inheritance | only `/bin/modeld` gets `MODEL_STORE`; session root and console lack it (compile-time assertions) | upstream suite + `mbos-test` |
| TA-3 | App ↔ modeld | client channel bound by the launcher | identity from the channel, never the message; no handles accepted; principal 0 refused; generation-based revocation closes channels; per-principal and global channel quotas | forged control on a client channel, revoked channel, quota, read-only principal, unauthorized editor (`e2e --only mbos`) |
| TA-4 | modeld ↔ disk | append + sync | hash-chained frames; only an interrupted last append is dropped; damage fails closed; journal bounded (64 MiB) | damaged-journal boot, three power cuts |
| TA-5 | App ↔ whole journal (backup, restore) | `Backup`, `RestoreBackup` on a client channel | only channels bound with the `backup` grant (`apps.conf`, Documents only; with write), never handed on by `Delegate`; restore reads the file through one bounded handle and replays it completely to the chain head the user confirmed before replacing the journal, then modeld stops and init restarts it; allowed on a damaged journal (the way back); Documents asks first and backs up the current state (asks again if it cannot) | `mbos-test first`: backup and restore refused without the grant and on a delegated channel, truncated/foreign/missing backups and another head refused with nothing changed, restore then restart; `mbos-test damaged`: restore over a damaged journal; `e2e --only mbos` recovery (kill, reopen, restore) |
| TA-6 | App ↔ store, read-only viewer (Thread) | `DelegateRead` on a client channel ([ADR-0025](adr/0025-arm64-read-only-delegation.md)) | Thread reads what Documents reads: what the person may read (TA-7). The channel is unscoped on the caller's principal and grant generation with `write` and `backup` cleared, so `may()` refuses every write, type, import, restore, preview and write-restoring delegation; refused to object-scoped, governance and revoked callers; revocation and channel quotas apply as to any channel | `mbos-test first`: every write refused, reads work, cannot regain write, scoped editor cannot widen, change notices received, `thread_target_revoked` |
| TA-7 | Person ↔ another person's documents | every request path through `may()` → `Store::can` ([ADR-0027](adr/0027-arm64-persons-and-object-acl.md)) | with accounts: owner reads/writes, read and edit shares (owner only, to persons with accounts), SYSTEM objects readable by all, writable by administrators, types private like documents; administrators get no other read; links to hidden objects omitted from replies and kept by edits (validated as sent, kept links added after); backup/restore refused with two persons, usage for administrators; proposals need write, review needs read | host: `acl::tests` (15+), mutation (allow-all fails 5); `mbos-test persons`: private by default, list/search hide, read vs edit share, owner-only sharing, share to a non-account refused, notices stop after unshare, hidden link omitted and kept and not re-nameable, another person's document refused for history, as-of, bytes, schema, properties, preview, restore, rename, trash, object channel and impact, a type and a document turned into a type stay private, administrator refused, governance refused, backup/restore/usage refused, log out revokes; `persons-again`: same after reboot |
| TA-8 | Login window ↔ accounts | login channel (`Control::BindLogin`, control holder only) | `LoginRequest`s only; wrong password and unknown name answered alike with the same hashing work; journaled delay after 5 failures (one counter), checked one at a time over all windows on a thread that only hashes, so others are served meanwhile (ADR-0031); first account only once; a `SessionNotice` to the launcher is the only way a session starts; `Logout` records and revokes | `mbos-test persons`: short password refused, second first account refused, refused login tells nothing, wrong vs unknown alike, delay after 5 failures even for the right password (monotonic clock); `persons-again`: delay survives reboot; `e2e --only mbos` signs in through the window, a closed login window is replaced |
| TA-9 | Person ↔ governed document | `Store::check_change` on every record; `Govern`, `ProposeObject`, `Decide` ([ADR-0028](adr/0028-arm64-mandatory-governance.md), [ADR-0030](adr/0030-arm64-whole-object-proposals.md)) | a governed document accepts no direct change (text, restore, fields, type, file, name, collection, trash), owner included; only the owner governs, only with two enabled approvers (owner and edit shares), whose edit shares then cannot be withdrawn below two; a proposal by a writer; one candidate for any parts of the object, checked when proposed and when approved; approval by another approver bound to a digest of candidate, proposer, journal head, approver and grant generation, keyed with a secret of the running service, used once, in one record; nothing is chosen in Approvals for the person; replay refuses a mismatched baseline; readers are not told of proposals; a change of a link or type hidden from the approver is flagged and not approvable; ending governance is itself a proposal unless fewer than two approvers remain (then a remaining approver ends it); decisions only from broad write channels; another person's proposal is decided only on the channel the launcher binds for Approvals (`approve` in `apps.conf`), cleared on every delegation, and whoever disabled an approver cannot end governance alone ([ADR-0031](adr/0031-arm64-session-and-approval-hardening.md)). Residual: a window over Approvals can mislead the person; an administrator can create a second account and approve with it | `mbos-test hardening`: the approver's ordinary channel, and what an approval channel hands on, neither approve nor refuse;  `cargo test -p mbos-model` governance and journal tests; `mbos-test governance`: proposal even from the owner, reader cannot propose/review/refuse, an approver's read-only channel cannot refuse/review/govern, rename/restore refused, no self-approval, stale approval refused after another record, dropped stale proposals, withdraw, ending by approval; `governance-again`: pending proposal survives reboot and is approved; `mbos-test proposals`: every part in one approval, stale head, swapped candidate, replayed, invented and borrowed digests, proposer as approver, readers, read-only and scoped channels, hidden links and dependants; `proposals-verify` after three power cuts; `tests/random.rs`: a proposal does exactly what the direct change would; `e2e --only mbos`: Bruno's text, field and name proposed, Tester reads the whole and approves |
| TA-10 | Person ↔ baselines ([ADR-0029](adr/0029-arm64-baselines.md)) | `CreateBaseline`, `Baselines`, `OpenBaseline`, `AsOfBaseline`, `CompareBaselines`, `RestoreBaseline` | private to the maker unless shared; every entry, count, name, link and difference filtered by `may(Read)` now; unknown and hidden alike `Denied`; random identity; a manifest that is not the exact present is refused on commit and is damage on replay; restore needs a write right on each object, the current base of each, and none that requires approval, in one record; object-scoped and governance channels see none. Residual: a shared baseline's name and reason reach whoever may read one of its objects | host: `baseline::tests` (forged manifests, cuts and flipped bits, hidden entries, links and differences, all-or-none restore), `tests/random.rs` (a baseline equals the prefix it was made at; comparisons name nothing hidden); `mbos-test baselines`, `baselines-again`, `baselines-verify` after power cuts; `e2e --only mbos` |

Open on ARM64 (ADR-0021): reply-budget exhaustion by a granted app, no per-principal quota
(the journal bound is global; its last 1 MiB is kept for logins and administration), principal-wide authorization of files in `/data` (documents
in the journal are per-object since ADR-0027), open apps not reconnected after
modeld restarts, planted journal from an unpatched kernel, backups as plain unencrypted
and unsigned files (a restore trusts the backup's records, principals included, once the user
confirms; the restore path is opened with modeld's own file access, so its answers reveal
whether a file exists), no encryption at rest (options for this and for trust in the compositor:
[design note](superpowers/specs/2026-12-23-encryption-and-session-binding-design.md)). Persons (ADR-0027), open: files in
`/data/home` are shared by every person; the disk image holds the password hashes
(PBKDF2-HMAC-SHA256, 60 000 iterations: not memory-hard; vibeOS's audited crypto library
has no Argon2id, and anyone holding the image reads every document without the passwords) and every
document in clear; object ids are global and the journal bound is shared
(an object's existence and other persons' activity can be inferred); one person's failed
logins delay everyone; the compositor (any control channel holder) is trusted to bind the
logged-in principal; on a journal from before persons, whoever creates the first account
owns every existing document; log out ends the session's programs (ADR-0031) but not
those started from the console or sshd, nor surely one that multiplies faster than it is
ended; failed password changes are counted in memory only (a restart forgets them); every
app that can share can list account names; no screen lock or idle logout; a backup made before a second account
existed still holds everything and restores without asking whose it is. Also open, carried over from the removed Linux
threat model because they hold equally for the ARM64 disk and image: a full rewrite of the
journal with recomputed digests is undetected without a head kept elsewhere, and records are
not signed (was T-17); rolling the disk back to an older valid copy silently loses
acknowledged history (T-18, R-024); no secure boot, signed image or anti-rollback (T-20,
R-024, R-027); no SBOM, dependency review or signed release, the pinned upstream and
toolchain are trusted (T-21, R-027).

ARM64 object channel attenuation: the trusted service stores the scope per connection, not in client requests. A delegated object channel cannot widen its scope or write right, including legacy redelegation; backup authority is stripped. List/search, notifications and graph endpoints use the same scope check. Trusted launcher bindings remain principal-wide, and revocation remains principal-wide. No persistent ACL or per-object revocation claim. Preview head and timing are possible global-state side channels; do not expose global preview digests to restricted clients.

A trusted launcher must not give an AI broad write or approval authority. No untrusted external service receives control handles.
