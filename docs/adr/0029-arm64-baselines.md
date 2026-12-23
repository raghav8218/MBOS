# ADR-0029: Named baselines on ARM64

Status: accepted (arm64-native). Scenario OS15; requirements R-003, R-009, R-011, R-026;
contract T02. The removed Linux profile had baselines (ADR-0003); this is their design for
persons and per-object permissions (ADR-0027) and mandatory approval (ADR-0028).

## Context

"As of" (ADR-0022) shows one document at a time of the clock. Nothing named a whole
configuration ("what we agreed on"), told how it differs from the present, or brought several
documents back together. A baseline must be exact, survive replay, a crash and later changes,
and say nothing about documents its reader may not see.

## Decision

1. **A baseline is one journal record** (`Baseline { id, name, shared, objects }`, tag 20):
   for each object, in order of identity, the revision current at that point of the journal.
   It copies no content. `Store::check` refuses a manifest that is empty, unordered, names an
   object the maker may not read, one in the trash, or any revision but the current one; the
   same check runs on replay, so a correctly chained but false manifest is damage and the
   service fails closed. One record means one frame: after a power cut the baseline is there
   whole or not at all.
2. **What it freezes**: everything the maker may read outside the trash (`baseline::manifest`),
   with each object's name and collection then (derived on replay from the record's position).
   The reason, time and maker are the record's stamp and principal.
3. **Links.** Inside a baseline a live link leads to the revision the baseline froze for its
   target, or to nothing when the target is not in it; it never falls back to the present. A
   pinned link and a type binding are the same revision everywhere.
4. **Who sees it.** The maker; and, if made `shared` (off by default: a name can say
   something), every person who may read at least one of its objects now. Everyone, the maker
   included, sees only the objects they may read *now*: entries, counts, links and
   differences alike. Unknown and hidden baselines give the same answer. The identity is a
   random 64-bit number, so it does not tell how many baselines others made; names are unique
   per person only, so a refusal does not reveal another person's.
5. **Comparison** (`baseline::compare`), from a baseline to another or to the present: added,
   removed, changed (which of text, file, type, definition, name, collection, each field and
   link), and *follows*: the object is the same but a live link of it leads elsewhere. Large
   comparisons and baselines are paged; the client gets all of it.
6. **Restore** (`RestoreBaseline { baseline, objects: [(id, base)] }`, tag 21): each object
   gets a new revision repeating the frozen one (`restored_from`, and `baseline` in the
   revision; the stamp's source is `baseline:<identity>`) and leaves the trash. One record:
   all of them or none. Each `base` must be current, each object writable by the person; an
   object that requires approval refuses the whole restore. A restore never changes whether
   an object is a type or which type it has, and does not change name or collection: those
   are attributes, not content (the comparison shows them). History is never rewritten.
7. **Channels.** Baselines are of the whole model: object-scoped and governance channels see
   none; a read-only channel (`DelegateRead`) lists, opens and compares; creating and
   restoring need a broad write channel.
8. **Desktop.** `/bin/baselines`, opened from Documents (clock button, Ctrl+H) on a
   delegated channel (no backup grant): create, contents read-only, compare, restore after
   naming what is restored and what it can affect. A separate program keeps Documents from
   growing and gives the view its own process.
9. **A complete diff** (`mbos_model::review`): lines marked old, new or unchanged that read
   back to both texts; folds are counted; invisible and direction-changing characters are
   written out.

Limits: 16 384 objects per baseline, 64 baselines per person, 256 objects per restore.
Baselines cannot be deleted or renamed.

## Consequences

- The replay projection grows by about 96 bytes per frozen object, charged to its budget.
- Also fixed here: a document's reply named the type it has even when the reader may not see
  that type (`ReadProperties`); it is now left out like a link.
- Residual: a shared baseline's name and reason are visible to anyone who may read one of its
  objects; a baseline does not freeze who could read what; the confirmation of a restore is
  bound to each document's revision, not to the journal head, so a live link added elsewhere
  meanwhile is not listed; that a document changed without a visible difference tells a reader
  that something hidden from them differs (its revision number says so already); an old MBOS
  refuses a journal with these records.
