//! modeld: the MBOS authoritative model service (ARM64 profile).
//!
//! init starts it once with two startup handles: a resource reduced to `MODEL_STORE` (used
//! once to open the journal, then closed) and the service end of the control channel. It
//! is the only process that can open the journal; every app reaches documents through a
//! client channel the launcher bound to a principal ([`Control::Bind`]). Requests are
//! handled one at a time, so validation and durable append are serialized: a commit is
//! acknowledged only after the journal append is synced, and the in-memory store is
//! changed only after that.
//!
//! On the first start (an empty journal) it adds the built-in guide: every file of
//! [`GUIDE`] in name order becomes a document (name: its first line) in the collection
//! "Guida", committed as ordinary records by [`SYSTEM`]; trailing `@field`/`@link` lines
//! of a file (`mbos_model::guide`) become one `Properties` record on its document, links
//! naming other guide files. From then on the journal alone is
//! the truth: the files are never read again. A crash during that first start leaves the
//! guide partial (it is not resumed: the journal is no longer empty).
//!
//! Every record it appends is stamped (ADR-0022): the wall-clock time read at commit (0
//! when there is no clock), marked as a clock anomaly when it is earlier than the previous
//! dated record (committed anyway, never reordered), the source ("restore" for `Restore`,
//! "editor" for an object-scoped channel, "import:<file>" when a `Note` names one for a
//! `Create`, "system" for the guide, else "desktop") and the reason a `Note` gave.
//!
//! The journal is replayed at start (`mbos_model::journal::replay`). A torn last append is
//! truncated and reported; any other damage makes the service refuse every request
//! (`Unavailable`) rather than serve or repair a silently altered history.
//!
//! init starts it again when it stops (crash, killed, or after restoring a backup): the
//! control channel survives (init keeps its service end), client channels do not, so apps
//! are opened again. The journal is bounded ([`MAX_JOURNAL`]); a channel bound with the
//! backup grant can read the whole journal ([`Request::Backup`]) and replace it with a
//! backup that replays completely ([`Request::RestoreBackup`]).

#![no_std]
#![no_main]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use mbos_model::baseline::{self, Side};
use mbos_model::capability::{Grant, Operation};
use mbos_model::journal::{self, Digest};
use mbos_model::proto::{
    AsOfLink, BaselineInfo, BaselineObject, CHUNK, Control, Entry, LoginReply, LoginRequest,
    MAX_ENTRIES, Reply, Request, RevInfo, SessionNotice, difference_size, fit, fit_history,
    object_size, page, part,
};
use mbos_model::semantic::{Properties, Value};
use mbos_model::store::{Change, Field, Record, Store};
use mbos_model::{
    Edit, Error, MAX_JOURNAL, MAX_NAME, MAX_TEXT, SYSTEM, Session, authorized, journal_room,
    next_revision, resource,
};
use vibe_rt::abi::{limits, obj, rights, signals};
use vibe_rt::channel::Channel;
use vibe_rt::fs::{self, File};
use vibe_rt::handle::{wait_item, wait_many};
use vibe_rt::process::take_startup_handle_of_type;
use vibe_rt::{Handle, println};

vibe_rt::entry!(main);

/// Most client channels served at once (one wait item each, plus the control channel); a
/// bind or delegation beyond is refused.
const MAX_CLIENTS: usize = limits::WAIT_MANY_MAX - 1;
/// Most channels of one principal, so one app cannot take every slot.
const MAX_PER_PRINCIPAL: usize = 16;
// Every reply modeld has queued waits at a client end whose server end is still in `conns`
// (a channel leaves only when its client closes it, or after a write fails other than with
// `SHOULD_WAIT`). Each end holds at most `CHANNEL_BYTES_PER_ENDPOINT` of replies (none is
// larger), so modeld's unread replies never reach its process budget: one principal cannot
// make replies to another fail. Beyond that, each channel holds at most one pending reply
// in modeld's own memory (`Conn::pending`).
const _: () =
    assert!(MAX_CLIENTS * limits::CHANNEL_BYTES_PER_ENDPOINT <= limits::CHANNEL_BYTES_PER_PROCESS);
/// Rights a bound channel needs to be served (a channel without `WAIT` would make every
/// `wait_many` fail).
const SERVED: u32 = rights::READ | rights::WRITE | rights::WAIT;

/// Exit status when there is no store to serve (no data disk): init does not restart it.
/// 0 is a stop after restoring a backup (started again at once); anything else a failure.
const EXIT_NOTHING_TO_SERVE: i64 = 2;

/// The built-in guide, in the read-only system image.
const GUIDE: &str = "/share/mbos/guide";

/// A principal's grant state: live until revoked; revocation bumps the generation.
struct Grants {
    live: bool,
    generation: u64,
}

/// Who sent a request: the channel's session and the access it was bound (or delegated) with.
/// Write access belongs to the channel, so a later read-only bind of the same principal does
/// not take it from (nor give it to) other channels.
#[derive(Clone, Copy)]
struct Who {
    session: Session,
    write: bool,
    /// May take a backup of the whole journal and (with `write`) restore one.
    backup: bool,
    /// None for launcher-bound channels, unrestricted legacy delegated channels and read-only
    /// delegated channels (`DelegateRead`).
    object: Option<u64>,
    // 0 normal, 1 propose-only, 2 approve-only; never delegated.
    governance: u8,
}

struct Conn {
    ch: Channel,
    who: Who,
    /// Text parts appended for the next `Create` or `Write` (`Request::Append`).
    draft: Vec<u8>,
    /// `(source, reason)` of a `Request::Note` for the next request only.
    note: Option<(alloc::string::String, alloc::string::String)>,
    /// A reply the client's end had no room for (`SHOULD_WAIT`). Until it is queued the
    /// channel is not read, so a client that stops reading stops being served, keeps only its
    /// own slot and endpoint budget, and is served again as soon as it reads.
    pending: Option<(Vec<u8>, Vec<Handle>)>,
    /// A login channel (ADR-0027): only [`LoginRequest`]s, and the launcher's notice channel
    /// to tell a successful login on.
    login: Option<Channel>,
}

/// Most bytes of appended parts held for all channels together.
const MAX_DRAFTS: usize = 8 * 1024 * 1024;
const MAX_PRINCIPAL_DRAFTS: usize = 2 * MAX_TEXT;

struct Pending {
    who: Who,
    rec: Record,
    reason: alloc::string::String,
    review: mbos_model::preview::Preview,
    digest: Digest,
    head: Digest,
}
struct Service {
    // MODEL_STORE resource moved by init; no duplicate right. TRANSFER is required by spawn.
    resource: Handle,
    pending: BTreeMap<u64, Pending>,
    next_proposal: u64,
    file: File,
    store: Store,
    head: Digest,
    end: u64,
    /// The journal could not be verified or written back to a known state.
    failed: bool,
    /// A backup replaced the journal: the service stops once the reply is sent, and init
    /// starts it again from the restored journal.
    stop: bool,
    grants: BTreeMap<u32, Grants>,
    /// `(source, reason)` stamped on the records the request being handled commits.
    why: (alloc::string::String, alloc::string::String),
    /// `(object, revision)` the request being handled committed: told to their readers.
    changed: Vec<(u64, u64)>,
    /// No login is checked before this monotonic time (ns; ADR-0027): set from the last
    /// failure, or from the start when the journal holds a run of failures. Wall clock
    /// times are never used, so a missing or jumping clock cannot lock anyone out.
    login_after: u64,
}

impl Service {
    fn open(file: File, resource: Handle) -> Service {
        let mut s = Service {
            resource,
            pending: BTreeMap::new(),
            next_proposal: 1,
            file,
            store: Store::default(),
            head: [0; 32],
            end: 0,
            failed: true,
            stop: false,
            grants: BTreeMap::new(),
            why: ("system".into(), alloc::string::String::new()),
            changed: Vec::new(),
            login_after: 0,
        };
        let mut bytes = Vec::new();
        if let Err(e) = s.file.read_to_end(&mut bytes) {
            println!(
                "modeld: cannot read the journal ({:?}); refusing requests",
                e
            );
            return s;
        }
        match journal::replay(&bytes) {
            Ok(r) => {
                if r.torn > 0 {
                    if s.file
                        .set_len(r.valid)
                        .and_then(|()| s.file.sync_all())
                        .is_err()
                    {
                        println!("modeld: cannot drop a torn append; refusing requests");
                        return s;
                    }
                    println!(
                        "modeld: recovered: dropped {} bytes of an interrupted append",
                        r.torn
                    );
                }
                println!(
                    "modeld: ready, {} records, {} objects, head {}",
                    r.records,
                    r.store.objects.len(),
                    hex8(&r.head)
                );
                (s.store, s.head, s.end, s.failed) = (r.store, r.head, r.valid, false);
                // A restart does not shorten the wait: it starts again from now.
                s.login_after = monotonic() + s.store.acl.login_delay();
                if r.records == 0 {
                    s.add_guide();
                }
            }
            Err(c) => println!(
                "modeld: journal damaged at byte {} ({:?}); refusing requests",
                c.offset, c.error
            ),
        }
        s
    }

