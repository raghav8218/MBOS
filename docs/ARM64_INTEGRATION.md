# ARM64 integration decision

The upstream source is pinned to 95012b38d239eb24bb902412b7308bf8873d0edc. The experiment runs on QEMU virt,
not physical ARM hardware. ARM64 is MBOS's only platform (ADR-0026); the Linux profile and
the native kernel were removed (tag `linux-final`).

## Reuse decisions

| Area | Decision |
|---|---|
| Scheduler, MMU, FP context, IPC, handles, device tree, VirtIO | Reuse as candidate foundation; audit trust boundaries |
| Graphics, fonts, UI, compositor, app framework | Reuse rather than build a second toolkit |
| Editor, file manager, monitor, settings | Reuse ordinary UX, adapt object access incrementally |
| COW filesystem | Storage substrate only, not the authoritative semantic model |
| Network, TLS, SSH, secrets, agent | Upstream reference/testing only; no real credentials, no remote service exposure |
| MBOS model identity, immutable revisions, live/pinned graph, policy, approvals | Preserve MBOS semantics and test contracts |

## Acceptance sequence

A0: immutable upstream source, toolchain and license verification. Reproduce
upstream tests, graphics e2e and filesystem recovery in QEMU. Retain genuine
PNG screenshots and logs (including failures where available). A baseline
failure must be recorded and fixed without lowering upstream assertions.

A1: extract platform-independent MBOS capability/semantic primitives where
possible. Host tests must run the same source as guest. Use existing channels
and handle rights; avoid a second scheduler, toolkit or object store.

A2: design the authoritative model service with kernel-enforced protected
storage and authenticated client identity. The upstream VFS has no file
permissions and the service name registry alone is not authentication:
ordinary processes must not be able to open, modify or spoof the journal.
Do not use /data as an unrestricted model database. Threat-model process
launch, inherited handles, service discovery, crash, revocation and recovery.
Use maintained cryptographic implementations when security requires them;
upstream homemade cryptography is unaudited.
Implementation: [ADR-0021](adr/0021-arm64-model-service.md), `arm64/mbos/`,
`arm64/patches/`; evidence and status only in the ROADMAP.

A3: adapt existing editor and explorer to use mediated model object handles,
revision preconditions, live/pinned references and history. User-visible
document create/open/edit/save/search/reopen and second-app authorized
access; real screenshot and negative tests. Preserve ordinary file
interop, but derived exports must not become competing authoritative copies.
First slice (create/open/edit/save/history/restore, second app, stale and
unauthorized rejection, reboot): `cargo xtask e2e --only mbos` in the MBOS tree.
Search, live and pinned references, types, import and export followed (ADR-0022 to ADR-0024).

A4: repeat the MBOS ASC acceptance on ARM64, including hostile client and
recovery scenarios. ARM64 was chosen as the only platform without a parity
review (ADR-0026). No business-domain apps, no arbitrary footprint gate.
