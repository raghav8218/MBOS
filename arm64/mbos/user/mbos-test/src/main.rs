//! Guest acceptance for the MBOS model service. Runs as `run=/bin/mbos-test runarg=PHASE`
//! (init then gives it a duplicate of the model control channel, as it gives the desktop
//! session) against the production `/bin/modeld`, kernel and data disk:
//!
//! * `first`: authorized create/read/edit/history/restore from two client channels, change
//!   notices, stale write refused, read-only principal refused, concurrent writers from
//!   separate processes (exactly one wins per revision), journal unreachable by path,
//!   client handles not copyable, malformed and handle-carrying requests, revocation;
//!   rename, collection and trash keep identity and history, search sees name and text,
//!   a read-only principal can search but not organize.
//! * `second` (after a reboot on the same disk): the same object, revisions, history,
//!   collection and trash state.
//! * `damaged` (the host flipped a byte inside the journal): every request is refused as
//!   `Unavailable`; nothing is served from, or repaired in, a damaged history.
//! * `hammer`: commits revisions forever, printing each acknowledged one; the host kills
//!   QEMU mid-way (a power cut).
//! * `verify`: after the cut, every acknowledged revision is present and intact.
//! * `persons` (a fresh disk): accounts, private documents, shares, hidden links, the
//!   administrator's limits, login refusals and delay (ADR-0027).
//! * `persons-again` (after a reboot on that disk): the same accounts, shares and delay.
//! * `baselines`…: named baselines (ADR-0029), see [`baselines`].
//! * `worker` (internal): one concurrent writer, the client channel as its only handle.

#![no_std]
#![no_main]

extern crate alloc;

mod baselines;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use mbos_client::model::proto::CHUNK;
use mbos_client::model::proto::{Entry, LoginReply, LoginRequest, Reply, Request, SessionNotice};
use mbos_client::model::store::Field;
use mbos_client::model::{Error as E, MAX_JOURNAL, MAX_TEXT, journal};
use mbos_client::{Client, Control, Failure};
use vibe_rt::abi::rights;
use vibe_rt::channel::Channel;
use vibe_rt::handle::AsHandle;
use vibe_rt::process::{self, Command};
use vibe_rt::time::{Duration, Instant};
use vibe_rt::{fs, println};

vibe_rt::entry!(main);

const USER: u32 = 1000;
const READER: u32 = 2000;
const REVOKED: u32 = 3000;
const QUOTA: u32 = 4000;
const FLOOD: u32 = 5000;
const WATCHER: u32 = 6000;
const LATE: u32 = 7000;
/// Bound only by `read_delegation`, which revokes it.
const THREAD: u32 = 8000;
/// Bound by `read_delegation` with the backup grant Documents holds.
const THREAD_BACKUP: u32 = 8100;
/// Bound by `read_delegation` as a governance channel.
const THREAD_GOVERNED: u32 = 8200;
const NAME: &str = "Meeting notes";
const THESIS: &str = "Thesis";

struct T {
    failed: u32,
}

impl T {
    fn check(&mut self, ok: bool, what: &str) {
        if ok {
            println!("mbos-test: ok   {}", what);
        } else {
            self.failed += 1;
            println!("mbos-test: FAIL {}", what);
        }
    }
}

fn denied(r: &Result<Reply, Failure>) -> bool {
    *r == Err(Failure::Service(E::Denied))
}

/// Refused by the service, whatever the request answers when served.
fn refused<V>(r: &Result<V, Failure>) -> bool {
    matches!(r, Err(Failure::Service(E::Denied)))
}

/// Refused, or the service closed the channel (a revoked principal's channels are dropped).
fn cut(r: &Result<Reply, Failure>) -> bool {
    denied(r) || matches!(r, Err(Failure::Transport(_)))
}

fn doc(c: &mut Client, id: u64, rev: u64) -> Option<(u64, String)> {
    c.read(id, rev).ok().map(|d| (d.rev, d.text))
}

/// A long text of many-byte characters, the same every time.
fn long_text(min: usize) -> String {
    let mut s = String::new();
    let mut i = 0;
    while s.len() < min {
        s.push_str(&format!("Line {i}: caffè, señor, 東京 ✓\n"));
        i += 1;
    }
    s
}

fn append(c: &mut Client, offset: u32, text: &str) -> Result<Reply, Failure> {
    c.call(&Request::Append {
        offset,
        text: text.into(),
    })
}

/// Documents beyond one message: written and read in parts; limits and dropped parts.
fn large(t: &mut T, a: &mut Client, b: &mut Client, r: &mut Client) {
    let big = long_text(300 * 1024);
    let Ok((id, 1)) = a.create(THESIS, &big) else {
        t.check(false, "300 KiB document created in parts");
        return;
    };
    t.check(
        doc(b, id, 0).is_some_and(|(_, text)| text == big),
        "300 KiB document read back whole in parts by another client",
    );
    let more = format!("{big}{}", long_text(200 * 1024));
    t.check(a.write(id, 1, &more) == Ok(2), "500 KiB revision written");
    t.check(
        doc(b, id, 1).is_some_and(|(_, text)| text == big),
        "the earlier large revision is intact",
    );
    let at = big.find('è').unwrap() + 1;
    t.check(
        b.call(&Request::Read {
            id,
            rev: 1,
            offset: at as u32,
        }) == Err(Failure::Service(E::Malformed)),
        "a read starting inside a character refused",
    );
    let over = "x".repeat(MAX_TEXT + 1);
    t.check(
        a.create("Too big", &over) == Err(Failure::Service(E::Malformed)),
        "a text over the limit refused",
    );
    t.check(
        append(a, 0, "lost ") == Ok(Reply::Staged { len: 5 })
            && a.call(&Request::List).is_ok()
            && a.write(id, 2, "short") == Ok(3)
            && doc(b, id, 0) == Some((3, "short".into())),
        "parts are dropped by any other request",
    );
    // A part the client gave up on (a timeout) never reaches a later text.
    t.check(
        append(a, 0, "stale ") == Ok(Reply::Staged { len: 6 })
            && append(a, 0, "fresh ") == Ok(Reply::Staged { len: 6 })
            && append(a, 3, "x") == Err(Failure::Service(E::Malformed))
            && append(a, 6, "x") == Err(Failure::Service(E::Malformed))
            && a.write(id, 3, "kept") == Ok(4)
            && doc(b, id, 0) == Some((4, "kept".into())),
        "a part out of place drops the parts; offset 0 starts again",
    );
    t.check(
        denied(&append(r, 0, "no")),
        "read-only principal cannot append parts",
    );
    t.check(a.write(id, 4, &big) == Ok(5), "large text again");
}

fn find(c: &mut Client, name: &str) -> Option<(u64, u64)> {
    match c.call(&Request::List) {
        Ok(Reply::Listing(v)) => v.iter().find(|e| e.name == name).map(|e| (e.id, e.rev)),
        _ => None,
    }
}

fn entry(c: &mut Client, id: u64) -> Option<Entry> {
    match c.call(&Request::List) {
        Ok(Reply::Listing(v)) => v.into_iter().find(|e| e.id == id),
        _ => None,
    }
}

fn search(c: &mut Client, query: &str) -> Option<Vec<u64>> {
    match c.call(&Request::Search {
        query: query.into(),
    }) {
        Ok(Reply::Listing(v)) => Some(v.iter().map(|e| e.id).collect()),
        _ => None,
    }
}

fn set(c: &mut Client, id: u64, field: Field) -> Result<Reply, Failure> {
    c.call(&Request::Set { id, field })
}

/// Rename, move, trash and put back on `id` (at revision 2); search.
fn organize(t: &mut T, a: &mut Client, b: &mut Client, id: u64) {
    t.check(
        set(a, id, Field::Name("Renamed notes".into())) == Ok(Reply::Committed { id, rev: 2 }),
        "rename commits without a new revision",
    );
    let _ = doc(b, id, 0);
    t.check(b.take_changes().contains(&(id, 2)), "rename notified");
    t.check(
        set(a, id, Field::Collection("Work".into())).is_ok()
            && set(a, id, Field::Trashed(true)).is_ok(),
        "moved to a collection and to the trash",
    );
    t.check(
        entry(b, id).is_some_and(|e| {
            e.name == "Renamed notes" && e.collection == "Work" && e.trashed && e.rev == 2
        }),
        "other client sees name, collection and trash; same identity and revision",
    );
    t.check(
        doc(b, id, 1) == Some((1, "Agenda: one".into())),
        "history intact after organizing",
    );
    t.check(
        search(b, "renamed") == Some(alloc::vec![id])
            && search(b, "ONE, TWO") == Some(alloc::vec![id])
            && search(b, "absent words") == Some(Vec::new()),
        "search by name and current text, any case",
    );
    t.check(
        set(a, id, Field::Name("  ".into())) == Err(Failure::Service(E::Malformed))
            && set(a, id, Field::Collection("a\nb".into())) == Err(Failure::Service(E::Malformed)),
        "invalid name or collection refused",
    );
    t.check(
        set(a, id + 99, Field::Trashed(true)) == Err(Failure::Service(E::NotFound)),
        "organizing a missing object",
    );
    t.check(
        set(a, id, Field::Trashed(false)).is_ok() && set(a, id, Field::Name(NAME.into())).is_ok(),
        "put back and renamed again",
    );
}

fn history(c: &mut Client, id: u64) -> Vec<(u64, u32, u64)> {
    match c.call(&Request::History { id }) {
        Ok(Reply::History { revisions, .. }) => revisions
            .iter()
            .map(|r| (r.rev, r.principal, r.restored_from))
            .collect(),
        _ => Vec::new(),
    }
}

fn journal_unreachable(t: &mut T) {
    for p in [
        "/data/.model",
        "/data/.model/journal",
        "/data/.model/journal.next",
        "/data/./.model/journal",
        "/data/x/../.model/journal",
        "//data//.model",
    ] {
        t.check(
            fs::File::open(p).err() == Some(vibe_rt::Error::ACCESS),
            &format!("open {p} refused"),
        );
        t.check(
            fs::stat(p).err() == Some(vibe_rt::Error::ACCESS),
            &format!("stat {p} refused"),
        );
    }
    t.check(
        fs::File::create("/data/.model/forged").is_err(),
        "create inside the store refused",
    );
    t.check(
        fs::create_dir("/data/.model/sub").is_err(),
        "mkdir inside the store refused",
    );
    t.check(
        fs::remove_file("/data/.model/journal").is_err(),
        "unlink journal refused",
    );
    t.check(
        fs::rename("/data/.model", "/data/stolen").is_err(),
        "rename store away refused",
    );
    t.check(
        fs::remove_dir("/data/.model").is_err(),
        "rmdir store refused",
    );
    let _ = fs::write("/data/decoy", b"x");
    t.check(
        fs::rename("/data/decoy", "/data/.model/journal").is_err(),
        "rename over journal refused",
    );
    let listed = fs::read_dir("/data").map(|d| d.flatten().any(|e| e.name == ".model"));
    t.check(listed == Ok(false), "/data listing hides the store");
    for mode in [0, 1, 2] {
        t.check(
            vibe_rt::sys::model_store_open(0, mode).is_err(),
            &format!("MODEL_STORE_OPEN mode {mode} without a resource refused"),
        );
    }
    let (fake, _peer) = Channel::create().unwrap();
    let fake = fake.into_handle();
    for mode in [0, 1, 2] {
        t.check(
            vibe_rt::sys::model_store_open(fake.raw(), mode).is_err(),
            &format!("MODEL_STORE_OPEN mode {mode} with a channel refused"),
        );
    }
    t.check(
        fs::remove_file("/data/.model/journal.next").is_err()
            && fs::rename("/data/decoy", "/data/.model/journal.next").is_err(),
        "staged journal protected from unlink and replacement",
    );
}