    /// Commits the guide's documents into an empty journal.
    fn add_guide(&mut self) {
        use mbos_model::guide::{self, Link};
        use mbos_model::semantic::{Properties, Reference, Value};
        let mut names: Vec<alloc::string::String> = match fs::read_dir(GUIDE) {
            Ok(d) => d.filter_map(|e| e.ok()).map(|e| e.name).collect(),
            Err(_) => return,
        };
        names.sort();
        let mut added = Vec::new();
        for f in names {
            let Ok(raw) = fs::read_to_string(&alloc::format!("{GUIDE}/{f}")) else {
                continue;
            };
            let parsed = guide::parse(&raw);
            if parsed.is_err() {
                println!("modeld: guide file {}: metadata ignored", f);
            }
            let text: alloc::string::String = guide::body(&raw).into();
            let name: alloc::string::String = text.lines().next().unwrap_or("").trim().into();
            if text.len() > MAX_TEXT || name.is_empty() || name.len() > MAX_NAME {
                println!("modeld: guide file {} skipped", f);
                continue;
            }
            let id = self.store.next_id();
            let made = self.commit(Record {
                stamp: None,
                principal: SYSTEM,
                change: Change::Create { id, name, text },
            });
            let filed = made.and_then(|_| {
                self.commit(Record {
                    stamp: None,
                    principal: SYSTEM,
                    change: Change::Set {
                        id,
                        field: Field::Collection("Guida".into()),
                    },
                })
            });
            if filed.is_err() {
                break;
            }
            added.push((f, id, parsed.ok()));
        }
        // Links name other guide files: committed once every file has its object.
        let mut linked = 0;
        for (f, id, g) in &added {
            let Some(g) = g
                .as_ref()
                .filter(|g| !g.fields.is_empty() || !g.links.is_empty())
            else {
                continue;
            };
            let mut properties: Properties = g
                .fields
                .iter()
                .map(|(k, v)| (k.clone(), Value::Text(v.clone())))
                .collect();
            let mut known = true;
            for (key, file, mode) in &g.links {
                let Some(target) = added.iter().find(|(n, ..)| n == file).map(|(_, t, _)| *t)
                else {
                    known = false;
                    break;
                };
                let revision = match mode {
                    Link::Live => 0,
                    Link::Pinned => self.store.get(target).map_or(0, |o| o.revision()),
                };
                properties.insert(
                    key.clone(),
                    Value::Reference(Reference {
                        id: target,
                        revision,
                    }),
                );
            }
            let base = self.store.get(*id).map_or(0, |o| o.revision());
            if !known
                || self
                    .commit(Record {
                        stamp: None,
                        principal: SYSTEM,
                        change: Change::Properties {
                            id: *id,
                            base,
                            properties,
                        },
                    })
                    .is_err()
            {
                println!("modeld: guide file {}: links not added", f);
                continue;
            }
            linked += 1;
        }
        println!(
            "modeld: first start: added {} guide documents, {} with links",
            added.len(),
            linked
        );
    }

    /// Whether `who` holds a live write grant (before any object is named).
    fn writer(&self, who: Who) -> bool {
        who.write && self.live(who)
    }

    /// Whether `who`'s grant has not been revoked since its channel was bound.
    fn live(&self, who: Who) -> bool {
        self.grants
            .get(&who.session.principal)
            .is_some_and(|g| g.live && g.generation == who.session.generation)
    }

    /// Up to one message of the journal's bytes from `offset`.
    /// Whether the whole journal belongs to one person: a backup or restore otherwise hands
    /// every person's documents to whoever runs it (C1).
    fn one_person(&self) -> bool {
        self.store.acl.accounts.len() <= 1
    }

    fn backup(&self, who: Who, offset: u64) -> Result<Reply, Error> {
        if who.object.is_some() || !who.backup || !self.live(who) || !self.one_person() {
            return Err(Error::Denied);
        }
        if offset > self.end {
            return Err(Error::Malformed);
        }
        let mut bytes = alloc::vec![0; (self.end - offset).min(CHUNK as u64) as usize];
        let mut got = 0;
        while got < bytes.len() {
            match self.file.read_at(&mut bytes[got..], offset + got as u64) {
                Ok(0) | Err(_) => return Err(Error::Unavailable),
                Ok(n) => got += n,
            }
        }
        Ok(Reply::Backup {
            total: self.end,
            bytes,
        })
    }

    /// Replaces the journal with the backup at `path` once it replays completely to `head`.
    fn restore_backup(&mut self, who: Who, path: &str, head: &Digest) -> Result<Reply, Error> {
        if who.object.is_some() || !who.backup || !self.writer(who) || !self.one_person() {
            return Err(Error::Denied);
        }
        let file = File::open(path).map_err(|_| Error::NotFound)?;
        // Read through the one handle, at most one byte past the limit: a file swapped or
        // grown meanwhile is never loaded whole.
        let mut bytes = Vec::new();
        let mut buf = alloc::vec![0; CHUNK];
        loop {
            match file.read_at(&mut buf, bytes.len() as u64) {
                Ok(0) => break,
                Ok(n) => bytes.extend_from_slice(&buf[..n]),
                Err(_) => return Err(Error::NotFound),
            }
            if bytes.len() as u64 > MAX_JOURNAL {
                return Err(Error::Exhausted);
            }
        }
        let records = match journal::replay(&bytes) {
            Ok(r) if r.torn == 0 && r.records > 0 && r.head == *head => r.records,
            _ => {
                println!(
                    "modeld: {} is not the complete backup confirmed; refused",
                    path
                );
                return Err(Error::Malformed);
            }
        };
        // Keep the active journal untouched until a complete staging file is durable.
        let staged = File::model_stage(&self.resource).map_err(|_| Error::Unavailable)?;
        // Bounded chunks also give crash tests an observable in-progress write boundary.
        for (i, chunk) in bytes.chunks(CHUNK).enumerate() {
            staged
                .write_all_at(chunk, (i * CHUNK) as u64)
                .map_err(|_| Error::Unavailable)?;
            if i == 0 {
                println!("modeld: restore staging write started");
            }
        }
        staged.sync_all().map_err(|_| Error::Unavailable)?;
        drop(staged);
        println!("modeld: restore staging durable");
        // After attempting publication, do not serve using the old open inode.
        self.stop = true;
        println!("modeld: restore publishing");
        if File::model_publish(&self.resource).is_err() {
            println!("modeld: restore publication outcome unknown; restarting");
            return Err(Error::Unavailable);
        }
        println!(
            "modeld: restored {} records from {}; restarting",
            records, path
        );
        Ok(Reply::Restored { records })
    }

    fn may(&self, who: Who, id: u64, op: Operation) -> bool {
        if who.object.is_some_and(|allowed| allowed != id) {
            return false;
        }
        let session = who.session;
        let Some(g) = self.grants.get(&session.principal) else {
            return false;
        };
        let granted = g.live
            && match op {
                Operation::Read => true,
                Operation::Write => who.write,
                Operation::Propose => false,
            };
        // Persons (ADR-0027): a missing object is hidden like another person's, except the
        // identity the next created object takes.
        let person = match self.store.get(id) {
            Some(_) => self
                .store
                .can(session.principal, id, op == Operation::Write),
            None => {
                !self.store.acl.enforced() || (op == Operation::Write && id == self.store.next_id())
            }
        };
        let name = resource(id);
        let name = core::str::from_utf8(&name).unwrap_or("");
        granted
            && person
            && authorized(
                id,
                op,
                session,
                Grant {
                    principal: session.principal,
                    resource: name,
                    operation: op,
                    generation: g.generation,
                },
                g.generation,
            )
    }

    /// Whether `id` is hidden from `who` by the persons' permissions alone (another
    /// person's object): such links are left out of replies rather than refusing the view.
    fn private(&self, who: Who, id: u64) -> bool {
        !self.store.can(who.session.principal, id, false)
    }

