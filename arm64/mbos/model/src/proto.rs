//! Client/service messages over a channel: `seq` (u32 LE, chosen by the client, echoed in
//! the reply; 0 marks an unsolicited [`Reply::Changed`]) then a tagged body. Identity is
//! never in a message: the service knows it from the channel the message came on.
//!
//! Texts up to [`MAX_TEXT`] travel in parts of at most [`CHUNK`] bytes, cut at character
//! boundaries ([`part`]): a read names the byte offset it continues from (revisions never
//! change, so the parts always fit together), and a long write sends [`Request::Append`]
//! parts that the `Create` or `Write` ending it completes. Any other request drops the
//! parts appended so far.
use alloc::string::String;
use alloc::vec::Vec;

use crate::agent::{self, What};
use crate::baseline::{self, Difference, End, Kind, Part};
use crate::bundle::{Past, Verdict};
use crate::codec::{Reader, Writer};
use crate::governance::Draft;
use crate::store::{Field, Stamp, decode_pairs, encode_pairs};
use crate::{Error, MAX_NAME};
use crate::{
    graph::Impact,
    semantic::{self, MAX_KEY, Properties, Reference},
    trace::{Edge, Relation},
};

/// Most bytes of text in one message.
pub const CHUNK: usize = 48 * 1024;

/// The longest prefix of `s[from..]` of at most [`CHUNK`] bytes that ends on a character
/// boundary (`from` must be one).
pub fn part(s: &str, from: usize) -> &str {
    let rest = &s[from..];
    let mut end = rest.len().min(CHUNK);
    while !rest.is_char_boundary(end) {
        end -= 1;
    }
    &rest[..end]
}

/// Most entries in one listing or history reply (the newest are kept).
pub const MAX_ENTRIES: usize = 256;
/// Most bytes of one encoded reply: below the kernel's 64 KiB message limit, which a reply
/// that does not fit would turn into a lost channel.
pub const MAX_REPLY: usize = 60 * 1024;

/// Drops the oldest entries until the listing fits in one reply ([`MAX_ENTRIES`] and
/// [`MAX_REPLY`]).
pub fn fit(v: &mut Vec<Entry>) {
    // seq, tag, count; each entry: id, rev, two length-prefixed strings, flags.
    let size = |e: &Entry| 8 + 8 + 4 + e.name.len() + 4 + e.collection.len() + 1;
    let (mut n, mut bytes) = (0, 9);
    for e in v.iter().rev() {
        if n == MAX_ENTRIES || bytes + size(e) > MAX_REPLY {
            break;
        }
        n += 1;
        bytes += size(e);
    }
    let skip = v.len() - n;
    v.drain(..skip);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    List,
    Trace {
        reference: Reference,
        incoming: bool,
    },
    Impact {
        id: u64,
    },
    ReadProperties {
        id: u64,
        rev: u64,
    },
    WriteProperties {
        id: u64,
        base: u64,
        properties: Properties,
    },
    /// Attenuate a delegated channel to one existing object, optionally read-only.
    DelegateObject {
        id: u64,
        write: bool,
    },
    PreviewText {
        id: u64,
        base: u64,
        text: String,
    },
    /// `rev` 0: the current revision; the text from byte `offset` on (a character boundary).
    Read {
        id: u64,
        rev: u64,
        offset: u32,
    },
    History {
        id: u64,
    },
    Create {
        name: String,
        text: String,
    },
    Write {
        id: u64,
        base: u64,
        text: String,
    },
    /// A new revision on `base` repeating the text of revision `rev`.
    Restore {
        id: u64,
        base: u64,
        rev: u64,
    },
    /// A new client channel for the same principal and grants, to hand to a program this
    /// client starts (the editor it opens a document in). Answered by [`Reply::Session`].
    Delegate,
    /// A new unscoped, read-only channel for the same principal and grants (ADR-0025): a
    /// viewer started with it can read what the caller can read and can write nothing.
    /// Refused to an object-scoped caller. Answered by [`Reply::Session`].
    DelegateRead,
    /// Renames, moves to a collection, trashes or puts back: answered by `Committed` with
    /// the (unchanged) current revision.
    Set {
        id: u64,
        field: Field,
    },
    /// The readable objects whose name or current text contains `query` (any case),
    /// answered by a `Listing`.
    Search {
        query: String,
    },
    /// A part of the text of the `Create` or `Write` that follows, which adds its own text
    /// after the parts. `offset` is the bytes appended before it: 0 starts a new text,
    /// any other value must equal them, else the parts are dropped (`Malformed`), so a
    /// part whose reply the client stopped waiting for cannot end up in a later text.
    /// Answered by `Staged`.
    Append {
        offset: u32,
        text: String,
    },
    /// Provenance for the very next request on this channel (like `Append`, dropped by
    /// any other): the user's `reason` ("" for none) and, for a `Create` that imports a
    /// file, the file's name (`source` "import:<name>"; "" otherwise). Time and the other
    /// sources are the service's own (ADR-0022). Answered by `Noted`.
    Note {
        source: String,
        reason: String,
    },
    /// Object `id` as it was at `time` (ns since the epoch, UTC): which revision was
    /// current, its name, and where its links led then. Answered by `AsOf`.
    AsOf {
        id: u64,
        time: u64,
    },
    /// Makes `id` a type, or a new revision of its definition (broad writers only).
    DefineSchema {
        id: u64,
        base: u64,
        schema: crate::schema::Schema,
    },
    /// Makes `id` an entity of type `binding` (pinned), or moves it to another revision
    /// of the same type, with all its fields (broad writers only).
    BindSchema {
        id: u64,
        base: u64,
        binding: Reference,
        properties: Properties,
    },
    /// The type definition of revision `rev` (0: latest) of `id`. Answered by `Schema`.
    ReadSchema {
        id: u64,
        rev: u64,
    },
    /// Like `Append`, for file content of any kind (ADR-0024): parts for `PutBytes`.
    AppendBytes {
        offset: u32,
        data: Vec<u8>,
    },
    /// The appended parts as file content: object `id` named `name` if `base` is 0 (`id`
    /// ignored: the next one), else its revision after `base` (`name` empty). Broad
    /// writers only. Answered by `Committed`.
    PutBytes {
        id: u64,
        base: u64,
        name: String,
    },
    /// Part of the file content of revision `rev` (0: latest) of `id`, from `offset`.
    /// Answered by `Bytes`.
    ReadBytes {
        id: u64,
        rev: u64,
        offset: u32,
    },
    /// How much of the journal is used. Answered by `Usage` (to an administrator only,
    /// once persons exist).
    Usage,
    /// The owner lets the person `to` read `id`, or also change it (`edit`). Answered by
    /// `Committed`.
    Share {
        id: u64,
        to: u32,
        edit: bool,
    },
    /// The owner withdraws `to`'s share of `id`. Answered by `Committed`.
    Unshare {
        id: u64,
        to: u32,
    },
    /// Who `id` is shared with (its owner only). Answered by `Shares`.
    Shares {
        id: u64,
    },
    /// The enabled persons (to choose whom to share with). Answered by `Accounts`.
    Accounts,
    /// An administrator adds a person. Answered by `Account`.
    AddAccount {
        name: String,
        password: String,
    },
    /// The caller's own new password. Answered by `Done`.
    ChangePassword {
        old: String,
        new: String,
    },
    /// The person this channel acts for. Answered by `Me`.
    WhoAmI,
    /// The owner makes `id` require approval (ADR-0028), or ends it: directly when no one
    /// else could approve (`Committed`), otherwise as a proposal (`Proposed`).
    Govern {
        id: u64,
        on: bool,
    },
    /// Whether `id` requires approval and, for who may change it, its pending proposals.
    /// Answered by `Proposals`.
    Proposals {
        id: u64,
    },
    /// Every pending proposal on an object the caller may change. Answered by `Waiting`.
    Waiting,
    /// One change of any parts of `id` that requires approval, as one proposal on revision
    /// `base` (ADR-0030). `draft` carries no content: `text` or `file` says that the
    /// appended parts are its new content. Answered by `Proposed`.
    Propose {
        id: u64,
        base: u64,
        draft: Draft,
        content: Staged,
    },
    /// Everything proposal `number` of `id` changes, for another approver, with the digest
    /// that approves exactly it. Answered by `Review`.
    ReviewProposal {
        id: u64,
        number: u64,
    },
    /// Part of the content the proposal would give the object, from `offset`. Answered by
    /// `Bytes` (`rev`: the revision it is based on).
    ProposedContent {
        id: u64,
        number: u64,
        offset: u32,
    },
    /// Approves the proposal exactly as reviewed. Answered by `Committed`; `Conflict` when
    /// anything at all changed since the review.
    ApproveProposal {
        id: u64,
        number: u64,
        digest: [u8; 32],
    },
    /// An approver refuses a pending proposal, or its proposer withdraws it. Answered by
    /// `Done`.
    RefuseProposal {
        id: u64,
        number: u64,
    },
    /// Makes the bundle (ADR-0032) of `chosen` and what they lead to, or of everything this
    /// person may read; [`Request::ExportPart`] then gets it.
    Export {
        chosen: Vec<u64>,
    },
    ExportPart {
        offset: u32,
    },
    /// A piece of a bundle to import, in order from offset 0. Held by the service, one for
    /// each person; nothing is recorded yet.
    ImportPart {
        offset: u32,
        data: Vec<u8>,
    },
    /// What importing it would do, after line `after`.
    PlanImport {
        after: u64,
    },
    /// Does exactly what the plan with `token` says: `Conflict` after any other change.
    Import {
        token: [u8; 32],
    },
    /// A new agent for this person: what it may read, and of what it may propose changes
    /// (ADR-0033).
    GrantAgent {
        name: String,
        objects: Vec<(u64, bool)>,
    },
    EndAgent {
        agent: u32,
    },
    /// This person's agents.
    Agents,
    /// A channel for a program that is to be `agent`: the reply carries it.
    DelegateAgent {
        agent: u32,
    },
    /// An agent's only way to act. Without `preview`: what the change would affect, and a
    /// token. With that token: the same change becomes a proposal, `Conflict` after any
    /// other change of the journal. An `effect` (receiver, message) comes without a draft.
    AgentPropose {
        id: u64,
        base: u64,
        draft: Draft,
        content: Staged,
        effect: Option<(String, String)>,
        reason: String,
        preview: Option<[u8; 32]>,
    },
    /// Effects this person approved that are not known to have been carried out.
    Effects,
    /// Begins (again) to carry out an approved effect: its key, receiver and message.
    /// `Conflict`: its document changed since, so it never will be.
    TakeEffect {
        id: u64,
        number: u64,
    },
    /// The receiver has it.
    EffectDone {
        id: u64,
        number: u64,
    },
    /// Every step of the proposals of the documents this person may change, newest first,
    /// after line `after`.
    Audit {
        after: u64,
    },
    /// Freezes everything the caller may read now, outside the trash, as a baseline named
    /// `name` (ADR-0029); `shared`: other persons see it too, each only what they may read.
    /// The reason comes from `Note`. Answered by `Baseline`.
    CreateBaseline {
        name: String,
        shared: bool,
    },
    /// The baselines the caller may see. Answered by `Baselines`.
    Baselines,
    /// The objects of a baseline after identity `after` (0: from the first). Answered by
    /// `BaselineObjects`.
    OpenBaseline {
        baseline: u64,
        after: u64,
    },
    /// Object `id` inside a baseline: its revision, its name and where its links led
    /// there. Answered by `AsOf` (`first` 0).
    AsOfBaseline {
        baseline: u64,
        id: u64,
    },
    /// What differs from baseline `from` to baseline `to` (0: the present), for objects
    /// after identity `after`. Answered by `Differences`.
    CompareBaselines {
        from: u64,
        to: u64,
        after: u64,
    },
    /// Each `(object, base)` gets a new revision repeating the one the baseline froze: all
    /// of them or none. Answered by `Done`.
    RestoreBaseline {
        baseline: u64,
        objects: Vec<(u64, u64)>,
    },
    /// The journal's bytes from `offset` (a backup; needs the backup grant). The journal
    /// only grows, so parts read against the `total` of the first reply fit together.
    Backup {
        offset: u64,
    },
    /// Replaces the whole journal with the backup file at `path` (needs the backup and write
    /// grants), after replaying it completely to the chain head `head` (the one the user
    /// was shown, so a file swapped meanwhile is refused). Allowed on a journal the service
    /// refuses to serve: it is the way back. Answered by `Restored`; the service then stops
    /// so it starts again from the restored journal, and every channel closes.
    ///
    /// A backup sealed with this installation's key needs nothing more; one from another
    /// needs its `recovery` key ("" otherwise): without it, `Conflict`.
    RestoreBackup {
        path: String,
        head: [u8; 32],
        recovery: String,
    },
    /// Reads the backup at `path` as [`Request::RestoreBackup`] would and replaces nothing.
    /// Answered by `Checked`.
    CheckBackup {
        path: String,
        recovery: String,
    },
}

