# MBOS usage and test manual

Detailed commands, expected outputs and failure cases for every feature. For what MBOS is and why, start from the [README](../README.md). Status: [ROADMAP](ROADMAP.md).
## ARM64 desktop

`bash arm64/run.sh` stages the tree, builds and opens the desktop in a QEMU window at
1920×1080 by default. Pass `--res WIDTHxHEIGHT` to choose another mode. `--fresh` starts
from an empty data disk (`arm64/run-disk.img`); other options go to `cargo xtask run`.
After moving the MBOS checkout, a regular launch repairs the existing staging worktree
when its Git registration is available and keeps the data disk.
By hand: `stage=$(bash arm64/stage.sh); cd "$stage"; cargo xtask run` (add `--tcg` without Apple
Silicon; QEMU from Homebrew or MacPorts). Open **Documents** from the launcher: it starts
on the built-in guide, which explains creating, editing, organizing (rename, collections,
Trash, search), history and restore, import/export, backup and restore of all documents
(Back Up, Ctrl+B; Restore Backup…, Ctrl+Shift+B; files in `/data/home/Backups`) and
shortcuts. Start from a fresh data disk (`--disk new.img`) to see the whole guide. Details
and tests:
[arm64/README.md](../arm64/README.md).

**Persons and sharing** ([ADR-0027](adr/0027-arm64-persons-and-object-acl.md)). The
first time Documents or People is opened the **Log in** window appears (the Editor opened
from the launcher edits files only until someone logs in); on a disk without accounts it creates the first one, the administrator (a name of
1 to 32 bytes, a password of 8 to 128 bytes, typed twice). The documents already on the
disk become that person's. The app opens once someone has logged in. **People** (launcher)
lists the accounts, lets the administrator add a person, and changes your own password
(the current one is needed). After 5 wrong current passwords it makes you wait, like logging in. **Log out** (launcher)
closes every window, ends every program started in the session, also those left running in a
terminal, and shows the Log in window for the next person. Documents are private: another person, the administrator too,
does not see them in the list, in search, in links (a link to a document you cannot read is
left out of Details, and kept when you edit the fields) or in Thread. To share, select a
document of yours and press the person button in the header: pick the person, then **Can
read**, **Can edit** or **Not shared**; the header then says who it is shared with, and
others see "owner NAME". The guide is readable by everyone and editable by the
administrator. A wrong name or password both say "Wrong name or password"; after 5 wrong
attempts in a row, each further attempt waits 30 s, doubling up to 15 minutes, also across
restarts. With two or more accounts, Back Up and Restore Backup are off (they copy every
person's documents) and only the administrator sees the space used.

**Approval** ([ADR-0028](adr/0028-arm64-mandatory-governance.md),
[ADR-0030](adr/0030-arm64-whole-object-proposals.md)). The owner of a document shared for
editing can make it require approval: the check button in the header (Ctrl+P), then
**Require approval**. From then on nobody, the owner included, changes any part of it
directly: saving it in the Editor, setting or removing a field, a link or a type, importing a
file as a new revision, renaming, moving, trashing and restoring are kept as a proposal
("Proposed: it waits for another person's approval"). What you change on the same revision
joins one proposal; a restore does not mix with other changes (withdraw the first in
Approvals). The header says how many wait; readers see only "requires approval".

Another person who can edit the document opens **Approvals** from the launcher: on the left
every proposal waiting for them (and their own); choose one and read, on the right, the whole
change: name,
collection, Trash, type, each field and link before and after, the text line by line
(`-` before, `+` after), a file's size and SHA-256, and the documents that follow it through
live links. **Approve** (Ctrl+Enter) applies exactly that, all of it, as one revision;
**Refuse** (Ctrl+D) drops it; one's own is **Withdrawn**. If anything changed after it was
shown the approval is refused and the proposal is shown again. If the change touches something
that is not shared with the approver, Approvals says so and it cannot be approved by them.
Only Approvals can decide: no other program can, even one that can write your documents
([ADR-0031](adr/0031-arm64-session-and-approval-hardening.md)).
Proposals survive logging out and restarting. **Stop requiring approval** (Ctrl+P, the owner)
is itself a proposal another person approves (unless no one else can edit it any more, and
not because you disabled their account).
Share is also Ctrl+U. Not private: files in Home (`/data/home`). Tests: `python3 arm64/model-test.py "$STAGE"` phases `persons`, `governance`,
`proposals` (hostile clients) and three power cuts during approvals; the desktop e2e
(screenshots mbos-32 to mbos-36).

**Encryption** ([ADR-0034](adr/0034-arm64-journal-encryption.md)). Documents, their history and
the accounts are encrypted on the disk; files in Home, exports included, are not.

- Creating the first account shows the **recovery key**, once. Write it on paper, then press
  **I have written it down**; closing the window instead makes no account. A disk from an
  earlier version is encrypted, and its key shown, at the administrator's next login.
- After every start the documents are **locked until someone logs in**. Any person's password
  opens them, once they have logged in since the disk was encrypted. This also holds when
  the document service restarts by itself: Documents asks for the login again. Logging out
  does not lock them again; shutting down does.
- **Password lost…** in the Log in window takes the recovery key (capitals, dashes and spaces do
  not matter) and a new password for the administrator. If every password and the recovery
  key are lost, so are the documents.
- It protects a disk from who has no password. It does not protect persons from each other
  outside MBOS: with the disk image and any one account's password all documents can be opened.
- Backups made before the disk was encrypted are not: delete them from `/data/home/Backups`.
- After the service restarted, starting a program that uses documents closes every window
  before the login: save open files first.
- **Backups** (Ctrl+B) are encrypted with the same key. To restore one on another
  installation choose it with Restore Backup…: a field asks for the recovery key of the installation
  that made it. Afterwards the names, passwords and recovery key are the ones of the backup. Keep the former
  recovery key as well: the copy made just before the restore opens only with it.

Tests: `model-test.py` phases `seal` to `before-last` (power cuts while a password changes, a
damaged file, a backup carried elsewhere, a disk from before); desktop e2e screenshots mbos-16b,
mbos-18b, mbos-29.

**Challenge Suite.** `cargo test --locked -p mbos-model --test challenge -- --nocapture
--test-threads=1` in the staged tree prints which oracles of the
[suite](ASOT_CHALLENGE_SUITE.md) pass and which capability the others miss;
`python3 arm64/challenge/compare.py "$STAGE"` compares one change on ordinary files with the same
change in the model.

**Agents** ([ADR-0033](adr/0033-arm64-governed-agents.md)) work on a document you give them and
decide nothing. In **Agent grants** (launcher) type a name, pick a document and press **Give
and start**: a scripted agent reads that document and proposes a field `riassunto` with its
first line. In **Approvals** read what it changes and what follows from it, then approve or
refuse; for a document that requires approval another person has to. With a text field
`avvisa` naming a receiver, **Start again** (Ctrl+R) makes it propose to send the summary:
approved, it is written once to `/data/home/Outbox`, a stand-in for the outside world, and
never if the document changed after the approval. **End its grant** (Ctrl+D) leaves it nothing.
Approvals with nothing chosen shows who proposed, approved, refused and carried out what.
The grant limits what an agent can do with documents, not what a program can do with files
in Home or the network. Tests: `model-test.py` phases `agents` and `agents-again`; desktop e2e
screenshots mbos-49 to mbos-52.

**Export and import** ([ADR-0032](adr/0032-arm64-export-and-import.md)) are in **Transfer**
(launcher). To take documents to another installation:

1. Open Transfer and leave "Everything I can read", or pick one document (it comes with what
   it leads to). **Export** (Ctrl+E) writes `/data/home/Exports/MBOS-export-DATE.bundle` and
   shows its seal: note the first digits.
2. With the machine off, copy the file between the disk images:
   `cargo xtask disk --image OLD.img get /home/Exports/NAME.bundle NAME.bundle`, then
   `cargo xtask disk --image NEW.img mkdir /home/Exports` and
   `cargo xtask disk --image NEW.img put NAME.bundle /home/Exports/NAME.bundle` (in the
   staged tree; paths in the image are without `/data`).
3. On the other installation log in, open Transfer and choose the file. Compare the seal,
   then read what would happen: conflicts and what is not imported come first. Nothing has
   changed yet.
4. **Import** (Ctrl+Enter) does exactly that, all or nothing. The documents are yours and
   private; Details shows for each revision what the bundle says of its making. For a
   document that requires approval the change waits in Approvals for another person.

History, fields, links, types and baselines come along; accounts, shares and approval settings
do not. What you cannot read is left out without a word. The same file imported again has
nothing to do; a later export of the same documents adds the missing revisions. A document
changed on both sides is a conflict and stays as it is. A bundle holds up to 8 MiB; who holds
the file can read it. Tests: `model-test.py` phases `transfer-export`, `transfer-import`,
`transfer-again` and two power cuts during imports; desktop e2e screenshots mbos-45 to mbos-48.

**Details** (under the text in Documents) shows the revision on view: its type if it has
one, its fields (`name = value`), its links to other documents (`live`: follows the
target's current revision; `pinned`: a fixed revision) and, as things are now, the
documents that link to it (**Used by**, always as things are now). Double-click a link or a user, or select it
and press Enter, to go to that document (Documents switches to All or Trash if needed).
Picking an older revision in History shows that revision's fields and links. The guide
document "Collegamenti" has a field, a live and a pinned link to try this on. Details
shows only documents this app may read; a document with more than 256 links shows "Too
many links to show".

**Editing fields and links.** Under Details, type a field name (letters, digits, `-`, `_`;
Ctrl+K), pick its kind (Text, Number, Yes/No, Link (live), Link (pinned)), type the value
or pick the document to link to, and press **Set** (or Enter in Value); **Remove** removes
the field named on the left. Selecting a field or link in Details fills the editor with
it. Each Set or Remove is a new revision of the document, made on the revision you are
looking at with all its other fields kept. A pinned link points to the target's current
revision when you make it. If the document changed since that revision (another window,
or an older revision on view), nothing is saved and Documents offers to reload. A link to
a document that no longer exists, a wrong kind for the document's type, or more than 32
fields are refused with a message. Restoring a revision brings back its fields and links.

**Impact.** Details lists what a change to the selected document can affect now:
**Affects** names every document that links to it live, directly or through other live
links (with "direct" or "N steps"; a cycle counts each document once), or "Affects no
other documents". Documents that pin one of its revisions are listed apart as **Pinned
(not affected)**: a pinned link never follows later changes. Before Set, Remove, Apply
type, Restore this revision or Import as a new revision changes a document that affects
others, Documents names them and asks for a confirmation; the model service still checks
the change when it is saved. The confirmation is not bound to the journal head: a live
link added from another window after it is shown is not listed. Past 256 affected
documents the list says "more than 256". The Editor shows no impact and asks nothing when
it saves: it may only read the document it edits. Impact lists only documents this app
may read.

**Files.** Import (Ctrl+I) takes any file up to 1 MiB: UTF-8 text becomes a document as
before; any other file (a PDF, a picture) is kept exactly as it is, named after the file.
Documents does not open files: the preview gives its size, and Export (Ctrl+E) writes it
back byte for byte. To bring in a new version of a document or file, select it and press
Ctrl+Shift+I: the file becomes its next revision, with the same identity, its history and
links kept; a link pinned to an earlier revision still shows that revision. History
records "import:<file name>" as the source.

**Types.** A type says which fields its documents (entities) have. To make one, create a
document (say "Person"), name a field on the left of the field editor (`email`), choose
its kind, tick **Required** if every entity must have it, leave "Make this a type"
chosen and press **Apply type**. Details of a type lists its fields; Set and Remove then
change its definition, as a new revision. To make an entity, create a document, set its
fields, choose "Type: Person" and press Apply type: fields that do not fit (missing
required, wrong kind, unknown) are named and nothing changes. An entity keeps the type
revision it got; when the type changes Details says so, and Apply type again moves it,
with the same checks. A type cannot get ordinary fields and an entity cannot change to
another type. Search `email:rossi` finds documents whose field `email` contains "rossi" (and, like any search, documents whose text contains that phrase)
(numbers and links match exactly, yes/no as `yes` or `no`), as well as names and text.

**As of a date.** Type a UTC date and time in **As of** (Ctrl+T), as `2026-12-10 14:30`
or `2026-12-10 14:30:15`, and press Enter: Documents shows the selected document as it
was then, read-only: the revision current at the end of that minute (or second), its
text, fields and links, live links resolved to the revision their target had then, and
History selects that revision. Editing and Restore are off meanwhile. A time before the
first dated change is refused ("No dated history before …"), never shown as today's
state. Clear the field and press Enter, or pick a revision or another document, to go
back. Times come from the machine's clock (see "Who, when and why").

**Baselines** ([ADR-0029](adr/0029-arm64-baselines.md)). A baseline keeps, under a name,
the exact revision of every document you can read (outside the Trash) as it is now. In
Documents press the clock button or Ctrl+H. *Create*: type a name (and a reason) at the
bottom left and press Enter or **Create baseline**; tick **Other persons may see it** to
share it: each person then finds in it only the documents they may read, and nobody sees it
who may read none. *Open*: pick it on the left; the window shows its contents, always
read-only: each document's text and fields as they were, and for each link the revision it
led to then ("not in this baseline" when its target was not kept). *Compare*: choose in
**Show** (Ctrl+L) what differs now, or in another baseline: documents added, removed or
changed, with the whole difference (`-` before, `+` after), and documents that did not change
but whose live links lead elsewhere. *Restore*: **Restore this document…** (Ctrl+R) or
**Restore everything changed…** (Ctrl+Shift+R) says what will be restored and what follows it
through live links, then adds to each a new revision that repeats the kept one: all of them
or, if one cannot be changed (not yours to edit, requires approval, changed meanwhile), none. One document that
requires approval is restored alone, as a proposal.
History keeps the revisions between, and names the baseline as the source. Names,
collections and permissions are not restored. A baseline cannot be changed or deleted; a
person can make 64. Tests: `model-test.py` phases `baselines`, `baselines-again` and two power
cuts; `cargo xtask e2e --only mbos` (screenshots mbos-40 to mbos-44).

**Who, when and why.** Every change is stamped by the model service with the time (the
machine's clock, UTC), the user and where it came from (`desktop`, `editor`, `restore`,
`baseline:<identity>`, `import:<file>`); History lists the date of each revision and Details starts with
"Changed <time> · <user> · <source>". Type a reason in **Reason (optional)** under
History (Ctrl+J) before a change made in Documents (restore, rename, move, Trash,
create, import): Details then shows "Reason …" for that revision. The Editor does not ask
for a reason. If the clock went backwards, the change is kept and marked "Clock anomaly";
revisions made before this version show "time not recorded". The time comes from the
machine's clock and can be set by its administrator: it says when, not who vouches for it.

### Try a complete Thread

```sh
bash boot.sh --demo                  # with the files of a release
bash arm64/run.sh --thread-demo      # from the source tree
```

Open **Documents** from the desktop launcher, create the first account when asked and confirm
the recovery key.
**Decisioni cucina** is selected on startup. Click **Thread** or press **Ctrl+G**. The centre of the graph is the
selected document. On the left are its sources: **Planimetria cucina**, **Impresa
Rossi** and **Preventivo cucina**. On the right, **Budget cucina** uses the decision
directly; **Ordine lavori** and **Relazione lavori** use it via the budget, and **Contratto
impresa** keeps revision 2 of the budget. **Verbale riunione** keeps revision 2 of the decision. Solid arrows are live links. Dotted arrows show the
revision they pin. The quote is at revision 2, while the decision still points
to revision 1. Click any box to see its current revision and last change.

Back in Documents, **Details** shows the impact of changing **Decisioni cucina**.
**Budget cucina** is affected directly, **Ordine lavori** and **Relazione lavori** in two
steps. **Verbale riunione** appears under **Pinned (not affected)**.

Now change the budget. Close Thread, select **Budget cucina** and click the row **importo =
"50000"** in Details: the field editor below takes it. Write 60000 and press **Set**. Before
anything is saved a question names what follows the budget: Ordine lavori and Relazione lavori.
**Set** makes revision 3. In **Relazione lavori** the link now says "live, now rev. 3"; in
**Contratto impresa** it still says "pinned, rev. 2", the revision with 50000, which stays in the
budget's History. A link leads to a document: the text of the report is not rewritten.

The demo is offline and uses synthetic documents saved to
`arm64/thread-demo-disk.img` (with a release: `mbos-demo-data.img` where you started it). Changes persist across launches. Run
`bash arm64/run.sh --thread-demo --fresh` to discard demo changes and reload the
original example. On your usual disk, try Thread on the guide's **Collegamenti**.

### ARM64 channel backpressure

ARM64 channel writes are bounded by the existing 64-message queue and 4 MiB per-process
unread-message budget, plus a 64 KiB unread budget for each recipient endpoint. Payloads
and transferred handles count toward that endpoint budget. When the recipient queue cannot
accept a message, a write returns `SHOULD_WAIT` and the writer's `WRITABLE` signal clears;
draining or closing the receiving endpoint releases queued capacity. An empty endpoint
accepts any message the ABI allows (up to 64 KiB of data and 16 handles), so a valid message
is never refused outright; at most one such message exceeds the budget. Writers should wait
for `WRITABLE` after `SHOULD_WAIT`, or close the connection when its peer is no longer usable,
rather than retrying in a busy loop. The Model Service stops reading a client whose reply does
not fit until the client reads again; `Changed` notices that do not fit are dropped, so a
client that falls behind should re-read the objects it shows. A revoked client's channels are
refused but keep the client's service slots until it closes them. These
limits bound retained IPC memory; they do not replace service authorization or transaction
checks. See [ADR-0021](adr/0021-arm64-model-service.md) for the service boundary and remaining
acceptance requirements.

## Documentation
- [Manifesto](MANIFESTO.md)
- [Architecture](ARCHITECTURE.md)
- [Metamodel](METAMODEL.md)
- [Requirements](REQUIREMENTS.md)
- [Use cases](USE_CASES.md)
- [ASOT Challenge Suite](ASOT_CHALLENGE_SUITE.md)
- [Roadmap](ROADMAP.md)
- [Security](SECURITY.md)
- [Prior art](PRIOR_ART.md)
- [ARM64 integration](ARM64_INTEGRATION.md)
- [ARM64-only decision](adr/0026-arm64-only.md)
- [Licensing](LICENSING.md)
- [Contributing](../CONTRIBUTING.md)
- [Release notes](RELEASE_NOTES.md) and [how a release is made](RELEASING.md)

MBOS does not claim SysML conformance or novelty of its individual mechanisms. Its research hypothesis is that integrating them into an operating environment yields measurable benefits.

The Linux profile (host CLI, boot appliance, web gateway) and the x86-64 native kernel were removed (ADR-0026). Their manual is in this file at git tag `linux-final`.
