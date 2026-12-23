# ADR-0025: Read-only delegation for an ARM64 viewer

Status: accepted (arm64-native, Thread view step 1). Context:
[Thread view design](../superpowers/specs/2026-12-10-thread-view-and-kitchen-demo-design.md),
"Trust change". Supersedes D1 of the
[applications design](../superpowers/specs/2026-12-08-asot-applications-design.md) (the
semantic UI lives in a Details panel inside Documents) for the graph view only.

## Context

The Thread view draws the provenance graph around one object in its own process. It must
`Trace` and `Impact` any object its user can read, so the object-scoped channel the Editor
gets (`DelegateObject`) is too narrow; a plain `Delegate` would hand a viewer write access
it never needs. Documents already holds a broad channel; the viewer should get its reads
and nothing more.

## Decision

1. **Request**: `DelegateRead` (wire tag 31, no payload; existing tags unchanged), answered
   by `Reply::Session` with one new channel handle. Client: `Client::delegate_read`.
2. **What is granted**: a channel bound to the caller's principal and grant generation,
   unscoped (`object = None`), with `write = false` and `backup = false`. It reads, lists,
   searches, traces, computes impact, reads properties, types, history and as-of exactly as
   the caller could, through the same `may(Read)` check, and receives the same change
   notices.
3. **What is refused**: on the new channel every write, type definition or binding,
   import (`Append`, `AppendBytes`, `Note`, `PutBytes`), restore and preview is refused by
   `may()` / `writer()` (`Operation::Write` needs `who.write`; `Propose` is never granted).
   Backup and backup restore are refused by `who.backup`, which `delegate` clears for every
   delegated channel, including one whose parent holds the backup grant. Delegation from it cannot restore write:
   `Delegate` keeps `write = false`, `DelegateObject { write: true }` is refused.
   `DelegateRead` itself is refused, like `Delegate`, when the grant is not live
   (revoked or a new generation), the service has failed, or the caller is a governance
   channel.
4. **Why scoped callers are refused**: an object-scoped channel (the Editor) is limited to
   one object; a read-only unscoped child would widen it to the whole store. `modeld`'s
   `delegate` therefore refuses `DelegateRead` when the caller has an object scope. Scope
   is held per connection by the service, never taken from the request.
5. **Implementation**: `modeld`'s `delegate` takes `enum Scope { Same, Object(id, write),
   ReadOnly }` in place of `Option<(u64, bool)>`; there is one delegation path.

## Consequences

- Documents can start a viewer that cannot change the store even if it misbehaves.
- The channel counts against the principal's channel quota. Revocation refuses its
  requests, like the principal's other channels (`thread_target_revoked`), but its slot
  stays held until the client closes it, so queued replies stay charged to modeld.
- Residual, restated: what Thread can read equals what Documents can read. When this was
  decided that was everything; since ADR-0027 it is what the person may read.