/// What the parts appended before a [`Request::Propose`] are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Staged {
    /// No new content (and no parts).
    None,
    Text,
    File,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub id: u64,
    pub rev: u64,
    pub name: String,
    pub collection: String,
    pub trashed: bool,
    /// Its latest revision defines a type (ADR-0023).
    pub is_type: bool,
    /// Its latest revision is file content of any kind (ADR-0024).
    pub is_file: bool,
}

/// A link of a revision as it resolved at a past time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AsOfLink {
    pub key: String,
    pub id: u64,
    /// The pinned revision, or the target's revision current at that time (0: none yet).
    pub rev: u64,
    pub pinned: bool,
    /// The target's name at that time.
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevInfo {
    pub rev: u64,
    pub principal: u32,
    pub restored_from: u64,
    pub len: u32,
    /// None: written before ADR-0022 ("time not recorded").
    pub stamp: Option<Stamp>,
    /// Imported: what the bundle says about its making (ADR-0032).
    pub past: Option<Past>,
}

/// One line of an import's plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanItem {
    /// Its place in the plan, from 1.
    pub at: u64,
    pub baseline: bool,
    /// The document here belongs to someone else.
    pub theirs: bool,
    pub name: String,
    pub verdict: Verdict,
}

/// Drops the oldest revisions until a history fits in one reply.
pub fn fit_history(v: &mut Vec<RevInfo>) {
    let size = |h: &RevInfo| {
        8 + 4
            + 8
            + 4
            + 1
            + h.stamp
                .as_ref()
                .map_or(0, |t| 8 + 1 + 4 + t.source.len() + 4 + t.reason.len())
            + 1
            + h.past.as_ref().map_or(0, Past::size)
    };
    let (mut n, mut bytes) = (0, 4 + 1 + 8 + 4);
    for h in v.iter().rev() {
        if n == MAX_ENTRIES || bytes + size(h) > MAX_REPLY {
            break;
        }
        n += 1;
        bytes += size(h);
    }
    let skip = v.len() - n;
    v.drain(..skip);
}

/// A baseline as listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaselineInfo {
    pub id: u64,
    pub name: String,
    pub by: u32,
    /// The maker's name ("" without an account).
    pub maker: String,
    pub shared: bool,
    /// How many of its objects the caller may read.
    pub objects: u32,
    /// When it was made (0: no clock) and why.
    pub time: u64,
    pub reason: String,
    /// Imported: what the bundle says about its making (ADR-0032).
    pub past: Option<Past>,
}

fn encode_past(p: &Option<Past>, w: &mut Writer) {
    w.u8(p.is_some() as u8);
    if let Some(p) = p {
        p.encode(w);
    }
}

fn decode_past(r: &mut Reader) -> Result<Option<Past>, Error> {
    match r.u8()? {
        0 => Ok(None),
        1 => Past::decode(r).map(Some),
        _ => Err(Error::Malformed),
    }
}

/// An object as a baseline holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaselineObject {
    pub id: u64,
    pub rev: u64,
    /// Its current revision (what a restore takes as its base), and whether it is in the
    /// trash now.
    pub latest: u64,
    pub trashed: bool,
    /// Its current revision holds the same as `rev`: a restore would repeat it.
    pub same: bool,
    pub name: String,
    pub collection: String,
}

/// Takes items while they fit in one reply, with the key of the last one taken when more
/// remain (what the next request continues after), else 0.
pub fn page<T>(
    items: impl Iterator<Item = T>,
    key: impl Fn(&T) -> u64,
    size: impl Fn(&T) -> usize,
) -> (Vec<T>, u64) {
    let (mut v, mut bytes) = (Vec::new(), 32);
    for x in items {
        bytes += size(&x);
        if !v.is_empty() && (v.len() == MAX_ENTRIES || bytes > MAX_REPLY) {
            let last = v.last().map_or(0, &key);
            return (v, last);
        }
        v.push(x);
    }
    (v, 0)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Listing(Vec<Entry>),
    Trace(Vec<Edge>),
    Review(Review),
    Waiting(Vec<Pending>),
    Properties {
        rev: u64,
        properties: Properties,
        binding: Option<Reference>,
    },
    Impact(Vec<Impact>),
    /// `head` changes with every commit and tells nothing else.
    Preview {
        head: [u8; 32],
        impact: Vec<Impact>,
    },
    /// The part of revision `rev`'s text that starts at the requested offset; `total` is
    /// the text's whole length in bytes.
    Document {
        id: u64,
        rev: u64,
        latest: u64,
        name: String,
        total: u32,
        text: String,
    },
    History {
        id: u64,
        revisions: Vec<RevInfo>,
    },
    Committed {
        id: u64,
        rev: u64,
    },
    Failed(Error),
    /// Another client committed revision `rev` of `id` (sent only to readers of it).
    Changed {
        id: u64,
        rev: u64,
    },
    /// The message carries one handle: the new client channel.
    Session,
    /// The bytes appended so far.
    Staged {
        len: u32,
    },
    /// A `Note` is held for the next request.
    Noted,
    /// Up to `CHUNK` bytes of a revision's file content of `total` bytes.
    Bytes {
        rev: u64,
        total: u32,
        data: Vec<u8>,
    },
    /// The definition of a type revision (None: that revision is not a type).
    Schema {
        rev: u64,
        schema: Option<crate::schema::Schema>,
    },
    /// `rev` was current at the time asked (0: none: before `first`, the earliest dated
    /// record, 0 if there is none, or before the object existed); `name` its name then.
    AsOf {
        rev: u64,
        name: String,
        first: u64,
        links: Vec<AsOfLink>,
    },
    Usage {
        used: u64,
        limit: u64,
    },
    /// Up to [`CHUNK`] bytes of the journal from the requested offset; `total` its length.
    Backup {
        total: u64,
        bytes: Vec<u8>,
    },
    Restored {
        records: u64,
    },
    /// A complete backup: its chain head, records and documents, and whether it is sealed.
    Checked {
        head: [u8; 32],
        records: u64,
        objects: u64,
        sealed: bool,
    },
    /// `(person, name, edit)` for each share of the object.
    Shares(Vec<(u32, String, bool)>),
    /// `(person, name, administrator)` for each enabled account.
    Accounts(Vec<(u32, String, bool)>),
    Account {
        principal: u32,
    },
    Done,
    /// `principal` 0 and an empty name: no person (a journal without accounts).
    Me {
        principal: u32,
        name: String,
        admin: bool,
    },
    /// The change was recorded as proposal `proposal`, waiting for approval (ADR-0028).
    Proposed {
        proposal: u64,
    },
    Proposals {
        governed: bool,
        pending: Vec<Pending>,
    },
    /// The bundle is made: its size and seal.
    Exported {
        size: u32,
        seal: [u8; 32],
    },
    /// Whose bundle it says it is, from when, its seal, and what importing it does.
    /// `next`: ask again after this line (0: these are the last).
    Plan {
        token: [u8; 32],
        by: String,
        time: u64,
        seal: [u8; 32],
        items: Vec<PlanItem>,
        next: u64,
    },
    Agent {
        agent: u32,
    },
    Agents(Vec<AgentInfo>),
    Effects(Vec<EffectInfo>),
    Audit {
        items: Vec<AuditLine>,
        next: u64,
    },
    /// The new baseline's identity.
    Baseline {
        id: u64,
    },
    Baselines(Vec<BaselineInfo>),
    /// `next`: ask again after this identity (0: these are the last).
    BaselineObjects {
        objects: Vec<BaselineObject>,
        next: u64,
    },
    Differences {
        items: Vec<Difference>,
        next: u64,
    },
}

/// A pending proposal as listed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pending {
    pub id: u64,
    /// Its object's name now.
    pub object: String,
    pub number: u64,
    pub by: u32,
    /// The proposer's name.
    pub name: String,
    /// The revision it changes; 0: it proposes to stop requiring approval.
    pub base: u64,
    pub reason: String,
    /// The agent that proposed it for that person ("": the person did).
    pub agent: String,
    /// The caller may decide it (from Approvals); otherwise it is theirs to withdraw.
    pub decide: bool,
    /// Not a change of the object but an effect outside.
    pub effect: bool,
}

/// Everything a proposal changes, as its reviewer may see it. The text or file itself is
/// read with [`Request::ProposedContent`]; what is replaced, with the ordinary reads of
/// revision `base`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Review {
    pub base: u64,
    pub by: u32,
    pub reason: String,
    /// The revision it repeats (0: none).
    pub restores: u64,
    pub parts: Vec<Part>,
    /// Part of the change concerns something the reviewer may not see: it cannot be
    /// approved by them (ADR-0030).
    pub blind: bool,
    /// The content it would have is a file, not text.
    pub is_file: bool,
    /// Its name, collection and trash state now.
    pub was: (String, String, bool),
    /// The object as it would be.
    pub name: String,
    pub collection: String,
    pub trashed: bool,
    pub properties: Properties,
    pub binding: Option<Reference>,
    pub schema: Option<crate::schema::Schema>,
    /// What an approval must carry.
    pub digest: [u8; 32],
    /// What follows the object through live links, as the reviewer may see it: the nearest,
    /// when there are `more` than a review lists.
    pub impact: Vec<Impact>,
    pub more: bool,
    /// The agent that proposed it ("": a person did), and how many documents it was shown
    /// that the change affects.
    pub agent: String,
    pub affects: u32,
    /// What would be sent, and to whom, instead of a change.
    pub effect: Option<(String, String)>,
}

fn flag(b: u8) -> Result<bool, Error> {
    match b {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(Error::Malformed),
    }
}

const ERRORS: [Error; 6] = [
    Error::Malformed,
    Error::Denied,
    Error::Conflict,
    Error::Exhausted,
    Error::NotFound,
    Error::Unavailable,
];

