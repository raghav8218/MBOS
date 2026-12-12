# ADR-0028: Mandatory governance of documents on ARM64

Status: accepted (arm64-native). Owner request: mandatory governance (P0), after persons
(ADR-0027). Scenarios OS13 and OS16 (approve independently; refuse stale approval).

## Context

ADR-0020's governed text path (role channels, `ApprovedText`) proves that an approval can
be bound to an exact candidate and journal head, but nothing forces a writer through it:
any person with write rights commits directly, and pending proposals vanish at restart.
With persons (ADR-0027) a second, authenticated person can be the approver.

## Decision

1. **A document can require approval.** Its owner records `Govern { id }` (record tag
   17). From then on no change to the document is committed directly, by anyone, the
   owner included: the store refuses every text, restore, property, type, file, name,
   collection and trash change (and the legacy `ApprovedText`) on a governed object. The
   only way to change it is an approved proposal. This check is in `Store::check_change`,
   so it holds for every path into the journal, not only for the desktop.
2. **Approvers.** The owner and the persons with an edit share. A document can require
   approval only while it has at least two enabled approvers, and an approver's edit
   share cannot be withdrawn or reduced while that would leave fewer than two. The
   proposer never approves their own proposal (no self-approval).
3. **Proposals are journal records**, so they survive restarts and log out (the two
   persons take turns). `Propose { id, base, text, reason }` (tag 18) by a writer of a
   governed document, numbered in journal order; `base` 0 with empty text proposes to
   stop requiring approval. `Decide { proposal, approve, baseline }` (tag 19): approval by
   another approver applies the proposal (a new revision attributed to the proposer, with
   the approver, reason and baseline recorded, as `ApprovedText` does; or the end of
   governance); refusal by an approver, or withdrawal by the proposer, drops it. A
   proposal whose base is no longer the current revision is stale and is dropped when the
   document gets a new revision; ending governance drops the document's proposals. At
   most 8 pending proposals per person and 64 in all.
4. **Binding.** The approver reviews first (`ReviewProposal`): modeld returns the
   candidate, its impact as the approver may see it, and a digest of the candidate and
   the current journal head. `Decide` must carry that digest and is committed with the
   head as baseline; any record in between (another login, another change) makes the
   approval stale (`Conflict`) and asks for a new review. Replay refuses a `Decide` whose
   baseline is not the head before it, as for `ApprovedText`.
5. **Escape.** If a governed document has fewer than two enabled approvers (an
   administrator disabled one, possibly the owner), a remaining approver may end
   governance directly; otherwise ending it is itself a proposal (any writer may file it).
6. **Desktop.** Saving a governed document in the Editor records a proposal (modeld turns
   the write into `Propose`; the client sees `Failure::Proposed(n)`) and says so. In
   Documents, the owner turns approval on from the header (check icon); the same button
   lists pending proposals: the proposer may withdraw theirs, another approver reviews the
   text from its first difference with the current revision (old and new length, impact),
   then approves or refuses; a text longer than one reply (48 KiB) can only be refused
   there. Decisions come only from broad write channels (never read-only or object
   ones). The header shows "Requires approval" and the number of pending proposals.

## Consequences

- A governed document's text changes only with two persons' consent (against
  non-administrators; see below), recorded in the journal with both principals, the
  reason and the baseline.
- Residual, not closed: approval is not a trusted path: any app holding the approver's
  broad write channel can review and approve (no compositor-confirmed consent); an
  administrator who owns a governed document can disable the other approver (or create
  an account) and then end governance alone, so two-person control holds only against
  non-administrators; the review dialog shows 400 characters around the first change,
  not a full diff; readers see each proposal's proposer and reason; proposal numbers are
  global (activity on other documents shows in them); properties, types and files of a
  governed document are frozen rather than proposable; persons are as strong as their
  passwords and the compositor's binding (ADR-0027); the AI agent binds no person; the
  legacy role channels stay for ungoverned documents.
