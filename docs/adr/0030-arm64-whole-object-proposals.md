# ADR-0030: Whole-object proposals on ARM64

Status: accepted (arm64-native). Scenario OS16, contract I01 to I05. Completes ADR-0028,
whose proposals held only a new text: everything else of a governed object was frozen.

## Decision

1. **One candidate for the whole object.** `ProposeObject { id, base, candidate, reason, joins }`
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
   review of the old one cannot approve it. The record holds only what the new edit adds
   (`joins`); the store merges, live and on replay alike, so small edits after a large one
   stay small in the journal. `Propose` takes several parts in one request and replaces
   instead of merging. A restore and an edit do not mix: the second is `Conflict` until the
   first is withdrawn, never a silent loss. The approver decides once.
4. **Numbers per object.** Persons see proposal numbers counted on each object. The global
   number the journal uses stays in the journal.
5. **Review.** `ReviewProposal` gives every differing part (`baseline::parts`), the name,
   collection and trash state as they are and as they would be (from the same answer: a
   client's cut listing cannot hide a change), the resulting fields, type and definition,
   what follows the object through live links (the 256 nearest and whether there are more, so
   nobody makes an object unapprovable by linking to it), and a digest; `ProposedContent` pages the whole content.
   `mbos_model::review::proposal` turns it into words with both values of each part, a
   complete line diff, and size and SHA-256 of files. Linked objects are shown with their
   number, since names may repeat; characters that are not seen are written out. No length limit makes a proposal
   unreviewable any more.
6. **What an approval binds.** The digest covers the candidate with its reason and proposer,
   the journal head, the approver and the generation of their grant. Any record in between,
   a swapped candidate, another approver's digest or one from before a new login is
   `Conflict`. The record names the head as its baseline; replay checks it. It is used once:
   the proposal is gone. The digest, like the head a preview gives, is keyed (HMAC-SHA256)
   with a secret modeld draws at every start: it covers links its reader may not see, and a
   plain hash would let them test guesses.
7. **Who sees what.** Only those who may change the object see that something is proposed, by
   whom and why; readers see that it requires approval. Notices of proposals and refusals go
   to writers only.
8. **Not approvable blind.** If a candidate changes a link or type from or to something the
   approver may not see, the review says that something is not shown (not what, nor how many)
   and the approval is refused. A proposer is not told of a hidden link their edit keeps. This tells the approver that a hidden thing exists in the
   change, which the general rule forbids; approving what one was not shown is worse, and the
   proposer put it there. Impact leaves out hidden dependants without saying so, as before.
9. **Approvals** is an application of its own (`/bin/review`, launcher), no longer dialogs in
   Documents: it needs room for a whole diff, and it is the program ADR-0031 can trust. It
   never chooses a proposal for the person: after a decision, or when the proposer replaces
   what is shown, nothing is chosen, so a repeated click or key decides on nothing.
10. **Removed**: the volatile governance roles of ADR-0021 (`BindGovernance`,
    `ProposeText`, their pending table). The durable path covers their guarantees with tests:
    independent approval, stale head, swapped digest, single use. `ApprovedText` (tag 7) is
    still replayed.

11. **Room for everyone.** The last 1 MiB of the journal and of the memory budget is kept for
    logins and administration (`Record::leaves_free`), so that no quantity of documents or
    proposals locks everyone out; the last two of modeld's channels are kept for login windows.

A restore from a baseline of one governed document is a proposal; together with others it is
refused, because it could not be all or none.

## Independent review

A reviewer that had not written the code examined proposals, the IPC isolation of ADR-0021,
`DelegateRead` (ADR-0025) and baselines (ADR-0029) at commit `5e3ac54`. No self-approval,
stale or partial approval was found, and nothing in `DelegateRead`. Findings and outcome:

| Finding | Outcome |
| --- | --- |
| The screen took the present name, collection and trash state from a listing cut at 256 | fixed (5), host test and guest check |
| Approve could land on a proposal nobody had read | fixed (9), host test, e2e |
| 257 followers made an object unapprovable | fixed (5), host test |
| The digest and the preview head let their holder test guesses at hidden links | fixed (6), host test |
| Each small edit wrote the whole proposal again; a full journal refused logins | fixed (3, 11), host tests |
| Refusing a proposal or preview revealed a hidden link the edit kept | fixed (8), host and guest tests |
| A full queue one way left the other side unwritable after it was drained (kernel, patch 0002) | fixed, kernel self-test seen failing first |
| Links to look-alikes and more invisible characters | fixed (5), host tests |
| A restore silently replaced a pending edit | fixed (3), host and guest tests |
| Channels of ended sessions could take every place | two kept for login (11) |
| Listing baselines costs a permission check per frozen object | open, below |

A later review (of ADR-0031 to 0033) found one more defect here, critical and older than this
decision: the service accepted a proposal whose record was up to two bytes larger than replay
allowed (the largest text with a name, a trash state and the longest reason), and the journal
did not open at the next start. Fixed: the limit for a record has room to spare, such journals open again, and
nothing that could not be read back is ever appended.

## Consequences

- Properties, types and files of a governed object are no longer frozen, and the 400-character
  excerpt and the 48 KiB review limit of ADR-0028 are gone.
- That any app with the approver's broad write channel could approve, and an administrator
  end governance by disabling the other approver, was closed by ADR-0031.
- Residual: two approvers' edits of the same revision
  still exclude each other (approving one drops the other); a proposal does not say that a
  hidden dependant exists; restoring an old revision that holds a link the person may not
  see is refused, which tells them so; letters of different scripts that look alike are not
  told apart; a writer can still fill the shared journal up to the reserve (no quota per
  person); listing baselines checks every object each one froze (at most 64 per person), so
  repeated requests slow modeld for everyone.