impl Request {
    pub fn encode(&self, seq: u32) -> Vec<u8> {
        let mut w = Writer::default();
        w.u32(seq);
        match self {
            Request::List => w.u8(1),
            Request::Trace {
                reference,
                incoming,
            } => w
                .u8(14)
                .u64(reference.id)
                .u64(reference.revision)
                .u8(*incoming as u8),
            Request::Impact { id } => w.u8(15).u64(*id),
            Request::ReadProperties { id, rev } => w.u8(18).u64(*id).u64(*rev),
            Request::WriteProperties {
                id,
                base,
                properties,
            } => {
                w.u8(19).u64(*id).u64(*base);
                semantic::encode(properties, &mut w);
                &mut w
            }
            Request::PreviewText { id, base, text } => w.u8(16).u64(*id).u64(*base).str(text),
            Request::Read { id, rev, offset } => w.u8(2).u64(*id).u64(*rev).u32(*offset),
            Request::History { id } => w.u8(3).u64(*id),
            Request::Create { name, text } => w.u8(4).str(name).str(text),
            Request::Write { id, base, text } => w.u8(5).u64(*id).u64(*base).str(text),
            Request::Restore { id, base, rev } => w.u8(6).u64(*id).u64(*base).u64(*rev),
            Request::Delegate => w.u8(7),
            Request::DelegateRead => w.u8(31),
            Request::DelegateObject { id, write } => w.u8(17).u64(*id).u8(*write as u8),
            Request::Set { id, field } => {
                w.u8(8).u64(*id);
                field.encode(&mut w);
                &mut w
            }
            Request::Search { query } => w.u8(9).str(query),
            Request::Append { offset, text } => w.u8(10).u32(*offset).str(text),
            Request::Note { source, reason } => w.u8(23).str(source).str(reason),
            Request::AsOf { id, time } => w.u8(24).u64(*id).u64(*time),
            Request::DefineSchema { id, base, schema } => {
                w.u8(25).u64(*id).u64(*base);
                crate::schema::encode(schema, &mut w);
                &mut w
            }
            Request::BindSchema {
                id,
                base,
                binding,
                properties,
            } => {
                w.u8(26)
                    .u64(*id)
                    .u64(*base)
                    .u64(binding.id)
                    .u64(binding.revision);
                semantic::encode(properties, &mut w);
                &mut w
            }
            Request::ReadSchema { id, rev } => w.u8(27).u64(*id).u64(*rev),
            Request::AppendBytes { offset, data } => w.u8(28).u32(*offset).bytes(data),
            Request::PutBytes { id, base, name } => w.u8(29).u64(*id).u64(*base).str(name),
            Request::ReadBytes { id, rev, offset } => w.u8(30).u64(*id).u64(*rev).u32(*offset),
            Request::Usage => w.u8(11),
            Request::Share { id, to, edit } => w.u8(32).u64(*id).u32(*to).u8(*edit as u8),
            Request::Unshare { id, to } => w.u8(33).u64(*id).u32(*to),
            Request::Shares { id } => w.u8(34).u64(*id),
            Request::Accounts => w.u8(35),
            Request::AddAccount { name, password } => w.u8(36).str(name).str(password),
            Request::ChangePassword { old, new } => w.u8(37).str(old).str(new),
            Request::WhoAmI => w.u8(38),
            Request::Govern { id, on } => w.u8(39).u64(*id).u8(*on as u8),
            Request::Proposals { id } => w.u8(40).u64(*id),
            Request::Waiting => w.u8(48),
            Request::Propose {
                id,
                base,
                draft,
                content,
            } => {
                w.u8(49).u64(*id).u64(*base).u8(*content as u8);
                draft.encode(&mut w);
                &mut w
            }
            Request::ReviewProposal { id, number } => w.u8(50).u64(*id).u64(*number),
            Request::ProposedContent { id, number, offset } => {
                w.u8(51).u64(*id).u64(*number).u32(*offset)
            }
            Request::ApproveProposal { id, number, digest } => {
                w.u8(52).u64(*id).u64(*number).bytes(digest)
            }
            Request::RefuseProposal { id, number } => w.u8(53).u64(*id).u64(*number),
            Request::Export { chosen } => {
                w.u8(54).u32(chosen.len() as u32);
                for id in chosen {
                    w.u64(*id);
                }
                &mut w
            }
            Request::ExportPart { offset } => w.u8(55).u32(*offset),
            Request::ImportPart { offset, data } => w.u8(56).u32(*offset).bytes(data),
            Request::PlanImport { after } => w.u8(57).u64(*after),
            Request::Import { token } => w.u8(58).bytes(token),
            Request::GrantAgent { name, objects } => {
                w.u8(59).str(name);
                agent::encode_grants(objects, &mut w);
                &mut w
            }
            Request::EndAgent { agent } => w.u8(60).u32(*agent),
            Request::Agents => w.u8(61),
            Request::DelegateAgent { agent } => w.u8(62).u32(*agent),
            Request::AgentPropose {
                id,
                base,
                draft,
                content,
                effect,
                reason,
                preview,
            } => {
                w.u8(63).u64(*id).u64(*base).str(reason).u8(*content as u8);
                draft.encode(&mut w);
                w.u8(effect.is_some() as u8 | (preview.is_some() as u8) << 1);
                if let Some((to, message)) = effect {
                    w.str(to).str(message);
                }
                if let Some(p) = preview {
                    w.bytes(p);
                }
                &mut w
            }
            Request::Effects => w.u8(64),
            Request::TakeEffect { id, number } => w.u8(65).u64(*id).u64(*number),
            Request::EffectDone { id, number } => w.u8(66).u64(*id).u64(*number),
            Request::Audit { after } => w.u8(67).u64(*after),
            Request::CreateBaseline { name, shared } => w.u8(42).str(name).u8(*shared as u8),
            Request::Baselines => w.u8(43),
            Request::OpenBaseline { baseline, after } => w.u8(44).u64(*baseline).u64(*after),
            Request::AsOfBaseline { baseline, id } => w.u8(45).u64(*baseline).u64(*id),
            Request::CompareBaselines { from, to, after } => {
                w.u8(46).u64(*from).u64(*to).u64(*after)
            }
            Request::RestoreBaseline { baseline, objects } => {
                w.u8(47).u64(*baseline);
                encode_pairs(objects, &mut w);
                &mut w
            }
            Request::Backup { offset } => w.u8(12).u64(*offset),
            Request::RestoreBackup {
                path,
                head,
                recovery,
            } => w.u8(13).str(path).bytes(head).str(recovery),
            Request::CheckBackup { path, recovery } => w.u8(68).str(path).str(recovery),
        };
        w.0
    }

    pub fn decode(b: &[u8]) -> Result<(u32, Request), Error> {
        let mut r = Reader(b);
        let seq = r.u32()?;
        let req = match r.u8()? {
            1 => Request::List,
            14 => Request::Trace {
                reference: Reference {
                    id: r.u64()?,
                    revision: r.u64()?,
                },
                incoming: match r.u8()? {
                    0 => false,
                    1 => true,
                    _ => return Err(Error::Malformed),
                },
            },
            15 => Request::Impact { id: r.u64()? },
            18 => Request::ReadProperties {
                id: r.u64()?,
                rev: r.u64()?,
            },
            19 => Request::WriteProperties {
                id: r.u64()?,
                base: r.u64()?,
                properties: semantic::decode(&mut r)?,
            },
            16 => Request::PreviewText {
                id: r.u64()?,
                base: r.u64()?,
                text: r.str(CHUNK)?,
            },
            2 => Request::Read {
                id: r.u64()?,
                rev: r.u64()?,
                offset: r.u32()?,
            },
            3 => Request::History { id: r.u64()? },
            4 => Request::Create {
                name: r.str(MAX_NAME)?,
                text: r.str(CHUNK)?,
            },
            5 => Request::Write {
                id: r.u64()?,
                base: r.u64()?,
                text: r.str(CHUNK)?,
            },
            6 => Request::Restore {
                id: r.u64()?,
                base: r.u64()?,
                rev: r.u64()?,
            },
            7 => Request::Delegate,
            31 => Request::DelegateRead,
            17 => Request::DelegateObject {
                id: r.u64()?,
                write: match r.u8()? {
                    0 => false,
                    1 => true,
                    _ => return Err(Error::Malformed),
                },
            },
            8 => Request::Set {
                id: r.u64()?,
                field: Field::decode(&mut r)?,
            },
            9 => Request::Search {
                query: r.str(MAX_NAME)?,
            },
            10 => Request::Append {
                offset: r.u32()?,
                text: r.str(CHUNK)?,
            },
            23 => Request::Note {
                source: r.str(MAX_NAME)?,
                reason: r.str(MAX_NAME)?,
            },
            24 => Request::AsOf {
                id: r.u64()?,
                time: r.u64()?,
            },
            25 => Request::DefineSchema {
                id: r.u64()?,
                base: r.u64()?,
                schema: crate::schema::decode(&mut r)?,
            },
            26 => Request::BindSchema {
                id: r.u64()?,
                base: r.u64()?,
                binding: Reference {
                    id: r.u64()?,
                    revision: r.u64()?,
                },
                properties: semantic::decode(&mut r)?,
            },
            27 => Request::ReadSchema {
                id: r.u64()?,
                rev: r.u64()?,
            },
            28 => Request::AppendBytes {
                offset: r.u32()?,
                data: r.bytes(CHUNK)?.into(),
            },
            29 => Request::PutBytes {
                id: r.u64()?,
                base: r.u64()?,
                name: r.str(MAX_NAME)?,
            },
            30 => Request::ReadBytes {
                id: r.u64()?,
                rev: r.u64()?,
                offset: r.u32()?,
            },
            11 => Request::Usage,
            32 => Request::Share {
                id: r.u64()?,
                to: r.u32()?,
                edit: flag(r.u8()?)?,
            },
            33 => Request::Unshare {
                id: r.u64()?,
                to: r.u32()?,
            },
            34 => Request::Shares { id: r.u64()? },
            35 => Request::Accounts,
            36 => Request::AddAccount {
                name: r.str(crate::acl::MAX_PERSON)?,
                password: r.str(crate::password::MAX_PASSWORD)?,
            },
            37 => Request::ChangePassword {
                old: r.str(crate::password::MAX_PASSWORD)?,
                new: r.str(crate::password::MAX_PASSWORD)?,
            },
            38 => Request::WhoAmI,
            39 => Request::Govern {
                id: r.u64()?,
                on: flag(r.u8()?)?,
            },
            40 => Request::Proposals { id: r.u64()? },
            48 => Request::Waiting,
            49 => {
                let (id, base) = (r.u64()?, r.u64()?);
                let (draft, content) = decode_draft(&mut r)?;
                Request::Propose {
                    id,
                    base,
                    draft,
                    content,
                }
            }
            50 => Request::ReviewProposal {
                id: r.u64()?,
                number: r.u64()?,
            },
            51 => Request::ProposedContent {
                id: r.u64()?,
                number: r.u64()?,
                offset: r.u32()?,
            },
            52 => Request::ApproveProposal {
                id: r.u64()?,
                number: r.u64()?,
                digest: r.bytes(32)?.try_into().map_err(|_| Error::Malformed)?,
            },
            53 => Request::RefuseProposal {
                id: r.u64()?,
                number: r.u64()?,
            },
            54 => Request::Export {
                chosen: {
                    let n = r.u32()? as usize;
                    if n > MAX_ENTRIES {
                        return Err(Error::Malformed);
                    }
                    (0..n).map(|_| r.u64()).collect::<Result<_, _>>()?
                },
            },
            55 => Request::ExportPart { offset: r.u32()? },
            56 => Request::ImportPart {
                offset: r.u32()?,
                data: r.bytes(CHUNK)?.into(),
            },
            57 => Request::PlanImport { after: r.u64()? },
            58 => Request::Import {
                token: r.bytes(32)?.try_into().map_err(|_| Error::Malformed)?,
            },
            59 => Request::GrantAgent {
                name: r.str(MAX_NAME)?,
                objects: agent::decode_grants(&mut r)?,
            },
            60 => Request::EndAgent { agent: r.u32()? },
            61 => Request::Agents,
            62 => Request::DelegateAgent { agent: r.u32()? },
            63 => {
                let (id, base, reason) = (r.u64()?, r.u64()?, r.str(MAX_NAME)?);
                let (draft, content) = decode_draft(&mut r)?;
                let flags = r.u8()?;
                if flags > 3 {
                    return Err(Error::Malformed);
                }
                let effect = if flags & 1 != 0 {
                    Some((r.str(MAX_NAME)?, r.str(agent::MAX_MESSAGE)?))
                } else {
                    None
                };
                let preview = if flags & 2 != 0 {
                    Some(r.bytes(32)?.try_into().map_err(|_| Error::Malformed)?)
                } else {
                    None
                };
                Request::AgentPropose {
                    id,
                    base,
                    draft,
                    content,
                    effect,
                    reason,
                    preview,
                }
            }
            64 => Request::Effects,
            65 => Request::TakeEffect {
                id: r.u64()?,
                number: r.u64()?,
            },
            66 => Request::EffectDone {
                id: r.u64()?,
                number: r.u64()?,
            },
            67 => Request::Audit { after: r.u64()? },
            68 => Request::CheckBackup {
                path: r.str(crate::MAX_PATH)?,
                recovery: r.str(MAX_NAME)?,
            },
            42 => Request::CreateBaseline {
                name: r.str(MAX_NAME)?,
                shared: flag(r.u8()?)?,
            },
            43 => Request::Baselines,
            44 => Request::OpenBaseline {
                baseline: r.u64()?,
                after: r.u64()?,
            },
            45 => Request::AsOfBaseline {
                baseline: r.u64()?,
                id: r.u64()?,
            },
            46 => Request::CompareBaselines {
                from: r.u64()?,
                to: r.u64()?,
                after: r.u64()?,
            },
            47 => Request::RestoreBaseline {
                baseline: r.u64()?,
                objects: decode_pairs(&mut r, baseline::MAX_RESTORE)?,
            },
            12 => Request::Backup { offset: r.u64()? },
            13 => Request::RestoreBackup {
                path: r.str(crate::MAX_PATH)?,
                head: r.bytes(32)?.try_into().map_err(|_| Error::Malformed)?,
                recovery: r.str(MAX_NAME)?,
            },
            _ => return Err(Error::Malformed),
        };
        r.end()?;
        if seq == 0 {
            return Err(Error::Malformed);
        }
        Ok((seq, req))
    }
}

