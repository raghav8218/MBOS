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
//!
//! From the first account on the journal is sealed on the disk (`mbos_model::vault`,
//! ADR-0034). After a start it is locked: nothing is served until a person's password or
//! the recovery key opens it. The key then stays in this process until it stops.

#![no_std]
#![no_main]

extern crate alloc;

mod hasher;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use mbos_model::agent::{Effect, State};
use mbos_model::baseline::{self, Side};
use mbos_model::capability::{Grant, Operation};
use mbos_model::governance::{Candidate, Content, Draft, Proposal};
use mbos_model::journal::{self, Digest};
use mbos_model::proto::{
    AgentInfo, AsOfLink, AuditLine, BaselineInfo, BaselineObject, CHUNK, Control, EffectInfo,
    Entry, LoginReply, LoginRequest, MAX_ENTRIES, Pending, PlanItem, Reply, Request, RevInfo,
    Review, SessionNotice, Staged, difference_size, fit, fit_history, object_size, page, part,
};
use mbos_model::semantic::{Properties, Value};
use mbos_model::store::{Change, Field, Record, Store};
use mbos_model::vault::{self, Header, Key};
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

/// Most client channels served at once (one wait item each, plus the fixed ones); a
/// bind or delegation beyond is refused.
const MAX_CLIENTS: usize = limits::WAIT_MANY_MAX - FIXED;
/// Wait items before the channels: the control channel and the hasher.
const FIXED: usize = 2;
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
    /// May decide other persons' proposals: only the channel the launcher binds for its own
    /// Approvals, never handed on (ADR-0031).
    approve: bool,
    /// None for launcher-bound channels, unrestricted legacy delegated channels and read-only
    /// delegated channels (`DelegateRead`).
    object: Option<u64>,
    /// The channel of an agent (ADR-0033): it reads what its grant names and proposes
    /// (`AgentPropose`), nothing else, whatever the person it acts for may do.
    agent: Option<u32>,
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
    /// The password hash its last request waits for; until it is answered the channel is not
    /// read (`hasher`).
    job: Option<Job>,
    /// A login channel (ADR-0027): only [`LoginRequest`]s, and the launcher's notice channel
    /// to tell a successful login on.
    login: Option<Channel>,
    /// What this login channel does once its recovery key is written down.
    offer: Option<Offer>,
}

/// A sealing that waits for its recovery key to be written down ([`LoginRequest::Kept`]).
struct Offer {
    vault: Vault,
    /// The first account, or none: an account there was before journals were sealed.
    account: Option<Change>,
    principal: u32,
}

/// The key of the journal on the disk and the header it is written with.
struct Vault {
    header: Header,
    key: Key,
}

/// A request waiting for a password hash.
struct Job {
    token: u64,
    seq: u32,
    step: Step,
}

/// What a finished hash is for. Where the journal is sealed, a second hash of the same
/// password follows: the one that opens it.
enum Step {
    /// A login on a locked journal.
    Unlock,
    /// A login: the account of that name, if enabled, its stored hash, and the password.
    Login(Option<u32>, bool, [u8; 32], String),
    /// A place in the header for a person who has just logged in.
    Slot(u32),
    /// The first account, or another one: its name, the salt of the new hash, the password.
    First(String, [u8; 16], String),
    Add(String, [u8; 16], String),
    /// The first sealing, for a new account or one that was there before.
    Seal(Header, u32, Option<Change>),
    /// A password change: first the current password against the stored hash, then the new.
    Old([u8; 32], String),
    New(u32, [u8; 16], String),
    /// A new or changed account, with its place in the header.
    Place(u32, Change),
}

/// A hash to compute before a request can be answered.
struct Hash {
    password: String,
    salt: [u8; 16],
    iterations: u32,
    step: Step,
}

/// What the first half of a request on a password comes to.
enum Begun<T> {
    Answer(T),
    Hash(Hash),
}

type LoginAnswer = (LoginReply, Option<SessionNotice>);

fn random(b: &mut [u8]) -> Result<(), Error> {
    vibe_rt::random::fill(b).map_err(|_| Error::Unavailable)
}

/// Most bytes of appended parts held for all channels together.
const MAX_DRAFTS: usize = 8 * 1024 * 1024;
const MAX_PRINCIPAL_DRAFTS: usize = 2 * MAX_TEXT;

struct Service {
    // MODEL_STORE resource moved by init; no duplicate right. TRANSFER is required by spawn.
    resource: Handle,
    file: File,
    store: Store,
    head: Digest,
    end: u64,
    /// The journal could not be verified or written back to a known state.
    failed: bool,
    /// The file is sealed.
    sealed: bool,
    /// Which start this is: random (`SessionNotice::start`).
    start: u64,
    /// The header of a sealed journal nobody has opened since the start (`failed` too).
    locked: Option<Header>,
    /// Wrong passwords since then: nothing can be recorded yet.
    guesses: u32,
    /// None: the journal is in the clear.
    vault: Option<Vault>,
    /// A backup replaced the journal: the service stops once the reply is sent, and init
    /// starts it again from the restored journal.
    stop: bool,
    grants: BTreeMap<u32, Grants>,
    /// `(source, reason)` stamped on the records the request being handled commits.
    why: (alloc::string::String, alloc::string::String),
    /// `(object, revision)` the request being handled touched, and what a client must be
    /// allowed on it to be told.
    changed: Vec<(u64, u64, Operation)>,
    /// No login is checked before this monotonic time (ns; ADR-0027): set from the last
    /// failure, or from the start when the journal holds a run of failures. Wall clock
    /// times are never used, so a missing or jumping clock cannot lock anyone out.
    login_after: u64,
    /// Random at every start: what turns the journal's head and a candidate into tokens
    /// that say nothing (`token`).
    secret: [u8; 32],
    /// Wrong current passwords of each person since their last right one, and when the next
    /// is looked at (monotonic). In memory only: a restart forgets them.
    tries: BTreeMap<u32, (u32, u64)>,
    /// The bundle each person is exporting or importing. In memory only.
    bundles: BTreeMap<u32, Vec<u8>>,
}

impl Service {
    fn open(file: File, resource: Handle) -> Service {
        let mut s = Service {
            resource,
            file,
            store: Store::default(),
            head: [0; 32],
            end: 0,
            failed: true,
            sealed: false,
            start: 0,
            locked: None,
            guesses: 0,
            vault: None,
            stop: false,
            grants: BTreeMap::new(),
            why: ("system".into(), alloc::string::String::new()),
            changed: Vec::new(),
            login_after: 0,
            secret: [0; 32],
            tries: BTreeMap::new(),
            bundles: BTreeMap::new(),
        };
        if vibe_rt::random::fill(&mut s.secret).is_err() {
            println!("modeld: no randomness for review tokens; refusing requests");
            return s;
        }
        let bytes = match read_whole(&s.file) {
            Ok(b) => b,
            Err(e) => {
                println!(
                    "modeld: cannot read the journal ({:?}); refusing requests",
                    e
                );
                return s;
            }
        };
        s.start = u64::from_le_bytes(core::array::from_fn(|i| s.secret[i]))
            ^ vibe_rt::time::Instant::now().as_nanos();
        if vault::is_sealed(&bytes) {
            s.sealed = true;
            match Header::decode(&bytes) {
                Ok((h, _)) => {
                    println!("modeld: the journal is sealed; waiting for a login");
                    s.locked = Some(h);
                }
                Err(_) => println!("modeld: journal damaged at byte 0; refusing requests"),
            }
            return s;
        }
        match journal::replay(&bytes) {
            Ok(r) => {
                let (valid, torn, new) = (r.valid, r.torn, r.records == 0);
                if s.serve(r, valid, torn) {
                    if new {
                        s.add_guide();
                    }
                    s.name_instance();
                }
            }
            Err(c) => damaged(&c),
        }
        s
    }

    /// Serves what was replayed from the first `valid` bytes of the file; false if the
    /// `torn` bytes after them cannot be dropped.
    fn serve(&mut self, r: journal::Replay, valid: u64, torn: u64) -> bool {
        if torn > 0 {
            if self
                .file
                .set_len(valid)
                .and_then(|()| self.file.sync_all())
                .is_err()
            {
                println!("modeld: cannot drop a torn append; refusing requests");
                return false;
            }
            println!(
                "modeld: recovered: dropped {} bytes of an interrupted append",
                torn
            );
        }
        println!(
            "modeld: ready, {} records, {} objects, head {}",
            r.records,
            r.store.objects.len(),
            hex8(&r.head)
        );
        (self.store, self.head, self.end, self.failed) = (r.store, r.head, valid, false);
        // A restart does not shorten the wait: it starts again from now.
        self.login_after = monotonic() + self.store.acl.login_delay();
        true
    }