fn malformed(t: &mut T, h: vibe_rt::Handle) {
    let ch = Channel::from_handle(h);
    let raw = |ch: &Channel, bytes: &[u8], handles: &mut Vec<vibe_rt::Handle>| -> Option<Reply> {
        ch.write(bytes, handles).ok()?;
        let (mut b, mut hs) = (Vec::new(), Vec::new());
        ch.recv(
            &mut b,
            &mut hs,
            Some(Instant::now() + Duration::from_secs(5)),
        )
        .ok()?;
        mbos_client::model::proto::Reply::decode(&b)
            .ok()
            .map(|(_, r)| r)
    };
    let bad = Some(Reply::Failed(E::Malformed));
    t.check(
        raw(&ch, &[0xff; 3], &mut Vec::new()) == bad,
        "garbage request refused",
    );
    t.check(
        raw(&ch, &[1, 0, 0, 0, 77], &mut Vec::new()) == bad,
        "unknown request refused",
    );
    // A control message forged on a client channel is just a malformed request.
    let forged = mbos_client::model::proto::Control::Bind {
        principal: 1,
        write: true,
        backup: true,
    }
    .encode();
    t.check(
        raw(&ch, &forged, &mut Vec::new()) == bad,
        "control message on a client channel refused",
    );
    let (x, _y) = Channel::create().unwrap();
    let list = Request::List.encode(5);
    t.check(
        raw(&ch, &list, &mut alloc::vec![x.into_handle()]) == bad,
        "request carrying a handle refused",
    );
    let mut big = Request::Create {
        name: "big".into(),
        text: String::new(),
    }
    .encode(6);
    big.truncate(big.len() - 4);
    big.extend_from_slice(&((CHUNK + 1) as u32).to_le_bytes());
    big.extend(core::iter::repeat_n(b'a', CHUNK + 1));
    t.check(
        raw(&ch, &big, &mut Vec::new()) == bad,
        "oversized text refused",
    );
    t.check(
        raw(&ch, &list, &mut Vec::new()).is_some_and(|r| matches!(r, Reply::Listing(_))),
        "service still answers",
    );
}

/// Spawns `n` writers racing on revision `base`; returns how many committed.
fn race(ctl: &Control, id: u64, base: u64, n: usize) -> usize {
    let mut kids = Vec::new();
    for i in 0..n {
        let Ok(h) = ctl.bind(USER, true) else {
            continue;
        };
        let cmd = Command::new("/bin/mbos-test")
            .arg("worker")
            .arg(&format!("{id}"))
            .arg(&format!("{base}"))
            .arg(&format!("{i}"));
        if let Ok(p) = cmd.handle(h).spawn() {
            kids.push(p);
        }
    }
    kids.iter().filter(|p| p.wait().ok() == Some(0)).count()
}

fn worker() -> i32 {
    let a: Vec<&str> = process::args().collect();
    let num = |i: usize| a.get(i).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    let Some(mut c) = Client::from_startup() else {
        return 2;
    };
    let r = c.call(&Request::Write {
        id: num(2),
        base: num(3),
        text: format!("racer {}", num(4)),
    });
    match r {
        Ok(Reply::Committed { .. }) => 0,
        Err(Failure::Service(E::Conflict)) => 1,
        _ => 2,
    }
}

fn first(t: &mut T, ctl: &Control) {
    journal_unreachable(t);
    let mut a = Client::from_handle(ctl.bind(USER, true).unwrap());
    let mut b = Client::from_handle(ctl.bind(USER, true).unwrap());
    t.check(
        a.handle().duplicate(rights::SAME).is_err(),
        "client handle cannot be copied",
    );
    let id = match a.call(&Request::Create {
        name: NAME.into(),
        text: "Agenda: one".into(),
    }) {
        Ok(Reply::Committed { id, rev: 1 }) => id,
        r => {
            t.check(false, &format!("create: {r:?}"));
            return;
        }
    };
    t.check(true, "created by an authorized client");
    t.check(
        doc(&mut b, id, 0) == Some((1, "Agenda: one".into())),
        "second client reads the same object",
    );
    t.check(
        a.call(&Request::Write {
            id,
            base: 1,
            text: "Agenda: one, two".into(),
        }) == Ok(Reply::Committed { id, rev: 2 }),
        "edit commits revision 2",
    );
    let _ = doc(&mut b, id, 0);
    t.check(
        b.take_changes().contains(&(id, 2)),
        "second client notified of revision 2",
    );
    t.check(
        b.call(&Request::Write {
            id,
            base: 1,
            text: "stale".into(),
        }) == Err(Failure::Service(E::Conflict)),
        "stale edit refused",
    );
    t.check(
        doc(&mut a, id, 0) == Some((2, "Agenda: one, two".into())),
        "stale edit changed nothing",
    );
    t.check(
        doc(&mut a, id, 1) == Some((1, "Agenda: one".into())),
        "revision 1 still readable",
    );
    t.check(
        a.call(&Request::Write {
            id: id + 99,
            base: 0,
            text: "x".into(),
        }) == Err(Failure::Service(E::NotFound)),
        "missing object",
    );
    t.check(
        a.call(&Request::Create {
            name: "\n".into(),
            text: String::new(),
        }) == Err(Failure::Service(E::Malformed)),
        "invalid name refused",
    );
    organize(t, &mut a, &mut b, id);

    let mut r = Client::from_handle(ctl.bind(READER, false).unwrap());
    t.check(doc(&mut r, id, 0).is_some(), "read-only principal reads");
    t.check(
        denied(&r.call(&Request::Write {
            id,
            base: 2,
            text: "no".into(),
        })),
        "read-only principal cannot write",
    );
    t.check(
        denied(&r.call(&Request::Create {
            name: "no".into(),
            text: String::new(),
        })),
        "read-only principal cannot create",
    );
    t.check(
        denied(&r.call(&Request::Restore {
            id,
            base: 2,
            rev: 1,
        })),
        "read-only principal cannot restore",
    );
    t.check(
        denied(&set(&mut r, id, Field::Name("no".into())))
            && denied(&set(&mut r, id, Field::Trashed(true)))
            && denied(&set(&mut r, id, Field::Collection("no".into()))),
        "read-only principal cannot rename, move or trash",
    );
    t.check(
        search(&mut r, "agenda") == Some(alloc::vec![id]),
        "read-only principal can search",
    );
    large(t, &mut a, &mut b, &mut r);
    // A guide object is present but outside the delegated document scope.
    let other = 1u64;
    let mut scoped = Client::from_handle(a.delegate_object(id, true).unwrap());
    t.check(doc(&mut scoped,id,0).is_some() &&
        matches!(scoped.call(&Request::List),Ok(Reply::Listing(v)) if v.len()==1 && v[0].id==id) &&
        denied(&scoped.call(&Request::Read{id:other,rev:0,offset:0})) &&
        denied(&scoped.call(&Request::History{id:other})) &&
        denied(&scoped.call(&Request::Write{id:other,base:1,text:"no".into()})) &&
        denied(&scoped.call(&Request::Create{name:"no".into(),text:"".into()})) &&
        denied(&scoped.call(&Request::Usage)) &&
        denied(&scoped.call(&Request::Backup{offset:0})) &&
        denied(&scoped.call(&Request::Impact{id:other})) &&
        denied(&scoped.call(&Request::Trace{reference:mbos_client::model::semantic::Reference{id:other,revision:0},incoming:false})),
        "object scope mediates read, history, listing, write, create, backup, usage and graph");
    t.check(
        matches!(
            scoped.delegate_object(other, false),
            Err(Failure::Service(E::Denied))
        ) && matches!(
            r.delegate_object(id, true),
            Err(Failure::Service(E::Denied))
        ),
        "object scope and read-only rights cannot be widened",
    );
    let mut child = Client::from_handle(scoped.delegate().unwrap());
    t.check(
        doc(&mut child, id, 0).is_some()
            && denied(&child.call(&Request::Read {
                id: other,
                rev: 0,
                offset: 0,
            })),
        "legacy redelegation preserves scope",
    );
    let mut readonly = Client::from_handle(scoped.delegate_object(id, false).unwrap());
    t.check(
        doc(&mut readonly, id, 0).is_some()
            && denied(&readonly.call(&Request::Write {
                id,
                base: 2,
                text: "no".into(),
            }))
            && matches!(
                readonly.delegate_object(id, true),
                Err(Failure::Service(E::Denied))
            ),
        "attenuated read-only child cannot write or elevate",
    );
    drop((scoped, child, readonly));

    let mut d = r.delegate().map(Client::from_handle);
    t.check(
        d.as_mut().is_ok_and(|d| doc(d, id, 0).is_some()),
        "delegated channel reads",
    );
    t.check(
        d.as_mut().is_ok_and(|d| {
            denied(&d.call(&Request::Write {
                id,
                base: 2,
                text: "no".into(),
            }))
        }),
        "delegated channel keeps read-only grant",
    );

    let wins = race(ctl, id, 2, 4);
    t.check(
        wins == 1,
        &format!("4 concurrent writers on revision 2: {wins} committed"),
    );
    let wins = race(ctl, id, 3, 4);
    t.check(
        wins == 1,
        &format!("4 concurrent writers on revision 3: {wins} committed"),
    );
    let lone = Command::new("/bin/mbos-test")
        .arg("worker")
        .arg("1")
        .arg("4")
        .arg("9")
        .spawn()
        .and_then(|p| p.wait());
    t.check(
        lone == Ok(2),
        "a process without a client channel cannot reach the service",
    );

    t.check(
        a.call(&Request::Restore {
            id,
            base: 4,
            rev: 1,
        }) == Ok(Reply::Committed { id, rev: 5 }),
        "restore revision 1 as revision 5",
    );
    t.check(
        doc(&mut a, id, 0) == Some((5, "Agenda: one".into())),
        "restored text",
    );
    let source = mbos_client::model::semantic::Reference { id, revision: 5 };
    let edges = r.trace(source, false);
    t.check(
        edges.as_ref().is_ok_and(|v| {
            v.len() == 1
                && v[0].source == source
                && v[0].target.id == id
                && v[0].resolved_revision == 1
                && v[0].principal == USER
                && v[0].relation == mbos_client::model::trace::Relation::RestoredFrom
        }),
        "read-only native client traces restored revision",
    );
    t.check(
        r.trace(
            mbos_client::model::semantic::Reference { id, revision: 1 },
            true,
        ) == edges,
        "incoming trace matches outgoing provenance",
    );
    let used = a.usage();
    t.check(
        r.impact(id) == Ok(Vec::new())
            && a.preview_text(id, 5, "proposed")
                .is_ok_and(|(_, v)| v.is_empty())
            && r.preview_text(id, 5, "proposed") == Err(Failure::Service(E::Denied))
            && a.preview_text(id, 4, "stale") == Err(Failure::Service(E::Conflict))
            && a.usage() == used
            && doc(&mut a, id, 0) == Some((5, "Agenda: one".into())),
        "mediated impact and preview: read-only denial, stale denial, no commit",
    );
    let h = history(&mut a, id);
    t.check(
        h.len() == 5 && h[4] == (5, USER, 1) && h[0] == (1, USER, 0),
        &format!("history {h:?}"),
    );

    let mut x = Client::from_handle(ctl.bind(REVOKED, false).unwrap());
    t.check(
        doc(&mut x, id, 0).is_some(),
        "principal reads before revocation",
    );
    ctl.revoke(REVOKED).unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    let mut gone = false;
    while !gone && Instant::now() < end {
        gone = cut(&x.call(&Request::Read {
            id,
            rev: 0,
            offset: 0,
        }));
    }
    t.check(gone, "revoked principal's channel refused or closed");
    let mut y = Client::from_handle(ctl.bind(REVOKED, false).unwrap());
    t.check(
        doc(&mut y, id, 0).is_some(),
        "re-granted principal reads on a new channel",
    );
    t.check(
        cut(&x.call(&Request::Read {
            id,
            rev: 0,
            offset: 0,
        })),
        "revoked channel stays refused",
    );
    t.check(
        cut(&set(&mut x, id, Field::Name("no".into())))
            && cut(&x.call(&Request::Search { query: "a".into() }))
            && cut(&x.call(&Request::Trace {
                reference: source,
                incoming: false,
            }))
            && cut(&x.call(&Request::Impact { id }))
            && cut(&x.call(&Request::PreviewText {
                id,
                base: 5,
                text: "no".into(),
            })),
        "revoked channel cannot organize or search",
    );
    t.check(
        ctl.bind(mbos_client::model::SYSTEM, true)
            .is_ok_and(|h| cut(&Client::from_handle(h).call(&Request::List))),
        "no channel is served as the system principal",
    );
    t.check(
        matches!(
            x.delegate(),
            Err(Failure::Service(E::Denied) | Failure::Transport(_))
        ),
        "revoked channel cannot delegate",
    );

    // One principal cannot take every slot of the service.
    let mut q = Client::from_handle(ctl.bind(QUOTA, false).unwrap());
    let mut extra = Vec::new();
    let mut refused = false;
    for _ in 0..32 {
        match q.delegate() {
            Ok(h) => extra.push(h),
            Err(f) => {
                refused = matches!(f, Failure::Service(E::Exhausted));
                break;
            }
        }
    }
    t.check(
        refused && extra.len() == 15,
        "per-principal channel quota (16) enforced",
    );
    t.check(
        doc(&mut y, id, 0).is_some(),
        "another principal is still served at the quota",
    );
    drop(extra);

    ipc_isolation(t, ctl, &mut a, &mut y, id);

    malformed(t, ctl.bind(USER, true).unwrap());
    // Real graph across native client channels, persisted before backup/restart.
    semantic_graph(t, ctl);
    governance(t, ctl);
    read_delegation(t, ctl);
    // Last: a restore stops the service, so every channel above closes.
    backups(t, ctl);
}