fn encode_impact(w: &mut Writer, impact: &[Impact]) {
    w.u32(impact.len() as u32);
    for e in impact {
        w.u64(e.id).u64(e.distance as u64);
    }
}
fn decode_impact(r: &mut Reader) -> Result<Vec<Impact>, Error> {
    let n = r.u32()? as usize;
    if n > MAX_ENTRIES {
        return Err(Error::Malformed);
    }
    let mut impact = Vec::with_capacity(n);
    for _ in 0..n {
        let id = r.u64()?;
        let distance = usize::try_from(r.u64()?).map_err(|_| Error::Malformed)?;
        if id == 0 || distance == 0 {
            return Err(Error::Malformed);
        }
        impact.push(Impact { id, distance });
    }
    Ok(impact)
}

fn encode_end(w: &mut Writer, e: &Option<End>) {
    match e {
        None => w.u8(0),
        Some(e) => w.u8(1 + e.pinned as u8).u64(e.id).u64(e.rev),
    };
}
fn decode_end(r: &mut Reader) -> Result<Option<End>, Error> {
    let pinned = match r.u8()? {
        0 => return Ok(None),
        k @ (1 | 2) => k == 2,
        _ => return Err(Error::Malformed),
    };
    Ok(Some(End {
        pinned,
        id: r.u64()?,
        rev: r.u64()?,
    }))
}

fn encode_binding(w: &mut Writer, b: &Option<Reference>) {
    match b {
        Some(b) => w.u8(1).u64(b.id).u64(b.revision),
        None => w.u8(0),
    };
}
fn decode_binding(r: &mut Reader) -> Result<Option<Reference>, Error> {
    Ok(if flag(r.u8()?)? {
        Some(Reference {
            id: r.u64()?,
            revision: r.u64()?,
        })
    } else {
        None
    })
}

fn encode_schema(w: &mut Writer, s: &Option<crate::schema::Schema>) {
    w.u8(s.is_some() as u8);
    if let Some(s) = s {
        crate::schema::encode(s, w);
    }
}
fn decode_schema(r: &mut Reader) -> Result<Option<crate::schema::Schema>, Error> {
    Ok(if flag(r.u8()?)? {
        Some(crate::schema::decode(r)?)
    } else {
        None
    })
}

/// A draft and what the staged parts are to it.
fn decode_draft(r: &mut Reader) -> Result<(Draft, Staged), Error> {
    let content = match r.u8()? {
        0 => Staged::None,
        1 => Staged::Text,
        2 => Staged::File,
        _ => return Err(Error::Malformed),
    };
    let draft = Draft::decode(r)?;
    if draft.content.is_some() {
        return Err(Error::Malformed);
    }
    Ok((draft, content))
}

/// One person's grant to an agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentInfo {
    pub agent: u32,
    pub name: String,
    pub ended: bool,
    pub objects: Vec<(u64, bool)>,
}

/// An approved effect: not known to have been carried out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectInfo {
    pub id: u64,
    pub number: u64,
    /// The same every time it is tried: what makes trying again safe.
    pub key: [u8; 16],
    pub to: String,
    pub message: String,
}

/// One step in the life of a proposal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditLine {
    /// Its place in the answer, from 1.
    pub at: u64,
    pub time: u64,
    pub id: u64,
    pub object: String,
    pub number: u64,
    pub what: What,
    /// Who did it, by name.
    pub who: String,
    /// The agent that proposed it ("": a person did).
    pub agent: String,
    pub reason: String,
}

fn encode_effect(e: &EffectInfo, w: &mut Writer) {
    w.u64(e.id)
        .u64(e.number)
        .bytes(&e.key)
        .str(&e.to)
        .str(&e.message);
}

fn decode_effect(r: &mut Reader) -> Result<EffectInfo, Error> {
    Ok(EffectInfo {
        id: r.u64()?,
        number: r.u64()?,
        key: r.bytes(16)?.try_into().map_err(|_| Error::Malformed)?,
        to: r.str(MAX_NAME)?,
        message: r.str(agent::MAX_MESSAGE)?,
    })
}

fn encode_pending(w: &mut Writer, v: &[Pending]) {
    w.u32(v.len() as u32);
    for p in v {
        w.u64(p.id)
            .str(&p.object)
            .u64(p.number)
            .u32(p.by)
            .str(&p.name)
            .u64(p.base)
            .str(&p.reason)
            .str(&p.agent)
            .u8(p.decide as u8 | (p.effect as u8) << 1);
    }
}
fn decode_pending(r: &mut Reader) -> Result<Vec<Pending>, Error> {
    let n = r.u32()? as usize;
    if n > crate::governance::MAX_PENDING {
        return Err(Error::Malformed);
    }
    (0..n)
        .map(|_| {
            Ok(Pending {
                id: r.u64()?,
                object: r.str(MAX_NAME)?,
                number: r.u64()?,
                by: r.u32()?,
                name: r.str(crate::acl::MAX_PERSON)?,
                base: r.u64()?,
                reason: r.str(MAX_NAME)?,
                agent: r.str(MAX_NAME)?,
                decide: false,
                effect: false,
            })
            .and_then(|p: Pending| match r.u8()? {
                f @ 0..=3 => Ok(Pending {
                    decide: f & 1 != 0,
                    effect: f & 2 != 0,
                    ..p
                }),
                _ => Err(Error::Malformed),
            })
        })
        .collect()
}

/// Most aspects of one object that can differ: its fields on both sides (each a link and a
/// plain value at most) and the six fixed ones.
const MAX_PARTS: usize = 4 * semantic::MAX_PROPERTIES + 6;

fn encode_parts(w: &mut Writer, parts: &[Part]) {
    w.u32(parts.len() as u32);
    for p in parts {
        match p {
            Part::Text => w.u8(1),
            Part::File => w.u8(2),
            Part::Type => w.u8(3),
            Part::Definition => w.u8(4),
            Part::Name => w.u8(5),
            Part::Collection => w.u8(6),
            Part::Field(key) => w.u8(7).str(key),
            Part::Link { key, before, after } => {
                w.u8(8).str(key);
                encode_end(w, before);
                encode_end(w, after);
                &mut *w
            }
        };
    }
}
fn decode_parts(r: &mut Reader) -> Result<Vec<Part>, Error> {
    let n = r.u32()? as usize;
    if n > MAX_PARTS {
        return Err(Error::Malformed);
    }
    (0..n)
        .map(|_| {
            Ok(match r.u8()? {
                1 => Part::Text,
                2 => Part::File,
                3 => Part::Type,
                4 => Part::Definition,
                5 => Part::Name,
                6 => Part::Collection,
                7 => Part::Field(r.str(MAX_KEY)?),
                8 => Part::Link {
                    key: r.str(MAX_KEY)?,
                    before: decode_end(r)?,
                    after: decode_end(r)?,
                },
                _ => return Err(Error::Malformed),
            })
        })
        .collect()
}

const KINDS: [Kind; 4] = [Kind::Added, Kind::Removed, Kind::Changed, Kind::Follows];

/// The encoded size of a difference (for [`page`]).
pub fn difference_size(d: &Difference) -> usize {
    let part = |p: &Part| match p {
        Part::Field(k) => 5 + k.len(),
        Part::Link { key, .. } => 5 + key.len() + 2 * 17,
        _ => 1,
    };
    8 + 1 + 8 + 8 + 4 + d.name.len() + 4 + d.parts.iter().map(part).sum::<usize>()
}

/// The encoded size of a baseline's object (for [`page`]).
pub fn object_size(o: &BaselineObject) -> usize {
    8 + 8 + 8 + 1 + 4 + o.name.len() + 4 + o.collection.len()
}

impl Reply {
    pub fn encode(&self, seq: u32) -> Vec<u8> {
        let mut w = Writer::default();
        w.u32(seq);
        match self {
            Reply::Review(v) => {
                w.u8(32)
                    .u64(v.base)
                    .u32(v.by)
                    .str(&v.reason)
                    .u64(v.restores)
                    .u8(v.blind as u8
                        | (v.trashed as u8) << 1
                        | (v.is_file as u8) << 2
                        | (v.was.2 as u8) << 3
                        | (v.more as u8) << 4)
                    .str(&v.was.0)
                    .str(&v.was.1)
                    .str(&v.name)
                    .str(&v.collection)
                    .bytes(&v.digest);
                encode_parts(&mut w, &v.parts);
                semantic::encode(&v.properties, &mut w);
                encode_binding(&mut w, &v.binding);
                encode_schema(&mut w, &v.schema);
                encode_impact(&mut w, &v.impact);
                w.str(&v.agent).u32(v.affects).u8(v.effect.is_some() as u8);
                if let Some((to, message)) = &v.effect {
                    w.str(to).str(message);
                }
            }
            Reply::Agent { agent } => {
                w.u8(36).u32(*agent);
            }
            Reply::Agents(v) => {
                w.u8(37).u32(v.len() as u32);
                for a in v {
                    let grants = &a.objects;
                    w.u32(a.agent).str(&a.name).u8(a.ended as u8);
                    agent::encode_grants(grants, &mut w);
                }
            }
            Reply::Effects(v) => {
                w.u8(38).u32(v.len() as u32);
                for e in v {
                    encode_effect(e, &mut w);
                }
            }
            Reply::Audit { items, next } => {
                w.u8(39).u64(*next).u32(items.len() as u32);
                for i in items {
                    w.u64(i.at)
                        .u64(i.time)
                        .u64(i.id)
                        .str(&i.object)
                        .u64(i.number)
                        .u8(i.what as u8)
                        .str(&i.who)
                        .str(&i.agent)
                        .str(&i.reason);
                }
            }
            Reply::Exported { size, seal } => {
                w.u8(34).u32(*size).bytes(seal);
            }
            Reply::Plan {
                token,
                by,
                time,
                seal,
                items,
                next,
            } => {
                w.u8(35)
                    .bytes(token)
                    .str(by)
                    .u64(*time)
                    .bytes(seal)
                    .u64(*next)
                    .u32(items.len() as u32);
                for i in items {
                    w.u64(i.at)
                        .u8(i.baseline as u8 | (i.theirs as u8) << 1)
                        .str(&i.name);
                    i.verdict.encode(&mut w);
                }
            }
            Reply::Waiting(v) => {
                w.u8(33);
                encode_pending(&mut w, v);
            }
            Reply::Trace(edges) => {
                w.u8(12).u32(edges.len() as u32);
                for e in edges {
                    w.u64(e.source.id)
                        .u64(e.source.revision)
                        .u64(e.target.id)
                        .u64(e.target.revision)
                        .u64(e.resolved_revision)
                        .u32(e.principal);
                    match &e.relation {
                        Relation::Property(key) => w.u8(1).str(key),
                        Relation::Schema => w.u8(2),
                        Relation::RestoredFrom => w.u8(3),
                    };
                }
            }
            Reply::Properties {
                rev,
                properties,
                binding,
            } => {
                w.u8(15).u64(*rev);
                encode_binding(&mut w, binding);
                semantic::encode(properties, &mut w);
            }
            Reply::Impact(impact) => {
                w.u8(13);
                encode_impact(&mut w, impact);
            }
            Reply::Preview { head, impact } => {
                w.u8(14).bytes(head);
                encode_impact(&mut w, impact);
            }
            Reply::Listing(v) => {
                w.u8(1).u32(v.len() as u32);
                for e in v {
                    w.u64(e.id)
                        .u64(e.rev)
                        .str(&e.name)
                        .str(&e.collection)
                        .u8(e.trashed as u8 | (e.is_type as u8) << 1 | (e.is_file as u8) << 2);
                }
            }
            Reply::Document {
                id,
                rev,
                latest,
                name,
                total,
                text,
            } => {
                w.u8(2)
                    .u64(*id)
                    .u64(*rev)
                    .u64(*latest)
                    .str(name)
                    .u32(*total)
                    .str(text);
            }
            Reply::History { id, revisions } => {
                w.u8(3).u64(*id).u32(revisions.len() as u32);
                for h in revisions {
                    w.u64(h.rev)
                        .u32(h.principal)
                        .u64(h.restored_from)
                        .u32(h.len);
                    match &h.stamp {
                        Some(t) => {
                            w.u8(1);
                            t.encode(&mut w);
                        }
                        None => {
                            w.u8(0);
                        }
                    }
                    encode_past(&h.past, &mut w);
                }
            }
            Reply::Committed { id, rev } => {
                w.u8(4).u64(*id).u64(*rev);
            }
            Reply::Failed(e) => {
                w.u8(5)
                    .u8(ERRORS.iter().position(|x| x == e).unwrap_or(0) as u8);
            }
            Reply::Changed { id, rev } => {
                w.u8(6).u64(*id).u64(*rev);
            }
            Reply::Session => {
                w.u8(7);
            }
            Reply::Staged { len } => {
                w.u8(8).u32(*len);
            }
            Reply::Noted => {
                w.u8(17);
            }
            Reply::Bytes { rev, total, data } => {
                w.u8(20).u64(*rev).u32(*total).bytes(data);
            }
            Reply::Schema { rev, schema } => {
                w.u8(19).u64(*rev);
                encode_schema(&mut w, schema);
            }
            Reply::AsOf {
                rev,
                name,
                first,
                links,
            } => {
                w.u8(18)
                    .u64(*rev)
                    .str(name)
                    .u64(*first)
                    .u32(links.len() as u32);
                for l in links {
                    w.str(&l.key)
                        .u64(l.id)
                        .u64(l.rev)
                        .u8(l.pinned as u8)
                        .str(&l.name);
                }
            }
            Reply::Usage { used, limit } => {
                w.u8(9).u64(*used).u64(*limit);
            }
            Reply::Backup { total, bytes } => {
                w.u8(10).u64(*total).bytes(bytes);
            }
            Reply::Restored { records } => {
                w.u8(11).u64(*records);
            }
            Reply::Checked {
                head,
                records,
                objects,
                sealed,
            } => {
                w.u8(40)
                    .bytes(head)
                    .u64(*records)
                    .u64(*objects)
                    .u8(*sealed as u8);
            }
            Reply::Shares(v) | Reply::Accounts(v) => {
                w.u8(if matches!(self, Reply::Shares(_)) {
                    21
                } else {
                    22
                });
                w.u32(v.len() as u32);
                for (p, name, b) in v {
                    w.u32(*p).str(name).u8(*b as u8);
                }
            }
            Reply::Account { principal } => {
                w.u8(23).u32(*principal);
            }
            Reply::Done => {
                w.u8(24);
            }
            Reply::Me {
                principal,
                name,
                admin,
            } => {
                w.u8(25).u32(*principal).str(name).u8(*admin as u8);
            }
            Reply::Proposed { proposal } => {
                w.u8(26).u64(*proposal);
            }
            Reply::Baseline { id } => {
                w.u8(28).u64(*id);
            }
            Reply::Baselines(v) => {
                w.u8(29).u32(v.len() as u32);
                for b in v {
                    w.u64(b.id)
                        .str(&b.name)
                        .u32(b.by)
                        .str(&b.maker)
                        .u8(b.shared as u8)
                        .u32(b.objects)
                        .u64(b.time)
                        .str(&b.reason);
                    encode_past(&b.past, &mut w);
                }
            }
            Reply::BaselineObjects { objects, next } => {
                w.u8(30).u64(*next).u32(objects.len() as u32);
                for o in objects {
                    w.u64(o.id)
                        .u64(o.rev)
                        .u64(o.latest)
                        .u8(o.trashed as u8 | (o.same as u8) << 1)
                        .str(&o.name)
                        .str(&o.collection);
                }
            }
            Reply::Differences { items, next } => {
                w.u8(31).u64(*next).u32(items.len() as u32);
                for d in items {
                    w.u64(d.id)
                        .u8(KINDS.iter().position(|k| *k == d.kind).unwrap_or(0) as u8)
                        .u64(d.before)
                        .u64(d.after)
                        .str(&d.name);
                    encode_parts(&mut w, &d.parts);
                }
            }
            Reply::Proposals { governed, pending } => {
                w.u8(27).u8(*governed as u8);
                encode_pending(&mut w, pending);
            }
        }
        w.0
    }

