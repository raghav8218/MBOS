# ADR-0033: Agents that propose, persons who decide

Status: accepted (arm64-native). OS13, core of v0.5. Builds on ADR-0030 and ADR-0031.

## Decision

1. **A grant is a record.** A person gives an agent a name and up to 64 documents, each to
   read, or to read and propose changes of (`Agent`). It is never more than the person has:
   checked when made and again at every use, so what the person loses the agent loses. The
   person ends it (`AgentEnd`); what waits from it is withdrawn. A person has at most 8 in
   force.
2. **An agent's channel is a list of permitted requests.** `DelegateAgent` gives one channel
   for one grant, from a channel that may do all the person may. On it modeld answers
   listing, search, reading, history, trace, impact, staging of content and `AgentPropose`,
   and refuses every other request, delegation included. Documents outside the grant do not
   exist for it: links to them are left out, impact does not count them.
3. **Preview, then the same proposal.** `AgentPropose` without a token answers what the change
   would affect, among what the agent may read, and a token. With the token it proposes; the
   token is keyed over the agent, the grant's generation, the exact change with its reason
   and the journal head, so nothing but what was previewed can be proposed, as things stood.
   The record keeps the agent, the digest of the candidate and how many documents it saw
   affected.
4. **Also where no approval is required.** An agent never changes a document directly. On a
   document that does not require approval any person who may change it decides, the
   agent's own person included. On one that does, the agent counts as its person: another
   one decides. Links the agent could not see are kept and shown to the person who decides.
   A direct change of the document makes the proposals on it out of date.
5. **Effects outside.** Instead of a change an agent may propose to send a message to a named
   receiver about a document at its present revision. Approval records it and changes no
   document. Then Approvals carries it out: `TakeEffect` gives a key that is the same for
   every try and different in every installation; the receiver does nothing for a key it has
   had; `EffectDone` records it. An interruption at any point leads to another try with the
   same key when Approvals starts again. If the document has changed since the approval,
   `TakeEffect` records that it is out of date and nothing is ever sent. Only the approval
   channel (ADR-0031) can do this.
6. **The receiver is simulated:** files in `/data/home/Outbox`, one for each key. No network,
   account or credential is involved, here or in the tests.
7. **Audit.** Every step of every proposal (proposed, approved, refused, withdrawn, out of
   date, carried out; by whom, through which agent, when and why) is a view of the journal.
   Approvals shows it when nothing is chosen, to those who may change the document.
8. **The agent so far is a script.** `/bin/scribe` proposes a summary field and, when a field
   names a receiver, to send it. It is started from **Agent grants** (`/bin/agents`).

## Consequences

- What a grant limits is the document model. The program itself runs as any program of the
  session: it can open files in `/data/home` (exports included) and the network. A sandbox
  for programs is not part of this; do not start a program you do not trust.
- The guarantee "once" is that of the receiver: a real one has to honour the key.
- An effect in progress when the document changes is not called back.
- What an agent tried and was refused by its channel is not in the audit, only what became a
  proposal.
- Of v0.5 this has the capability-scoped channel, durable proposals and effects, refusal of
  stale approvals and idempotent simulated effects. It does not have a live AI client, a
  live fixture, evaluation of mixed-format import or measures of review quality.
