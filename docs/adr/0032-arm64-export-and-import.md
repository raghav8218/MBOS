# ADR-0032: Export and import of what a person may read

Status: accepted (arm64-native). OS12, R-012. Backup and restore (ADR-0021) copy the whole
journal and serve one person's disk; this moves a part of the model between installations.

## Decision

1. **A bundle is a small model of its own.** One file of at most 8 MiB: objects numbered from
   1, each with every revision, its names, fields, links, type, definition and trash state,
   the baselines the person sees, and for each revision who made it, when, from where, why
   and, for who may change the object, who approved it and for which agent. It ends with the SHA-256 of all before it. Its decoder accepts only
   what is a valid model by itself: every link, pin and type resolved inside it.
2. **Only what the person may read.** Export is everything readable, or chosen documents and
   what any revision of them leads to. A link to something hidden is left out, as in every
   other reading; so is a type whose required link is hidden. The bundle says nowhere that
   something is missing. Built-in guide documents come only when something leads to them or a
   baseline holds them, and are matched with the ones already there.
3. **Identity.** Each installation records a random 128-bit identity once (`Instance`). An
   object's origin is that identity and its number where it was made; import keeps it, and a
   later export repeats it. Local numbers are new; links are translated. Baselines keep their
   random identity as origin in the same way.
4. **The plan comes first.** `PlanImport` says for each object and baseline: created, the
   same, newer here, updated from revision *n* to *m*, proposed, already proposed, conflict
   (changed here and there after revision *n*), or refused and why. The plan is a pure
   function of store, person and bundle, so review, commit and replay agree. A conflict is
   left as it is here; what needs a revision that does not arrive is refused with it. A name,
   collection or trash state given here is not changed by an update.
5. **Governed targets get a proposal** with the bundle's last state, in the same record; it
   is approved like any other, by another person. Intermediate revisions are not proposed.
6. **All or nothing.** The bundle enters the journal in pieces of at most 512 KiB, each
   appended and synced; they mean nothing until the `Import` record that names its digest.
   Pieces without it are dropped on replay, and cut off when they end the journal. An import
   that does not fit the memory or the journal is refused before the first piece.
   The commit carries a token keyed with modeld's secret over bundle, person, grant and
   journal head: after any other change it is `Conflict`.
7. **Idempotent.** What is here with the same content, or in a later state, needs nothing; an
   import with nothing to do is refused and records nothing.
8. **Another person's copy is not mentioned.** Matching looks only at what the importer may
   read, and takes their own copy first, then one they may change; the plan says when what it
   updates belongs to someone else. Otherwise they get their own copy, private to them; owners, shares and approval
   settings do not travel, since persons are local.
9. **Claims stay claims.** The importer is the author of the imported revisions on record
   here. What the bundle says of their making is kept beside it and shown as the bundle's
   word, to everyone who may read them, with the author and approver it names. A revision said to restore another one must hold the same content.
10. Export and import need a broad write channel: viewers and one-document channels are
    refused. **Transfer** (`/bin/transfer`) is the application.

## Consequences

- The seal finds damage and careless changes, not forgery: whoever writes a bundle can seal
  it, name any author and use any origin. Persons who need more compare the seal by another
  way; signed bundles need keys this system does not have.
- A bundle is readable by whoever holds the file, and `/data/home` is shared by all persons.
- Object numbers of the source are in the bundle, as they are in every application: gaps
  tell that other objects exist, not what they are.
- An importer who may read an object only in part and updates it keeps the hidden links.
- Reviewed independently after the first version was on `master`. Found and fixed: an import
  too large for memory left its pieces in the journal; planning took quadratic time on a
  hostile bundle; an update could go into another person's shared copy instead of one's own;
  a bundle could claim a restoration that was none; a reader learned who had approved; a
  proposal that could not be approved. Import records made by `master` between `4e04904` and
  this fix are replayed by the corrected rules; no such journal is known.
- Reading a bundle takes up to about seven times its size in memory while it is planned.
- Residual: 8 MiB for one bundle and two persons transferring at once; a larger model goes in
  parts. A conflict is not merged: one compares and edits by hand. A bundle
  takes its own size of the journal, for good, whatever part of it was needed.