    /// The current links of `id` that `who` cannot see and `given` does not name (C3: an
    /// edit keeps what it could not see). They are added to the edit after it is validated
    /// as given, exactly as they are: validation never treats a hidden target as visible.
    fn hidden_links(&self, who: Who, id: u64, given: &Properties) -> Properties {
        let Some(o) = self.store.get(id) else {
            return Properties::new();
        };
        o.latest()
            .properties
            .iter()
            .filter(|(key, v)| {
                matches!(v, Value::Reference(r) if self.private(who, r.id))
                    && !given.contains_key(*key)
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// The grant `next_revision` checks writes against (empty when not granted).
    fn write_check(&self, who: Who, edit: Edit<'_>, current: u64) -> Result<u64, Error> {
        let session = who.session;
        if !self.may(who, edit.id, Operation::Write) {
            return Err(Error::Denied);
        }
        let g = &self.grants[&session.principal];
        let name = resource(edit.id);
        let name = core::str::from_utf8(&name).unwrap_or("");
        let grant = Grant {
            principal: session.principal,
            resource: name,
            operation: Operation::Write,
            generation: g.generation,
        };
        next_revision(edit, edit.id, current, session, grant, g.generation)
    }

    /// Stamps `rec` (ADR-0022: the wall clock now, `why`), then appends and applies it.
    fn commit(&mut self, mut rec: Record) -> Result<(u64, u64), Error> {
        // No clock (or a failing one): 0, "time not recorded"; a commit is never refused for it.
        let time = vibe_rt::time::wall_clock_ns().unwrap_or(0);
        let stamp = self.store.stamp(time, &self.why.0, &self.why.1);
        if stamp.anomaly {
            println!(
                "modeld: clock anomaly: commit time {} is before the previous record's; marked",
                time
            );
        }
        rec.stamp = Some(stamp);
        self.store.check(&rec)?;
        if let Change::ApprovedText { baseline, .. }
        | Change::Decide {
            approve: true,
            baseline,
            ..
        } = &rec.change
            && *baseline != self.head
        {
            return Err(Error::Conflict);
        }
        let (bytes, head) = journal::frame(&self.head, &rec);
        if !journal_room(self.end, bytes.len()) {
            println!("modeld: the journal is full ({} bytes); refused", self.end);
            return Err(Error::Exhausted);
        }
        let written = self
            .file
            .write_all_at(&bytes, self.end)
            .and_then(|()| self.file.sync_all());
        if written.is_err() {
            // Back to the last acknowledged state, or stop accepting anything.
            if self
                .file
                .set_len(self.end)
                .and_then(|()| self.file.sync_all())
                .is_err()
            {
                self.failed = true;
            }
            if self.failed {
                // The frame may be on disk and replay after a restart.
                println!(
                    "modeld: append failed and could not be undone; outcome unknown, refusing requests"
                );
            } else {
                println!("modeld: append failed; nothing committed");
            }
            return Err(Error::Unavailable);
        }
        self.end += bytes.len() as u64;
        self.head = head;
        self.store.apply(rec)
    }

    /// `draft` holds this channel's appended parts, `staged` the memory of every channel's.
    fn handle(
        &mut self,
        s: Who,
        req: Request,
        draft: &mut Vec<u8>,
        note: &mut Option<(alloc::string::String, alloc::string::String)>,
        staged: usize,
        principal_staged: usize,
    ) -> Result<Reply, Error> {
        // Parts and a note belong to the very next request only.
        let parts = core::mem::take(draft);
        let held = note.take();
        let (import, reason) = held.clone().unwrap_or_default();
        let source = match &req {
            Request::Restore { .. } => "restore".into(),
            Request::Create { .. } | Request::Write { .. } | Request::PutBytes { .. }
                if !import.is_empty() =>
            {
                import
            }
            // The number says which baseline to those who may see it, and nothing to others.
            Request::RestoreBaseline { baseline, .. } => alloc::format!("baseline:{baseline:016x}"),
            _ if s.object.is_some() => "editor".into(),
            _ => "desktop".into(),
        };
        self.why = (source, reason);
        // A restore is the way back from a journal that cannot be served.
        if let Request::RestoreBackup { path, head } = &req {
            return self.restore_backup(s, path, head);
        }
        if self.failed {
            return Err(Error::Unavailable);
        }
        if !self.live(s) {
            return Err(Error::Denied);
        }
        let req = match req {
            Request::Note { source, reason } => {
                if !self.writer(s) {
                    return Err(Error::Denied);
                }
                let named = |n: &str| n.is_empty() || mbos_model::store::valid_name(n);
                let import = source.is_empty()
                    || source
                        .strip_prefix("import:")
                        .is_some_and(|f| !f.is_empty() && named(f));
                if !import || !named(&reason) {
                    return Err(Error::Malformed);
                }
                // A note does not drop the parts staged for the same request.
                *draft = parts;
                *note = Some((source, reason));
                return Ok(Reply::Noted);
            }
            Request::Append {
                offset,
                text: data_text,
            } => {
                let data = data_text.into_bytes();
                return self.append(
                    s,
                    offset,
                    data,
                    parts,
                    draft,
                    note,
                    held,
                    staged,
                    principal_staged,
                );
            }
            Request::AppendBytes { offset, data } => {
                return self.append(
                    s,
                    offset,
                    data,
                    parts,
                    draft,
                    note,
                    held,
                    staged,
                    principal_staged,
                );
            }
            Request::Create { name, text } => Request::Create {
                name,
                text: whole(parts, &text)?,
            },
            Request::Write { id, base, text } => Request::Write {
                id,
                base,
                text: whole(parts, &text)?,
            },
            Request::PutBytes { id, base, name } => {
                return self.put_bytes(s, id, base, name, parts);
            }
            other => other,
        };
        self.answer(s, req)
    }

    /// Holds one more part for the channel's next `Create`, `Write` or `PutBytes`.
    #[allow(clippy::too_many_arguments)]
    fn append(
        &mut self,
        s: Who,
        offset: u32,
        data: Vec<u8>,
        mut parts: Vec<u8>,
        draft: &mut Vec<u8>,
        note: &mut Option<(alloc::string::String, alloc::string::String)>,
        held: Option<(alloc::string::String, alloc::string::String)>,
        staged: usize,
        principal_staged: usize,
    ) -> Result<Reply, Error> {
        let text = data;
        if !self.writer(s) {
            return Err(Error::Denied);
        }
        if offset == 0 {
            parts.clear();
        } else if offset as usize != parts.len() {
            return Err(Error::Malformed);
        }
        let others = staged.saturating_sub(parts.capacity());
        let principal_others = principal_staged.saturating_sub(parts.capacity());
        // Too long a text is the request's fault, as for `Write`; too many held
        // parts across channels is the service's limit.
        if parts.len() + text.len() > MAX_TEXT {
            return Err(Error::Malformed);
        }
        if others + parts.len() + text.len() > MAX_DRAFTS
            || principal_others + parts.len() + text.len() > MAX_PRINCIPAL_DRAFTS
        {
            return Err(Error::Exhausted);
        }
        parts
            .try_reserve_exact(text.len())
            .map_err(|_| Error::Exhausted)?;
        if others + parts.capacity() > MAX_DRAFTS
            || principal_others + parts.capacity() > MAX_PRINCIPAL_DRAFTS
        {
            return Err(Error::Exhausted);
        }
        parts.extend_from_slice(&text);
        let len = parts.len() as u32;
        *draft = parts;
        // The note is for the `Create`, `Write` or `PutBytes` the parts end in.
        *note = held;
        Ok(Reply::Staged { len })
    }

    /// File content of any kind (ADR-0024): a new object, or a revision of `id` on `base`.
    /// Broad writers only, with the checks of `Create` and `Write`.
    fn put_bytes(
        &mut self,
        s: Who,
        id: u64,
        base: u64,
        name: alloc::string::String,
        data: Vec<u8>,
    ) -> Result<Reply, Error> {
        if s.object.is_some() {
            return Err(Error::Denied);
        }
        let (id, current) = if base == 0 {
            (self.store.next_id(), 0)
        } else {
            (id, self.current(s, id)?)
        };
        self.write_check(
            s,
            Edit {
                id,
                expected: base,
                text: "",
            },
            current,
        )?;
        let (id, rev) = self.commit(Record {
            stamp: None,
            principal: s.session.principal,
            change: Change::Bytes {
                id,
                base,
                name,
                data,
            },
        })?;
        Ok(Reply::Committed { id, rev })
    }

    fn answer(&mut self, s: Who, req: Request) -> Result<Reply, Error> {
        match req {
            // `Delegate` is answered by the loop, which owns the channels; `Append` was
            // handled above.
            Request::Delegate
            | Request::DelegateObject { .. }
            | Request::DelegateRead
            | Request::Append { .. }
            | Request::Note { .. }
            | Request::AppendBytes { .. }
            | Request::PutBytes { .. } => Err(Error::Malformed),
            Request::ReadBytes { id, rev, offset } => {
                if !self.may(s, id, Operation::Read) {
                    return Err(Error::Denied);
                }
                let o = self.store.get(id).ok_or(Error::NotFound)?;
                let rev = if rev == 0 { o.revision() } else { rev };
                let data = o
                    .at(rev)
                    .ok_or(Error::NotFound)?
                    .data
                    .as_deref()
                    .ok_or(Error::Malformed)?;
                let at = (offset as usize).min(data.len());
                let end = data.len().min(at + CHUNK);
                Ok(Reply::Bytes {
                    rev,
                    total: data.len() as u32,
                    data: data[at..end].into(),
                })
            }
            Request::ProposeText {
                id,
                base,
                text,
                reason,
            } => {
                if s.governance != 1 || !self.live(s) {
                    return Err(Error::Denied);
                }
                if !mbos_model::store::valid_name(&reason) {
                    return Err(Error::Malformed);
                }
                // One pending proposal per principal, at most 16 globally.
                let head = self.head;
                self.pending.retain(|_, p| p.head == head);
                let rec = Record {
                    stamp: None,
                    principal: s.session.principal,
                    change: Change::Revise {
                        id,
                        base,
                        text,
                        restored_from: 0,
                    },
                };
                let review = mbos_model::preview::prepare(
                    &self.store,
                    self.head,
                    s.session.generation,
                    s.session.principal,
                    &rec,
                    |id| self.may(s, id, Operation::Read),
                    // A proposal needs what a write needs from the persons' permissions.
                    |id| {
                        self.may(s, id, Operation::Read)
                            && self.store.can(s.session.principal, id, true)
                    },
                )?;
                if review.impact.len() > MAX_ENTRIES {
                    return Err(Error::Exhausted);
                }
                let mut bytes = rec.encode();
                bytes.extend_from_slice(reason.as_bytes());
                let digest = journal::digest(&self.head, &bytes);
                let proposal = self.next_proposal;
                self.next_proposal = proposal.checked_add(1).ok_or(Error::Exhausted)?;
                let pending = Pending {
                    who: s,
                    rec,
                    reason,
                    review,
                    digest,
                    head: self.head,
                };
                let reply = Self::proposal_reply(proposal, &pending)?;
                if self.pending.len() >= 16
                    && !self
                        .pending
                        .values()
                        .any(|p| p.who.session.principal == s.session.principal)
                {
                    return Err(Error::Exhausted);
                }
                self.pending
                    .retain(|_, p| p.who.session.principal != s.session.principal);
                self.pending.insert(proposal, pending);
                Ok(reply)
            }
            Request::ReviewProposal { proposal } if s.governance == 0 => self.review(s, proposal),
            Request::ApproveProposal { proposal, digest } if s.governance == 0 => {
                self.review(s, proposal)?;
                if self.candidate(proposal)? != digest {
                    return Err(Error::Conflict);
                }
                let baseline = self.head;
                let (id, rev) = self.commit(Record {
                    stamp: None,
                    principal: s.session.principal,
                    change: Change::Decide {
                        proposal,
                        approve: true,
                        baseline,
                    },
                })?;
                Ok(Reply::Committed { id, rev })
            }
            Request::RefuseProposal { proposal } => {
                // A decision is a write: never from a read-only channel (TA-6).
                if s.object.is_some() || s.governance != 0 || !self.writer(s) {
                    return Err(Error::Denied);
                }
                self.commit(Record {
                    stamp: None,
                    principal: s.session.principal,
                    change: Change::Decide {
                        proposal,
                        approve: false,
                        baseline: [0; 32],
                    },
                })?;
                Ok(Reply::Done)
            }
            Request::Govern { id, on } => {
                if s.object.is_some() || s.governance != 0 || !self.may(s, id, Operation::Write) {
                    return Err(Error::Denied);
                }
                // Ending it while someone else could approve is itself a proposal.
                let change = if on || self.store.approvers(id) < 2 {
                    Change::Govern { id, on }
                } else {
                    Change::Propose {
                        id,
                        base: 0,
                        text: Default::default(),
                        reason: self.why.1.clone(),
                    }
                };
                let proposed = matches!(change, Change::Propose { .. });
                let (id, rev) = self.commit(Record {
                    stamp: None,
                    principal: s.session.principal,
                    change,
                })?;
                Ok(if proposed {
                    Reply::Proposed { proposal: rev }
                } else {
                    Reply::Committed { id, rev }
                })
            }
            Request::Proposals { id } => {
                if !self.may(s, id, Operation::Read) {
                    return Err(Error::Denied);
                }
                let g = &self.store.governance;
                let acl = &self.store.acl;
                let pending = g
                    .pending
                    .iter()
                    .filter(|(_, p)| p.id == id)
                    .map(|(&proposal, p)| mbos_model::proto::Pending {
                        proposal,
                        by: p.by,
                        name: acl
                            .accounts
                            .get(&p.by)
                            .map_or("", |a| a.name.as_str())
                            .into(),
                        base: p.base,
                        reason: p.reason.clone(),
                    })
                    .collect();
                Ok(Reply::Proposals {
                    governed: g.is_governed(id),
                    pending,
                })
            }
            Request::ReviewProposal { proposal } => {
                if s.governance != 2 || !self.live(s) {
                    return Err(Error::Denied);
                }
                let p = self.pending.get(&proposal).ok_or(Error::NotFound)?;
                if p.who.session.principal == s.session.principal || !self.reviewer(s, p) {
                    return Err(Error::Denied);
                }
                if p.head != self.head {
                    return Err(Error::Conflict);
                }
                if !self.live(p.who) {
                    return Err(Error::Denied);
                }
                Self::proposal_reply(proposal, p)
            }
            Request::ApproveProposal { proposal, digest } => {
                if s.governance != 2 || !self.live(s) {
                    return Err(Error::Denied);
                }
                let p = self.pending.get(&proposal).ok_or(Error::NotFound)?;
                if p.who.session.principal == s.session.principal || !self.reviewer(s, p) {
                    return Err(Error::Denied);
                }
                if p.digest != digest {
                    return Err(Error::Conflict);
                }
                let p = self.pending.remove(&proposal).ok_or(Error::NotFound)?;
                if !self.live(p.who) {
                    return Err(Error::Denied);
                }
                mbos_model::preview::recheck(
                    &p.review,
                    &self.store,
                    self.head,
                    p.who.session.generation,
                    p.who.session.principal,
                    &p.rec,
                    |id| self.may(p.who, id, Operation::Read),
                    // As when proposed: the proposer must still be allowed to write it.
                    |id| {
                        self.may(p.who, id, Operation::Read)
                            && self.store.can(p.who.session.principal, id, true)
                    },
                )?;
                let Change::Revise { id, base, text, .. } = p.rec.change else {
                    return Err(Error::Malformed);
                };
                let (id, rev) = self.commit(Record {
                    stamp: None,
                    principal: p.rec.principal,
                    change: Change::ApprovedText {
                        id,
                        base,
                        text,
                        approver: s.session.principal,
                        reason: p.reason,
                        baseline: p.head,
                    },
                })?;
                Ok(Reply::Committed { id, rev })
            }
            Request::ReadProperties { id, rev } => {
                if !self.may(s, id, Operation::Read) {
                    return Err(Error::Denied);
                }
                let (rev, value) = mbos_model::semantic::resolve(
                    &self.store,
                    mbos_model::semantic::Reference { id, revision: rev },
                )?;
                // A restricted reader must not obtain hidden IDs through properties. A link
                // to another person's object is left out (ADR-0027, C3: an edit keeps it);
                // any other hidden target (a scoped channel) refuses the entire snapshot
                // rather than return a lossy editable map.
                let hidden = |t: u64| !self.may(s, t, Operation::Read) && !self.private(s, t);
                if value.binding.is_some_and(|b| hidden(b.id))
                    || value
                        .properties
                        .values()
                        .any(|v| matches!(v, Value::Reference(r) if hidden(r.id)))
                {
                    return Err(Error::Denied);
                }
                let properties = value
                    .properties
                    .iter()
                    .filter(|(_, v)| !matches!(v, Value::Reference(r) if self.private(s, r.id)))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                Ok(Reply::Properties {
                    rev,
                    properties,
                    // Another person's type is left out like a link to it (T03).
                    binding: value.binding.filter(|b| !self.private(s, b.id)),
                })
            }
            Request::WriteProperties {
                id,
                base,
                properties,
            } => {
                // Only broad writer channels may change the graph in this increment.
                // An object editor cannot erase hidden edges via whole-map replacement.
                if s.object.is_some() || !self.may(s, id, Operation::Write) {
                    return Err(Error::Denied);
                }
                let hidden = self.hidden_links(s, id, &properties);
                let mut rec = Record {
                    stamp: None,
                    principal: s.session.principal,
                    change: Change::Properties {
                        id,
                        base,
                        properties,
                    },
                };
                // The preventive checks (endpoint visibility, schema validation) without the
                // impact, which the client asks for itself (`Impact`) and which may be too
                // large to list. This is not an independently approved commit.
                mbos_model::preview::validate(
                    &self.store,
                    s.session.generation,
                    s.session.principal,
                    &rec,
                    |t| self.may(s, t, Operation::Read),
                    |t| self.may(s, t, Operation::Write),
                )?;
                keep(&mut rec.change, hidden);
                let (id, rev) = self.commit(rec)?;
                Ok(Reply::Committed { id, rev })
            }
            // Types (ADR-0023): like `WriteProperties`, broad writers only, checked first.
            Request::DefineSchema { id, base, schema } => self.typed(
                s,
                id,
                Change::DefineSchema { id, base, schema },
                Properties::new(),
            ),
            Request::BindSchema {
                id,
                base,
                binding,
                properties,
            } => {
                if !self.may(s, binding.id, Operation::Read) {
                    return Err(Error::Denied);
                }
                let hidden = self.hidden_links(s, id, &properties);
                self.typed(
                    s,
                    id,
                    Change::BindSchema {
                        id,
                        base,
                        binding,
                        properties,
                    },
                    hidden,
                )
            }
            Request::ReadSchema { id, rev } => {
                if !self.may(s, id, Operation::Read) {
                    return Err(Error::Denied);
                }
                let (rev, value) = mbos_model::semantic::resolve(
                    &self.store,
                    mbos_model::semantic::Reference { id, revision: rev },
                )?;
                Ok(Reply::Schema {
                    rev,
                    schema: value.schema.clone(),
                })
            }
            Request::Trace {
                reference,
                incoming,
            } => {
                let readable = |id| self.may(s, id, Operation::Read);
                let edges = if incoming {
                    mbos_model::trace::incoming(&self.store, reference, readable)?
                } else {
                    mbos_model::trace::outgoing(&self.store, reference, readable)?
                };
                if edges.len() > MAX_ENTRIES {
                    return Err(Error::Exhausted);
                }
                Ok(Reply::Trace(edges))
            }
            Request::Impact { id } => {
                let impact = mbos_model::graph::impact(&self.store, id, |id| {
                    self.may(s, id, Operation::Read)
                })?;
                if impact.len() > MAX_ENTRIES {
                    return Err(Error::Exhausted);
                }
                Ok(Reply::Impact(impact))
            }
            Request::PreviewText { id, base, text } => {
                if s.object.is_some() {
                    return Err(Error::Denied);
                }
                let rec = Record {
                    stamp: None,
                    principal: s.session.principal,
                    change: Change::Revise {
                        id,
                        base,
                        text,
                        restored_from: 0,
                    },
                };
                let review = mbos_model::preview::prepare(
                    &self.store,
                    self.head,
                    s.session.generation,
                    s.session.principal,
                    &rec,
                    |id| self.may(s, id, Operation::Read),
                    |id| self.may(s, id, Operation::Write),
                )?;
                if review.impact.len() > MAX_ENTRIES {
                    return Err(Error::Exhausted);
                }
                Ok(Reply::Preview {
                    head: self.head,
                    impact: review.impact,
                })
            }
            Request::AsOf { id, time } => {
                if !self.may(s, id, Operation::Read) {
                    return Err(Error::Denied);
                }
                let o = self.store.get(id).ok_or(Error::NotFound)?;
                let first = self.store.first_time.unwrap_or(0);
                // Nothing is known before the first dated record: never the latest state.
                let rev = if first == 0 || time < first {
                    0
                } else {
                    o.revision_at(time)
                };
                let mut links = Vec::new();
                if let Some(r) = o.at(rev) {
                    for (key, value) in &r.properties {
                        let Value::Reference(x) = value else { continue };
                        // As for `ReadProperties`: another person's object is left out, any
                        // other hidden target refuses the whole view.
                        if self.private(s, x.id) {
                            continue;
                        }
                        if !self.may(s, x.id, Operation::Read) {
                            return Err(Error::Denied);
                        }
                        let t = self.store.get(x.id).ok_or(Error::NotFound)?;
                        links.push(mbos_model::proto::AsOfLink {
                            key: key.clone(),
                            id: x.id,
                            rev: if x.revision == 0 {
                                t.revision_at(time)
                            } else {
                                x.revision
                            },
                            pinned: x.revision != 0,
                            name: t.name_at(time).into(),
                        });
                    }
                }
                Ok(Reply::AsOf {
                    rev,
                    name: o.name_at(time).into(),
                    first,
                    links,
                })
            }
            Request::Share { id, to, edit } => {
                self.sharing(s, id)?;
                let (id, rev) = self.commit(Record {
                    stamp: None,
                    principal: s.session.principal,
                    change: Change::Share { id, to, edit },
                })?;
                Ok(Reply::Committed { id, rev })
            }
            Request::Unshare { id, to } => {
                self.sharing(s, id)?;
                let (id, rev) = self.commit(Record {
                    stamp: None,
                    principal: s.session.principal,
                    change: Change::Unshare { id, to },
                })?;
                Ok(Reply::Committed { id, rev })
            }
            Request::Shares { id } => {
                if !self.may(s, id, Operation::Read)
                    || self.store.owner(id) != Some(s.session.principal)
                {
                    return Err(Error::Denied);
                }
                let acl = &self.store.acl;
                let shares = acl
                    .shares
                    .range((id, 0)..=(id, u32::MAX))
                    .map(|(&(_, p), &edit)| {
                        let name = acl.accounts.get(&p).map_or("", |a| a.name.as_str());
                        (p, name.into(), edit)
                    })
                    .take(MAX_ENTRIES)
                    .collect();
                Ok(Reply::Shares(shares))
            }
            Request::Accounts => {
                if !self.live(s) {
                    return Err(Error::Denied);
                }
                let accounts = self
                    .store
                    .acl
                    .accounts
                    .iter()
                    .filter(|(_, a)| a.enabled)
                    .map(|(p, a)| (*p, a.name.clone(), a.admin))
                    .take(MAX_ENTRIES)
                    .collect();
                Ok(Reply::Accounts(accounts))
            }
            Request::WhoAmI => {
                if !self.live(s) {
                    return Err(Error::Denied);
                }
                let p = s.session.principal;
                Ok(match self.store.acl.accounts.get(&p) {
                    Some(a) => Reply::Me {
                        principal: p,
                        name: a.name.clone(),
                        admin: a.admin && a.enabled,
                    },
                    None => Reply::Me {
                        principal: 0,
                        name: Default::default(),
                        admin: false,
                    },
                })
            }
            Request::AddAccount { name, password } => {
                let p = s.session.principal;
                if s.object.is_some() || !self.writer(s) || !self.store.acl.is_admin(p) {
                    return Err(Error::Denied);
                }
                if !mbos_model::password::acceptable(&password) {
                    return Err(Error::Malformed);
                }
                let (salt, iterations, hash) = hashed(&password)?;
                let principal = self.store.acl.next_principal();
                self.commit(Record {
                    stamp: None,
                    principal: p,
                    change: Change::Account {
                        principal,
                        name,
                        admin: false,
                        salt,
                        iterations,
                        hash,
                    },
                })?;
                Ok(Reply::Account { principal })
            }
            Request::ChangePassword { old, new } => {
                let p = s.session.principal;
                let Some(a) = self.store.acl.accounts.get(&p) else {
                    return Err(Error::Denied);
                };
                if s.object.is_some()
                    || !self.writer(s)
                    || !mbos_model::password::verify(old.as_bytes(), &a.salt, a.iterations, &a.hash)
                {
                    return Err(Error::Denied);
                }
                if !mbos_model::password::acceptable(&new) {
                    return Err(Error::Malformed);
                }
                let (salt, iterations, hash) = hashed(&new)?;
                self.commit(Record {
                    stamp: None,
                    principal: p,
                    change: Change::Password {
                        principal: p,
                        salt,
                        iterations,
                        hash,
                    },
                })?;
                Ok(Reply::Done)
            }
            Request::Usage => {
                // How full the shared journal is says how much others store (C2).
                if s.object.is_some()
                    || !self.live(s)
                    || (self.store.acl.enforced() && !self.store.acl.is_admin(s.session.principal))
                {
                    return Err(Error::Denied);
                }
                Ok(Reply::Usage {
                    used: self.end,
                    limit: MAX_JOURNAL,
                })
            }
            Request::CreateBaseline { name, shared } => {
                if !self.whole_model(s) || !self.writer(s) {
                    return Err(Error::Denied);
                }
                let mut id = [0; 8];
                vibe_rt::random::fill(&mut id).map_err(|_| Error::Unavailable)?;
                let objects = baseline::manifest(&self.store, |o| self.may(s, o, Operation::Read));
                let (_, id) = self.commit(Record {
                    stamp: None,
                    principal: s.session.principal,
                    change: Change::Baseline {
                        id: u64::from_le_bytes(id).max(1),
                        name,
                        shared,
                        objects,
                    },
                })?;
                Ok(Reply::Baseline { id })
            }
            Request::Baselines => Ok(Reply::Baselines(self.baselines(s)?)),
            Request::OpenBaseline { baseline, after } => {
                let b = self.baseline(s, baseline)?;
                let held = b
                    .objects
                    .range((
                        core::ops::Bound::Excluded(after),
                        core::ops::Bound::Unbounded,
                    ))
                    .filter(|(id, _)| self.may(s, **id, Operation::Read))
                    .filter_map(|(&id, _)| {
                        let (rev, name, collection) = baseline::frozen(&self.store, b, id)?;
                        let o = self.store.get(id)?;
                        Some(BaselineObject {
                            id,
                            rev,
                            latest: o.revision(),
                            trashed: o.trashed,
                            same: o.at(rev)?.same_content(o.latest()),
                            name: name.into(),
                            collection: collection.into(),
                        })
                    });
                let (objects, next) = page(held, |o| o.id, object_size);
                Ok(Reply::BaselineObjects { objects, next })
            }
            Request::AsOfBaseline { baseline, id } => {
                let b = self.baseline(s, baseline)?;
                if !self.may(s, id, Operation::Read) {
                    return Err(Error::Denied);
                }
                // Readable but not frozen there: said so, never answered from the present.
                let (rev, name, _) = baseline::frozen(&self.store, b, id).ok_or(Error::NotFound)?;
                let o = self.store.get(id).ok_or(Error::NotFound)?;
                let links = o
                    .at(rev)
                    .ok_or(Error::NotFound)?
                    .properties
                    .iter()
                    .filter_map(|(key, v)| match v {
                        Value::Reference(x) if self.may(s, x.id, Operation::Read) => {
                            Some(AsOfLink {
                                key: key.clone(),
                                id: x.id,
                                rev: baseline::resolve(&self.store, b, *x),
                                pinned: x.revision != 0,
                                name: baseline::frozen(&self.store, b, x.id)
                                    .map_or("", |f| f.1)
                                    .into(),
                            })
                        }
                        _ => None,
                    })
                    .collect();
                Ok(Reply::AsOf {
                    rev,
                    name: name.into(),
                    first: 0,
                    links,
                })
            }
            Request::CompareBaselines { from, to, after } => {
                let a = Side::At(self.baseline(s, from)?);
                let b = match to {
                    0 => Side::Now,
                    to => Side::At(self.baseline(s, to)?),
                };
                let found = baseline::compare(&self.store, a, b, after, |id| {
                    self.may(s, id, Operation::Read)
                });
                let (items, next) = page(found, |d| d.id, difference_size);
                Ok(Reply::Differences { items, next })
            }
            Request::RestoreBaseline { baseline, objects } => {
                if !self.whole_model(s) || !self.writer(s) {
                    return Err(Error::Denied);
                }
                self.commit(Record {
                    stamp: None,
                    principal: s.session.principal,
                    change: Change::RestoreBaseline {
                        baseline,
                        objects: objects.clone(),
                    },
                })?;
                self.changed = objects.iter().map(|(id, base)| (*id, base + 1)).collect();
                Ok(Reply::Done)
            }
            Request::Backup { offset } => self.backup(s, offset),
            Request::RestoreBackup { .. } => Err(Error::Malformed),
            Request::List => Ok(self.listing(s, "")),
            // ponytail: a linear scan of every current text per query; an index (derived,
            // rebuilt from the journal) when stores outgrow it.
            Request::Search { query } => Ok(self.listing(s, &query)),
            Request::Set { id, field } => {
                let rev = self.current(s, id)?;
                self.commit(Record {
                    stamp: None,
                    principal: s.session.principal,
                    change: Change::Set { id, field },
                })?;
                Ok(Reply::Committed { id, rev })
            }
            Request::Read { id, rev, offset } => {
                if !self.may(s, id, Operation::Read) {
                    return Err(Error::Denied);
                }
                let o = self.store.get(id).ok_or(Error::NotFound)?;
                let rev = if rev == 0 { o.revision() } else { rev };
                let text = &o.at(rev).ok_or(Error::NotFound)?.text;
                let offset = offset as usize;
                if !text.is_char_boundary(offset) {
                    return Err(Error::Malformed);
                }
                Ok(Reply::Document {
                    id,
                    rev,
                    latest: o.revision(),
                    name: o.name.clone(),
                    total: text.len() as u32,
                    text: part(text, offset).into(),
                })
            }
            Request::History { id } => {
                if !self.may(s, id, Operation::Read) {
                    return Err(Error::Denied);
                }
                let o = self.store.get(id).ok_or(Error::NotFound)?;
                let skip = o.revisions.len().saturating_sub(MAX_ENTRIES);
                let mut revisions = (skip..o.revisions.len())
                    .map(|i| {
                        let r = &o.revisions[i];
                        RevInfo {
                            rev: i as u64 + 1,
                            principal: r.principal,
                            restored_from: r.restored_from,
                            len: r.text.len() as u32,
                            stamp: r.stamp.clone(),
                        }
                    })
                    .collect();
                fit_history(&mut revisions);
                Ok(Reply::History { id, revisions })
            }
            Request::Create { name, text } => {
                if s.object.is_some() {
                    return Err(Error::Denied);
                }
                let id = self.store.next_id();
                self.write_check(
                    s,
                    Edit {
                        id,
                        expected: 0,
                        text: &text,
                    },
                    0,
                )?;
                let (id, rev) = self.commit(Record {
                    stamp: None,
                    principal: s.session.principal,
                    change: Change::Create { id, name, text },
                })?;
                Ok(Reply::Committed { id, rev })
            }
            Request::Write { id, base, text } => {
                let current = self.current(s, id)?;
                self.write_check(
                    s,
                    Edit {
                        id,
                        expected: base,
                        text: &text,
                    },
                    current,
                )?;
                // A governed document's new text waits for another person (ADR-0028).
                let change = if self.store.governance.is_governed(id) {
                    Change::Propose {
                        id,
                        base,
                        text,
                        reason: self.why.1.clone(),
                    }
                } else {
                    Change::Revise {
                        id,
                        base,
                        text,
                        restored_from: 0,
                    }
                };
                let proposed = matches!(change, Change::Propose { .. });
                let (id, rev) = self.commit(Record {
                    stamp: None,
                    principal: s.session.principal,
                    change,
                })?;
                Ok(if proposed {
                    Reply::Proposed { proposal: rev }
                } else {
                    Reply::Committed { id, rev }
                })
            }
            Request::Restore { id, base, rev } => {
                let current = self.current(s, id)?;
                let object = self.store.get(id).ok_or(Error::NotFound)?;
                let source = object.at(rev).ok_or(Error::NotFound)?;
                if s.object.is_some()
                    && (source.properties != object.latest().properties
                        || source.binding != object.latest().binding
                        || source.schema != object.latest().schema)
                {
                    return Err(Error::Denied);
                }
                let text = source.text.as_ref().clone();
                self.write_check(
                    s,
                    Edit {
                        id,
                        expected: base,
                        text: &text,
                    },
                    current,
                )?;
                let change = Change::Revise {
                    id,
                    base,
                    text,
                    restored_from: rev,
                };
                let (id, rev) = self.commit(Record {
                    stamp: None,
                    principal: s.session.principal,
                    change,
                })?;
                Ok(Reply::Committed { id, rev })
            }
        }
    }

    /// Whether `s` speaks for its person over the whole model: a live channel not limited to
    /// one object or role. Baselines are of the whole, so nothing less sees them.
    fn whole_model(&self, s: Who) -> bool {
        s.object.is_none() && s.governance == 0 && self.live(s)
    }

    /// Baseline `id` as `s` may see it; unknown and hidden alike are `Denied` (ADR-0029).
    fn baseline(&self, s: Who, id: u64) -> Result<&baseline::Baseline, Error> {
        if !self.whole_model(s) {
            return Err(Error::Denied);
        }
        baseline::find(&self.store, id, s.session.principal, |o| {
            self.may(s, o, Operation::Read)
        })
        .ok_or(Error::Denied)
    }

    /// The baselines `s` may see, the oldest first, each counting only what `s` may read.
    fn baselines(&self, s: Who) -> Result<Vec<BaselineInfo>, Error> {
        if !self.whole_model(s) {
            return Err(Error::Denied);
        }
        let mut v: Vec<BaselineInfo> = self
            .store
            .baselines
            .keys()
            .filter_map(|&id| {
                let b = self.baseline(s, id).ok()?;
                let accounts = &self.store.acl.accounts;
                Some(BaselineInfo {
                    id,
                    name: b.name.clone(),
                    by: b.by,
                    maker: accounts.get(&b.by).map_or("", |a| a.name.as_str()).into(),
                    shared: b.shared,
                    objects: b
                        .objects
                        .keys()
                        .filter(|o| self.may(s, **o, Operation::Read))
                        .count() as u32,
                    time: b.stamp.as_ref().map_or(0, |t| t.time),
                    reason: b.stamp.as_ref().map_or("", |t| t.reason.as_str()).into(),
                })
            })
            .collect();
        v.sort_by_key(|b| (b.time, b.id));
        // One reply: the newest are kept.
        let size = |b: &BaselineInfo| 41 + b.name.len() + b.maker.len() + b.reason.len();
        let (newest, _) = page(v.into_iter().rev(), |b| b.id, size);
        Ok(newest.into_iter().rev().collect())
    }

    /// The objects `s` may read that match `query` (all for ""), the newest last.
    fn listing(&self, s: Who, query: &str) -> Reply {
        let mut v: Vec<Entry> = self
            .store
            .objects
            .iter()
            .filter(|(id, o)| {
                self.may(s, **id, Operation::Read)
                    && o.matches(query, |t| self.may(s, t, Operation::Read))
            })
            .map(|(id, o)| Entry {
                id: *id,
                rev: o.revision(),
                name: o.name.clone(),
                collection: o.collection.clone(),
                trashed: o.trashed,
                is_type: o.latest().schema.is_some(),
                is_file: o.latest().data.is_some(),
            })
            .collect();
        fit(&mut v);
        Reply::Listing(v)
    }

    /// Commits a type change on `id` from a broad writer channel, after the same checks as
    /// `WriteProperties`.
    fn typed(
        &mut self,
        s: Who,
        id: u64,
        change: Change,
        hidden: Properties,
    ) -> Result<Reply, Error> {
        if s.object.is_some() || !self.may(s, id, Operation::Write) {
            return Err(Error::Denied);
        }
        let mut rec = Record {
            stamp: None,
            principal: s.session.principal,
            change,
        };
        mbos_model::preview::validate(
            &self.store,
            s.session.generation,
            s.session.principal,
            &rec,
            |t| self.may(s, t, Operation::Read),
            |t| self.may(s, t, Operation::Write),
        )?;
        keep(&mut rec.change, hidden);
        let (id, rev) = self.commit(rec)?;
        Ok(Reply::Committed { id, rev })
    }

    /// The current revision of `id`, after checking `s` may write it (so a refusal does not
    /// reveal whether the object exists).
    fn current(&self, s: Who, id: u64) -> Result<u64, Error> {
        if !self.may(s, id, Operation::Write) {
            return Err(Error::Denied);
        }
        self.store
            .get(id)
            .map(|o| o.revision())
            .ok_or(Error::NotFound)
    }

    /// Whether `s` may change the shares of `id`: a broad writer that sees it (the owner
    /// check is the store's; a hidden object is refused like a missing one).
    fn sharing(&self, s: Who, id: u64) -> Result<(), Error> {
        if s.object.is_some()
            || s.governance != 0
            || !self.writer(s)
            || !self.store.acl.enforced()
            || !self.may(s, id, Operation::Read)
        {
            return Err(Error::Denied);
        }
        Ok(())
    }

    /// One request on a login channel (ADR-0027): the reply, and the notice for the launcher
    /// after a successful login.
    fn login(&mut self, req: LoginRequest) -> (LoginReply, Option<SessionNotice>) {
        if self.failed {
            return (LoginReply::Failed(Error::Unavailable), None);
        }
        self.why = ("system".into(), Default::default());
        match req {
            LoginRequest::State => (
                LoginReply::State {
                    accounts: self.store.acl.enforced(),
                },
                None,
            ),
            LoginRequest::FirstAccount { name, password } => {
                if self.store.acl.enforced() {
                    return (LoginReply::Failed(Error::Denied), None);
                }
                if !mbos_model::acl::valid_person(&name)
                    || !mbos_model::password::acceptable(&password)
                {
                    return (LoginReply::Failed(Error::Malformed), None);
                }
                let (salt, iterations, hash) = match hashed(&password) {
                    Ok(h) => h,
                    Err(e) => return (LoginReply::Failed(e), None),
                };
                let principal = mbos_model::acl::FIRST_PRINCIPAL;
                let created = self.commit(Record {
                    stamp: None,
                    principal: SYSTEM,
                    change: Change::Account {
                        principal,
                        name,
                        admin: true,
                        salt,
                        iterations,
                        hash,
                    },
                });
                match created {
                    Ok(_) => self.session(principal),
                    Err(e) => (LoginReply::Failed(e), None),
                }
            }
            LoginRequest::Login { name, password } => {
                let wait = self.login_after.saturating_sub(monotonic());
                if wait > 0 {
                    return (refused(wait), None);
                }
                // The same work whether or not the name exists, so time says nothing.
                let found = self
                    .store
                    .acl
                    .by_name(&name)
                    .map(|(p, a)| (p, a.enabled, a.salt, a.iterations, a.hash));
                let (salt, iterations, hash) = found
                    .map_or(([0; 16], mbos_model::password::ITERATIONS, [0; 32]), |f| {
                        (f.2, f.3, f.4)
                    });
                let right =
                    mbos_model::password::verify(password.as_bytes(), &salt, iterations, &hash);
                match found {
                    Some((p, true, ..)) if right => self.session(p),
                    _ => {
                        let principal = found.map_or(0, |f| f.0);
                        // A full journal still refuses the login; the delay then cannot grow.
                        let _ = self.commit(Record {
                            stamp: None,
                            principal: SYSTEM,
                            change: Change::LoginFailed { principal },
                        });
                        let delay = self.store.acl.login_delay();
                        self.login_after = monotonic() + delay;
                        (refused(delay), None)
                    }
                }
            }
        }
    }

    /// Records a successful login and the notice for the launcher.
    fn session(&mut self, principal: u32) -> (LoginReply, Option<SessionNotice>) {
        if let Err(e) = self.commit(Record {
            stamp: None,
            principal: SYSTEM,
            change: Change::Login { principal },
        }) {
            return (LoginReply::Failed(e), None);
        }
        let a = &self.store.acl.accounts[&principal];
        println!("modeld: {} logged in", a.name);
        (
            LoginReply::Ok,
            Some(SessionNotice {
                principal,
                name: a.name.clone(),
                admin: a.admin,
            }),
        )
    }

    /// Whether `s` may see the object a proposal changes (C6: review needs read).
    fn reviewer(&self, s: Who, p: &Pending) -> bool {
        matches!(p.rec.change, Change::Revise { id, .. } if self.may(s, id, Operation::Read))
    }

    /// A person's review of a pending proposal (ADR-0028): only another approver (a
    /// writer of the document from a broad channel) sees it, with the impact they may see
    /// and the digest an approval must carry. A proposal to stop requiring approval has
    /// `base` 0, no text and no impact.
    fn review(&self, s: Who, proposal: u64) -> Result<Reply, Error> {
        // Unknown and not allowed alike: a number says nothing about other documents.
        let p = self
            .store
            .governance
            .pending
            .get(&proposal)
            .ok_or(Error::Denied)?;
        if s.object.is_some() || p.by == s.session.principal || !self.may(s, p.id, Operation::Write)
        {
            return Err(Error::Denied);
        }
        let impact = if p.base == 0 {
            Vec::new()
        } else {
            mbos_model::graph::impact(&self.store, p.id, |id| self.may(s, id, Operation::Read))?
        };
        if impact.len() > MAX_ENTRIES {
            return Err(Error::Exhausted);
        }
        // The dialog shows the beginning; the digest covers all of it.
        let mut end = p.text.len().min(mbos_model::proto::CHUNK);
        while !p.text.is_char_boundary(end) {
            end -= 1;
        }
        Ok(Reply::Proposal {
            proposal,
            id: p.id,
            base: p.base,
            principal: p.by,
            text: p.text[..end].into(),
            reason: p.reason.clone(),
            digest: self.candidate(proposal)?,
            impact,
        })
    }

    /// The digest of pending `proposal` at the current journal head: what an approval binds.
    fn candidate(&self, proposal: u64) -> Result<[u8; 32], Error> {
        let p = self
            .store
            .governance
            .pending
            .get(&proposal)
            .ok_or(Error::NotFound)?;
        let mut bytes = proposal.to_le_bytes().to_vec();
        bytes.extend(
            Record {
                stamp: None,
                principal: p.by,
                change: Change::Propose {
                    id: p.id,
                    base: p.base,
                    text: p.text.as_str().into(),
                    reason: p.reason.clone(),
                },
            }
            .encode(),
        );
        Ok(journal::digest(&self.head, &bytes))
    }

    fn proposal_reply(proposal: u64, p: &Pending) -> Result<Reply, Error> {
        let Change::Revise { id, base, text, .. } = &p.rec.change else {
            return Err(Error::Malformed);
        };
        Ok(Reply::Proposal {
            proposal,
            id: *id,
            base: *base,
            principal: p.rec.principal,
            text: text.clone(),
            reason: p.reason.clone(),
            digest: p.digest,
            impact: p.review.impact.clone(),
        })
    }

    fn control(&mut self, c: Control, handles: &mut Vec<Handle>, conns: &mut Vec<Conn>) {
        match c {
            Control::Bind {
                principal,
                write,
                backup,
            } => {
                let Some(h) = handles.pop() else { return };
                let is_channel = h
                    .info()
                    .is_ok_and(|i| i.obj_type == obj::CHANNEL && i.rights & SERVED == SERVED);
                if !is_channel || room(conns, principal).is_err() {
                    println!("modeld: bind for principal {} refused", principal);
                    return;
                }
                let g = self.grants.entry(principal).or_insert(Grants {
                    live: false,
                    generation: 1,
                });
                g.live = true;
                conns.push(Conn {
                    ch: Channel::from_handle(h),
                    who: Who {
                        session: Session {
                            principal,
                            generation: g.generation,
                        },
                        write,
                        backup,
                        object: None,
                        governance: 0,
                    },
                    draft: Default::default(),
                    note: None,
                    pending: None,
                    login: None,
                });
            }
            Control::BindGovernance { principal, approve } => {
                let Some(h) = handles.pop() else {
                    return;
                };
                if !h
                    .info()
                    .is_ok_and(|i| i.obj_type == obj::CHANNEL && i.rights & SERVED == SERVED)
                    || room(conns, principal).is_err()
                {
                    return;
                }
                let g = self.grants.entry(principal).or_insert(Grants {
                    live: false,
                    generation: 1,
                });
                g.live = true;
                conns.push(Conn {
                    ch: Channel::from_handle(h),
                    who: Who {
                        session: Session {
                            principal,
                            generation: g.generation,
                        },
                        write: false,
                        backup: false,
                        object: None,
                        governance: if approve { 2 } else { 1 },
                    },
                    draft: Default::default(),
                    note: None,
                    pending: None,
                    login: None,
                });
            }
            Control::BindLogin => {
                // [login server end, notice write end], in the order sent.
                let (Some(notify), Some(h)) = (handles.pop(), handles.pop()) else {
                    return;
                };
                let served = h
                    .info()
                    .is_ok_and(|i| i.obj_type == obj::CHANNEL && i.rights & SERVED == SERVED);
                let tells = notify
                    .info()
                    .is_ok_and(|i| i.obj_type == obj::CHANNEL && i.rights & rights::WRITE != 0);
                // Login channels count as principal 0's: at most `MAX_PER_PRINCIPAL`.
                if !served || !tells || room(conns, 0).is_err() {
                    println!("modeld: login channel refused");
                    return;
                }
                conns.push(Conn {
                    ch: Channel::from_handle(h),
                    who: Who {
                        session: Session {
                            principal: 0,
                            generation: 0,
                        },
                        write: false,
                        backup: false,
                        object: None,
                        governance: 0,
                    },
                    draft: Default::default(),
                    note: None,
                    pending: None,
                    login: Some(Channel::from_handle(notify)),
                });
            }
            Control::Logout { principal } => {
                if self.store.acl.accounts.contains_key(&principal) {
                    self.why = ("system".into(), Default::default());
                    let _ = self.commit(Record {
                        stamp: None,
                        principal: SYSTEM,
                        change: Change::Logout { principal },
                    });
                }
                self.control(Control::Revoke { principal }, handles, conns);
            }
            Control::Revoke { principal } => {
                self.pending
                    .retain(|_, p| p.who.session.principal != principal);
                if let Some(g) = self.grants.get_mut(&principal) {
                    g.live = false;
                    g.generation += 1;
                }
                // Its channels are refused from now on (`live`) but keep their slots until
                // closed: replies queued before the revocation stay charged to modeld until
                // then, so dropping them here would let grant cycles pin modeld's budget.
                println!("modeld: principal {} revoked", principal);
            }
        }
    }
}

/// Nanoseconds since boot (never goes back).
fn monotonic() -> u64 {
    vibe_rt::time::Instant::now().as_nanos()
}

/// Adds the hidden links an edit keeps (`Service::hidden_links`) to its properties.
fn keep(change: &mut Change, hidden: Properties) {
    if let Change::Properties { properties, .. } | Change::BindSchema { properties, .. } = change {
        properties.extend(hidden);
    }
}

/// A new password's salt, iteration count and hash; `Unavailable` without randomness.
fn hashed(password: &str) -> Result<([u8; 16], u32, [u8; 32]), Error> {
    let mut salt = [0; 16];
    vibe_rt::random::fill(&mut salt).map_err(|_| Error::Unavailable)?;
    let iterations = mbos_model::password::ITERATIONS;
    Ok((
        salt,
        iterations,
        mbos_model::password::derive(password.as_bytes(), &salt, iterations),
    ))
}

/// A refused login, telling how many whole seconds remain before the next is checked.
fn refused(wait_ns: u64) -> LoginReply {
    LoginReply::Refused {
        wait_s: wait_ns.div_ceil(1_000_000_000).min(u32::MAX as u64) as u32,
    }
}

/// Queues `bytes` (and `hs`) for `c`'s client, or keeps them as its pending reply when its
/// end is full. False when the channel must be closed (its client is gone).
fn send(c: &mut Conn, bytes: Vec<u8>, mut hs: Vec<Handle>) -> bool {
    match c.ch.write(&bytes, &mut hs) {
        Ok(()) => true,
        Err(vibe_rt::Error::SHOULD_WAIT) => {
            c.pending = Some((bytes, hs));
            true
        }
        Err(_) => false,
    }
}

/// Whether one more channel of `principal` may be served.
fn room(conns: &[Conn], principal: u32) -> Result<(), Error> {
    let mine = conns
        .iter()
        .filter(|c| c.who.session.principal == principal)
        .count();
    if conns.len() >= MAX_CLIENTS || mine >= MAX_PER_PRINCIPAL {
        return Err(Error::Exhausted);
    }
    Ok(())
}

/// What a delegated channel may reach, relative to its parent.
enum Scope {
    /// The parent's exact scope and rights, except the backup grant (`Delegate`).
    Same,
    /// One object, read or read and write, never more than the parent (`DelegateObject`).
    Object(u64, bool),
    /// Every object the parent's principal may read, writing nothing (`DelegateRead`,
    /// ADR-0025). Refused to an object-scoped parent: it would widen itself.
    ReadOnly,
}

/// A new channel bound to the same principal and grant generation as `who`, reaching `scope`.
fn delegate(
    svc: &Service,
    mut who: Who,
    scope: Scope,
    conns: &mut Vec<Conn>,
) -> Result<Handle, Error> {
    let s = who.session;
    let live = svc
        .grants
        .get(&s.principal)
        .is_some_and(|g| g.live && g.generation == s.generation);
    if !live {
        return Err(Error::Denied);
    }
    if svc.failed {
        return Err(Error::Unavailable);
    }
    if who.governance != 0 {
        return Err(Error::Denied);
    }
    match scope {
        // Legacy delegation from a scoped parent retains its exact scope and rights.
        Scope::Same => {}
        Scope::Object(id, write) => {
            if !svc.may(who, id, Operation::Read) || (write && !svc.may(who, id, Operation::Write))
            {
                return Err(Error::Denied);
            }
            if svc.store.get(id).is_none() {
                return Err(Error::NotFound);
            }
            who.object = Some(id);
            who.write = write;
        }
        Scope::ReadOnly => {
            if who.object.is_some() {
                return Err(Error::Denied);
            }
            who.write = false;
        }
    }
    room(conns, s.principal)?;
    let (client, server) = Channel::create().map_err(|_| Error::Exhausted)?;
    let h = client
        .into_handle()
        .duplicate(mbos_client::CLIENT_RIGHTS)
        .map_err(|_| Error::Exhausted)?;
    conns.push(Conn {
        ch: server,
        // The backup grant is the bound app's alone: never handed on (an Editor that
        // Documents opens gets plain access).
        who: Who {
            backup: false,
            ..who
        },
        draft: Default::default(),
        note: None,
        pending: None,
        login: None,
    });
    Ok(h)
}

fn hex8(d: &Digest) -> alloc::string::String {
    d[..4].iter().map(|b| alloc::format!("{:02x}", b)).collect()
}

fn main() {
    let store = take_startup_handle_of_type(obj::RESOURCE);
    let control = take_startup_handle_of_type(obj::CHANNEL).map(Channel::from_handle);
    let (Some(store), Some(control)) = (store, control) else {
        println!("modeld: started without the model store and control channel; exiting");
        vibe_rt::process::exit(EXIT_NOTHING_TO_SERVE);
    };
    let file = match File::model_store(&store) {
        Ok(f) => f,
        Err(e) => {
            println!("modeld: cannot open the model store ({:?}); exiting", e);
            vibe_rt::process::exit(EXIT_NOTHING_TO_SERVE);
        }
    };
    let mut svc = Service::open(file, store);
    let mut conns: Vec<Conn> = Vec::new();
    let mut items = Vec::new();
    loop {
        items.clear();
        items.push(wait_item(&control, signals::READABLE));
        for c in &conns {
            let wanted = if c.pending.is_some() {
                signals::WRITABLE
            } else {
                signals::READABLE
            };
            items.push(wait_item(&c.ch, wanted | signals::PEER_CLOSED));
        }
        if let Err(e) = wait_many(&mut items, None) {
            // Every item is a channel checked to carry WAIT: this is a broken invariant.
            // Stop rather than spin; clients see PEER_CLOSED.
            println!("modeld: wait failed ({:?}); stopping", e);
            vibe_rt::process::exit(1);
        }
        let mut closed = Vec::new();
        for (i, it) in items[1..].iter().enumerate() {
            if let Some((bytes, hs)) = conns[i].pending.take() {
                if it.observed & signals::PEER_CLOSED != 0 || !send(&mut conns[i], bytes, hs) {
                    closed.push(i);
                }
                continue;
            }
            if it.observed & signals::READABLE != 0 {
                let (mut buf, mut hs) = (Vec::new(), Vec::new());
                if conns[i].ch.read(&mut buf, &mut hs).is_err() {
                    closed.push(i);
                    continue;
                }
                if conns[i].login.is_some() {
                    let reply = match LoginRequest::decode(&buf) {
                        Ok((seq, req)) if hs.is_empty() => {
                            let (reply, notice) = svc.login(req);
                            if let (Some(n), Some(tell)) = (notice, &conns[i].login) {
                                let _ = tell.write(&n.encode(), &mut Vec::new());
                            }
                            reply.encode(seq)
                        }
                        Ok((seq, _)) => LoginReply::Failed(Error::Malformed).encode(seq),
                        Err(_) => LoginReply::Failed(Error::Malformed).encode(0),
                    };
                    if !send(&mut conns[i], reply, Vec::new()) {
                        closed.push(i);
                    }
                    continue;
                }
                let who = conns[i].who;
                let delegation = match Request::decode(&buf) {
                    Ok((seq, Request::Delegate)) => Some((seq, Scope::Same)),
                    Ok((seq, Request::DelegateObject { id, write })) => {
                        Some((seq, Scope::Object(id, write)))
                    }
                    Ok((seq, Request::DelegateRead)) => Some((seq, Scope::ReadOnly)),
                    _ => None,
                };
                if let Some((seq, scope)) = delegation
                    && hs.is_empty()
                {
                    conns[i].draft = Default::default();
                    conns[i].note = None;
                    let reply = delegate(&svc, who, scope, &mut conns);
                    let (bytes, out) = match reply {
                        Ok(h) => (Reply::Session.encode(seq), alloc::vec![h]),
                        Err(e) => (Reply::Failed(e).encode(seq), Vec::new()),
                    };
                    if !send(&mut conns[i], bytes, out) {
                        closed.push(i);
                    }
                    continue;
                }
                let staged = conns.iter().map(|c| c.draft.capacity()).sum();
                let principal_staged = conns
                    .iter()
                    .filter(|c| c.who.session.principal == who.session.principal)
                    .map(|c| c.draft.capacity())
                    .sum();
                let Conn { draft, note, .. } = &mut conns[i];
                svc.changed.clear();
                let (seq, reply) = match Request::decode(&buf) {
                    // A client never sends handles; any it does are closed with `hs`.
                    Ok((seq, req)) if hs.is_empty() => {
                        match svc.handle(who, req, draft, note, staged, principal_staged) {
                            Ok(r @ Reply::Committed { id, rev }) => {
                                svc.changed.push((id, rev));
                                (seq, r)
                            }
                            Ok(r) => (seq, r),
                            Err(e) => (seq, Reply::Failed(e)),
                        }
                    }
                    Ok((seq, _)) => {
                        *draft = Default::default();
                        *note = None;
                        (seq, Reply::Failed(Error::Malformed))
                    }
                    Err(_) => {
                        *draft = Default::default();
                        *note = None;
                        (0, Reply::Failed(Error::Malformed))
                    }
                };
                if !send(&mut conns[i], reply.encode(seq), Vec::new()) {
                    closed.push(i);
                }
                for &(id, rev) in &svc.changed {
                    let notice = Reply::Changed { id, rev }.encode(0);
                    for (j, c) in conns.iter().enumerate() {
                        // Best effort: a notice that does not fit is dropped (a reply is
                        // waiting for room, or the client is behind); never queued behind a
                        // pending reply.
                        if j != i && c.pending.is_none() && svc.may(c.who, id, Operation::Read) {
                            let _ = c.ch.write(&notice, &mut Vec::new());
                        }
                    }
                }
                if svc.stop {
                    // The reply is queued at the client; init starts the service again.
                    return;
                }
            } else if it.observed & signals::PEER_CLOSED != 0 {
                closed.push(i);
            }
        }
        for i in closed.into_iter().rev() {
            conns.remove(i);
        }
        // Last: a bind or revocation changes `conns`, which `items[1..]` indexes above.
        let mut buf = Vec::new();
        let mut hs = Vec::new();
        if items[0].observed & signals::READABLE != 0 && control.read(&mut buf, &mut hs).is_ok() {
            match Control::decode(&buf) {
                Ok(c) => svc.control(c, &mut hs, &mut conns),
                Err(_) => println!("modeld: malformed control message"),
            }
        }
    }
}

/// The staged parts and the last one as one text, or `Malformed` if they are not UTF-8.
fn whole(mut parts: Vec<u8>, last: &str) -> Result<alloc::string::String, Error> {
    parts.extend_from_slice(last.as_bytes());
    alloc::string::String::from_utf8(parts).map_err(|_| Error::Malformed)
}