/// Writes `List` requests without reading the replies until the service takes no more for
/// 3 s (or closes the channel). Returns how many it took.
fn flood(ch: &Channel) -> usize {
    use vibe_rt::abi::signals::{PEER_CLOSED, WRITABLE};
    let mut sent = 0;
    for seq in 1..4096u32 {
        let bytes = Request::List.encode(seq);
        loop {
            match ch.write(&bytes, &mut Vec::new()) {
                Ok(()) => break sent += 1,
                Err(e) if e == vibe_rt::Error::SHOULD_WAIT => {
                    let until = Some(Instant::now() + Duration::from_secs(3));
                    match ch.as_handle().wait(WRITABLE | PEER_CLOSED, until) {
                        Ok(s) if s & PEER_CLOSED == 0 => {}
                        _ => return sent,
                    }
                }
                Err(_) => return sent,
            }
        }
    }
    sent
}

/// The service still holds its end (a closed channel would release what it pins).
fn held(ch: &Channel) -> bool {
    let now = Some(Instant::now());
    ch.as_handle()
        .wait(vibe_rt::abi::signals::PEER_CLOSED, now)
        .is_err()
}

/// `List` for `c`, and how long it took (µs).
fn timed_list(c: &mut Client) -> (bool, u64) {
    let t0 = Instant::now();
    let ok = matches!(c.call(&Request::List), Ok(Reply::Listing(_)));
    (ok, t0.elapsed().as_micros() as u64)
}

/// H3: clients that stop reading pin only their own kernel-accounted endpoint budgets, held
/// in their principal's slots until closed; other principals stay served.
fn ipc_isolation(t: &mut T, ctl: &Control, a: &mut Client, y: &mut Client, id: u64) {
    // One stalled channel.
    let stalled = Channel::from_handle(ctl.bind(QUOTA, false).unwrap());
    let sent = flood(&stalled);
    let (ok, us) = timed_list(y);
    println!(
        "MBOS H3 responsive-client latency: {} us after {} stalled requests",
        us, sent
    );
    t.check(
        sent > 0 && held(&stalled) && ok && us < 1_000_000,
        "a non-reading channel is held at its endpoint budget; another principal remains responsive",
    );
    drop(stalled);

    // Every slot of one principal stalled: the principal cannot get past its 16 slots by
    // letting channels be dropped and asking for new ones, its live channel and other
    // principals are still served, and closing the stalled channels frees the slots.
    let mut live = Client::from_handle(ctl.bind(FLOOD, false).unwrap());
    let mut stalled = Vec::new();
    for _ in 0..15 {
        match live.delegate() {
            Ok(h) => stalled.push(Channel::from_handle(h)),
            Err(_) => break,
        }
    }
    let sent: usize = stalled.iter().map(flood).sum();
    let all_held = stalled.len() == 15 && stalled.iter().all(held);
    let refused = matches!(live.delegate(), Err(Failure::Service(E::Exhausted)));
    let (own, _) = timed_list(&mut live);
    let (ok, us) = timed_list(y);
    let read = doc(y, id, 0).is_some();
    println!(
        "MBOS H3 same-principal flood: {} channels held after {} requests; other principal List {} us",
        stalled.len(),
        sent,
        us
    );
    t.check(
        all_held && refused && own && ok && read && us < 1_000_000,
        "15 stalled channels of one principal are held in its quota; its live channel and another principal are served",
    );
    drop(stalled);
    let end = Instant::now() + Duration::from_secs(5);
    let mut again = live.delegate();
    while again.is_err() && Instant::now() < end {
        vibe_rt::time::sleep(Duration::from_millis(20));
        again = live.delegate();
    }
    t.check(
        again.is_ok_and(|h| timed_list(&mut Client::from_handle(h)).0),
        "closing the stalled channels returns the principal's slots",
    );
    drop(live);

    // Notification pressure: a watcher that never reads while another principal commits
    // more changes than its queue holds. Commits stay prompt, notices beyond the queue are
    // dropped (best effort), and a request the watcher sends with its queue still full is
    // answered once it reads (the reply waits in the service, the channel stays open).
    let watcher = Channel::from_handle(ctl.bind(WATCHER, false).unwrap());
    let (nid, mut rev) = a.create("H3 notices", "0").unwrap();
    let mut slowest = 0;
    let mut committed = 0;
    for i in 1..=80 {
        let t0 = Instant::now();
        match a.write(nid, rev, &format!("{i}")) {
            Ok(r) => {
                rev = r;
                committed += 1;
            }
            Err(_) => break,
        }
        slowest = slowest.max(t0.elapsed().as_micros() as u64);
    }
    let (ok, us) = timed_list(y);
    println!(
        "MBOS H3 notification pressure: {} commits, slowest {} us; other principal List {} us",
        committed, slowest, us
    );
    t.check(
        committed == 80 && slowest < 1_000_000 && ok && us < 1_000_000,
        "commits and other principals are not slowed by a watcher that does not read",
    );
    watcher
        .write(&Request::List.encode(1), &mut Vec::new())
        .unwrap();
    // Let the service answer while the watcher's queue is still full.
    vibe_rt::time::sleep(Duration::from_millis(500));
    let (mut notices, mut mine, mut answered) = (0, true, false);
    let end = Some(Instant::now() + Duration::from_secs(5));
    while !answered {
        let (mut buf, mut hs) = (Vec::new(), Vec::new());
        if watcher.recv(&mut buf, &mut hs, end).is_err() {
            break;
        }
        match Reply::decode(&buf) {
            Ok((0, Reply::Changed { id, .. })) => {
                notices += 1;
                mine &= id == nid;
            }
            Ok((1, Reply::Listing(_))) => answered = true,
            _ => break,
        }
    }
    println!(
        "MBOS H3 notification pressure: watcher read {} notices, then its reply: {}",
        notices, answered
    );
    t.check(
        notices == vibe_rt::abi::limits::CHANNEL_QUEUE_MAX && mine && answered,
        "a watcher with a full queue of notices holds one queue and is answered once it reads",
    );
    let mut w = Client::from_handle(watcher.into_handle());
    t.check(
        doc(&mut w, nid, 0).is_some_and(|(r, s)| r == rev && s == "80"),
        "the watcher is served the latest revision",
    );
    drop(w);

    // Revocation with replies queued: one channel with an unread reply, one stalled.
    let first = Channel::from_handle(ctl.bind(LATE, false).unwrap());
    first
        .write(&Request::List.encode(1), &mut Vec::new())
        .unwrap();
    let readable = first
        .as_handle()
        .wait(
            vibe_rt::abi::signals::READABLE,
            Some(Instant::now() + Duration::from_secs(5)),
        )
        .is_ok();
    let stalled = Channel::from_handle(ctl.bind(LATE, false).unwrap());
    let sent = flood(&stalled);
    ctl.revoke(LATE).unwrap();
    let (mut buf, mut hs) = (Vec::new(), Vec::new());
    let queued = first.read(&mut buf, &mut hs).is_ok()
        && matches!(Reply::decode(&buf), Ok((1, Reply::Listing(_))));
    let mut first = Client::from_handle(first.into_handle());
    // The revocation travels on the control channel, which may be read after this request.
    let end = Instant::now() + Duration::from_secs(5);
    let mut refused = false;
    while !refused && Instant::now() < end {
        refused = cut(&first.call(&Request::List));
    }
    refused &= cut(&first.call(&Request::Read {
        id: nid,
        rev: 0,
        offset: 0,
    }));
    let (ok, us) = timed_list(y);
    let mut regranted = Client::from_handle(ctl.bind(LATE, false).unwrap());
    println!(
        "MBOS H3 revoke with queued replies: {} stalled requests; other principal List {} us (readable {} queued {} held {} refused {} served {})",
        sent,
        us,
        readable,
        queued,
        held(&stalled),
        refused,
        ok
    );
    t.check(
        readable && queued && sent > 0 && held(&stalled) && refused && ok && us < 1_000_000,
        "after revocation, replies queued earlier stay readable, nothing new is served, other principals are",
    );
    t.check(
        doc(&mut regranted, nid, 0).is_some(),
        "a re-granted principal is served on a new channel",
    );
}