    /// Opens the locked journal with `key`.
    fn unlock(&mut self, key: Key) -> Result<(), Error> {
        let header = self.locked.clone().ok_or(Error::Malformed)?;
        // A read that fails now may not later: still locked.
        let bytes = read_whole(&self.file).map_err(|_| Error::Unavailable)?;
        let opened = vault::open(&bytes, &key).map_err(|c| {
            damaged(&c);
            self.locked = None;
            Error::Unavailable
        })?;
        drop(bytes);
        if !self.serve(opened.replay, opened.valid, opened.torn) {
            return Err(Error::Unavailable);
        }
        (self.locked, self.vault) = (None, Some(Vault { header, key }));
        Ok(())
    }

    /// Writes the whole journal again, sealed as `vault` says, with `rec` (if any) at its
    /// end: all of it or nothing, so that a person's account and place never differ.
    fn reseal(&mut self, vault: Vault, rec: Option<Record>) -> Result<(), Error> {
        let mut now = alloc::vec![0; self.end as usize];
        let mut got = 0;
        while got < now.len() {
            match self.file.read_at(&mut now[got..], got as u64) {
                Ok(0) | Err(_) => return Err(Error::Unavailable),
                Ok(n) => got += n,
            }
        }
        let mut made = vault.header.encode(&vault.key);
        match &self.vault {
            // The data key never changes: what is sealed stays as it is.
            Some(_) => {
                let (_, start) = Header::decode(&now).map_err(|_| Error::Unavailable)?;
                made.extend_from_slice(&now[start..]);
            }
            None => made.extend(vault.key.seal_all(&now, &mut random)?),
        }
        drop(now);
        let mut head = self.head;
        let rec = match rec {
            Some(rec) => {
                let (rec, frame, h) = self.prepare(rec)?;
                made.extend(vault.key.seal(&frame, &mut random)?);
                head = h;
                Some(rec)
            }
            None => None,
        };
        // As `journal_room`: what is kept for logins stays free.
        if made.len() as u64 + mbos_model::RESERVED > MAX_JOURNAL {
            return Err(Error::Exhausted);
        }
        self.replace(&made)?;
        self.sealed = true;
        // From here on the old file is gone: without the new one nothing can be served.
        self.failed = true;
        match File::model_store(&self.resource) {
            Ok(f) => self.file = f,
            Err(_) => {
                self.stop = true;
                return Err(Error::Unavailable);
            }
        }
        (self.end, self.head, self.failed) = (made.len() as u64, head, false);
        self.vault = Some(vault);
        if let Some(rec) = rec {
            self.store.apply(rec)?;
        }
        Ok(())
    }

    /// Puts `bytes` in place of the journal file, whole or not at all. When that cannot be
    /// told, the service stops and starts again from what is there.
    fn replace(&mut self, bytes: &[u8]) -> Result<(), Error> {
        // Keep the active journal untouched until a complete staging file is durable.
        let staged = File::model_stage(&self.resource).map_err(|_| Error::Unavailable)?;
        // Bounded chunks also give crash tests an observable in-progress write boundary.
        let mut written = Ok(());
        for (i, chunk) in bytes.chunks(CHUNK).enumerate() {
            written = staged.write_all_at(chunk, (i * CHUNK) as u64);
            if written.is_err() {
                break;
            }
            if i == 0 {
                println!("modeld: restore staging write started");
            }
        }
        if written.and_then(|()| staged.sync_all()).is_err() {
            // What was written would keep the disk full for everyone.
            let emptied = staged.set_len(0).and_then(|()| staged.sync_all());
            println!(
                "modeld: no room to write the journal again; nothing changed ({:?})",
                emptied
            );
            return Err(Error::Exhausted);
        }
        drop(staged);
        println!("modeld: restore staging durable");
        println!("modeld: restore publishing");
        if File::model_publish(&self.resource).is_err() {
            // Do not serve using the old open inode.
            (self.stop, self.failed) = (true, true);
            println!("modeld: restore publication outcome unknown; restarting");
            return Err(Error::Unavailable);
        }
        Ok(())
    }