    pub fn decode(b: &[u8]) -> Result<(u32, Reply), Error> {
        let mut r = Reader(b);
        let seq = r.u32()?;
        let count = |r: &mut Reader| -> Result<usize, Error> {
            let n = r.u32()? as usize;
            if n > MAX_ENTRIES {
                Err(Error::Malformed)
            } else {
                Ok(n)
            }
        };
        let reply = match r.u8()? {
            1 => {
                let n = count(&mut r)?;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(Entry {
                        id: r.u64()?,
                        rev: r.u64()?,
                        name: r.str(MAX_NAME)?,
                        collection: r.str(MAX_NAME)?,
                        ..match r.u8()? {
                            f @ 0..=7 => Entry {
                                trashed: f & 1 != 0,
                                is_type: f & 2 != 0,
                                is_file: f & 4 != 0,
                                ..Entry::default()
                            },
                            _ => return Err(Error::Malformed),
                        }
                    });
                }
                Reply::Listing(v)
            }
            2 => Reply::Document {
                id: r.u64()?,
                rev: r.u64()?,
                latest: r.u64()?,
                name: r.str(MAX_NAME)?,
                total: r.u32()?,
                text: r.str(CHUNK)?,
            },
            3 => {
                let id = r.u64()?;
                let n = count(&mut r)?;
                let mut revisions = Vec::with_capacity(n);
                for _ in 0..n {
                    revisions.push(RevInfo {
                        rev: r.u64()?,
                        principal: r.u32()?,
                        restored_from: r.u64()?,
                        len: r.u32()?,
                        stamp: match r.u8()? {
                            0 => None,
                            1 => Some(Stamp::decode(&mut r)?),
                            _ => return Err(Error::Malformed),
                        },
                        past: decode_past(&mut r)?,
                    });
                }
                Reply::History { id, revisions }
            }
            4 => Reply::Committed {
                id: r.u64()?,
                rev: r.u64()?,
            },
            5 => Reply::Failed(*ERRORS.get(r.u8()? as usize).ok_or(Error::Malformed)?),
            6 => Reply::Changed {
                id: r.u64()?,
                rev: r.u64()?,
            },
            7 => Reply::Session,
            8 => Reply::Staged { len: r.u32()? },
            17 => Reply::Noted,
            20 => Reply::Bytes {
                rev: r.u64()?,
                total: r.u32()?,
                data: r.bytes(CHUNK)?.into(),
            },
            19 => Reply::Schema {
                rev: r.u64()?,
                schema: decode_schema(&mut r)?,
            },
            18 => {
                let (rev, name, first) = (r.u64()?, r.str(MAX_NAME)?, r.u64()?);
                let n = r.u32()? as usize;
                if n > semantic::MAX_PROPERTIES {
                    return Err(Error::Malformed);
                }
                let mut links = Vec::with_capacity(n);
                for _ in 0..n {
                    links.push(AsOfLink {
                        key: r.str(MAX_KEY)?,
                        id: r.u64()?,
                        rev: r.u64()?,
                        pinned: match r.u8()? {
                            0 => false,
                            1 => true,
                            _ => return Err(Error::Malformed),
                        },
                        name: r.str(MAX_NAME)?,
                    });
                }
                Reply::AsOf {
                    rev,
                    name,
                    first,
                    links,
                }
            }
            9 => Reply::Usage {
                used: r.u64()?,
                limit: r.u64()?,
            },
            10 => Reply::Backup {
                total: r.u64()?,
                bytes: r.bytes(CHUNK)?.into(),
            },
            11 => Reply::Restored { records: r.u64()? },
            40 => Reply::Checked {
                head: r.bytes(32)?.try_into().map_err(|_| Error::Malformed)?,
                records: r.u64()?,
                objects: r.u64()?,
                sealed: flag(r.u8()?)?,
            },
            kind @ (21 | 22) => {
                let n = count(&mut r)?;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push((r.u32()?, r.str(crate::acl::MAX_PERSON)?, flag(r.u8()?)?));
                }
                if kind == 21 {
                    Reply::Shares(v)
                } else {
                    Reply::Accounts(v)
                }
            }
            23 => Reply::Account {
                principal: r.u32()?,
            },
            24 => Reply::Done,
            25 => Reply::Me {
                principal: r.u32()?,
                name: r.str(crate::acl::MAX_PERSON)?,
                admin: flag(r.u8()?)?,
            },
            26 => Reply::Proposed { proposal: r.u64()? },
            28 => Reply::Baseline { id: r.u64()? },
            29 => {
                let n = count(&mut r)?;
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(BaselineInfo {
                        id: r.u64()?,
                        name: r.str(MAX_NAME)?,
                        by: r.u32()?,
                        maker: r.str(crate::acl::MAX_PERSON)?,
                        shared: flag(r.u8()?)?,
                        objects: r.u32()?,
                        time: r.u64()?,
                        reason: r.str(MAX_NAME)?,
                        past: decode_past(&mut r)?,
                    });
                }
                Reply::Baselines(v)
            }
            30 => {
                let next = r.u64()?;
                let n = count(&mut r)?;
                let mut objects = Vec::with_capacity(n);
                for _ in 0..n {
                    let (id, rev, latest, flags) = (r.u64()?, r.u64()?, r.u64()?, r.u8()?);
                    if flags > 3 {
                        return Err(Error::Malformed);
                    }
                    objects.push(BaselineObject {
                        id,
                        rev,
                        latest,
                        trashed: flags & 1 != 0,
                        same: flags & 2 != 0,
                        name: r.str(MAX_NAME)?,
                        collection: r.str(MAX_NAME)?,
                    });
                }
                Reply::BaselineObjects { objects, next }
            }
            31 => {
                let next = r.u64()?;
                let n = count(&mut r)?;
                let mut items = Vec::with_capacity(n);
                for _ in 0..n {
                    items.push(Difference {
                        id: r.u64()?,
                        kind: *KINDS.get(r.u8()? as usize).ok_or(Error::Malformed)?,
                        before: r.u64()?,
                        after: r.u64()?,
                        name: r.str(MAX_NAME)?,
                        parts: decode_parts(&mut r)?,
                    });
                }
                Reply::Differences { items, next }
            }
            27 => Reply::Proposals {
                governed: flag(r.u8()?)?,
                pending: decode_pending(&mut r)?,
            },
            32 => {
                let (base, by, reason) = (r.u64()?, r.u32()?, r.str(MAX_NAME)?);
                let (restores, flags) = (r.u64()?, r.u8()?);
                if flags > 31 {
                    return Err(Error::Malformed);
                }
                Reply::Review(Review {
                    base,
                    by,
                    reason,
                    restores,
                    blind: flags & 1 != 0,
                    trashed: flags & 2 != 0,
                    is_file: flags & 4 != 0,
                    more: flags & 16 != 0,
                    was: (r.str(MAX_NAME)?, r.str(MAX_NAME)?, flags & 8 != 0),
                    name: r.str(MAX_NAME)?,
                    collection: r.str(MAX_NAME)?,
                    digest: r.bytes(32)?.try_into().map_err(|_| Error::Malformed)?,
                    parts: decode_parts(&mut r)?,
                    properties: semantic::decode(&mut r)?,
                    binding: decode_binding(&mut r)?,
                    schema: decode_schema(&mut r)?,
                    impact: decode_impact(&mut r)?,
                    agent: r.str(MAX_NAME)?,
                    affects: r.u32()?,
                    effect: match r.u8()? {
                        0 => None,
                        1 => Some((r.str(MAX_NAME)?, r.str(agent::MAX_MESSAGE)?)),
                        _ => return Err(Error::Malformed),
                    },
                })
            }
            33 => Reply::Waiting(decode_pending(&mut r)?),
            36 => Reply::Agent { agent: r.u32()? },
            37 => {
                let n = r.u32()? as usize;
                if n > MAX_ENTRIES {
                    return Err(Error::Malformed);
                }
                let mut v = Vec::with_capacity(n);
                for _ in 0..n {
                    v.push(AgentInfo {
                        agent: r.u32()?,
                        name: r.str(MAX_NAME)?,
                        ended: match r.u8()? {
                            0 => false,
                            1 => true,
                            _ => return Err(Error::Malformed),
                        },
                        objects: agent::decode_grants(&mut r)?,
                    });
                }
                Reply::Agents(v)
            }
            38 => {
                let n = r.u32()? as usize;
                if n > MAX_ENTRIES {
                    return Err(Error::Malformed);
                }
                Reply::Effects(
                    (0..n)
                        .map(|_| decode_effect(&mut r))
                        .collect::<Result<_, _>>()?,
                )
            }
            39 => {
                let (next, n) = (r.u64()?, r.u32()? as usize);
                if n > MAX_ENTRIES {
                    return Err(Error::Malformed);
                }
                let mut items = Vec::with_capacity(n);
                for _ in 0..n {
                    items.push(AuditLine {
                        at: r.u64()?,
                        time: r.u64()?,
                        id: r.u64()?,
                        object: r.str(MAX_NAME)?,
                        number: r.u64()?,
                        what: {
                            let w = r.u8()?;
                            let mut all = What::ALL.into_iter();
                            all.find(|x| *x as u8 == w).ok_or(Error::Malformed)?
                        },
                        who: r.str(MAX_NAME)?,
                        agent: r.str(MAX_NAME)?,
                        reason: r.str(MAX_NAME)?,
                    });
                }
                Reply::Audit { items, next }
            }
            34 => Reply::Exported {
                size: r.u32()?,
                seal: r.bytes(32)?.try_into().map_err(|_| Error::Malformed)?,
            },
            35 => {
                let token = r.bytes(32)?.try_into().map_err(|_| Error::Malformed)?;
                let (by, time) = (r.str(MAX_NAME)?, r.u64()?);
                let seal = r.bytes(32)?.try_into().map_err(|_| Error::Malformed)?;
                let (next, n) = (r.u64()?, r.u32()? as usize);
                if n > MAX_ENTRIES {
                    return Err(Error::Malformed);
                }
                let mut items = Vec::with_capacity(n);
                for _ in 0..n {
                    let (at, flags) = (r.u64()?, r.u8()?);
                    if flags > 3 {
                        return Err(Error::Malformed);
                    }
                    items.push(PlanItem {
                        at,
                        baseline: flags & 1 != 0,
                        theirs: flags & 2 != 0,
                        name: r.str(MAX_NAME)?,
                        verdict: Verdict::decode(&mut r)?,
                    });
                }
                Reply::Plan {
                    token,
                    by,
                    time,
                    seal,
                    items,
                    next,
                }
            }
            12 => {
                let n = count(&mut r)?;
                let mut edges = Vec::with_capacity(n);
                for _ in 0..n {
                    edges.push(Edge {
                        source: Reference {
                            id: r.u64()?,
                            revision: r.u64()?,
                        },
                        target: Reference {
                            id: r.u64()?,
                            revision: r.u64()?,
                        },
                        resolved_revision: r.u64()?,
                        principal: r.u32()?,
                        relation: match r.u8()? {
                            1 => Relation::Property(r.str(MAX_KEY)?),
                            2 => Relation::Schema,
                            3 => Relation::RestoredFrom,
                            _ => return Err(Error::Malformed),
                        },
                    });
                }
                Reply::Trace(edges)
            }
            15 => {
                let rev = r.u64()?;
                let binding = decode_binding(&mut r)?;
                Reply::Properties {
                    rev,
                    binding,
                    properties: semantic::decode(&mut r)?,
                }
            }
            13 => Reply::Impact(decode_impact(&mut r)?),
            14 => Reply::Preview {
                head: r.bytes(32)?.try_into().map_err(|_| Error::Malformed)?,
                impact: decode_impact(&mut r)?,
            },
            _ => return Err(Error::Malformed),
        };
        r.end()?;
        Ok((seq, reply))
    }
}