fn governance(t: &mut T, ctl: &Control) {
    let mut a = Client::from_handle(ctl.bind(USER, true).unwrap());
    let mut proposer = Client::from_handle(ctl.bind_governance(3001, false).unwrap());
    let mut approver = Client::from_handle(ctl.bind_governance(3002, true).unwrap());
    let mut self_approver = Client::from_handle(ctl.bind_governance(3001, true).unwrap());
    let Ok((id, 1)) = a.create("Governed note", "before") else {
        t.check(false, "governed object created");
        return;
    };
    let ask = |c: &mut Client, base| {
        c.call(&Request::ProposeText {
            id,
            base,
            text: "after".into(),
            reason: "reviewed change".into(),
        })
    };
    let Ok(Reply::Proposal {
        proposal, digest, ..
    }) = ask(&mut proposer, 1)
    else {
        t.check(false, "proposal prepared");
        return;
    };
    t.check(
        ask(&mut proposer, 0) == Err(Failure::Service(E::Conflict))
            && matches!(
                approver.call(&Request::ReviewProposal { proposal }),
                Ok(Reply::Proposal { .. })
            )
            && denied(&proposer.call(&Request::Write {
                id,
                base: 1,
                text: "bypass".into(),
            }))
            && denied(&self_approver.call(&Request::ApproveProposal { proposal, digest }))
            && denied(&a.call(&Request::ApproveProposal { proposal, digest }))
            && denied(&proposer.call(&Request::ApproveProposal { proposal, digest }))
            && doc(&mut a, id, 0) == Some((1, "before".into())),
        "proposal-only authority and independent approval",
    );
    t.check(
        a.write(id, 1, "concurrent") == Ok(2)
            && approver.call(&Request::ApproveProposal { proposal, digest })
                == Err(Failure::Service(E::Conflict)),
        "stale governed proposal rejected",
    );
    let Ok(Reply::Proposal {
        proposal, digest, ..
    }) = ask(&mut proposer, 2)
    else {
        t.check(false, "new proposal prepared");
        return;
    };
    t.check(
        matches!(
            approver.call(&Request::ReviewProposal { proposal }),
            Ok(Reply::Proposal {
                principal: 3001,
                ..
            })
        ) && approver.call(&Request::ApproveProposal {
            proposal,
            digest: [0; 32],
        }) == Err(Failure::Service(E::Conflict))
            && approver.call(&Request::ApproveProposal { proposal, digest })
                == Ok(Reply::Committed { id, rev: 3 })
            && approver.call(&Request::ApproveProposal { proposal, digest })
                == Err(Failure::Service(E::NotFound)),
        "exact candidate independently approved and consumed once",
    );
    t.check(
        doc(&mut a, id, 0) == Some((3, "after".into())),
        "approved text committed",
    );
    let mut backup = Client::from_handle(ctl.bind_backup(USER).unwrap());
    t.check(
        backup
            .backup()
            .ok()
            .and_then(|b| journal::replay(&b).ok())
            .is_some_and(|r| {
                r.store.get(id).is_some_and(|o| {
                    o.latest().principal == 3001
                        && o.latest()
                            .approval
                            .as_ref()
                            .is_some_and(|a| a.approver == 3002 && a.reason == "reviewed change")
                })
            }),
        "approval and change share a single durable record",
    );
}

fn semantic_graph(t: &mut T, ctl: &Control) {
    use mbos_client::model::{
        graph::Impact,
        semantic::{Properties, Reference, Value},
    };
    let mut a = Client::from_handle(ctl.bind(USER, true).unwrap());
    let mut b = Client::from_handle(ctl.bind(READER, false).unwrap());
    let Ok((target, 1)) = a.create("Semantic source", "old") else {
        t.check(false, "semantic source created");
        return;
    };
    let Ok((dependent, 1)) = a.create("Semantic dependent", "links") else {
        t.check(false, "semantic dependent created");
        return;
    };
    let properties = Properties::from([
        (
            "live".into(),
            Value::Reference(Reference {
                id: target,
                revision: 0,
            }),
        ),
        (
            "pinned".into(),
            Value::Reference(Reference {
                id: target,
                revision: 1,
            }),
        ),
        ("enabled".into(), Value::Boolean(true)),
    ]);
    t.check(
        a.write_properties(dependent, 1, properties.clone()) == Ok(2)
            && b.properties(dependent, 0) == Ok((2, properties.clone(), None)),
        "native typed properties visible across channels",
    );
    t.check(
        b.write_properties(dependent, 2, Properties::new()) == Err(Failure::Service(E::Denied))
            && a.write_properties(dependent, 1, Properties::new())
                == Err(Failure::Service(E::Conflict))
            && a.write_properties(
                dependent,
                2,
                Properties::from([(
                    "bad".into(),
                    Value::Reference(Reference {
                        id: u64::MAX,
                        revision: 0,
                    }),
                )]),
            ) == Err(Failure::Service(E::NotFound)),
        "semantic write rejects read-only, stale and dangling requests",
    );
    let mut scoped = Client::from_handle(a.delegate_object(dependent, true).unwrap());
    t.check(
        scoped.properties(dependent, 0) == Err(Failure::Service(E::Denied))
            && scoped.write_properties(dependent, 2, Properties::new())
                == Err(Failure::Service(E::Denied))
            && scoped.trace(
                Reference {
                    id: dependent,
                    revision: 0,
                },
                false,
            ) == Ok(Vec::new())
            && denied(&scoped.call(&Request::Restore {
                id: dependent,
                base: 2,
                rev: 1,
            })),
        "restricted channel cannot read hidden references or erase them",
    );
    let by_link = alloc::format!("live:{target}");
    t.check(
        search(&mut scoped, &by_link) == Some(alloc::vec![])
            && search(&mut a, &by_link) == Some(alloc::vec![dependent]),
        "search by a link never reveals a target the channel cannot read",
    );
    t.check(
        a.preview_text(target, 1, "new").is_ok_and(|(_, v)| {
            v == alloc::vec![Impact {
                id: dependent,
                distance: 1
            }]
        }) && a.write(target, 1, "new") == Ok(2),
        "native preview identifies real live dependent",
    );
    t.check(
        b.trace(
            Reference {
                id: dependent,
                revision: 0,
            },
            false,
        )
        .is_ok_and(|v| v.len() == 2 && v[0].resolved_revision == 2 && v[1].resolved_revision == 1)
            && b.impact(target)
                == Ok(alloc::vec![Impact {
                    id: dependent,
                    distance: 1
                }]),
        "native live and pinned trace resolves exact revisions",
    );
    t.check(
        b.properties(dependent, 1) == Ok((1, Properties::new(), None)),
        "prior property snapshot unchanged",
    );
}

/// ADR-0025: `DelegateRead` hands out an unscoped channel on the caller's principal that
/// reads what the caller reads and writes nothing; a scoped caller cannot widen itself.
fn read_delegation(t: &mut T, ctl: &Control) {
    use mbos_client::model::schema::{Kind, Rule, Schema};
    use mbos_client::model::semantic::{Properties, Reference};
    let mut a = Client::from_handle(ctl.bind(THREAD, true).unwrap());
    let (Ok((id, 1)), Ok((ty, 1))) = (a.create("Thread focus", "one"), a.create("Thread type", ""))
    else {
        t.check(false, "read-only: objects created");
        return;
    };
    let schema = Schema::from([(
        "note".into(),
        Rule {
            kind: Kind::Text,
            required: false,
        },
    )]);
    if a.write(id, 1, "two") != Ok(2) || a.define_schema(ty, 1, schema.clone()) != Ok(2) {
        t.check(false, "read-only: objects revised");
        return;
    }
    let Ok(h) = a.delegate_read() else {
        t.check(false, "read-only: channel delegated");
        return;
    };
    let mut ro = Client::from_handle(h);
    let typ = Reference {
        id: ty,
        revision: 2,
    };
    t.check(
        denied(&ro.call(&Request::Create {
            name: "no".into(),
            text: "no".into(),
        })) && denied(&ro.call(&Request::Write {
            id,
            base: 2,
            text: "no".into(),
        })) && denied(&set(&mut ro, id, Field::Name("no".into())))
            && denied(&ro.call(&Request::Restore {
                id,
                base: 2,
                rev: 1,
            }))
            && refused(&ro.write_properties(id, 2, Properties::new()))
            && refused(&ro.define_schema(ty, 2, schema))
            && refused(&ro.bind_schema(id, 2, typ, Properties::new()))
            && denied(&append(&mut ro, 0, "no"))
            && refused(&ro.note("import:no.txt", ""))
            && denied(&ro.call(&Request::PutBytes {
                id: 0,
                base: 0,
                name: "no.bin".into(),
            }))
            && denied(&ro.call(&Request::Backup { offset: 0 }))
            && denied(&restore(&mut ro, SAVED, [0; 32]))
            && refused(&ro.preview_text(id, 2, "no"))
            && doc(&mut a, id, 0) == Some((2, "two".into())),
        "read-only: every write refused",
    );
    let here = Reference { id, revision: 0 };
    t.check(
        entry(&mut ro, id).is_some()
            && doc(&mut ro, id, 1) == Some((1, "one".into()))
            && ro.trace(here, false).is_ok()
            && ro.trace(Reference { id, revision: 1 }, true).is_ok()
            && ro.impact(id).is_ok()
            && ro.properties(id, 0).is_ok()
            && history(&mut ro, id).len() == 2
            && ro.as_of(id, 1 << 62).is_ok_and(|(rev, ..)| rev == 2),
        "read-only: reads work",
    );
    let wider = ro.delegate().map(Client::from_handle);
    let narrow = ro.delegate_object(id, false).map(Client::from_handle);
    t.check(
        refused(&ro.delegate_object(id, true))
            && wider.is_ok_and(|mut c| {
                denied(&c.call(&Request::Write {
                    id,
                    base: 2,
                    text: "no".into(),
                }))
            })
            && narrow.is_ok_and(|mut c| {
                denied(&c.call(&Request::Write {
                    id,
                    base: 2,
                    text: "no".into(),
                }))
            }),
        "read-only: cannot regain write",
    );
    let mut scoped = Client::from_handle(a.delegate_object(id, true).unwrap());
    t.check(
        refused(&scoped.delegate_read()),
        "scoped editor cannot widen",
    );
    drop(scoped);
    let _ = ro.take_changes();
    let rev = a.write(id, 2, "three");
    let _ = ro.call(&Request::List);
    t.check(
        rev == Ok(3) && ro.take_changes().contains(&(id, 3)),
        "read-only: receives change notices",
    );
    // Documents holds the backup grant: the read-only child must not inherit it.
    let mut docs = Client::from_handle(ctl.bind_backup(THREAD_BACKUP).unwrap());
    let child = docs.delegate_read().map(Client::from_handle);
    t.check(
        matches!(
            docs.call(&Request::Backup { offset: 0 }),
            Ok(Reply::Backup { .. })
        ) && child.is_ok_and(|mut c| {
            denied(&c.call(&Request::Backup { offset: 0 }))
                && denied(&restore(&mut c, SAVED, [0; 32]))
        }),
        "read-only: backup grant never handed on",
    );
    let mut governed = Client::from_handle(ctl.bind_governance(THREAD_GOVERNED, false).unwrap());
    t.check(
        refused(&governed.delegate_read()),
        "governance channel cannot delegate read",
    );
    ctl.revoke(THREAD).unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    let mut gone = false;
    while !gone && Instant::now() < end {
        gone = cut(&ro.call(&Request::List));
    }
    t.check(gone, "thread_target_revoked");
    t.check(
        matches!(
            a.delegate_read(),
            Err(Failure::Service(E::Denied)) | Err(Failure::Transport(_))
        ),
        "revoked principal cannot delegate read",
    );
}

