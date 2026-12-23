# ADR-0030: Whole-object proposals on ARM64

Status: accepted (arm64-native). Scenario OS16, contract I01 to I05. Completes ADR-0028,
whose proposals held only a new text: everything else of a governed object was frozen.

## Decision

1. **One candidate for the whole object.** `ProposeObject { id, base, candidate, reason }`
   (record tag 22). A candidate is the end of governance, a restore (`rev`, `baseline`), or a
   *draft*: any of content (text or file), fields and links, type binding, type definition,
   name, collection, trash state. `Store::check_candidate` applies the rules of the direct
   changes to all parts together when proposed and again when approved;
   `Store::outcome` computes the resulting object, used alike by the review and the
   approval, so what is shown is what is applied. A randomized test makes the same change
   directly and by proposal and compares the results. Tag 18 (text only) is still replayed,
   no longer written.
2. **Atomic.** An approval is one `Decide` record: one new revision, name, collection and
   trash state with it, or nothing. An encoded draft is at most a full text (1 MiB) long, so
   it always fits a record.
3. **Edits join.** Every change a person makes to a governed object (Editor save, field, type,
   file import, rename, move, trash, restore) becomes a proposal through one path in modeld
   (`Service::change`). A person has at most one pending edit per object: a further edit on
   the same revision is merged into it (a part replaces the same part; of fields, only those
   that changed), and the merged candidate gets a new number and replaces the old one, so a
   review of the old one cannot approve it. `Propose` takes several parts in one request and
   replaces instead of merging. The approver decides once.
4. **Numbers per object.** Persons see proposal numbers counted on each object. The global
   number the journal uses stays in the journal.
5. **Review.** `ReviewProposal` gives every differing part (`baseline::parts`), the resulting
   name, collection, trash state, fields, type and definition, what follows the object
   through live links, and a digest; `ProposedContent` pages the whole content.
   `mbos_model::review::proposal` turns it into words with both values of each part, a
   complete line diff, and size and SHA-256 of files. No length limit makes a proposal
   unreviewable any more.
6. **What an approval binds.** The digest covers the candidate with its reason and proposer,
   the journal head, the approver and the generation of their grant. Any record in between,
   a swapped candidate, another approver's digest or one from before a new login is
   `Conflict`. The record names the head as its baseline; replay checks it. It is used once:
   the proposal is gone.
7. **Who sees what.** Only those who may change the object see that something is proposed, by
   whom and why; readers see that it requires approval. Notices of proposals and refusals go
   to writers only.
8. **Not approvable blind.** If a candidate changes a link or type from or to something the
   approver may not see, the review says that something is not shown (not what, nor how many)
   and the approval is refused. This tells the approver that a hidden thing exists in the
   change, which the general rule forbids; approving what one was not shown is worse, and the
   proposer put it there. Impact leaves out hidden dependants without saying so, as before.
9. **Approvals** is an application of its own (`/bin/review`, launcher), no longer dialogs in
   Documents: it needs room for a whole diff, and it is the program ADR-0031 can trust.
10. **Removed**: the volatile governance roles of ADR-0021 (`BindGovernance`,
    `ProposeText`, their pending table). The durable path covers their guarantees with tests:
    independent approval, stale head, swapped digest, single use. `ApprovedText` (tag 7) is
    still replayed.

A restore from a baseline of one governed document is a proposal; together with others it is
refused, because it could not be all or none.

## Consequences

- Properties, types and files of a governed object are no longer frozen, and the 400-character
  excerpt and the 48 KiB review limit of ADR-0028 are gone.
- Residual: approval is not yet a trusted path (any app with the approver's broad write
  channel can approve) and an administrator who owns the object can still end governance by
  disabling the other approver: both are ADR-0031's; two approvers' edits of the same revision
  still exclude each other (approving one drops the other); a proposal does not say that a
  hidden dependant exists.