/// Launcher → service, on the control channel only init hands out. A `Bind` message carries
/// one handle: the service end of a new client channel, which the service binds to
/// `principal` (the launcher's assertion of who the app acts for).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    /// `backup`: may also take a backup of the whole journal and restore one (with `write`).
    /// `approve`: may decide other persons' proposals (with `write`; ADR-0031).
    Bind {
        principal: u32,
        write: bool,
        backup: bool,
        approve: bool,
    },
    /// Ends the principal's access: its sessions fail on their next request.
    Revoke { principal: u32 },
    /// Trusted launcher only, with two channel handles: the server end of a login channel
    /// (it accepts [`LoginRequest`]s only) and the write end of the launcher's notice
    /// channel, on which the service sends one [`SessionNotice`] per successful login.
    BindLogin,
    /// The person's session ended: recorded, then as [`Control::Revoke`].
    Logout { principal: u32 },
}

impl Control {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        match self {
            Control::Bind {
                principal,
                write,
                backup,
                approve,
            } => w
                .u8(1)
                .u32(*principal)
                .u8(*write as u8 | (*backup as u8) << 1 | (*approve as u8) << 2),
            Control::Revoke { principal } => w.u8(2).u32(*principal),
            Control::BindLogin => w.u8(4),
            Control::Logout { principal } => w.u8(5).u32(*principal),
        };
        w.0
    }

    pub fn decode(b: &[u8]) -> Result<Control, Error> {
        let mut r = Reader(b);
        let c = match r.u8()? {
            1 => {
                let principal = r.u32()?;
                // Backup or approval without write, or both, is not a grant anyone is given.
                let (write, backup, approve) = match r.u8()? {
                    0 => (false, false, false),
                    1 => (true, false, false),
                    3 => (true, true, false),
                    5 => (true, false, true),
                    _ => return Err(Error::Malformed),
                };
                Control::Bind {
                    principal,
                    write,
                    backup,
                    approve,
                }
            }
            2 => Control::Revoke {
                principal: r.u32()?,
            },
            4 => Control::BindLogin,
            5 => Control::Logout {
                principal: r.u32()?,
            },
            _ => return Err(Error::Malformed),
        };
        r.end()?;
        match c {
            // 0 is nobody; SYSTEM is reserved for what the system ships.
            Control::Bind {
                principal: 0 | crate::SYSTEM,
                ..
            }
            | Control::Revoke { principal: 0 }
            | Control::Logout {
                principal: 0 | crate::SYSTEM,
            } => Err(Error::Malformed),
            c => Ok(c),
        }
    }
}

/// A request on a login channel (ADR-0027); nothing else is accepted there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginRequest {
    /// Whether any account exists. Answered by `State`.
    State,
    /// Check a person's password; on success the launcher is told ([`SessionNotice`]).
    Login { name: String, password: String },
    /// Create the administrator: refused once any account exists; then as `Login`.
    FirstAccount { name: String, password: String },
    /// The recovery key of the `Recovery` just answered on this channel is written down: do
    /// what the request before it asked. Until then nothing has been done.
    Kept,
    /// The recovery key and a new password for the administrator, who is then logged in.
    Recover { key: String, password: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginReply {
    State {
        accounts: bool,
        /// The journal is sealed and no one has logged in since the start.
        locked: bool,
    },
    Ok,
    /// Documents are about to be sealed for the first time: this key opens them if every
    /// password is lost. It is told once; answer [`LoginRequest::Kept`].
    /// `before`: there were documents in the clear.
    Recovery {
        key: String,
        before: bool,
    },
    /// Logged in, but the documents, in the clear until now, could not be sealed.
    Unsealed,
    /// Wrong name or password, or not yet: `wait_s` seconds before the next try is checked
    /// (0: may try again now). Never says which.
    Refused {
        wait_s: u32,
    },
    Failed(Error),
}

impl LoginRequest {
    pub fn encode(&self, seq: u32) -> Vec<u8> {
        let mut w = Writer::default();
        w.u32(seq);
        match self {
            LoginRequest::State => w.u8(1),
            LoginRequest::Login { name, password } => w.u8(2).str(name).str(password),
            LoginRequest::FirstAccount { name, password } => w.u8(3).str(name).str(password),
            LoginRequest::Kept => w.u8(4),
            LoginRequest::Recover { key, password } => w.u8(5).str(key).str(password),
        };
        w.0
    }

    pub fn decode(b: &[u8]) -> Result<(u32, LoginRequest), Error> {
        let mut r = Reader(b);
        let seq = r.u32()?;
        let req = match r.u8()? {
            1 => LoginRequest::State,
            k @ (2 | 3) => {
                let name = r.str(crate::acl::MAX_PERSON)?;
                let password = r.str(crate::password::MAX_PASSWORD)?;
                if k == 2 {
                    LoginRequest::Login { name, password }
                } else {
                    LoginRequest::FirstAccount { name, password }
                }
            }
            4 => LoginRequest::Kept,
            5 => LoginRequest::Recover {
                key: r.str(MAX_NAME)?,
                password: r.str(crate::password::MAX_PASSWORD)?,
            },
            _ => return Err(Error::Malformed),
        };
        r.end()?;
        if seq == 0 {
            return Err(Error::Malformed);
        }
        Ok((seq, req))
    }
}

impl LoginReply {
    pub fn encode(&self, seq: u32) -> Vec<u8> {
        let mut w = Writer::default();
        w.u32(seq);
        match self {
            LoginReply::State { accounts, locked } => w.u8(1).u8(*accounts as u8).u8(*locked as u8),
            LoginReply::Ok => w.u8(2),
            LoginReply::Refused { wait_s } => w.u8(3).u32(*wait_s),
            LoginReply::Failed(e) => w
                .u8(4)
                .u8(ERRORS.iter().position(|x| x == e).unwrap_or(0) as u8),
            LoginReply::Recovery { key, before } => w.u8(5).str(key).u8(*before as u8),
            LoginReply::Unsealed => w.u8(6),
        };
        w.0
    }

    pub fn decode(b: &[u8]) -> Result<(u32, LoginReply), Error> {
        let mut r = Reader(b);
        let seq = r.u32()?;
        let rep = match r.u8()? {
            1 => LoginReply::State {
                accounts: flag(r.u8()?)?,
                locked: flag(r.u8()?)?,
            },
            5 => LoginReply::Recovery {
                key: r.str(MAX_NAME)?,
                before: flag(r.u8()?)?,
            },
            6 => LoginReply::Unsealed,
            2 => LoginReply::Ok,
            3 => LoginReply::Refused { wait_s: r.u32()? },
            4 => LoginReply::Failed(*ERRORS.get(r.u8()? as usize).ok_or(Error::Malformed)?),
            _ => return Err(Error::Malformed),
        };
        r.end()?;
        Ok((seq, rep))
    }
}

/// Sent by the service to the launcher after a successful login: bind this session's apps
/// to `principal`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionNotice {
    pub principal: u32,
    pub name: String,
    pub admin: bool,
    /// Which start of the service this is: as in the message that a later one is locked.
    pub start: u64,
}

impl SessionNotice {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.u32(self.principal)
            .str(&self.name)
            .u8(self.admin as u8)
            .u64(self.start);
        w.0
    }

    pub fn decode(b: &[u8]) -> Result<SessionNotice, Error> {
        let mut r = Reader(b);
        let n = SessionNotice {
            principal: r.u32()?,
            name: r.str(crate::acl::MAX_PERSON)?,
            admin: flag(r.u8()?)?,
            start: r.u64()?,
        };
        r.end()?;
        if n.principal == 0 || n.principal == crate::SYSTEM {
            return Err(Error::Malformed);
        }
        Ok(n)
    }
}