/// Waits (10 s at most) until the restarted service answers a new channel.
fn reconnect(ctl: &Control) -> Option<Client> {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        if let Ok(h) = ctl.bind(USER, true) {
            let mut c = Client::from_handle(h);
            if c.call(&Request::List).is_ok() {
                return Some(c);
            }
        }
        vibe_rt::time::sleep(Duration::from_millis(250));
    }
    None
}

/// The backup the first phase writes (the damaged phase restores it).
const SAVED: &str = "/data/mbos-test-backup.mbos";

fn restore(c: &mut Client, path: &str, head: [u8; 32]) -> Result<Reply, Failure> {
    c.call(&Request::RestoreBackup {
        path: path.into(),
        head,
    })
}

/// Usage, whole-journal backup and restore; init restarts the service after a restore.
fn backups(t: &mut T, ctl: &Control) {
    const CUT: &str = "/data/mbos-test-cut.mbos";
    const JUNK: &str = "/data/mbos-test-junk.mbos";
    let mut a = Client::from_handle(ctl.bind(USER, true).unwrap());
    let mut k = Client::from_handle(ctl.bind_backup(USER).unwrap());
    let mut r = Client::from_handle(ctl.bind(READER, false).unwrap());
    let used = a.usage().map(|(u, _)| u).unwrap_or(0);
    t.check(
        used > 0 && a.usage() == Ok((used, MAX_JOURNAL)),
        "journal usage reported",
    );
    let take = |c: &mut Client| c.call(&Request::Backup { offset: 0 });
    t.check(
        denied(&take(&mut a)) && denied(&take(&mut r)),
        "a backup needs the backup grant",
    );
    let saved = k.backup().unwrap_or_default();
    let replayed = journal::replay(&saved).ok().filter(|r| r.torn == 0);
    let records = replayed.as_ref().map(|r| r.records);
    let head = replayed.map_or([0; 32], |r| r.head);
    t.check(
        saved.len() as u64 == used && records.is_some_and(|n| n > 0),
        "the backup is the whole journal and replays completely",
    );
    t.check(
        k.call(&Request::Backup { offset: used + 1 }) == Err(Failure::Service(E::Malformed)),
        "a backup read past the end refused",
    );
    let files = fs::write(SAVED, &saved)
        .and_then(|()| fs::write(CUT, &saved[..saved.len().saturating_sub(10)]))
        .and_then(|()| fs::write(JUNK, b"not a journal"));
    t.check(files.is_ok(), "backup files written");
    t.check(
        denied(&restore(&mut a, SAVED, head)) && denied(&restore(&mut r, SAVED, head)),
        "a restore needs the backup grant",
    );
    // An Editor that Documents opens gets a delegated channel: never the backup grant.
    let delegated = k.delegate().map(Client::from_handle);
    t.check(
        delegated.is_ok_and(|mut d| {
            denied(&d.call(&Request::Backup { offset: 0 }))
                && denied(&restore(&mut d, SAVED, head))
                && d.call(&Request::List).is_ok()
        }),
        "a delegated channel does not carry the backup grant",
    );
    let malformed = Err(Failure::Service(E::Malformed));
    t.check(
        restore(&mut k, CUT, head) == malformed
            && restore(&mut k, JUNK, head) == malformed
            && restore(&mut k, "/data/no-such-backup.mbos", head)
                == Err(Failure::Service(E::NotFound))
            && a.usage() == Ok((used, MAX_JOURNAL)),
        "incomplete, foreign or missing backups refused; nothing changed",
    );
    t.check(
        restore(&mut k, SAVED, [9; 32]) == malformed && a.usage() == Ok((used, MAX_JOURNAL)),
        "a backup other than the one confirmed (another head) refused",
    );
    // A change after the backup is gone once the backup is restored.
    let later = a.create("Written after the backup", "later");
    t.check(later.is_ok(), "a change after the backup");
    t.check(
        records.is_some_and(|n| restore(&mut k, SAVED, head) == Ok(Reply::Restored { records: n })),
        "backup restored",
    );
    t.check(
        matches!(a.call(&Request::List), Err(Failure::Transport(_))),
        "channels close when the service restarts",
    );
    let Some(mut n) = reconnect(ctl) else {
        t.check(false, "the service started again after the restore");
        return;
    };
    t.check(true, "the service started again after the restore");
    t.check(
        find(&mut n, "Written after the backup").is_none()
            && find(&mut n, NAME).is_some()
            && n.usage() == Ok((used, MAX_JOURNAL)),
        "the restored journal is the backup",
    );
    let again = ctl.bind_backup(USER).map(Client::from_handle);
    t.check(
        again.ok().and_then(|mut c| c.backup().ok()) == Some(saved),
        "a backup of the restored journal is identical",
    );
}

fn second(t: &mut T, ctl: &Control) {
    let mut a = Client::from_handle(ctl.bind(USER, true).unwrap());
    let Some((id, rev)) = find(&mut a, NAME) else {
        t.check(false, "object survives reboot");
        return;
    };
    t.check(rev == 5, &format!("same revision after reboot ({rev})"));
    t.check(
        doc(&mut a, id, 0) == Some((5, "Agenda: one".into())),
        "same text after reboot",
    );
    t.check(
        doc(&mut a, id, 2) == Some((2, "Agenda: one, two".into())),
        "old revision after reboot",
    );
    let h = history(&mut a, id);
    t.check(h.len() == 5 && h[4].2 == 1, "history after reboot");
    t.check(
        entry(&mut a, id).is_some_and(|e| e.collection == "Work" && !e.trashed),
        "collection and trash state after reboot",
    );
    let graph = find(&mut a, "Semantic source").zip(find(&mut a, "Semantic dependent"));
    t.check(
        graph.is_some_and(|((source, _), (dependent, _))| {
            a.impact(source)
                == Ok(alloc::vec![mbos_client::model::graph::Impact {
                    id: dependent,
                    distance: 1
                }])
                && a.trace(
                    mbos_client::model::semantic::Reference {
                        id: dependent,
                        revision: 0,
                    },
                    false,
                )
                .is_ok_and(|v| {
                    v.len() == 2 && v[0].resolved_revision == 2 && v[1].resolved_revision == 1
                })
        }),
        "semantic graph survives reboot",
    );
    let big = long_text(300 * 1024);
    t.check(
        find(&mut a, THESIS)
            .and_then(|(t, _)| doc(&mut a, t, 0))
            .is_some_and(|(rev, text)| rev == 5 && text == big),
        "large document after reboot",
    );
    t.check(
        a.call(&Request::Write {
            id,
            base: 5,
            text: "after reboot".into(),
        }) == Ok(Reply::Committed { id, rev: 6 }),
        "edit continues after reboot",
    );
    provenance(t, ctl, &mut a);
    types(t, &mut a);
    files(t, &mut a);
}

/// Step 7 (ADR-0024): file content of any kind, larger than one message, stored, read
/// back byte for byte, revised by an import, restored, and kept from scoped channels.
fn files(t: &mut T, a: &mut Client) {
    let pdf: Vec<u8> = (0..100_000u32).map(|i| (i * 7 + i / 251) as u8).collect();
    let Ok((id, 1)) = a.put_bytes(0, 0, "Quote.pdf", &pdf) else {
        t.check(false, "files: a binary file stored as a new object");
        return;
    };
    t.check(
        a.read_bytes(id, 0) == Ok((1, pdf.clone())),
        "a binary file reads back byte for byte",
    );
    t.check(
        search(a, "Quote.pdf") == Some(alloc::vec![id]),
        "a file is found by its name",
    );
    let v2 = alloc::vec![0xffu8, 0, 0xfe];
    t.check(
        a.put_bytes(id, 1, "", &v2) == Ok((id, 2)) && a.read_bytes(id, 0) == Ok((2, v2.clone())),
        "an import as a new revision keeps the identity",
    );
    t.check(
        a.read_bytes(id, 1) == Ok((1, pdf.clone())),
        "the first content stays in the history",
    );
    t.check(
        a.call(&Request::Restore {
            id,
            base: 2,
            rev: 1,
        }) == Ok(Reply::Committed { id, rev: 3 })
            && a.read_bytes(id, 0) == Ok((3, pdf.clone())),
        "restoring a file revision brings its content back",
    );
    let malformed = Err(Failure::Service(E::Malformed));
    t.check(
        a.put_bytes(id, 2, "", &v2) == Err(Failure::Service(E::Conflict))
            && a.put_bytes(id, 3, "renamed", &v2) == malformed
            && a.put_bytes(0, 0, "", &v2) == malformed
            && a.read_bytes(1, 0) == Err(Failure::Service(E::Malformed))
            && stamps(a, id).len() == 3,
        "stale, renaming, unnamed and text reads are refused without mutation",
    );
    let mut scoped = Client::from_handle(a.delegate_object(id, true).unwrap());
    t.check(
        scoped.put_bytes(id, 3, "", &v2) == Err(Failure::Service(E::Denied)),
        "an object-scoped channel cannot store a file",
    );
}

/// Step 6 (ADR-0023): a type defined and revised, entities bound, migrated explicitly,
/// refusals that change nothing, search by field, and scoped channels kept out.
fn types(t: &mut T, a: &mut Client) {
    use mbos_client::model::schema::{Kind, Rule, Schema};
    use mbos_client::model::semantic::{Properties, Reference, Value};
    let email = |req| {
        Schema::from([(
            "email".into(),
            Rule {
                kind: Kind::Text,
                required: req,
            },
        )])
    };
    let malformed = Err(Failure::Service(E::Malformed));
    let (Ok((ty, 1)), Ok((p, 1))) = (a.create("Person type", ""), a.create("Mario Rossi", ""))
    else {
        t.check(false, "types: create the type and the entity");
        return;
    };
    t.check(
        a.define_schema(ty, 1, email(true)) == Ok(2)
            && a.schema(ty, 0) == Ok((2, Some(email(true)))),
        "a type is defined and read back",
    );
    let mario = Properties::from([("email".into(), Value::Text("m.rossi@example.org".into()))]);
    t.check(
        a.bind_schema(
            p,
            1,
            Reference {
                id: ty,
                revision: 2,
            },
            Properties::new(),
        ) == malformed
            && a.bind_schema(
                p,
                1,
                Reference {
                    id: ty,
                    revision: 0,
                },
                mario.clone(),
            ) == malformed
            && a.bind_schema(
                p,
                1,
                Reference {
                    id: ty,
                    revision: 2,
                },
                mario.clone(),
            ) == Ok(2),
        "an entity needs its required field and a pinned type revision",
    );
    t.check(
        a.write_properties(ty, 2, Properties::new()) == malformed,
        "a type cannot get fields",
    );
    t.check(
        a.write_properties(p, 2, Properties::new()) == malformed && stamps(a, p).len() == 2,
        "a typed entity keeps its required field",
    );
    let mut phone = email(true);
    phone.insert(
        "phone".into(),
        Rule {
            kind: Kind::Text,
            required: true,
        },
    );
    t.check(a.define_schema(ty, 2, phone) == Ok(3), "the type evolves");
    t.check(
        a.bind_schema(
            p,
            2,
            Reference {
                id: ty,
                revision: 3,
            },
            mario.clone(),
        ) == malformed
            && stamps(a, p).len() == 2,
        "an incompatible migration is refused without mutation",
    );
    let mut both = mario.clone();
    both.insert("phone".into(), Value::Text("+39 06 123".into()));
    t.check(
        a.bind_schema(
            p,
            2,
            Reference {
                id: ty,
                revision: 3,
            },
            both,
        ) == Ok(3),
        "an explicit migration",
    );
    let (by_phone, by_email) = (search(a, "phone:06"), search(a, "email:ROSSI"));
    t.check(
        by_phone == Some(alloc::vec![p]) && by_email == Some(alloc::vec![p]),
        &alloc::format!("search by field (object {p}): phone {by_phone:?}, email {by_email:?}"),
    );
    let mut scoped = Client::from_handle(a.delegate_object(p, true).unwrap());
    t.check(
        scoped.define_schema(p, 3, email(false)) == Err(Failure::Service(E::Denied))
            && scoped.bind_schema(
                p,
                3,
                Reference {
                    id: ty,
                    revision: 3,
                },
                Properties::new(),
            ) == Err(Failure::Service(E::Denied))
            && scoped.schema(ty, 0) == Err(Failure::Service(E::Denied)),
        "an object-scoped channel neither defines nor binds nor reads other types",
    );
}