    /// Gives this installation its random identity, once (ADR-0032).
    fn name_instance(&mut self) {
        let mut id = [0; 16];
        if self.store.instance.is_some() || vibe_rt::random::fill(&mut id).is_err() {
            return;
        }
        let done = self.commit(Record {
            stamp: None,
            principal: SYSTEM,
            change: Change::Instance { id },
        });
        if done.is_err() {
            println!("modeld: no identity for this installation: export is not available");
        }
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
        // Sealed and not opened, it is not known.
        !(self.failed && self.sealed) && self.store.acl.accounts.len() <= 1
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

    /// The backup at `path`, complete and opened: with this journal's key, or with the
    /// `recovery` key of the installation that sealed it.
    fn read_backup(
        &self,
        who: Who,
        path: &str,
        recovery: &str,
    ) -> Result<(Vec<u8>, journal::Replay), Error> {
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
        let refused = || {
            println!("modeld: {} is not a complete backup; refused", path);
            Error::Malformed
        };
        let (replay, torn) = if vault::is_sealed(&bytes) {
            let (header, start) = Header::decode(&bytes).map_err(|_| refused())?;
            let ours = self.vault.as_ref().map(|v| &v.key);
            let theirs = header.recover(recovery);
            let key = ours
                .filter(|k| header.encode(k) == bytes[..start])
                .or(theirs.as_ref())
                .ok_or(Error::Conflict)?;
            let o = vault::open(&bytes, key).map_err(|_| refused())?;
            (o.replay, o.torn)
        } else {
            let r = journal::replay(&bytes).map_err(|_| refused())?;
            let torn = r.torn;
            (r, torn)
        };
        if torn != 0 || replay.records == 0 {
            return Err(refused());
        }
        Ok((bytes, replay))
    }

    /// Replaces the journal with the backup at `path` once it replays completely to `head`.
    fn restore_backup(
        &mut self,
        who: Who,
        path: &str,
        head: &Digest,
        recovery: &str,
    ) -> Result<Reply, Error> {
        let (bytes, replay) = self.read_backup(who, path, recovery)?;
        if replay.head != *head {
            println!("modeld: {} is not the backup confirmed; refused", path);
            return Err(Error::Malformed);
        }
        let records = replay.records;
        drop(replay);
        self.replace(&bytes)?;
        self.stop = true;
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
        if let Some(a) = who.agent
            && (op != Operation::Read || !self.store.agent_can(a, id, false))
        {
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
            || (who.agent.is_some() && !self.may(who, id, Operation::Read))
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

    /// Stamps `rec` (ADR-0022: the wall clock now, `why`) and checks it: the record, its
    /// frame and the head after it.
    fn prepare(&self, mut rec: Record) -> Result<(Record, Vec<u8>, Digest), Error> {
        // No clock (or a failing one): 0, "time not recorded"; a commit is never refused for it.
        // The pieces of a bundle are not dated: the import that follows is.
        let dated = !matches!(rec.change, Change::ImportPart { .. });
        let time = vibe_rt::time::wall_clock_ns().unwrap_or(0);
        let stamp = self.store.stamp(time, &self.why.0, &self.why.1);
        if stamp.anomaly {
            println!(
                "modeld: clock anomaly: commit time {} is before the previous record's; marked",
                time
            );
        }
        rec.stamp = dated.then_some(stamp);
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
        if !journal::fits(&bytes) {
            return Err(Error::Malformed);
        }
        Ok((rec, bytes, head))
    }

    /// Prepares `rec`, then appends and applies it.
    fn commit(&mut self, rec: Record) -> Result<(u64, u64), Error> {
        if self.failed {
            return Err(Error::Unavailable);
        }
        let (rec, mut bytes, head) = self.prepare(rec)?;
        if let Some(v) = &self.vault {
            bytes = v.key.seal(&bytes, &mut random)?;
        }
        if !journal_room(self.end + rec.leaves_free(), bytes.len()) {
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
            Request::Create { .. }
            | Request::Write { .. }
            | Request::PutBytes { .. }
            | Request::Propose { .. }
            | Request::Import { .. }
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
        match &req {
            Request::RestoreBackup {
                path,
                head,
                recovery,
            } => return self.restore_backup(s, path, head, recovery),
            Request::CheckBackup { path, recovery } => {
                let (bytes, r) = self.read_backup(s, path, recovery)?;
                return Ok(Reply::Checked {
                    head: r.head,
                    records: r.records,
                    objects: r.store.objects.len() as u64,
                    sealed: vault::is_sealed(&bytes),
                });
            }
            _ => {}
        }
        if self.failed {
            return Err(Error::Unavailable);
        }
        if !self.live(s) {
            return Err(Error::Denied);
        }
        // An agent's requests are few, and named one by one.
        if s.agent.is_some()
            && !matches!(
                req,
                Request::List
                    | Request::Search { .. }
                    | Request::Read { .. }
                    | Request::ReadBytes { .. }
                    | Request::ReadProperties { .. }
                    | Request::ReadSchema { .. }
                    | Request::History { .. }
                    | Request::Trace { .. }
                    | Request::Impact { .. }
                    | Request::AppendBytes { .. }
                    | Request::AgentPropose { .. }
            )
        {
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
            Request::Propose {
                id,
                base,
                mut draft,
                content,
            } => {
                draft.content = staged_content(content, parts)?;
                let hidden = draft.properties.as_ref();
                let hidden = hidden.map(|p| self.hidden_links(s, id, p));
                let change = Change::ProposeObject {
                    id,
                    base,
                    candidate: Candidate::Edit(draft),
                    reason: self.why.1.clone(),
                    joins: false,
                };
                let change = self.checked(s, id, change, hidden.unwrap_or_default())?;
                return self.record(s, change);
            }
            Request::AgentPropose {
                id,
                base,
                mut draft,
                content,
                effect,
                reason,
                preview,
            } => {
                draft.content = staged_content(content, parts)?;
                let candidate = match effect {
                    None => Candidate::Edit(draft),
                    Some((to, message)) if draft == Draft::default() => {
                        Candidate::Effect { to, message }
                    }
                    Some(_) => return Err(Error::Malformed),
                };
                return self.agent_proposes(s, id, base, candidate, reason, preview);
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
        let agent = s.agent.map(|n| self.store.agents.get(&n));
        if match agent {
            Some(a) => a.is_none_or(|a| a.ended),
            None => !self.writer(s),
        } {
            return Err(Error::Denied);
        }
        // Their agents leave a person room for the largest text.
        let most = MAX_PRINCIPAL_DRAFTS - if agent.is_some() { MAX_TEXT } else { 0 };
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
            || principal_others + parts.len() + text.len() > most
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
        let change = Change::Bytes {
            id,
            base,
            name,
            data,
        };
        self.change(s, id, change)
    }

    /// `change` as it must be recorded: itself, or a proposal to make it when object `id`
    /// requires approval (ADR-0028, ADR-0030).
    fn proposed(&self, id: u64, change: Change) -> Change {
        if !self.store.governance.is_governed(id) {
            return change;
        }
        let current = self.store.get(id).map_or(0, |o| o.revision());
        match change.clone().into_candidate(current) {
            Some((id, base, candidate)) => Change::ProposeObject {
                id,
                base,
                candidate,
                reason: self.why.1.clone(),
                // The approver decides once, on everything the person changed.
                joins: true,
            },
            None => change,
        }
    }

    /// Commits a change of object `id` by `s`, already allowed, or proposes it.
    fn change(&mut self, s: Who, id: u64, change: Change) -> Result<Reply, Error> {
        let change = self.proposed(id, change);
        self.record(s, change)
    }

    /// What an agent asks to propose (ADR-0033): first what it would affect, then, with the
    /// token of exactly that, the proposal.
    fn agent_proposes(
        &mut self,
        s: Who,
        id: u64,
        base: u64,
        candidate: Candidate,
        reason: String,
        preview: Option<Digest>,
    ) -> Result<Reply, Error> {
        let agent = s.agent.ok_or(Error::Denied)?;
        // Not granted, not there and only to be read are the same answer.
        if !self.store.agent_can(agent, id, true) {
            return Err(Error::Denied);
        }
        let hidden = match &candidate {
            Candidate::Edit(Draft {
                properties: Some(p),
                ..
            }) => self.hidden_links(s, id, p),
            _ => Properties::new(),
        };
        let seen = {
            let mut w = mbos_model::codec::Writer::default();
            candidate.encode(&mut w);
            mbos_model::bundle::seal(&w.0)
        };
        let mut rec = Record {
            stamp: None,
            principal: s.session.principal,
            change: Change::AgentPropose {
                agent,
                id,
                base,
                candidate,
                reason,
                seen,
                affects: 0,
            },
        };
        let reads = |t: u64| self.may(s, t, Operation::Read);
        mbos_model::preview::validate(
            &self.store,
            s.session.generation,
            s.session.principal,
            &rec,
            reads,
            |t| self.store.agent_can(agent, t, true),
        )?;
        let effect = matches!(
            rec.change,
            Change::AgentPropose {
                candidate: Candidate::Effect { .. },
                ..
            }
        );
        let impact = if effect {
            Vec::new()
        } else {
            mbos_model::graph::nearest_impact(&self.store, id, reads)?.0
        };
        let token = {
            let mut bytes = b"agent".to_vec();
            bytes.extend(s.session.generation.to_le_bytes());
            bytes.extend(rec.encode());
            self.token(&bytes)
        };
        match preview {
            None => Ok(Reply::Preview {
                head: token,
                impact,
            }),
            Some(p) if p != token => Err(Error::Conflict),
            Some(_) => {
                if let Change::AgentPropose { affects, .. } = &mut rec.change {
                    *affects = impact.len() as u32;
                }
                keep(&mut rec.change, hidden);
                let (_, proposal) = self.commit(rec)?;
                self.tell_writers(id);
                Ok(Reply::Proposed { proposal })
            }
        }
    }

    /// What persons do with agents (ADR-0033): only from channels that may do all a person
    /// may; carrying out an effect, only from Approvals.
    fn agents(&mut self, s: Who, req: Request) -> Result<Reply, Error> {
        let by = s.session.principal;
        if s.object.is_some() || !self.writer(s) {
            return Err(Error::Denied);
        }
        let commit = |svc: &mut Service, change| {
            svc.commit(Record {
                stamp: None,
                principal: by,
                change,
            })
        };
        match req {
            Request::GrantAgent { name, objects } => {
                let agent = self.store.agents.len() as u32 + 1;
                commit(
                    self,
                    Change::Agent {
                        agent,
                        name,
                        objects,
                    },
                )?;
                Ok(Reply::Agent { agent })
            }
            Request::EndAgent { agent } => {
                commit(self, Change::AgentEnd { agent })?;
                println!("modeld: agent {agent} of {by} ended");
                Ok(Reply::Done)
            }
            Request::Agents => {
                let mine = self.store.agents.iter().filter(|(_, a)| a.by == by);
                let (v, _) = page(
                    mine.rev().map(|(n, a)| AgentInfo {
                        agent: *n,
                        name: a.name.clone(),
                        ended: a.ended,
                        objects: a.objects.iter().map(|(id, p)| (*id, *p)).collect(),
                    }),
                    |a| a.agent as u64,
                    |a| 13 + a.name.len() + 9 * a.objects.len(),
                );
                Ok(Reply::Agents(v))
            }
            Request::Effects => {
                if !s.approve {
                    return Err(Error::Denied);
                }
                let mine = self.store.effects.iter().filter(|(_, e)| {
                    matches!(e.state, State::Approved | State::Started)
                        && self.may(s, e.id, Operation::Write)
                });
                let (v, _) = page(
                    mine.map(|(_, e)| self.effect(e)),
                    |e| e.number,
                    |e| 40 + e.to.len() + e.message.len(),
                );
                Ok(Reply::Effects(v))
            }
            Request::TakeEffect { id, number } | Request::EffectDone { id, number } => {
                if !s.approve || !self.may(s, id, Operation::Write) {
                    return Err(Error::Denied);
                }
                let waits = |e: &Effect| matches!(e.state, State::Approved | State::Started);
                let all = &self.store.effects;
                let (n, e) = all
                    .iter()
                    .find(|(_, e)| e.id == id && e.number == number && waits(e))
                    .ok_or(Error::NotFound)?;
                let (proposal, info, was) = (*n, self.effect(e), e.state);
                let same = self.store.get(id).is_some_and(|o| o.revision() == e.base);
                if matches!(req, Request::EffectDone { .. }) {
                    let state = State::Done;
                    commit(self, Change::Outcome { proposal, state })?;
                    return Ok(Reply::Done);
                }
                // On record before the key leaves: from then on the receiver may have it,
                // and only the same key again can tell.
                if was == State::Approved {
                    let state = if same { State::Started } else { State::Stale };
                    commit(self, Change::Outcome { proposal, state })?;
                    // Approved for a document that has changed since: never sent.
                    if !same {
                        return Err(Error::Conflict);
                    }
                }
                Ok(Reply::Effects(alloc::vec![info]))
            }
            Request::Audit { after } => {
                // Who may only read is not told of proposals.
                let shown = self
                    .store
                    .audit
                    .iter()
                    .filter(|(id, _)| self.may(s, **id, Operation::Write));
                let mut steps: Vec<_> = shown
                    .flat_map(|(id, v)| v.iter().map(move |x| (*id, x)))
                    .collect();
                // Newest first; within one moment, the later step of the same proposal.
                steps.sort_by_key(|(id, x)| (x.time, *id, x.number, x.what as u8));
                let (items, next) = page(
                    steps
                        .into_iter()
                        .rev()
                        .zip(1..)
                        .filter(|(_, at)| *at > after)
                        .map(|((id, x), at)| self.audit_line(at, id, x)),
                    |i| i.at,
                    |i| 49 + i.object.len() + i.who.len() + i.agent.len() + i.reason.len(),
                );
                Ok(Reply::Audit { items, next })
            }
            _ => Err(Error::Malformed),
        }
    }

    fn effect(&self, e: &Effect) -> EffectInfo {
        EffectInfo {
            id: e.id,
            number: e.number,
            key: e.key,
            to: e.to.clone(),
            message: e.message.clone(),
        }
    }

    fn audit_line(&self, at: u64, id: u64, x: &mbos_model::agent::Step) -> AuditLine {
        let who = self.store.acl.accounts.get(&x.who);
        AuditLine {
            at,
            time: x.time,
            id,
            object: self.store.get(id).map_or("", |o| o.name.as_str()).into(),
            number: x.number,
            what: x.what,
            who: who.map_or("", |a| a.name.as_str()).into(),
            agent: self.agent_name(x.agent),
            reason: x.reason.clone(),
        }
    }

    /// "" for a person.
    fn agent_name(&self, agent: u32) -> String {
        let a = self.store.agents.get(&agent);
        a.map_or_else(String::new, |a| a.name.clone())
    }

    /// Export and import (ADR-0032), for channels that may do all a person may.
    fn transfer(&mut self, s: Who, req: Request) -> Result<Reply, Error> {
        use mbos_model::bundle;
        let p = s.session.principal;
        if s.object.is_some() || !self.writer(s) {
            return Err(Error::Denied);
        }
        // What a person who left was carrying does not stay.
        let store = &self.store;
        self.bundles
            .retain(|q, _| *q == p || store.acl.accounts.get(q).is_some_and(|a| a.enabled));
        match req {
            Request::Export { chosen } => {
                self.bundles.remove(&p);
                let time = vibe_rt::time::wall_clock_ns().unwrap_or(0);
                let readable = |id: u64| self.may(s, id, Operation::Read);
                let bytes = bundle::export(&self.store, p, &chosen, time, &readable)?;
                let reply = Reply::Exported {
                    size: bytes.len() as u32,
                    seal: bundle::seal(&bytes),
                };
                self.carry(p, bytes)?;
                Ok(reply)
            }
            Request::ExportPart { offset } => {
                let b = self.bundles.get(&p).ok_or(Error::NotFound)?;
                let at = (offset as usize).min(b.len());
                Ok(Reply::Bytes {
                    rev: 0,
                    total: b.len() as u32,
                    data: b[at..b.len().min(at + CHUNK)].into(),
                })
            }
            Request::ImportPart { offset, data } => {
                if offset == 0 {
                    self.carry(p, Vec::new())?;
                }
                let b = self.bundles.get_mut(&p).ok_or(Error::Malformed)?;
                if offset as usize != b.len() || b.len() + data.len() > bundle::MAX_BUNDLE {
                    self.bundles.remove(&p);
                    return Err(Error::Malformed);
                }
                b.extend(data);
                Ok(Reply::Staged {
                    len: b.len() as u32,
                })
            }
            Request::PlanImport { after } => {
                let (b, seal, token) = self.carried(s)?;
                let plan = bundle::plan(&self.store, p, &b)?;
                let names = b.model.objects.values().map(|o| (false, &o.name));
                let kept = b.model.baselines.values().map(|b| (true, &b.name));
                let other = |id: u64| self.store.owner(id).is_some_and(|o| o != p);
                let verdicts = plan.objects.iter().map(|(id, v)| (*v, other(*id)));
                let verdicts = verdicts.chain(plan.baselines.values().map(|(_, v)| (*v, false)));
                let lines = names.chain(kept).zip(verdicts).zip(1..);
                let (items, next) = page(
                    lines
                        .map(|(((baseline, name), (verdict, theirs)), at)| PlanItem {
                            at,
                            theirs,
                            baseline,
                            name: name.clone(),
                            verdict,
                        })
                        .filter(|i| i.at > after),
                    |i| i.at,
                    |i| 8 + 2 + 4 + i.name.len() + 17,
                );
                Ok(Reply::Plan {
                    token,
                    by: b.by,
                    time: b.time,
                    seal,
                    items,
                    next,
                })
            }
            Request::Import { token } => {
                let (b, _, now) = self.carried(s)?;
                if token != now {
                    return Err(Error::Conflict);
                }
                // Refused before the first piece is written, not after the last.
                let plan = bundle::plan(&self.store, p, &b)?;
                let bytes = self.bundles.get(&p).ok_or(Error::NotFound)?;
                let room = bytes.len() + (bytes.len() / bundle::MAX_PART + 2) * 1024;
                if !plan.acts() {
                    return Err(Error::Malformed);
                }
                if !journal_room(self.end + mbos_model::RESERVED, room)
                    || !self.store.affords(plan.cost)
                {
                    return Err(Error::Exhausted);
                }
                let (records, size) = (bundle::records(p, bytes), bytes.len());
                drop((b, plan));
                for rec in records {
                    self.commit(rec)?;
                }
                self.bundles.remove(&p);
                // More would only fill the readers' queues.
                for &(id, rev) in self.store.imported.iter().take(32) {
                    // A proposal is told to who may decide on it or see it waiting.
                    let who = if rev == 0 {
                        Operation::Write
                    } else {
                        Operation::Read
                    };
                    self.changed.push((id, rev, who));
                }
                println!(
                    "modeld: imported a bundle of {} bytes: {} objects changed",
                    size,
                    self.store.imported.len()
                );
                Ok(Reply::Done)
            }
            _ => Err(Error::Malformed),
        }
    }

    /// Holds `bytes` for `p`, for at most a few persons at once.
    fn carry(&mut self, p: u32, bytes: Vec<u8>) -> Result<(), Error> {
        if !self.bundles.contains_key(&p) && self.bundles.len() >= MAX_BUNDLES {
            return Err(Error::Exhausted);
        }
        self.bundles.insert(p, bytes);
        Ok(())
    }

    /// The bundle this person sent, its seal, and the token of its import as things stand.
    fn carried(&self, s: Who) -> Result<(mbos_model::bundle::Bundle, Digest, Digest), Error> {
        let p = s.session.principal;
        let bytes = self.bundles.get(&p).ok_or(Error::NotFound)?;
        let seal = mbos_model::bundle::seal(bytes);
        let mut covers = b"import".to_vec();
        covers.extend(p.to_le_bytes());
        covers.extend(s.session.generation.to_le_bytes());
        covers.extend(seal);
        Ok((
            mbos_model::bundle::decode(bytes)?,
            seal,
            self.token(&covers),
        ))
    }

    /// What waits on `id` changed: a notice, with its unchanged revision, for those who may
    /// change it. Readers are not told that anything was proposed.
    fn tell_writers(&mut self, id: u64) {
        let rev = self.store.get(id).map_or(0, |o| o.revision());
        self.changed.push((id, rev, Operation::Write));
    }

    /// Commits `change` by `s` and says what became of it.
    fn record(&mut self, s: Who, change: Change) -> Result<Reply, Error> {
        let proposes = matches!(change, Change::ProposeObject { .. });
        let (id, n) = self.commit(Record {
            stamp: None,
            principal: s.session.principal,
            change,
        })?;
        Ok(if proposes {
            self.tell_writers(id);
            Reply::Proposed { proposal: n }
        } else {
            Reply::Committed { id, rev: n }
        })
    }

    fn answer(&mut self, s: Who, req: Request) -> Result<Reply, Error> {
        match req {
            // `Delegate` is answered by the loop, which owns the channels; `Append` was
            // handled above.
            Request::Delegate
            | Request::DelegateObject { .. }
            | Request::DelegateRead
            | Request::DelegateAgent { .. }
            | Request::AgentPropose { .. }
            | Request::Append { .. }
            | Request::Note { .. }
            | Request::AppendBytes { .. }
            | Request::PutBytes { .. }
            | Request::Propose { .. } => Err(Error::Malformed),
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
            Request::ReviewProposal { id, number } => self.review(s, id, number),
            Request::ProposedContent { id, number, offset } => {
                let (_, p) = self.waiting_for(s, id, number)?;
                let made = self.store.outcome(id, &p.candidate, p.by, None)?;
                let r = made.latest();
                let data = r.data.as_deref().map_or(r.text.as_bytes(), Vec::as_slice);
                let at = (offset as usize).min(data.len());
                Ok(Reply::Bytes {
                    rev: p.base,
                    total: data.len() as u32,
                    data: data[at..data.len().min(at + CHUNK)].into(),
                })
            }
            Request::ApproveProposal { id, number, digest } => {
                // Never from an application's ordinary channel (ADR-0031).
                if !s.approve {
                    return Err(Error::Denied);
                }
                let (proposal, p) = self.waiting_for(s, id, number)?;
                if self.blind(s, id, &p.candidate)? {
                    return Err(Error::Denied);
                }
                if self.digest(s, proposal, p) != digest {
                    return Err(Error::Conflict);
                }
                let baseline = self.head;
                self.record(
                    s,
                    Change::Decide {
                        proposal,
                        approve: true,
                        baseline,
                    },
                )
            }
            Request::Export { .. }
            | Request::ExportPart { .. }
            | Request::ImportPart { .. }
            | Request::PlanImport { .. }
            | Request::Import { .. } => self.transfer(s, req),
            Request::GrantAgent { .. }
            | Request::EndAgent { .. }
            | Request::Agents
            | Request::Effects
            | Request::TakeEffect { .. }
            | Request::EffectDone { .. }
            | Request::Audit { .. } => self.agents(s, req),
            Request::RefuseProposal { id, number } => {
                // A decision is a write: never from a read-only channel (TA-6).
                if s.object.is_some() || !self.may(s, id, Operation::Write) {
                    return Err(Error::Denied);
                }
                let (proposal, p) = self
                    .store
                    .governance
                    .find(id, number)
                    .ok_or(Error::Denied)?;
                // One's own is withdrawn from any write channel; deciding on another
                // person's takes the approval channel.
                if p.by != s.session.principal && !s.approve {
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
                self.tell_writers(id);
                Ok(Reply::Done)
            }
            Request::Govern { id, on } => {
                if s.object.is_some() || !self.may(s, id, Operation::Write) {
                    return Err(Error::Denied);
                }
                // Ending it while someone else could approve is itself a proposal.
                let change = if on || self.store.approvers(id) < 2 {
                    Change::Govern { id, on }
                } else {
                    Change::ProposeObject {
                        id,
                        base: 0,
                        candidate: Candidate::End,
                        reason: self.why.1.clone(),
                        joins: false,
                    }
                };
                self.record(s, change)
            }
            Request::Proposals { id } => {
                if !self.may(s, id, Operation::Read) {
                    return Err(Error::Denied);
                }
                // Who proposed what, and why, is for those who decide: not for readers.
                let pending = if self.may(s, id, Operation::Write) {
                    self.pending(s.session.principal, |p| p.id == id)
                } else {
                    Vec::new()
                };
                Ok(Reply::Proposals {
                    governed: self.store.governance.is_governed(id),
                    pending,
                })
            }
            Request::Waiting => {
                if s.object.is_some() || !self.writer(s) {
                    return Err(Error::Denied);
                }
                Ok(Reply::Waiting(self.pending(s.session.principal, |p| {
                    self.may(s, p.id, Operation::Write)
                })))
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
                let change = Change::Properties {
                    id,
                    base,
                    properties,
                };
                // The preventive checks (endpoint visibility, schema validation) without the
                // impact, which the client asks for itself (`Impact`) and which may be too
                // large to list.
                self.typed(s, id, change, hidden)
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
                    head: self.token(&[]),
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
                // For choosing whom to share with: not for a viewer or a one-document app.
                if s.object.is_some() || !self.writer(s) {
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
            // Answered by the loop: they wait for a hash (`person`).
            Request::AddAccount { .. } | Request::ChangePassword { .. } => Err(Error::Malformed),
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
                // One document that requires approval is proposed; with others beside it
                // the restore could not be all or none, and the store refuses it.
                if let [(id, base)] = objects[..]
                    && self.store.governance.is_governed(id)
                {
                    let held = self.baseline(s, baseline)?.objects.get(&id);
                    let rev = held.ok_or(Error::Denied)?.rev;
                    self.current(s, id)?;
                    let change = Change::ProposeObject {
                        id,
                        base,
                        candidate: Candidate::Restore { rev, baseline },
                        reason: self.why.1.clone(),
                        joins: true,
                    };
                    return self.record(s, change);
                }
                self.commit(Record {
                    stamp: None,
                    principal: s.session.principal,
                    change: Change::RestoreBaseline {
                        baseline,
                        objects: objects.clone(),
                    },
                })?;
                self.changed = objects
                    .iter()
                    .map(|(id, base)| (*id, base + 1, Operation::Read))
                    .collect();
                Ok(Reply::Done)
            }
            Request::Backup { offset } => self.backup(s, offset),
            Request::RestoreBackup { .. } | Request::CheckBackup { .. } => Err(Error::Malformed),
            Request::List => Ok(self.listing(s, "")),
            // ponytail: a linear scan of every current text per query; an index (derived,
            // rebuilt from the journal) when stores outgrow it.
            Request::Search { query } => Ok(self.listing(s, &query)),
            Request::Set { id, field } => {
                self.current(s, id)?;
                self.change(s, id, Change::Set { id, field })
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
                            past: r.past.as_deref().cloned(),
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
                let change = Change::Revise {
                    id,
                    base,
                    text,
                    restored_from: 0,
                };
                self.change(s, id, change)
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
                self.change(s, id, change)
            }
        }
    }

    /// Whether `s` speaks for its person over the whole model: a live channel not limited to
    /// one object or role. Baselines are of the whole, so nothing less sees them.
    fn whole_model(&self, s: Who) -> bool {
        s.object.is_none() && self.live(s)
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
                    past: b.past.as_deref().cloned(),
                })
            })
            .collect();
        v.sort_by_key(|b| (b.time, b.id));
        // One reply: the newest are kept.
        let size = |b: &BaselineInfo| {
            let past = b.past.as_ref().map_or(0, |p| p.size());
            42 + b.name.len() + b.maker.len() + b.reason.len() + past
        };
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

    /// `change` (or the proposal of it) after the preventive checks: a broad writer channel,
    /// every link and type it names visible to the person, the model's own rules. The links
    /// of the object they may not see are then kept.
    fn checked(
        &self,
        s: Who,
        id: u64,
        change: Change,
        hidden: Properties,
    ) -> Result<Change, Error> {
        if s.object.is_some() || !self.may(s, id, Operation::Write) {
            return Err(Error::Denied);
        }
        let mut rec = Record {
            stamp: None,
            principal: s.session.principal,
            change: self.proposed(id, change),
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
        Ok(rec.change)
    }

    /// Commits, or proposes, a checked change of `id`'s fields, type or definition.
    fn typed(
        &mut self,
        s: Who,
        id: u64,
        change: Change,
        hidden: Properties,
    ) -> Result<Reply, Error> {
        let change = self.checked(s, id, change, hidden)?;
        self.change(s, id, change)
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
            || !self.writer(s)
            || !self.store.acl.enforced()
            || !self.may(s, id, Operation::Read)
        {
            return Err(Error::Denied);
        }
        Ok(())
    }

    /// The first half of a request on a login channel (ADR-0027); `offer` is the channel's.
    fn login(&mut self, req: LoginRequest, offer: &mut Option<Offer>) -> Begun<LoginAnswer> {
        let refuse = |e| Begun::Answer((LoginReply::Failed(e), None));
        let kept = offer.take();
        let locked = self.locked.is_some();
        if self.failed && !locked {
            return refuse(Error::Unavailable);
        }
        // Every way in counts and waits alike.
        let wait = self.login_after.saturating_sub(monotonic());
        let tries = matches!(
            req,
            LoginRequest::Login { .. } | LoginRequest::Recover { .. }
        );
        if tries && wait > 0 {
            return Begun::Answer((refused(wait), None));
        }
        match req {
            LoginRequest::State => Begun::Answer((
                LoginReply::State {
                    accounts: locked || self.store.acl.enforced(),
                    locked,
                },
                None,
            )),
            LoginRequest::Kept => match kept {
                Some(o) => Begun::Answer(self.sealed(o)),
                None => refuse(Error::Malformed),
            },
            LoginRequest::FirstAccount { .. } if locked || self.store.acl.enforced() => {
                refuse(Error::Denied)
            }
            LoginRequest::FirstAccount { name, password } => {
                if !mbos_model::acl::valid_person(&name) {
                    return refuse(Error::Malformed);
                }
                new_hash(password, |salt, p| Step::First(name, salt, p))
                    .map_or_else(refuse, Begun::Hash)
            }
            LoginRequest::Login { name, password } => {
                if let Some(h) = &self.locked {
                    // Which place it opens, if any, says who it is.
                    return Begun::Hash(opening(h, &name, password, Step::Unlock));
                }
                // The same work whether or not the name exists, so time says nothing.
                let found = self.store.acl.by_name(&name);
                let (salt, iterations, hash) = found.map_or(
                    ([0; 16], mbos_model::password::ITERATIONS, [0; 32]),
                    |(_, a)| (a.salt, a.iterations, a.hash),
                );
                let enabled = found.is_some_and(|f| f.1.enabled);
                Begun::Hash(Hash {
                    password: password.clone(),
                    salt,
                    iterations,
                    step: Step::Login(found.map(|f| f.0), enabled, hash, password),
                })
            }
            LoginRequest::Recover { key, password } => {
                if !mbos_model::password::acceptable(&password) {
                    return refuse(Error::Malformed);
                }
                let header = self.locked.as_ref();
                let header = header.or(self.vault.as_ref().map(|v| &v.header));
                let Some(key) = header.and_then(|h| h.recover(&key)) else {
                    return Begun::Answer(self.wrong(0));
                };
                if locked && let Err(e) = self.unlock(key) {
                    return refuse(e);
                }
                let all = &self.store.acl.accounts;
                let Some(admin) = all.iter().find(|(_, a)| a.admin && a.enabled) else {
                    return refuse(Error::NotFound);
                };
                let admin = *admin.0;
                new_hash(password, |salt, p| Step::New(admin, salt, p))
                    .map_or_else(refuse, Begun::Hash)
            }
        }
    }

    /// Counts a wrong password, of `principal` if known, and says how long the next waits.
    fn wrong(&mut self, principal: u32) -> LoginAnswer {
        let delay = if self.locked.is_some() {
            self.guesses = self.guesses.saturating_add(1);
            mbos_model::acl::delay(self.guesses)
        } else {
            self.why = ("system".into(), Default::default());
            // A full journal still refuses the login; the delay then cannot grow.
            let _ = self.commit(Record {
                stamp: None,
                principal: SYSTEM,
                change: Change::LoginFailed { principal },
            });
            self.store.acl.login_delay()
        };
        self.login_after = monotonic() + delay;
        (refused(delay), None)
    }

    /// A session on a journal that stays in the clear, and says so.
    fn unsealed(&mut self, principal: u32) -> LoginAnswer {
        match self.session(principal) {
            (LoginReply::Ok, notice) => (LoginReply::Unsealed, notice),
            other => other,
        }
    }

    /// Whether the journal in the clear has room to be sealed.
    fn sealable(&self) -> bool {
        read_whole(&self.file)
            .ok()
            .and_then(|b| vault::sealed_len(&b))
            .is_some_and(|n| n as u64 + mbos_model::RESERVED <= MAX_JOURNAL)
    }

    /// Seals the journal as offered, then begins the session.
    fn sealed(&mut self, o: Offer) -> LoginAnswer {
        self.why = ("system".into(), Default::default());
        // Another window did it meanwhile.
        if self.vault.is_some() || (o.account.is_some() && self.store.acl.enforced()) {
            return (LoginReply::Failed(Error::Denied), None);
        }
        let before = o.account.is_none();
        let rec = o.account.map(|change| Record {
            stamp: None,
            principal: SYSTEM,
            change,
        });
        match self.reseal(o.vault, rec) {
            Ok(()) => {
                println!("modeld: the journal is sealed from now on");
                self.session(o.principal)
            }
            // A person who could log in until now still can.
            Err(e) if before && !self.failed => {
                println!("modeld: the journal could not be sealed ({:?})", e);
                self.unsealed(o.principal)
            }
            Err(e) => (LoginReply::Failed(e), None),
        }
    }

    /// The second half: `hash` is what the password given comes to.
    fn login_hashed(
        &mut self,
        step: Step,
        hash: [u8; 32],
        offer: &mut Option<Offer>,
    ) -> Begun<LoginAnswer> {
        let answer = |e| Begun::Answer((LoginReply::Failed(e), None));
        self.why = ("system".into(), Default::default());
        match step {
            Step::Unlock => {
                let Some(h) = &self.locked else {
                    // Another window opened it meanwhile: its accounts decide now.
                    return Begun::Answer((refused(0), None));
                };
                let Some((p, key)) = h.open(&hash) else {
                    return Begun::Answer(self.wrong(0));
                };
                if let Err(e) = self.unlock(key) {
                    return answer(e);
                }
                let known = self.store.acl.accounts.get(&p);
                if !known.is_some_and(|a| a.enabled) {
                    return Begun::Answer(self.wrong(p));
                }
                Begun::Answer(self.session(p))
            }
            Step::First(name, salt, password) => {
                let account = Change::Account {
                    principal: mbos_model::acl::FIRST_PRINCIPAL,
                    name: name.clone(),
                    admin: true,
                    salt,
                    iterations: mbos_model::password::ITERATIONS,
                    hash,
                };
                let p = mbos_model::acl::FIRST_PRINCIPAL;
                match Header::new(&mut random) {
                    Ok(h) => Begun::Hash(opening(&h.clone(), &name, password, {
                        Step::Seal(h, p, Some(account))
                    })),
                    Err(e) => answer(e),
                }
            }
            Step::Seal(mut header, principal, account) => {
                let before = account.is_none();
                let made = Key::new(&mut random).and_then(|key| {
                    header.put(principal, &hash, &key, &mut random)?;
                    let written = header.add_recovery(&key, &mut random)?;
                    Ok((Vault { header, key }, written))
                });
                match made {
                    Ok((vault, key)) => {
                        *offer = Some(Offer {
                            vault,
                            account,
                            principal,
                        });
                        Begun::Answer((LoginReply::Recovery { key, before }, None))
                    }
                    Err(e) => answer(e),
                }
            }
            Step::Login(found, enabled, stored, password) => {
                let right = mbos_model::password::same(&hash, &stored);
                let Some(p) = found.filter(|_| enabled && right) else {
                    return Begun::Answer(self.wrong(found.unwrap_or(0)));
                };
                let name = self.store.acl.accounts[&p].name.clone();
                match &self.vault {
                    // A person from before journals were sealed gets their place now.
                    Some(v) if !v.header.has(p) => {
                        Begun::Hash(opening(&v.header, &name, password, Step::Slot(p)))
                    }
                    None if self.store.acl.is_admin(p) && !self.sealable() => {
                        println!("modeld: too many records to seal the journal");
                        Begun::Answer(self.unsealed(p))
                    }
                    None if self.store.acl.is_admin(p) => match Header::new(&mut random) {
                        Ok(h) => Begun::Hash(opening(&h.clone(), &name, password, {
                            Step::Seal(h, p, None)
                        })),
                        Err(e) => answer(e),
                    },
                    _ => Begun::Answer(self.session(p)),
                }
            }
            Step::Slot(p) => {
                if let Err(e) = self.place(p, &hash, None) {
                    println!("modeld: no place in the header for a person yet: {:?}", e);
                }
                Begun::Answer(self.session(p))
            }
            Step::New(p, salt, password) => {
                // Only the recovery key leads here on a login channel.
                let change = password_change(p, salt, hash);
                let name = self.store.acl.accounts.get(&p).map(|a| a.name.clone());
                match (&self.vault, name) {
                    (Some(v), Some(n)) => {
                        Begun::Hash(opening(&v.header, &n, password, Step::Place(p, change)))
                    }
                    _ => answer(Error::Unavailable),
                }
            }
            Step::Place(p, change) => {
                self.why = ("recovery".into(), Default::default());
                if let Err(e) = self.place(p, &hash, Some((p, change))) {
                    return answer(e);
                }
                println!("modeld: a new password was set with the recovery key");
                self.why = ("system".into(), Default::default());
                Begun::Answer(self.session(p))
            }
            _ => answer(Error::Malformed),
        }
    }

    /// Gives `p` the place that `kek` opens, together with a change and who makes it.
    fn place(
        &mut self,
        p: u32,
        kek: &[u8; 32],
        change: Option<(u32, Change)>,
    ) -> Result<(), Error> {
        let v = self.vault.as_ref().ok_or(Error::Unavailable)?;
        let mut header = v.header.clone();
        header.put(p, kek, &v.key, &mut random)?;
        let key = v.key.copy();
        let rec = change.map(|(principal, change)| Record {
            stamp: None,
            principal,
            change,
        });
        self.reseal(Vault { header, key }, rec)
    }

    /// The first half of adding an account or changing one's own password.
    fn person(&mut self, s: Who, req: Request) -> Result<Hash, Error> {
        if self.failed {
            return Err(Error::Unavailable);
        }
        let p = s.session.principal;
        if s.object.is_some() || !self.writer(s) {
            return Err(Error::Denied);
        }
        match req {
            Request::AddAccount { name, password } => {
                if !self.store.acl.is_admin(p) {
                    return Err(Error::Denied);
                }
                new_hash(password, |salt, p| Step::Add(name, salt, p))
            }
            Request::ChangePassword { old, new } => {
                let a = self.store.acl.accounts.get(&p).ok_or(Error::Denied)?;
                if self.tries.get(&p).is_some_and(|t| t.1 > monotonic()) {
                    return Err(Error::Exhausted);
                }
                if !mbos_model::password::acceptable(&new) {
                    return Err(Error::Malformed);
                }
                Ok(Hash {
                    password: old,
                    salt: a.salt,
                    iterations: a.iterations,
                    step: Step::Old(a.hash, new),
                })
            }
            _ => Err(Error::Malformed),
        }
    }

    /// The second half; a change of password needs one more hash, of the new one.
    /// Where the journal is sealed another one follows, for the place in its header.
    fn person_hashed(&mut self, s: Who, step: Step, hash: [u8; 32]) -> Begun<Result<Reply, Error>> {
        // The grant may have ended meanwhile.
        if self.failed || !self.writer(s) {
            return Begun::Answer(Err(Error::Denied));
        }
        self.why = ("desktop".into(), Default::default());
        let p = s.session.principal;
        let (of, name, password, change) = match step {
            Step::Old(stored, new) => {
                if !mbos_model::password::same(&hash, &stored) {
                    let t = self.tries.entry(p).or_default();
                    t.0 = t.0.saturating_add(1);
                    t.1 = monotonic() + mbos_model::acl::delay(t.0);
                    return Begun::Answer(Err(Error::Denied));
                }
                self.tries.remove(&p);
                return match new_hash(new, |salt, new| Step::New(p, salt, new)) {
                    Ok(h) => Begun::Hash(h),
                    Err(e) => Begun::Answer(Err(e)),
                };
            }
            Step::New(p, salt, password) => {
                let name = self.store.acl.accounts.get(&p).map(|a| a.name.clone());
                let change = password_change(p, salt, hash);
                (p, name.unwrap_or_default(), password, change)
            }
            Step::Add(name, salt, password) => {
                let principal = self.store.acl.next_principal();
                let change = Change::Account {
                    principal,
                    name: name.clone(),
                    admin: false,
                    salt,
                    iterations: mbos_model::password::ITERATIONS,
                    hash,
                };
                (principal, name, password, change)
            }
            Step::Place(of, change) => {
                // Someone else may have been added meanwhile: the record is checked again.
                let reply = person_reply(&change);
                let done = self.place(of, &hash, Some((p, change)));
                return Begun::Answer(done.map(|()| reply));
            }
            _ => return Begun::Answer(Err(Error::Malformed)),
        };
        if let Some(v) = &self.vault {
            return Begun::Hash(opening(&v.header, &name, password, Step::Place(of, change)));
        }
        let reply = person_reply(&change);
        let made = self.commit(Record {
            stamp: None,
            principal: p,
            change,
        });
        Begun::Answer(made.map(|_| reply))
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
                start: self.start,
            }),
        )
    }

    /// The pending proposals `shown` allows, as listed.
    fn pending(&self, by: u32, shown: impl Fn(&Proposal) -> bool) -> Vec<Pending> {
        let name = |p: u32| {
            let a = self.store.acl.accounts.get(&p);
            a.map_or("", |a| a.name.as_str()).into()
        };
        self.store
            .governance
            .pending
            .values()
            .filter(|p| shown(p))
            .map(|p| Pending {
                id: p.id,
                object: self.store.get(p.id).map_or("", |o| o.name.as_str()).into(),
                number: p.number,
                by: p.by,
                name: name(p.by),
                base: p.base,
                reason: p.reason.clone(),
                agent: self.agent_name(p.agent),
                decide: self.store.decides(by, p),
                effect: matches!(p.candidate, Candidate::Effect { .. }),
            })
            .collect()
    }

    /// Pending proposal `number` of `id`, with its number in the journal, for `s` to decide:
    /// who may decide it ([`Store::decides`]), from a broad channel. One's own, unknown
    /// and not allowed are the same answer.
    fn waiting_for(&self, s: Who, id: u64, number: u64) -> Result<(u64, &Proposal), Error> {
        if s.object.is_some() || !self.may(s, id, Operation::Write) {
            return Err(Error::Denied);
        }
        self.store
            .governance
            .find(id, number)
            .filter(|(_, p)| self.store.decides(s.session.principal, p))
            .ok_or(Error::Denied)
    }

    /// Whether `candidate` changes a link or the type of `id` from or to something `s` may
    /// not see: they cannot judge it, so they cannot approve it (ADR-0030).
    fn blind(&self, s: Who, id: u64, candidate: &Candidate) -> Result<bool, Error> {
        let now = self.store.get(id).ok_or(Error::NotFound)?.latest();
        let made = self.store.outcome(id, candidate, 0, None)?;
        let then = made.latest();
        let hidden = |v: Option<&Value>| matches!(v, Some(Value::Reference(r)) if !self.may(s, r.id, Operation::Read));
        let links = now
            .properties
            .keys()
            .chain(then.properties.keys())
            .any(|k| {
                let (a, b) = (now.properties.get(k), then.properties.get(k));
                a != b && (hidden(a) || hidden(b))
            });
        let types = now.binding != then.binding
            && [now.binding, then.binding]
                .into_iter()
                .flatten()
                .any(|b| !self.may(s, b.id, Operation::Read));
        Ok(links || types)
    }

    /// Everything proposal `number` changes, as `s`, who decides it, may see it.
    fn review(&self, s: Who, id: u64, number: u64) -> Result<Reply, Error> {
        let (proposal, p) = self.waiting_for(s, id, number)?;
        let o = self.store.get(id).ok_or(Error::NotFound)?;
        let made = self.store.outcome(id, &p.candidate, p.by, None)?;
        let r = made.latest();
        let readable = |t: u64| self.may(s, t, Operation::Read);
        let now = |x: mbos_model::semantic::Reference| {
            mbos_model::semantic::resolve(&self.store, x).map_or(0, |v| v.0)
        };
        let mut parts = baseline::parts(o.latest(), r, readable, [&now, &now]);
        if made.name != o.name {
            parts.push(baseline::Part::Name);
        }
        if made.collection != o.collection {
            parts.push(baseline::Part::Collection);
        }
        let changes = !matches!(p.candidate, Candidate::End | Candidate::Effect { .. });
        let (impact, all) = if !changes {
            (Vec::new(), true)
        } else {
            mbos_model::graph::nearest_impact(&self.store, id, readable)?
        };
        let shown = |v: &Value| !matches!(v, Value::Reference(x) if !readable(x.id));
        Ok(Reply::Review(Review {
            base: p.base,
            by: p.by,
            reason: p.reason.clone(),
            restores: r.restored_from,
            parts,
            blind: self.blind(s, id, &p.candidate)?,
            is_file: r.data.is_some(),
            was: (o.name.clone(), o.collection.clone(), o.trashed),
            name: made.name.clone(),
            collection: made.collection.clone(),
            trashed: made.trashed,
            properties: r
                .properties
                .iter()
                .filter(|(_, v)| shown(v))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            binding: r.binding.filter(|b| readable(b.id)),
            schema: r.schema.clone(),
            digest: self.digest(s, proposal, p),
            impact,
            more: !all,
            agent: self.agent_name(p.agent),
            affects: p.affects,
            effect: match &p.candidate {
                Candidate::Effect { to, message } => Some((to.clone(), message.clone())),
                _ => None,
            },
        }))
    }

    /// What an approval of `p` by `s` binds: the exact candidate, the journal head, the
    /// approver and their grant's generation. Another approver's digest, or one from before
    /// any other record or a new login, does not approve.
    fn digest(&self, s: Who, proposal: u64, p: &Proposal) -> Digest {
        let mut bytes = Vec::new();
        bytes.extend(proposal.to_le_bytes());
        bytes.extend(s.session.principal.to_le_bytes());
        bytes.extend(s.session.generation.to_le_bytes());
        let candidate = Record {
            stamp: None,
            principal: p.by,
            change: Change::ProposeObject {
                id: p.id,
                base: p.base,
                candidate: p.candidate.clone(),
                reason: p.reason.clone(),
                joins: false,
            },
        };
        bytes.extend(candidate.encode());
        bytes.extend(p.agent.to_le_bytes());
        bytes.extend(p.affects.to_le_bytes());
        self.token(&bytes)
    }

    /// `bytes` at this point of the journal, as a client may hold it. Keyed: a plain digest
    /// would let its holder try guesses at the records and hidden links it covers.
    fn token(&self, bytes: &[u8]) -> Digest {
        journal::token(&self.secret, &self.head, bytes)
    }

    fn control(&mut self, c: Control, handles: &mut Vec<Handle>, conns: &mut Vec<Conn>) {
        match c {
            Control::Bind {
                principal,
                write,
                backup,
                approve,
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
                        approve,
                        object: None,
                        agent: None,
                    },
                    draft: Default::default(),
                    note: None,
                    pending: None,
                    job: None,
                    login: None,
                    offer: None,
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
                        approve: false,
                        object: None,
                        agent: None,
                    },
                    draft: Default::default(),
                    note: None,
                    pending: None,
                    job: None,
                    login: Some(Channel::from_handle(notify)),
                    offer: None,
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
                if let Some(g) = self.grants.get_mut(&principal) {
                    g.live = false;
                    g.generation += 1;
                }
                self.bundles.remove(&principal);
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
/// The content the appended `parts` are to a draft.
fn staged_content(content: Staged, parts: Vec<u8>) -> Result<Option<Content>, Error> {
    Ok(match content {
        Staged::None if parts.is_empty() => None,
        Staged::None => return Err(Error::Malformed),
        Staged::Text => Some(Content::Text(whole(parts, "")?)),
        Staged::File => Some(Content::Bytes(parts)),
    })
}

fn keep(change: &mut Change, hidden: Properties) {
    if let Change::Properties { properties, .. }
    | Change::BindSchema { properties, .. }
    | Change::AgentPropose {
        candidate:
            Candidate::Edit(Draft {
                properties: Some(properties),
                ..
            }),
        ..
    }
    | Change::ProposeObject {
        candidate:
            Candidate::Edit(Draft {
                properties: Some(properties),
                ..
            }),
        ..
    } = change
    {
        properties.extend(hidden);
    }
}

/// The hash a new password needs, with a fresh salt; `Unavailable` without randomness.
fn new_hash(password: String, step: impl FnOnce([u8; 16], String) -> Step) -> Result<Hash, Error> {
    if !mbos_model::password::acceptable(&password) {
        return Err(Error::Malformed);
    }
    let mut salt = [0; 16];
    random(&mut salt)?;
    Ok(Hash {
        password: password.clone(),
        salt,
        iterations: mbos_model::password::ITERATIONS,
        step: step(salt, password),
    })
}

/// The hash of `password` that opens `name`'s place in `h`.
fn opening(h: &Header, name: &str, password: String, step: Step) -> Hash {
    Hash {
        password,
        salt: h.salt_for(name),
        iterations: h.iterations,
        step,
    }
}

fn password_change(principal: u32, salt: [u8; 16], hash: [u8; 32]) -> Change {
    Change::Password {
        principal,
        salt,
        iterations: mbos_model::password::ITERATIONS,
        hash,
    }
}

fn person_reply(change: &Change) -> Reply {
    match change {
        Change::Account { principal, .. } => Reply::Account {
            principal: *principal,
        },
        _ => Reply::Done,
    }
}

/// Everything in `file`, wherever it was read to before.
fn read_whole(file: &File) -> vibe_rt::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut buf = alloc::vec![0; CHUNK];
    loop {
        match file.read_at(&mut buf, bytes.len() as u64)? {
            0 => return Ok(bytes),
            n => bytes.extend_from_slice(&buf[..n]),
        }
    }
}

fn damaged(c: &journal::Corrupt) {
    println!(
        "modeld: journal damaged at byte {} ({:?}); refusing requests",
        c.offset, c.error
    );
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

/// Persons who may be exporting or importing at once (`MAX_BUNDLE` bytes each).
const MAX_BUNDLES: usize = 2;

/// Places kept for login channels.
const LOGINS: usize = 2;

/// Asks for the hash `h` and leaves `c`'s request `seq` waiting for it.
fn begin(
    hasher: &hasher::Hasher,
    c: &mut Conn,
    jobs: &mut u64,
    seq: u32,
    h: Hash,
) -> Result<(), Error> {
    *jobs += 1;
    hasher
        .ask(*jobs, &h.password, &h.salt, h.iterations)
        .map_err(|_| Error::Unavailable)?;
    c.job = Some(Job {
        token: *jobs,
        seq,
        step: h.step,
    });
    Ok(())
}

/// Answers a login request, telling the launcher of a login first. False when the channel
/// must be closed.
fn answer_login(c: &mut Conn, seq: u32, (reply, notice): LoginAnswer) -> bool {
    if let (Some(n), Some(tell)) = (notice, &c.login) {
        let _ = tell.write(&n.encode(), &mut Vec::new());
    }
    send(c, reply.encode(seq), Vec::new())
}

/// Whether one more channel of `principal` may be served.
fn room(conns: &[Conn], principal: u32) -> Result<(), Error> {
    let mine = conns
        .iter()
        .filter(|c| c.who.session.principal == principal)
        .count();
    // The last places are for login channels (principal 0): whatever apps are open, someone
    // can log in.
    let free = if principal == 0 { 0 } else { LOGINS };
    if conns.len() >= MAX_CLIENTS - free || mine >= MAX_PER_PRINCIPAL {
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
    /// An agent of this person (`DelegateAgent`, ADR-0033), from a channel that may do all
    /// the person may.
    Agent(u32),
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
    // An agent hands nothing on.
    if who.agent.is_some() {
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
        Scope::Agent(agent) => {
            let its = svc.store.agents.get(&agent);
            if who.object.is_some()
                || !who.write
                || its.is_none_or(|a| a.by != s.principal || a.ended)
            {
                return Err(Error::Denied);
            }
            (who.write, who.agent) = (false, Some(agent));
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
        // The backup and approval grants are the bound app's alone: never handed on (an
        // Editor that Documents opens gets plain access).
        who: Who {
            backup: false,
            approve: false,
            ..who
        },
        draft: Default::default(),
        note: None,
        pending: None,
        job: None,
        login: None,
        offer: None,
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
    let hasher = match hasher::Hasher::start() {
        Ok(h) => h,
        Err(e) => {
            println!(
                "modeld: cannot start the password thread ({:?}); stopping",
                e
            );
            vibe_rt::process::exit(1);
        }
    };
    let mut jobs = 0;
    let mut svc = Service::open(file, store);
    if svc.sealed {
        // The launcher may believe that someone is still logged in (`Control::locked`).
        let _ = control.write(&svc.start.to_le_bytes(), &mut Vec::new());
    }
    let mut conns: Vec<Conn> = Vec::new();
    let mut items = Vec::new();
    loop {
        items.clear();
        items.push(wait_item(&control, signals::READABLE));
        items.push(wait_item(&hasher.0, signals::READABLE));
        // Logins are checked one at a time, whatever window they come from, so that each
        // failure is counted before the next attempt is looked at.
        let checking = conns.iter().any(|c| c.login.is_some() && c.job.is_some());
        for c in &conns {
            let wanted = if c.pending.is_some() {
                signals::WRITABLE
            } else if c.job.is_some() || (checking && c.login.is_some()) {
                0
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
        for (i, it) in items[FIXED..].iter().enumerate() {
            if let Some((bytes, hs)) = conns[i].pending.take() {
                if it.observed & signals::PEER_CLOSED != 0 || !send(&mut conns[i], bytes, hs) {
                    closed.push(i);
                }
                continue;
            }
            // Not read now: a login may also have begun earlier in this very pass.
            let checking = conns.iter().any(|c| c.login.is_some() && c.job.is_some());
            if conns[i].job.is_some() || (checking && conns[i].login.is_some()) {
                // Without its client there is nobody to answer.
                if it.observed & signals::PEER_CLOSED != 0 {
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
                    let (seq, begun) = match LoginRequest::decode(&buf) {
                        Ok((seq, req)) if hs.is_empty() => {
                            (seq, svc.login(req, &mut conns[i].offer))
                        }
                        Ok((seq, _)) => (
                            seq,
                            Begun::Answer((LoginReply::Failed(Error::Malformed), None)),
                        ),
                        Err(_) => (
                            0,
                            Begun::Answer((LoginReply::Failed(Error::Malformed), None)),
                        ),
                    };
                    let answer = match begun {
                        Begun::Hash(h) => match begin(&hasher, &mut conns[i], &mut jobs, seq, h) {
                            Ok(()) => continue,
                            Err(e) => (LoginReply::Failed(e), None),
                        },
                        Begun::Answer(a) => a,
                    };
                    if !answer_login(&mut conns[i], seq, answer) {
                        closed.push(i);
                    }
                    if svc.stop {
                        return;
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
                    Ok((seq, Request::DelegateAgent { agent })) => Some((seq, Scope::Agent(agent))),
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
                if let Ok((
                    seq,
                    req @ (Request::AddAccount { .. } | Request::ChangePassword { .. }),
                )) = Request::decode(&buf)
                    && hs.is_empty()
                {
                    conns[i].draft = Default::default();
                    conns[i].note = None;
                    // One at a time for each person: guesses are counted one by one.
                    let busy = conns.iter().any(|c| {
                        c.job.is_some() && c.who.session.principal == who.session.principal
                    });
                    let begun = if busy {
                        Err(Error::Exhausted)
                    } else {
                        svc.person(who, req)
                            .and_then(|h| begin(&hasher, &mut conns[i], &mut jobs, seq, h))
                    };
                    if let Err(e) = begun
                        && !send(&mut conns[i], Reply::Failed(e).encode(seq), Vec::new())
                    {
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
                                svc.changed.push((id, rev, Operation::Read));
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
                for &(id, rev, who) in &svc.changed {
                    let notice = Reply::Changed { id, rev }.encode(0);
                    for (j, c) in conns.iter().enumerate() {
                        // Best effort: a notice that does not fit is dropped (a reply is
                        // waiting for room, or the client is behind); never queued behind a
                        // pending reply.
                        if j != i && c.pending.is_none() && svc.may(c.who, id, who) {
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
        if items[1].observed & signals::PEER_CLOSED != 0 {
            println!("modeld: the password thread ended; stopping");
            vibe_rt::process::exit(1);
        }
        while let Some((token, hash)) = hasher.done() {
            // The client may have gone meanwhile.
            let Some(i) = conns
                .iter()
                .position(|c| c.job.as_ref().is_some_and(|j| j.token == token))
            else {
                continue;
            };
            let Some(Job { seq, step, .. }) = conns[i].job.take() else {
                continue;
            };
            let kept = if conns[i].login.is_some() {
                let answer = match svc.login_hashed(step, hash, &mut conns[i].offer) {
                    Begun::Hash(h) => match begin(&hasher, &mut conns[i], &mut jobs, seq, h) {
                        Ok(()) => continue,
                        Err(e) => (LoginReply::Failed(e), None),
                    },
                    Begun::Answer(a) => a,
                };
                answer_login(&mut conns[i], seq, answer)
            } else {
                let reply = match svc.person_hashed(conns[i].who, step, hash) {
                    Begun::Hash(h) => match begin(&hasher, &mut conns[i], &mut jobs, seq, h) {
                        Ok(()) => continue,
                        Err(e) => Err(e),
                    },
                    Begun::Answer(a) => a,
                };
                let reply = reply.unwrap_or_else(Reply::Failed);
                send(&mut conns[i], reply.encode(seq), Vec::new())
            };
            if !kept {
                conns.remove(i);
            }
            if svc.stop {
                return;
            }
        }
        // Last: a bind or revocation changes `conns`, which `items[FIXED..]` indexes above.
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
