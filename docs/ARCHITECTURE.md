# Architecture

MBOS runs as an ARM64 desktop on a pinned vibeOS kernel and runtime
([ARM64 integration](ARM64_INTEGRATION.md), [ADR-0026](adr/0026-arm64-only.md)). Applications
never touch storage: every read and write goes through one model service, `modeld`, over
kernel channels.

```mermaid
flowchart TD
 U[Documents / Editor / Thread] -->|channel requests| M[modeld]
 L[Launcher grants] -->|bind principal| M
 M --> P[may: grant, scope, write right]
 P --> S[mbos-model Store: validate, impact, trace, as-of]
 S --> J[Append-only hash-chained journal on /data]
 J -->|replay at boot| S
 M -->|change notices| U
```

- **One authoritative journal.** `modeld` appends records to one hash-chained journal; the
  in-memory store is rebuilt from it by replay and is replaceable. A torn tail after a power
  cut is cut back to the last whole record ([ADR-0003](adr/0003-journal-source-of-truth.md),
  [ADR-0005](adr/0005-journal-integrity.md)).
- **One mediated interface.** Channels are bound by the launcher to a principal and grant
  generation; each request is checked by `may()` against that binding, its object scope and
  write right. Delegation can only narrow ([ADR-0021](adr/0021-arm64-model-service.md),
  [ADR-0025](adr/0025-arm64-read-only-delegation.md)).
- **Model core.** `arm64/mbos/model` is a `no_std` crate: objects with immutable revisions,
  provenance (time, principal, source, reason), typed properties and live or pinned
  references, schemas, bytes, impact and trace ([ADR-0022](adr/0022-arm64-record-provenance.md),
  [ADR-0023](adr/0023-arm64-types-over-ipc.md), [ADR-0024](adr/0024-arm64-file-content.md)).
- **Applications.** Documents (browse, organize, details, history, impact), the Editor (one
  object, scoped channel), Thread (read-only graph of sources and consumers), Approvals (proposals
  waiting for this person, [ADR-0030](adr/0030-arm64-whole-object-proposals.md), decided only on its own channel,
  [ADR-0031](adr/0031-arm64-session-and-approval-hardening.md)), Baselines (named exact
  configurations: contents, comparison, restore; [ADR-0029](adr/0029-arm64-baselines.md)) and Transfer
  (export and import between installations; [ADR-0032](adr/0032-arm64-export-and-import.md)).
  Agent grants gives a program an agent's channel: it reads what it was given and proposes
  ([ADR-0033](adr/0033-arm64-governed-agents.md)).

[ADR-0012](adr/0012-secure-model-native-os.md) sets the mandate: model objects define desired
state and policy; a reference monitor mediates real access.