#[cfg(test)]
fn person() -> crate::schema::Schema {
    use crate::schema::{Kind, Rule};
    crate::schema::Schema::from([(
        "email".into(),
        Rule {
            kind: Kind::Text,
            required: true,
        },
    )])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MAX_TEXT;

    #[test]
    fn control_messages() {
        for c in [
            Control::Bind {
                principal: 1000,
                write: true,
                backup: false,
                approve: false,
            },
            Control::Bind {
                principal: 1000,
                write: true,
                backup: true,
                approve: false,
            },
            Control::Bind {
                principal: 1000,
                write: true,
                backup: false,
                approve: true,
            },
            Control::Bind {
                principal: 7,
                write: false,
                backup: false,
                approve: false,
            },
            Control::Revoke { principal: 7 },
        ] {
            assert_eq!(Control::decode(&c.encode()), Ok(c));
        }
        for bad in [
            &[1u8, 0, 0, 0, 0, 1][..],
            &[1, 1, 0, 0, 0, 2],
            &[1, 1, 0, 0, 0, 4],
            &[1, 1, 0, 0, 0, 7],
            &[2, 0, 0, 0, 0],
            &[2, 1, 0, 0, 0, 0],
            &[1, 1, 0, 0, 0, 1],
            &[3],
            &[],
        ] {
            assert_eq!(Control::decode(bad), Err(Error::Malformed), "{bad:?}");
        }
    }

    #[test]
    fn requests_round_trip_and_reject_garbage() {
        let all = [
            Request::List,
            Request::Read {
                id: 3,
                rev: 0,
                offset: 7,
            },
            Request::Append {
                offset: 9,
                text: "part ✓".into(),
            },
            Request::Usage,
            Request::Note {
                source: "import:quote.txt".into(),
                reason: "second offer".into(),
            },
            Request::AsOf {
                id: 4,
                time: 1 << 60,
            },
            Request::DefineSchema {
                id: 5,
                base: 1,
                schema: person(),
            },
            Request::BindSchema {
                id: 6,
                base: 2,
                binding: Reference { id: 5, revision: 2 },
                properties: Properties::new(),
            },
            Request::ReadSchema { id: 5, rev: 0 },
            Request::AppendBytes {
                offset: 3,
                data: alloc::vec![0, 0xff, 7],
            },
            Request::PutBytes {
                id: 0,
                base: 0,
                name: "Quote.pdf".into(),
            },
            Request::ReadBytes {
                id: 5,
                rev: 2,
                offset: 9,
            },
            Request::Backup { offset: 1 << 40 },
            Request::RestoreBackup {
                path: "/data/home/Backups/a.mbos".into(),
                head: [7; 32],
                recovery: "".into(),
            },
            Request::CheckBackup {
                path: "/data/home/Backups/a.mbos".into(),
                recovery: "ABCD".into(),
            },
            Request::History { id: 3 },
            Request::Create {
                name: "Note".into(),
                text: "Caffè ✓".into(),
            },
            Request::Write {
                id: 3,
                base: 2,
                text: "".into(),
            },
            Request::Restore {
                id: 3,
                base: 4,
                rev: 1,
            },
            Request::Delegate,
            Request::DelegateRead,
            Request::Set {
                id: 3,
                field: Field::Name("Renamed".into()),
            },
            Request::Set {
                id: 3,
                field: Field::Collection(String::new()),
            },
            Request::Set {
                id: 3,
                field: Field::Trashed(true),
            },
            Request::Search {
                query: "caffè".into(),
            },
        ];
        assert_eq!(Request::DelegateRead.encode(1)[4], 31);
        for q in all {
            let b = q.encode(7);
            assert_eq!(Request::decode(&b), Ok((7, q.clone())));
            for cut in 0..b.len() {
                assert_eq!(Request::decode(&b[..cut]), Err(Error::Malformed));
            }
            let mut extra = b.clone();
            extra.push(0);
            assert_eq!(Request::decode(&extra), Err(Error::Malformed));
            assert_eq!(Request::decode(&q.encode(0)), Err(Error::Malformed));
        }
        let mut bad = Request::Create {
            name: "n".into(),
            text: "t".into(),
        }
        .encode(1);
        let at = bad.len() - 1;
        bad[at] = 0xff;
        assert_eq!(Request::decode(&bad), Err(Error::Malformed));
        let huge = Request::Write {
            id: 1,
            base: 0,
            text: "x".repeat(CHUNK + 1),
        }
        .encode(1);
        assert_eq!(Request::decode(&huge), Err(Error::Malformed));
        assert_eq!(Request::decode(&[1, 0, 0, 0, 99]), Err(Error::Malformed));
        let long = Request::Search {
            query: "q".repeat(MAX_NAME + 1),
        }
        .encode(1);
        assert_eq!(Request::decode(&long), Err(Error::Malformed));
    }

    #[test]
    fn parts_cut_at_characters_and_rebuild_the_text() {
        let ascii = "x".repeat(MAX_TEXT);
        assert_eq!(part(&ascii, 0).len(), CHUNK);
        let text: String = core::iter::repeat_n("aé€😀", CHUNK).collect();
        assert!(text.len() > 3 * CHUNK && text.len() <= MAX_TEXT);
        let mut back = String::new();
        let mut parts = 0;
        while back.len() < text.len() {
            let p = part(&text, back.len());
            let last = back.len() + p.len() == text.len();
            assert!(!p.is_empty() && p.len() <= CHUNK && (last || p.len() > CHUNK - 4));
            back.push_str(p);
            parts += 1;
        }
        assert_eq!(back, text);
        assert!(parts >= text.len().div_ceil(CHUNK) && parts <= text.len().div_ceil(CHUNK - 3));
        assert_eq!(part("abc", 3), "");
        let doc = Reply::Document {
            id: 1,
            rev: 1,
            latest: 1,
            name: "n".repeat(MAX_NAME),
            total: MAX_TEXT as u32,
            text: part(&ascii, 0).into(),
        };
        assert!(doc.encode(1).len() < 64 * 1024);
    }

    #[test]
    fn a_fitted_listing_always_fits_in_one_message() {
        let long = |c: char| core::iter::repeat_n(c, MAX_NAME).collect::<String>();
        let mut v: Vec<Entry> = (1..=MAX_ENTRIES as u64 + 10)
            .map(|id| Entry {
                id,
                rev: u64::MAX,
                name: long('n'),
                collection: long('c'),
                trashed: true,
                is_type: false,
                is_file: false,
            })
            .collect();
        fit(&mut v);
        let bytes = Reply::Listing(v.clone()).encode(u32::MAX).len();
        assert!(bytes <= MAX_REPLY && bytes > MAX_REPLY - 300, "{bytes}");
        assert_eq!(
            v.last().map(|e| e.id),
            Some(MAX_ENTRIES as u64 + 10),
            "newest kept"
        );
        let mut small: Vec<Entry> = v.iter().take(3).cloned().collect();
        fit(&mut small);
        assert_eq!(small.len(), 3);
    }

    #[test]
    fn a_long_history_with_reasons_fits_one_reply() {
        let stamp = Some(Stamp {
            time: 1,
            anomaly: false,
            source: "x".repeat(MAX_NAME),
            reason: "y".repeat(MAX_NAME),
        });
        let mut v: Vec<RevInfo> = (1..=MAX_ENTRIES as u64)
            .map(|rev| RevInfo {
                rev,
                principal: 1,
                restored_from: 0,
                len: 0,
                stamp: stamp.clone(),
                past: None,
            })
            .collect();
        fit_history(&mut v);
        assert!(v.len() < MAX_ENTRIES && v.last().unwrap().rev == MAX_ENTRIES as u64);
        let bytes = Reply::History {
            id: 1,
            revisions: v,
        }
        .encode(1);
        assert!(bytes.len() <= MAX_REPLY, "{}", bytes.len());
    }

    #[test]
    fn replies_round_trip() {
        let all = [
            Reply::Listing(alloc::vec![Entry {
                id: 1,
                rev: 2,
                name: "a".into(),
                collection: "Work".into(),
                trashed: true,
                is_type: true,
                is_file: true,
            }]),
            Reply::Document {
                id: 1,
                rev: 1,
                latest: 2,
                name: "a".into(),
                total: 9,
                text: "t".into(),
            },
            Reply::Staged { len: 4 },
            Reply::Usage {
                used: 5,
                limit: crate::MAX_JOURNAL,
            },
            Reply::Backup {
                total: 9,
                bytes: alloc::vec![0, 255, 7],
            },
            Reply::Restored { records: 3 },
            Reply::Checked {
                head: [7; 32],
                records: 3,
                objects: 2,
                sealed: true,
            },
            Reply::History {
                id: 1,
                revisions: alloc::vec![
                    RevInfo {
                        rev: 1,
                        principal: 5,
                        restored_from: 0,
                        len: 9,
                        stamp: None,
                        past: None,
                    },
                    RevInfo {
                        rev: 2,
                        principal: 5,
                        restored_from: 1,
                        len: 3,
                        stamp: Some(Stamp {
                            time: 7,
                            anomaly: true,
                            source: "restore".into(),
                            reason: "agreed".into()
                        }),
                        past: None,
                    }
                ],
            },
            Reply::Noted,
            Reply::Schema {
                rev: 2,
                schema: Some(person()),
            },
            Reply::Schema {
                rev: 1,
                schema: None,
            },
            Reply::Bytes {
                rev: 2,
                total: 9,
                data: alloc::vec![0x89, 0, 0xff],
            },
            Reply::AsOf {
                rev: 2,
                name: "Decisions".into(),
                first: 9,
                links: alloc::vec![AsOfLink {
                    key: "quote".into(),
                    id: 3,
                    rev: 1,
                    pinned: true,
                    name: "Quote".into()
                }],
            },
            Reply::Committed { id: 1, rev: 3 },
            Reply::Failed(Error::Conflict),
            Reply::Failed(Error::Unavailable),
            Reply::Changed { id: 1, rev: 4 },
            Reply::Session,
        ];
        for p in all {
            assert_eq!(Reply::decode(&p.encode(9)), Ok((9, p.clone())));
        }
    }
}

#[cfg(test)]
mod semantic_wire_tests {
    use super::*;
    #[test]
    fn semantic_messages_round_trip_and_reject_trailing_bytes() {
        let reference = Reference { id: 4, revision: 2 };
        for req in [
            Request::Trace {
                reference,
                incoming: true,
            },
            Request::Impact { id: 4 },
            Request::DelegateObject {
                id: 4,
                write: false,
            },
            Request::PreviewText {
                id: 4,
                base: 2,
                text: "new".into(),
            },
        ] {
            let mut b = req.encode(7);
            assert_eq!(Request::decode(&b), Ok((7, req)));
            b.push(0);
            assert_eq!(Request::decode(&b), Err(Error::Malformed));
        }
        for reply in [
            Reply::Trace(alloc::vec![Edge {
                source: reference,
                target: Reference { id: 1, revision: 0 },
                resolved_revision: 3,
                principal: 7,
                relation: Relation::Property("ref".into())
            }]),
            Reply::Impact(alloc::vec![Impact { id: 4, distance: 2 }]),
            Reply::Preview {
                head: [7; 32],
                impact: alloc::vec![Impact { id: 4, distance: 1 }],
            },
        ] {
            let mut b = reply.encode(7);
            assert_eq!(Reply::decode(&b), Ok((7, reply)));
            b.push(0);
            assert_eq!(Reply::decode(&b), Err(Error::Malformed));
        }
        assert_eq!(
            Reply::decode(
                &Reply::Impact(alloc::vec![Impact{id:1,distance:1};MAX_ENTRIES+1]).encode(7)
            ),
            Err(Error::Malformed)
        );
    }

    #[test]
    fn baseline_messages_round_trip_and_reject_cuts() {
        for req in [
            Request::CreateBaseline {
                name: "Prima della gara".into(),
                shared: true,
            },
            Request::Baselines,
            Request::OpenBaseline {
                baseline: u64::MAX,
                after: 3,
            },
            Request::AsOfBaseline { baseline: 9, id: 2 },
            Request::CompareBaselines {
                from: 9,
                to: 0,
                after: 256,
            },
            Request::RestoreBaseline {
                baseline: 9,
                objects: alloc::vec![(1, 4), (2, 7)],
            },
        ] {
            let b = req.encode(5);
            assert_eq!(Request::decode(&b), Ok((5, req)));
            assert_eq!(Request::decode(&b[..b.len() - 1]), Err(Error::Malformed));
        }
        let many = Request::RestoreBaseline {
            baseline: 9,
            objects: (0..=baseline::MAX_RESTORE as u64).map(|i| (i, 1)).collect(),
        };
        assert_eq!(Request::decode(&many.encode(5)), Err(Error::Malformed));
        let end = |pinned| {
            Some(End {
                id: 4,
                pinned,
                rev: 2,
            })
        };
        for rep in [
            Reply::Baseline { id: 1 << 63 },
            Reply::Baselines(alloc::vec![BaselineInfo {
                id: 7,
                name: "Gara".into(),
                by: 1000,
                maker: "Anna".into(),
                shared: false,
                objects: 12,
                time: 5,
                reason: "firma".into(),
                past: Some(Past {
                    author: "Anna".into(),
                    time: 9,
                    ..Past::default()
                }),
            }]),
            Reply::BaselineObjects {
                objects: alloc::vec![BaselineObject {
                    id: 1,
                    rev: 2,
                    latest: 3,
                    trashed: true,
                    same: true,
                    name: "Budget".into(),
                    collection: "Casa".into(),
                }],
                next: 1,
            },
            Reply::Differences {
                items: alloc::vec![Difference {
                    id: 3,
                    kind: Kind::Follows,
                    before: 1,
                    after: 1,
                    name: "Ordine".into(),
                    parts: alloc::vec![
                        Part::Text,
                        Part::File,
                        Part::Type,
                        Part::Definition,
                        Part::Name,
                        Part::Collection,
                        Part::Field("costo".into()),
                        Part::Link {
                            key: "budget".into(),
                            before: end(false),
                            after: end(true),
                        },
                        Part::Link {
                            key: "fonte".into(),
                            before: None,
                            after: end(false),
                        },
                    ],
                }],
                next: 0,
            },
        ] {
            let b = rep.encode(6);
            assert_eq!(Reply::decode(&b), Ok((6, rep)));
            assert_eq!(Reply::decode(&b[..b.len() - 1]), Err(Error::Malformed));
        }
    }