const PROVENANCE: &str = "Provenance";

/// (source, reason, time > 0, anomaly) of each revision of `id`.
fn stamps(c: &mut Client, id: u64) -> Vec<(String, String, bool, bool)> {
    match c.call(&Request::History { id }) {
        Ok(Reply::History { revisions, .. }) => revisions
            .iter()
            .map(|r| {
                r.stamp
                    .as_ref()
                    .map_or((String::new(), String::new(), false, false), |s| {
                        (s.source.clone(), s.reason.clone(), s.time > 0, s.anomaly)
                    })
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// What `provenance` committed, as `stamps` reads it back.
fn expected_stamps() -> Vec<(String, String, bool, bool)> {
    [
        ("desktop", "first offer"),
        ("desktop", "second offer"),
        ("desktop", ""),
        ("restore", "back to the first"),
        ("editor", ""),
    ]
    .iter()
    .map(|(s, r)| (String::from(*s), String::from(*r), true, false))
    .collect()
}

/// ADR-0022: every commit is stamped by the service with its clock, a source it derives
/// and the reason the client noted for that one request.
fn provenance(t: &mut T, ctl: &Control, a: &mut Client) {
    let note = |c: &mut Client, source: &str, reason: &str| c.note(source, reason);
    let made = note(a, "", "first offer").and_then(|()| a.create(PROVENANCE, "v1"));
    let Ok((id, 1)) = made else {
        t.check(
            false,
            &format!("provenance: create with a reason: {made:?}"),
        );
        return;
    };
    t.check(
        note(a, "", "second offer").and_then(|()| a.write(id, 1, "v2")) == Ok(2),
        "a reason noted for a write",
    );
    // A note belongs to the very next request: a refused one spends it.
    t.check(
        note(a, "", "lost").is_ok()
            && a.write(id, 1, "stale") == Err(Failure::Service(E::Conflict))
            && a.write(id, 2, "v3") == Ok(3),
        "a note is dropped with the request it preceded",
    );
    t.check(
        note(a, "", "back to the first").is_ok()
            && a.call(&Request::Restore {
                id,
                base: 3,
                rev: 1,
            }) == Ok(Reply::Committed { id, rev: 4 }),
        "a restore is stamped as a restore",
    );
    let mut editor = Client::from_handle(a.delegate_object(id, true).unwrap());
    t.check(
        editor.write(id, 4, "v5") == Ok(5),
        "an object-scoped channel writes",
    );
    let got = stamps(a, id);
    t.check(
        got == expected_stamps(),
        &format!("time, source and reason of every revision: {got:?}"),
    );
    let malformed = Err(Failure::Service(E::Malformed));
    t.check(
        note(a, "restore", "") == malformed
            && note(a, "import:", "") == malformed
            && note(a, "desktop", "") == malformed
            && note(a, "", "two\nlines") == malformed
            && note(a, "", &"x".repeat(129)) == malformed,
        "a client cannot claim a source or send a malformed reason",
    );
    // Step 5: the revision current at a time, from the service's stamps.
    let times: Vec<u64> = match a.call(&Request::History { id }) {
        Ok(Reply::History { revisions, .. }) => revisions
            .iter()
            .filter_map(|r| r.stamp.as_ref().map(|s| s.time))
            .collect(),
        _ => Vec::new(),
    };
    t.check(
        times.len() == 5
            && a.as_of(id, times[1])
                .is_ok_and(|(rev, name, first, links)| {
                    rev == 2
                        && name == PROVENANCE
                        && first > 0
                        && first <= times[0]
                        && links.is_empty()
                })
            && a.as_of(id, u64::MAX).is_ok_and(|v| v.0 == 5)
            && a.as_of(id, 1).is_ok_and(|v| v.0 == 0)
            && editor.as_of(1, u64::MAX) == Err(Failure::Service(E::Denied)),
        "as of a time: the revision then; nothing before the first dated record; scope enforced",
    );
    let mut reader = Client::from_handle(ctl.bind(READER, false).unwrap());
    t.check(
        note(&mut reader, "", "why") == Err(Failure::Service(E::Denied)),
        "a read-only channel cannot note",
    );
    let imported = note(a, "import:quote.txt", "").and_then(|()| a.create("Imported quote", "q"));
    t.check(
        imported.is_ok_and(|(q, _)| {
            stamps(a, q)
                .first()
                .is_some_and(|s| s.0 == "import:quote.txt")
        }),
        "an import names its file as the source",
    );
}

fn damaged(t: &mut T, ctl: &Control) {
    let mut a = Client::from_handle(ctl.bind(USER, true).unwrap());
    let gone = Err(Failure::Service(E::Unavailable));
    t.check(
        a.call(&Request::List) == gone,
        "listing refused on a damaged journal",
    );
    t.check(
        a.call(&Request::Read {
            id: 1,
            rev: 0,
            offset: 0,
        }) == gone,
        "read refused on a damaged journal",
    );
    t.check(
        a.call(&Request::Create {
            name: "x".into(),
            text: String::new(),
        }) == gone,
        "write refused on a damaged journal",
    );
    // The way back: restoring the first phase's backup (also refused to anyone else).
    let mut k = Client::from_handle(ctl.bind_backup(USER).unwrap());
    t.check(
        k.call(&Request::Backup { offset: 0 }) == gone,
        "no backup of a damaged journal",
    );
    let head = fs::read(SAVED)
        .ok()
        .and_then(|b| journal::replay(&b).ok())
        .map(|r| r.head);
    t.check(
        head.is_some_and(|h| denied(&restore(&mut a, SAVED, h))),
        "restoring a damaged journal still needs the backup grant",
    );
    t.check(
        head.is_some_and(|h| matches!(restore(&mut k, SAVED, h), Ok(Reply::Restored { .. }))),
        "a backup restored over a damaged journal",
    );
    t.check(
        reconnect(ctl).is_some_and(|mut c| find(&mut c, NAME).is_some()),
        "the service serves again after that restore",
    );
}

const RESTORE_TARGET: &str = "/data/restore-target.mbos";
const RESTORE_OLD: &str = "/data/restore-old.mbos";

fn restore_prepare(t: &mut T, ctl: &Control) {
    let mut c = Client::from_handle(ctl.bind_backup(USER).unwrap());
    // Use a large target to make staging observable; the active journal later diverges.
    let text = long_text(900 * 1024);
    let Ok((id, 1)) = c.create("Restore crash test", &text) else {
        t.check(false, "restore fixture created");
        return;
    };
    for base in 1..=3 {
        let next = format!("version {base}\n{text}");
        if c.write(id, base, &next) != Ok(base + 1) {
            t.check(false, "restore fixture revised");
            return;
        }
    }
    let target = c.backup().unwrap_or_default();
    t.check(
        journal::replay(&target).is_ok_and(|r| r.torn == 0)
            && fs::write(RESTORE_TARGET, &target).is_ok(),
        "complete restore target saved",
    );
    // Modify an existing object after saving target so both images are distinguishable.
    t.check(
        c.write(id, 4, "active state differs") == Ok(5),
        "active journal diverges from target",
    );
    let old = c.backup().unwrap_or_default();
    t.check(
        old != target
            && journal::replay(&old).is_ok_and(|r| r.torn == 0)
            && fs::write(RESTORE_OLD, &old).is_ok(),
        "complete old journal saved",
    );
}

fn restore_crash(t: &mut T, ctl: &Control) {
    let mut c = Client::from_handle(ctl.bind_backup(USER).unwrap());
    let Some(head) = fs::read(RESTORE_TARGET)
        .ok()
        .and_then(|b| journal::replay(&b).ok())
        .map(|r| r.head)
    else {
        t.check(false, "restore target readable");
        return;
    };
    t.check(
        matches!(
            restore(&mut c, RESTORE_TARGET, head),
            Ok(Reply::Restored { .. })
        ),
        "restore acknowledged",
    );
    println!("MBOS RESTORE ACKNOWLEDGED");
}

fn restore_verify(t: &mut T, ctl: &Control) {
    let mut c = Client::from_handle(ctl.bind_backup(USER).unwrap());
    let current = c.backup().unwrap_or_default();
    let old = fs::read(RESTORE_OLD).unwrap_or_default();
    let target = fs::read(RESTORE_TARGET).unwrap_or_default();
    t.check(
        !current.is_empty()
            && (current == old || current == target)
            && journal::replay(&current).is_ok_and(|r| r.torn == 0),
        "exact old or target journal after cut",
    );
    println!(
        "MBOS RESTORE RECOVERED {}",
        if current == target { "target" } else { "old" }
    );
    t.check(
        find(&mut c, "Restore crash test").is_some(),
        "restored service usable",
    );
}

fn hammer(ctl: &Control) {
    let mut a = Client::from_handle(ctl.bind(USER, true).unwrap());
    let (id, mut rev) = find(&mut a, "Power").unwrap_or_else(|| {
        match a.call(&Request::Create {
            name: "Power".into(),
            text: "rev 1".into(),
        }) {
            Ok(Reply::Committed { id, rev }) => (id, rev),
            r => panic!("{r:?}"),
        }
    });
    // Large revisions so the cut often lands inside an append.
    loop {
        let text = format!(
            "rev {}\n{}",
            rev + 1,
            "x".repeat(8000 + (rev as usize % 7) * 1000)
        );
        match a.call(&Request::Write {
            id,
            base: rev,
            text,
        }) {
            Ok(Reply::Committed { rev: r, .. }) => {
                rev = r;
                println!("MBOS COMMITTED {}", rev);
            }
            r => {
                println!("mbos-test: hammer stopped: {r:?}");
                return;
            }
        }
    }
}

fn verify(t: &mut T, ctl: &Control) {
    let mut a = Client::from_handle(ctl.bind(USER, true).unwrap());
    let Some((id, rev)) = find(&mut a, "Power") else {
        t.check(false, "power-cut object present");
        return;
    };
    println!("MBOS RECOVERED REVISION {}", rev);
    let mut intact = true;
    for r in 1..=rev {
        intact &= doc(&mut a, id, r).is_some_and(|(_, text)| text.starts_with(&format!("rev {r}")));
    }
    t.check(intact, &format!("all {rev} revisions intact"));
    let dated = find(&mut a, PROVENANCE).map(|(p, _)| stamps(&mut a, p));
    t.check(
        dated == Some(expected_stamps()),
        "time, source and reason survive power cuts",
    );
    let times = match a.call(&Request::History { id }) {
        Ok(Reply::History { revisions, .. }) => revisions
            .iter()
            .filter_map(|r| r.stamp.as_ref().map(|s| s.time))
            .collect(),
        _ => Vec::new(),
    };
    t.check(
        !times.is_empty() && times.iter().all(|&t| t > 0),
        &format!("power-cut revisions are dated ({} stamped)", times.len()),
    );
    t.check(
        a.call(&Request::Write {
            id,
            base: rev,
            text: format!("rev {}", rev + 1),
        })
        .is_ok(),
        "writable after recovery",
    );
}

const ANNA: u32 = 1000;
const BRUNO: u32 = 1001;
const ANNA_PASSWORD: &str = "anna-password";
const BRUNO_PASSWORD: &str = "bruno-password";
const BRUNO_NEW: &str = "bruno-new-password";

fn login(l: &mut mbos_client::Login, name: &str, password: &str) -> Option<LoginReply> {
    l.call(&LoginRequest::Login {
        name: name.into(),
        password: password.into(),
    })
    .ok()
}

/// The session notice the launcher got, if any.
fn notice(ch: &Channel) -> Option<SessionNotice> {
    let (mut buf, mut hs) = (Vec::new(), Vec::new());
    ch.read(&mut buf, &mut hs).ok()?;
    SessionNotice::decode(&buf).ok()
}

fn readable(c: &mut Client, id: u64) -> bool {
    c.read(id, 0).is_ok()
}

/// Persons (ADR-0027), on a fresh disk: the first account, private documents, read and
/// edit shares, hidden links, the administrator's limits, login refusals and delay.
fn persons(t: &mut T, ctl: &Control) {
    use mbos_client::model::semantic::{Reference, Value};
    let Ok((h, notices)) = ctl.bind_login() else {
        t.check(false, "login channel bound");
        return;
    };
    let mut l = mbos_client::Login::from_handle(h);
    t.check(
        l.call(&LoginRequest::State) == Ok(LoginReply::State { accounts: false }),
        "no accounts yet",
    );
    t.check(
        l.call(&LoginRequest::FirstAccount {
            name: "Anna".into(),
            password: "short".into(),
        }) == Ok(LoginReply::Failed(E::Malformed)),
        "first account: a password under 8 bytes is refused",
    );
    t.check(
        l.call(&LoginRequest::FirstAccount {
            name: "Anna".into(),
            password: ANNA_PASSWORD.into(),
        }) == Ok(LoginReply::Ok),
        "first account created and logged in",
    );
    t.check(
        notice(&notices).is_some_and(|n| n.principal == ANNA && n.admin && n.name == "Anna"),
        "the launcher is told: Anna, administrator, principal 1000",
    );
    t.check(
        l.call(&LoginRequest::FirstAccount {
            name: "Eve".into(),
            password: "eve-password".into(),
        }) == Ok(LoginReply::Failed(E::Denied)),
        "a second first account is refused",
    );
    let mut a = Client::from_handle(ctl.bind(ANNA, true).unwrap());
    let mut b0 = Client::from_handle(ctl.bind(BRUNO, true).unwrap());
    t.check(
        refused(&b0.add_account("Bruno", BRUNO_PASSWORD)),
        "a principal with no account cannot add one",
    );
    t.check(
        a.add_account("Bruno", BRUNO_PASSWORD) == Ok(BRUNO),
        "the administrator adds Bruno (1001)",
    );
    t.check(
        a.add_account("bruno", "another-password") == Err(Failure::Service(E::Malformed)),
        "names are unique ignoring case",
    );
    let mut b = Client::from_handle(ctl.bind(BRUNO, true).unwrap());
    drop(b0);
    t.check(
        b.who_am_i() == Ok((BRUNO, "Bruno".into(), false)),
        "Bruno: who am I",
    );
    t.check(
        refused(&b.add_account("Carla", "carla-password")),
        "a person who is not an administrator cannot add one",
    );
    t.check(
        a.accounts().is_ok_and(|v| v.len() == 2),
        "two accounts listed",
    );
    // Private by default.
    let Ok((x, _)) = a.create("Anna private", "only Anna") else {
        t.check(false, "Anna creates a document");
        return;
    };
    t.check(refused(&b.read(x, 0)), "Bruno cannot read Anna's document");
    t.check(
        find(&mut b, "Anna private").is_none(),
        "Anna's document is not listed to Bruno",
    );
    t.check(
        search(&mut b, "only Anna").is_some_and(|v| !v.contains(&x)),
        "search does not find Anna's document for Bruno",
    );
    t.check(
        refused(&b.write(x, 1, "Bruno was here")),
        "Bruno cannot write Anna's document",
    );
    t.check(
        // Bruno owns nothing yet: what he lists is the guide.
        search(&mut b, "").is_some_and(|v| !v.is_empty()),
        "the guide (SYSTEM) is readable by every person",
    );
    let Ok((y, _)) = b.create("Bruno private", "only Bruno") else {
        t.check(false, "Bruno creates a document");
        return;
    };
    t.check(
        refused(&a.read(y, 0)),
        "the administrator cannot read Bruno's private document",
    );
    t.check(
        refused(&a.share(y, ANNA, false)),
        "the administrator cannot share Bruno's document to itself",
    );
    // Every other path to Bruno's private document is refused to Anna too.
    for (what, req) in [
        ("history", Request::History { id: y }),
        (
            "as of",
            Request::AsOf {
                id: y,
                time: u64::MAX,
            },
        ),
        (
            "bytes",
            Request::ReadBytes {
                id: y,
                rev: 1,
                offset: 0,
            },
        ),
        ("schema", Request::ReadSchema { id: y, rev: 0 }),
        ("properties", Request::ReadProperties { id: y, rev: 0 }),
        (
            "preview",
            Request::PreviewText {
                id: y,
                base: 1,
                text: "x".into(),
            },
        ),
        (
            "restore",
            Request::Restore {
                id: y,
                base: 1,
                rev: 1,
            },
        ),
        (
            "rename",
            Request::Set {
                id: y,
                field: Field::Name("mine".into()),
            },
        ),
        (
            "trash",
            Request::Set {
                id: y,
                field: Field::Trashed(true),
            },
        ),
        (
            "object channel",
            Request::DelegateObject {
                id: y,
                write: false,
            },
        ),
    ] {
        t.check(
            denied(&a.call(&req)),
            &format!("another person's document: {what} refused"),
        );
    }
    t.check(
        a.impact(y).is_err(),
        "another person's document: impact refused",
    );
    t.check(
        a.share(y, 5000, false).is_err()
            && b.share(y, 5000, false) == Err(Failure::Service(E::Denied)),
        "a share names a person with an account",
    );
    // Shares.
    t.check(refused(&a.share(x, ANNA, false)), "no share to the owner");
    t.check(
        a.share(x, BRUNO, false).is_ok(),
        "Anna shares to Bruno, read",
    );
    t.check(
        doc(&mut b, x, 0) == Some((1, "only Anna".into())),
        "Bruno reads the shared document",
    );
    t.check(
        refused(&b.write(x, 1, "Bruno was here")),
        "a read share does not allow writing",
    );
    t.check(
        refused(&b.share(x, BRUNO, true)),
        "only the owner changes shares",
    );
    t.check(
        a.shares(x) == Ok(alloc::vec![(BRUNO, "Bruno".into(), false)]),
        "the owner sees the share",
    );
    t.check(refused(&b.shares(x)), "a reader does not see the shares");
    t.check(a.share(x, BRUNO, true).is_ok(), "Anna lets Bruno edit");
    t.check(b.write(x, 1, "edited by Bruno") == Ok(2), "Bruno edits");
    b.take_changes();
    t.check(a.write(x, 2, "Anna again") == Ok(3), "Anna writes");
    vibe_rt::time::sleep(Duration::from_millis(200));
    t.check(
        b.take_changes().contains(&(x, 3)),
        "Bruno is told of a change to a shared document",
    );
    t.check(a.unshare(x, BRUNO).is_ok(), "Anna unshares");
    t.check(refused(&b.read(x, 0)), "unshared: Bruno can no longer read");
    t.check(
        a.unshare(x, BRUNO) == Err(Failure::Service(E::Malformed)),
        "unsharing what is not shared is refused",
    );
    b.take_changes();
    t.check(a.write(x, 3, "private again") == Ok(4), "Anna writes again");
    vibe_rt::time::sleep(Duration::from_millis(200));
    t.check(
        !b.take_changes().iter().any(|c| c.0 == x),
        "unshared: no notice reaches Bruno",
    );
    // A shared document linking to a private one.
    let Ok((z, _)) = a.create("Anna linked", "links") else {
        t.check(false, "Anna creates a linking document");
        return;
    };
    let props = alloc::collections::BTreeMap::from([(
        "source".into(),
        Value::Reference(Reference { id: x, revision: 0 }),
    )]);
    t.check(
        a.write_properties(z, 1, props) == Ok(2),
        "Anna links to her private document",
    );
    t.check(
        a.share(z, BRUNO, true).is_ok(),
        "Anna shares the linking document",
    );
    t.check(
        b.properties(z, 0).is_ok_and(|(_, p, _)| p.is_empty()),
        "Bruno does not see the link to the private document",
    );
    t.check(
        b.trace(Reference { id: z, revision: 0 }, false)
            .is_ok_and(|e| e.is_empty()),
        "trace hides the private target",
    );
    let note = alloc::collections::BTreeMap::from([("note".into(), Value::Text("ok".into()))]);
    t.check(
        b.write_properties(z, 2, note) == Ok(3),
        "Bruno edits the properties",
    );
    t.check(
        a.properties(z, 0).is_ok_and(|(_, p, _)| {
            p.get("source") == Some(&Value::Reference(Reference { id: x, revision: 0 }))
                && p.contains_key("note")
        }),
        "the link Bruno could not see is kept",
    );
    t.check(
        refused(&b.write_properties(
            z,
            3,
            alloc::collections::BTreeMap::from([(
                "mine".into(),
                Value::Reference(Reference { id: x, revision: 0 }),
            )]),
        )),
        "a kept hidden link cannot be named again under another key",
    );
    // A type is private like any document; turning a shared document into one hides nothing
    // less (C1 of the independent review).
    let schema = mbos_client::model::schema::Schema::from([(
        "email".into(),
        mbos_client::model::schema::Rule {
            kind: mbos_client::model::schema::Kind::Text,
            required: false,
        },
    )]);
    let Ok((ty, _)) = a.create("Anna type", "") else {
        t.check(false, "Anna creates a type");
        return;
    };
    t.check(
        a.define_schema(ty, 1, schema.clone()).is_ok(),
        "Anna defines a type",
    );
    t.check(
        denied(&b.call(&Request::ReadSchema { id: ty, rev: 0 })) && refused(&b.read(ty, 0)),
        "another person's type is not readable",
    );
    let Ok((diary, _)) = a.create("Diario", "secret diary") else {
        t.check(false, "Anna creates a diary");
        return;
    };
    t.check(
        a.share(diary, BRUNO, true).is_ok(),
        "Anna lets Bruno edit the diary",
    );
    t.check(
        b.define_schema(diary, 1, schema).is_ok(),
        "Bruno turns the shared diary into a type",
    );
    let carla = a.add_account("Carla", "carla-password");
    t.check(carla == Ok(BRUNO + 1), "the administrator adds Carla");
    let mut c = Client::from_handle(ctl.bind(BRUNO + 1, true).unwrap());
    t.check(
        refused(&c.read(diary, 1))
            && denied(&c.call(&Request::History { id: diary }))
            && denied(&c.call(&Request::ReadSchema { id: diary, rev: 0 })),
        "the diary, now a type, stays hidden from Carla",
    );
    drop(c);
    // Governance channels are subject to the persons' permissions.
    let mut g = Client::from_handle(ctl.bind_governance(BRUNO, false).unwrap());
    t.check(
        refused(&g.call(&Request::ProposeText {
            id: x,
            base: 4,
            text: "proposed".into(),
            reason: "test".into(),
        })),
        "a proposal on a document not shared is refused",
    );
    // Whole-journal operations hand everyone's documents over: refused with two persons.
    let mut k = Client::from_handle(ctl.bind_backup(ANNA).unwrap());
    t.check(
        denied(&k.call(&Request::Backup { offset: 0 })),
        "backup refused with two persons",
    );
    t.check(
        denied(&restore(&mut k, SAVED, [0; 32])),
        "restore refused with two persons",
    );
    t.check(
        a.usage().is_ok(),
        "the administrator sees the journal usage",
    );
    t.check(refused(&b.usage()), "usage is refused to other persons");
    // Passwords and logins.
    t.check(
        refused(&b.change_password("wrong-password", BRUNO_NEW)),
        "a password change needs the old password",
    );
    t.check(
        b.change_password(BRUNO_PASSWORD, BRUNO_NEW).is_ok(),
        "Bruno changes his password",
    );
    t.check(
        login(&mut l, "Bruno", BRUNO_NEW) == Some(LoginReply::Ok)
            && notice(&notices).is_some_and(|n| n.principal == BRUNO && !n.admin),
        "Bruno logs in with the new password",
    );
    let wrong = login(&mut l, "Bruno", BRUNO_PASSWORD);
    let unknown = login(&mut l, "Zed", BRUNO_PASSWORD);
    t.check(
        wrong == Some(LoginReply::Refused { wait_s: 0 }) && wrong == unknown,
        "a wrong password and an unknown name are refused alike",
    );
    t.check(
        notice(&notices).is_none(),
        "a refused login tells the launcher nothing",
    );
    for _ in 0..3 {
        login(&mut l, "anna", "guess-guess");
    }
    t.check(
        matches!(login(&mut l, "Anna", ANNA_PASSWORD), Some(LoginReply::Refused { wait_s }) if wait_s > 0)
            && notice(&notices).is_none(),
        "after 5 failures even the right password waits",
    );
    // Log out: recorded, and every channel of the person stops working.
    t.check(ctl.logout(BRUNO).is_ok(), "Bruno is logged out");
    vibe_rt::time::sleep(Duration::from_millis(200));
    t.check(
        b.who_am_i().is_err(),
        "Bruno's channel is revoked at log out",
    );
}

/// After a reboot on the persons disk: accounts, shares, privacy and the login delay.
fn persons_again(t: &mut T, ctl: &Control) {
    let mut a = Client::from_handle(ctl.bind(ANNA, true).unwrap());
    let mut b = Client::from_handle(ctl.bind(BRUNO, true).unwrap());
    t.check(
        a.accounts().is_ok_and(|v| v.len() == 3),
        "accounts after reboot",
    );
    let x = find(&mut a, "Anna private").map(|e| e.0);
    let z = find(&mut b, "Anna linked");
    t.check(
        x.is_some_and(|x| !readable(&mut b, x)),
        "Anna's document still private after reboot",
    );
    t.check(
        z.is_some_and(|(z, rev)| b.write(z, rev, "Bruno again").is_ok()),
        "the edit share survives reboot",
    );
    let Ok((h, _)) = ctl.bind_login() else {
        t.check(false, "login channel bound");
        return;
    };
    let mut l = mbos_client::Login::from_handle(h);
    t.check(
        matches!(login(&mut l, "Anna", "guess-again"), Some(LoginReply::Refused { wait_s }) if wait_s > 0),
        "the login delay survives reboot",
    );
}

/// Mandatory governance between persons (ADR-0028), on the persons' disk: Anna owns
/// "Contratto", Bruno may edit it, Carla read it.
fn persons_governance(t: &mut T, ctl: &Control) {
    const CARLA: u32 = BRUNO + 1;
    let mut a = Client::from_handle(ctl.bind(ANNA, true).unwrap());
    let mut b = Client::from_handle(ctl.bind(BRUNO, true).unwrap());
    let mut c = Client::from_handle(ctl.bind(CARLA, true).unwrap());
    let Ok((id, _)) = a.create("Contratto", "v1") else {
        t.check(false, "Anna creates Contratto");
        return;
    };
    t.check(
        a.share(id, BRUNO, true).is_ok() && a.share(id, CARLA, false).is_ok(),
        "Contratto shared: Bruno edits, Carla reads",
    );
    t.check(
        refused(&b.govern(id, true)),
        "only the owner makes it require approval",
    );
    t.check(
        a.govern(id, true).is_ok(),
        "Anna makes Contratto require approval",
    );
    t.check(
        a.proposals(id) == Ok((true, Vec::new())),
        "governed, nothing pending",
    );
    let anna = a.write(id, 1, "anna's text");
    let bruno = b.write(id, 1, "bruno's text");
    let (Err(Failure::Proposed(n1)), Err(Failure::Proposed(n2))) = (anna, bruno) else {
        t.check(false, "saving a governed document records a proposal");
        return;
    };
    t.check(
        true,
        "saving a governed document records a proposal, even the owner's",
    );
    t.check(
        a.read(id, 0).is_ok_and(|d| d.rev == 1 && d.text == "v1"),
        "nothing changed yet",
    );
    t.check(refused(&c.write(id, 1, "carla")), "a reader cannot propose");
    t.check(
        denied(&a.call(&Request::Set {
            id,
            field: Field::Name("Altro".into()),
        })) && denied(&a.call(&Request::Restore {
            id,
            base: 1,
            rev: 1,
        })),
        "rename and restore are refused on a governed document",
    );
    t.check(
        c.proposals(id)
            .is_ok_and(|(g, p)| g && p.len() == 2 && p[1].name == "Bruno"),
        "a reader sees the two proposals and who made them",
    );
    t.check(refused(&a.review(n1)), "no one reviews their own proposal");
    t.check(refused(&c.review(n2)), "a reader cannot review");
    let Ok(r) = a.review(n2) else {
        t.check(false, "Anna reviews Bruno's proposal");
        return;
    };
    t.check(
        r.text == "bruno's text" && r.by == BRUNO && r.base == 1,
        "Anna reviews Bruno's proposal",
    );
    t.check(refused(&a.approve(n1, r.digest)), "no self-approval");
    let _ = b.create("Bruno notes", "");
    t.check(
        a.approve(n2, r.digest) == Err(Failure::Service(E::Conflict)),
        "an approval after another change is stale",
    );
    let r = a.review(n2);
    t.check(
        r.is_ok_and(|r| a.approve(n2, r.digest).is_ok()),
        "approved after a new review",
    );
    t.check(
        a.read(id, 0)
            .is_ok_and(|d| d.rev == 2 && d.text == "bruno's text"),
        "the approved text is the new revision",
    );
    t.check(
        a.proposals(id).is_ok_and(|(_, p)| p.is_empty()),
        "Anna's proposal on the old revision was dropped",
    );
    let Err(Failure::Proposed(n3)) = b.write(id, 2, "again") else {
        t.check(false, "Bruno proposes again");
        return;
    };
    t.check(refused(&c.refuse(n3)), "a reader cannot refuse");
    // A read-only channel of an approver (what Thread gets) decides nothing (TA-6).
    let ro = a.delegate_read().map(Client::from_handle);
    t.check(
        ro.is_ok_and(|mut ro| {
            refused(&ro.refuse(n3)) && refused(&ro.review(n3)) && refused(&ro.govern(id, false))
        }),
        "an approver's read-only channel cannot refuse, review or govern",
    );
    t.check(b.refuse(n3).is_ok(), "Bruno withdraws his proposal");
    let Err(Failure::Proposed(n4)) = a.govern(id, false) else {
        t.check(false, "ending approval is a proposal");
        return;
    };
    t.check(true, "ending approval is itself a proposal");
    let r = b.review(n4);
    t.check(
        r.is_ok_and(|r| r.base == 0 && b.approve(n4, r.digest).is_ok()),
        "Bruno approves ending it",
    );
    t.check(a.write(id, 2, "free").is_ok(), "then Anna saves directly");
    t.check(a.govern(id, true).is_ok(), "approval required again");
    t.check(
        matches!(b.write(id, 3, "after reboot"), Err(Failure::Proposed(_))),
        "a proposal left pending for the next boot",
    );
}

fn persons_governance_again(t: &mut T, ctl: &Control) {
    let mut a = Client::from_handle(ctl.bind(ANNA, true).unwrap());
    let Some((id, _)) = find(&mut a, "Contratto") else {
        t.check(false, "Contratto after reboot");
        return;
    };
    let pending = a.proposals(id);
    let Ok((true, p)) = pending else {
        t.check(false, "still governed after reboot");
        return;
    };
    t.check(
        p.len() == 1 && p[0].by == BRUNO,
        "Bruno's proposal survived the reboot",
    );
    let n = p[0].proposal;
    let r = a.review(n);
    t.check(
        r.is_ok_and(|r| a.approve(n, r.digest).is_ok()),
        "Anna approves it after reboot",
    );
    t.check(
        a.read(id, 0)
            .is_ok_and(|d| d.rev == 4 && d.text == "after reboot"),
        "applied after reboot",
    );
}

fn main() -> i32 {
    let phase = process::args().nth(1).unwrap_or("");
    if phase == "worker" {
        return worker();
    }
    let Some(ctl) = Control::from_startup() else {
        println!("MBOS MODEL FAIL: no control channel");
        return 1;
    };
    let mut t = T { failed: 0 };
    match phase {
        "first" => first(&mut t, &ctl),
        "second" => second(&mut t, &ctl),
        "damaged" => damaged(&mut t, &ctl),
        "hammer" => hammer(&ctl),
        "verify" => verify(&mut t, &ctl),
        "restore-prepare" => restore_prepare(&mut t, &ctl),
        "restore-crash" => restore_crash(&mut t, &ctl),
        "restore-verify" => restore_verify(&mut t, &ctl),
        "persons" => persons(&mut t, &ctl),
        "persons-again" => persons_again(&mut t, &ctl),
        "governance" => persons_governance(&mut t, &ctl),
        "governance-again" => persons_governance_again(&mut t, &ctl),
        "baselines" => baselines::baselines(&mut t, &ctl),
        "baselines-again" => baselines::baselines_again(&mut t, &ctl),
        "baselines-hammer" => baselines::hammer(&ctl),
        "baselines-verify" => baselines::verify(&mut t, &ctl),
        _ => t.check(false, "unknown phase"),
    }
    if t.failed == 0 {
        println!("MBOS MODEL {} PASS", phase.to_ascii_uppercase());
        0
    } else {
        println!(
            "MBOS MODEL {} FAIL ({} checks)",
            phase.to_ascii_uppercase(),
            t.failed
        );
        1
    }
}