    #[test]
    fn a_page_of_the_largest_differences_fits_one_reply_and_all_pages_cover_everything() {
        let d = |id| Difference {
            id,
            kind: Kind::Changed,
            before: 1,
            after: 2,
            name: "n".repeat(MAX_NAME),
            parts: (0..64)
                .map(|i| Part::Link {
                    key: alloc::format!("{i:0>64}"),
                    before: Some(End {
                        id: 1,
                        pinned: true,
                        rev: 1,
                    }),
                    after: None,
                })
                .collect(),
        };
        let (mut after, mut seen, mut pages) = (0, 0, 0);
        loop {
            let (items, next) = page((after + 1..=600).map(d), |d| d.id, difference_size);
            seen += items.len();
            pages += 1;
            let bytes = Reply::Differences { items, next }.encode(1);
            assert!(bytes.len() <= MAX_REPLY, "{}", bytes.len());
            assert!(Reply::decode(&bytes).is_ok());
            if next == 0 {
                break;
            }
            after = next;
        }
        assert!(seen == 600 && pages > 3);
        let few = page([5u64, 6].into_iter(), |&x| x, |_| MAX_REPLY + 1);
        assert_eq!(few, (alloc::vec![5], 5), "always at least one, so it ends");
    }

    #[test]
    fn governance_messages_round_trip() {
        for req in [
            Request::Govern { id: 4, on: true },
            Request::Govern { id: 4, on: false },
            Request::Proposals { id: 4 },
            Request::Waiting,
            Request::Propose {
                id: 4,
                base: 2,
                draft: Draft {
                    name: Some("Nuovo".into()),
                    trashed: Some(false),
                    ..Draft::default()
                },
                content: Staged::File,
            },
            Request::ReviewProposal { id: 4, number: 9 },
            Request::ProposedContent {
                id: 4,
                number: 9,
                offset: 7,
            },
            Request::ApproveProposal {
                id: 4,
                number: 9,
                digest: [7; 32],
            },
            Request::RefuseProposal { id: 4, number: 9 },
            Request::Export {
                chosen: alloc::vec![3, 9],
            },
            Request::Export { chosen: Vec::new() },
            Request::ExportPart { offset: 7 },
            Request::ImportPart {
                offset: 7,
                data: alloc::vec![1, 2],
            },
            Request::PlanImport { after: 3 },
            Request::Import { token: [5; 32] },
            Request::GrantAgent {
                name: "Scribe".into(),
                objects: alloc::vec![(3, true), (9, false)],
            },
            Request::EndAgent { agent: 2 },
            Request::Agents,
            Request::DelegateAgent { agent: 2 },
            Request::AgentPropose {
                id: 4,
                base: 2,
                draft: Draft {
                    name: Some("Nuovo".into()),
                    ..Draft::default()
                },
                content: Staged::Text,
                effect: None,
                reason: "why".into(),
                preview: Some([8; 32]),
            },
            Request::AgentPropose {
                id: 4,
                base: 2,
                draft: Draft::default(),
                content: Staged::None,
                effect: Some(("supplier".into(), "ready".into())),
                reason: "".into(),
                preview: None,
            },
            Request::Effects,
            Request::TakeEffect { id: 4, number: 2 },
            Request::EffectDone { id: 4, number: 2 },
            Request::Audit { after: 7 },
        ] {
            let b = req.encode(5);
            assert_eq!(Request::decode(&b[..b.len() - 1]), Err(Error::Malformed));
            assert_eq!(Request::decode(&b), Ok((5, req)));
        }
        let inline = Request::Propose {
            id: 4,
            base: 2,
            draft: Draft {
                content: Some(crate::governance::Content::Text("x".into())),
                ..Draft::default()
            },
            content: Staged::None,
        };
        assert_eq!(Request::decode(&inline.encode(5)), Err(Error::Malformed));
        let pending = alloc::vec![Pending {
            id: 4,
            object: "Contratto".into(),
            number: 9,
            by: 1001,
            name: "Bruno".into(),
            base: 0,
            reason: "fine".into(),
            agent: "Scribe".into(),
            decide: true,
            effect: true,
        }];
        for rep in [
            Reply::Proposed { proposal: 9 },
            Reply::Proposals {
                governed: true,
                pending: pending.clone(),
            },
            Reply::Waiting(pending),
            Reply::Exported {
                size: 9,
                seal: [3; 32],
            },
            Reply::Agent { agent: 3 },
            Reply::Agents(alloc::vec![AgentInfo {
                agent: 3,
                name: "Scribe".into(),
                ended: true,
                objects: alloc::vec![(1, true)],
            }]),
            Reply::Effects(alloc::vec![EffectInfo {
                id: 1,
                number: 2,
                key: [6; 16],
                to: "supplier".into(),
                message: "ready".into(),
            }]),
            Reply::Audit {
                items: What::ALL
                    .into_iter()
                    .zip(1..)
                    .map(|(what, at)| AuditLine {
                        at,
                        time: 5,
                        id: 1,
                        object: "Doc".into(),
                        number: 2,
                        what,
                        who: "Anna".into(),
                        agent: "Scribe".into(),
                        reason: "why".into(),
                    })
                    .collect(),
                next: 6,
            },
            Reply::Plan {
                token: [1; 32],
                by: "Anna".into(),
                time: 5,
                seal: [2; 32],
                items: [
                    Verdict::Create,
                    Verdict::Same,
                    Verdict::Newer,
                    Verdict::Update { from: 1, to: 4 },
                    Verdict::Propose { from: 2 },
                    Verdict::Waiting,
                    Verdict::Conflict { after: 0 },
                    Verdict::Refused(crate::bundle::Why::Depends),
                    Verdict::Refused(crate::bundle::Why::Name),
                ]
                .into_iter()
                .zip(1..)
                .map(|(verdict, at)| PlanItem {
                    at,
                    baseline: at % 2 == 0,
                    theirs: at % 3 == 0,
                    name: "X".into(),
                    verdict,
                })
                .collect(),
                next: 9,
            },
            Reply::Review(largest_review()),
        ] {
            assert_eq!(Reply::decode(&rep.encode(6)), Ok((6, rep)));
        }
    }

    /// Every part as large as it can be.
    fn largest_review() -> Review {
        let key = |i: usize| alloc::format!("{i:k>64}");
        let end = Some(End {
            id: 1,
            pinned: true,
            rev: 1,
        });
        let link = |i| Part::Link {
            key: key(i),
            before: end,
            after: end,
        };
        let rule = crate::schema::Rule {
            kind: crate::schema::Kind::Text,
            required: true,
        };
        Review {
            base: 3,
            by: 1001,
            reason: "r".repeat(MAX_NAME),
            restores: 2,
            parts: (0..64)
                .map(link)
                .chain((0..64).map(|i| Part::Field(key(i))))
                .collect(),
            blind: true,
            is_file: true,
            more: true,
            was: ("w".repeat(MAX_NAME), "k".repeat(MAX_NAME), true),
            name: "n".repeat(MAX_NAME),
            collection: "c".repeat(MAX_NAME),
            trashed: true,
            properties: (0..semantic::MAX_PROPERTIES)
                .map(|i| {
                    (
                        key(i),
                        semantic::Value::Text("v".repeat(semantic::MAX_VALUE)),
                    )
                })
                .collect(),
            binding: Some(Reference { id: 5, revision: 1 }),
            schema: Some((0..32).map(|i| (key(i), rule)).collect()),
            digest: [9; 32],
            impact: alloc::vec![Impact { id: 1, distance: 1 }; MAX_ENTRIES],
            agent: "a".repeat(MAX_NAME),
            affects: 256,
            effect: Some(("t".repeat(MAX_NAME), "m".repeat(agent::MAX_MESSAGE))),
        }
    }

    #[test]
    fn the_largest_review_fits_one_reply() {
        let n = Reply::Review(largest_review()).encode(1).len();
        assert!(n <= MAX_REPLY, "{n}");
    }

    #[test]
    fn person_messages_round_trip() {
        for req in [
            Request::Share {
                id: 4,
                to: 1001,
                edit: true,
            },
            Request::Unshare { id: 4, to: 1001 },
            Request::Shares { id: 4 },
            Request::Accounts,
            Request::AddAccount {
                name: "Laura".into(),
                password: "correct horse".into(),
            },
            Request::ChangePassword {
                old: "a".repeat(8),
                new: "b".repeat(128),
            },
            Request::WhoAmI,
        ] {
            assert_eq!(Request::decode(&req.encode(5)), Ok((5, req)));
        }
        for rep in [
            Reply::Shares(alloc::vec![(1001, "Laura".into(), false)]),
            Reply::Accounts(alloc::vec![(1000, "Daniele".into(), true)]),
            Reply::Account { principal: 1001 },
            Reply::Done,
            Reply::Me {
                principal: 1000,
                name: "Daniele".into(),
                admin: true,
            },
        ] {
            assert_eq!(Reply::decode(&rep.encode(6)), Ok((6, rep)));
        }
        let long = Request::AddAccount {
            name: "x".repeat(33),
            password: "p".repeat(8),
        };
        assert_eq!(Request::decode(&long.encode(1)), Err(Error::Malformed));
    }

    #[test]
    fn login_messages_round_trip() {
        for req in [
            LoginRequest::State,
            LoginRequest::Login {
                name: "Laura".into(),
                password: "pw".into(),
            },
            LoginRequest::FirstAccount {
                name: "Daniele".into(),
                password: "12345678".into(),
            },
            LoginRequest::Kept,
            LoginRequest::Recover {
                key: "ABCD".into(),
                password: "12345678".into(),
            },
        ] {
            assert_eq!(LoginRequest::decode(&req.encode(2)), Ok((2, req)));
        }
        for rep in [
            LoginReply::State {
                accounts: true,
                locked: false,
            },
            LoginReply::Recovery {
                key: "AB-CD".into(),
                before: true,
            },
            LoginReply::Unsealed,
            LoginReply::Ok,
            LoginReply::Refused { wait_s: 30 },
            LoginReply::Failed(Error::Denied),
        ] {
            assert_eq!(LoginReply::decode(&rep.encode(3)), Ok((3, rep)));
        }
        let n = SessionNotice {
            principal: 1001,
            name: "Laura".into(),
            admin: false,
            start: 7,
        };
        assert_eq!(SessionNotice::decode(&n.encode()), Ok(n));
        let system = SessionNotice {
            principal: crate::SYSTEM,
            name: "x".into(),
            admin: true,
            start: 7,
        };
        assert_eq!(
            SessionNotice::decode(&system.encode()),
            Err(Error::Malformed)
        );
        assert_eq!(
            LoginRequest::decode(&LoginRequest::State.encode(0)),
            Err(Error::Malformed)
        );
    }

    #[test]
    fn control_login_and_logout_round_trip() {
        for c in [Control::BindLogin, Control::Logout { principal: 1001 }] {
            assert_eq!(Control::decode(&c.encode()), Ok(c));
        }
        assert_eq!(
            Control::decode(&Control::Logout { principal: 1 }.encode()),
            Err(Error::Malformed)
        );
    }
}
