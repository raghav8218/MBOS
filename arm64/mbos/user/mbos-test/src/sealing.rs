//! The journal sealed on the disk (ADR-0034): the first account and its recovery key, a
//! locked start, lost and changed passwords, backups that travel, and a disk from before
//! journals were sealed. `arm64/model-test.py` cuts the power and reads the disk between.
use alloc::string::String;
use alloc::vec::Vec;

use mbos_client::model::Error as E;
use mbos_client::model::proto::{LoginReply, LoginRequest, Reply, Request};
use mbos_client::{Client, Control, Failure, Login};
use vibe_rt::fs;
use vibe_rt::println;
use vibe_rt::time::{Duration, sleep};

use super::{ANNA, ANNA_PASSWORD, BRUNO, BRUNO_NEW, BRUNO_PASSWORD, T, find, login, refused};

/// Where the host and the next phases find what a person would have on paper.
const PAPER: &str = "/data/paper.txt";
const BACKUP: &str = "/data/sealed-backup.mbos";
/// Nowhere on the disk in the clear.
const SECRET: &str = "parola-che-nessuno-deve-leggere";
const ANNA_NEW: &str = "anna-after-recovery";

pub fn window(ctl: &Control) -> Login {
    Login::from_handle(ctl.bind_login().expect("login channel").0)
}

fn state(l: &mut Login) -> (bool, bool) {
    match l.call(&LoginRequest::State) {
        Ok(LoginReply::State { accounts, locked }) => (accounts, locked),
        // A damaged journal: nothing is said, and no one can log in.
        _ => (true, false),
    }
}

fn first(l: &mut Login, name: &str, password: &str) -> Option<String> {
    let (name, password) = (name.into(), password.into());
    match l.call(&LoginRequest::FirstAccount { name, password }) {
        Ok(LoginReply::Recovery { key, .. }) => Some(key),
        _ => None,
    }
}

/// Creates the first account as a person does: the recovery key is told, then kept.
pub fn first_account(l: &mut Login, name: &str, password: &str) -> bool {
    first(l, name, password).is_some() && l.call(&LoginRequest::Kept) == Ok(LoginReply::Ok)
}

/// After a start with a sealed journal: Anna logs in, as someone has to.
pub fn open_documents(ctl: &Control) {
    let mut l = window(ctl);
    if state(&mut l).1 {
        let done = login(&mut l, "Anna", ANNA_PASSWORD);
        println!("mbos-test: documents opened by Anna: {done:?}");
    }
}

fn recover(l: &mut Login, key: &str, password: &str) -> Option<LoginReply> {
    let (key, password) = (key.into(), password.into());
    l.call(&LoginRequest::Recover { key, password }).ok()
}

fn wrong(r: &Option<LoginReply>) -> bool {
    matches!(r, Some(LoginReply::Refused { .. }))
}

fn sealed(path: &str) -> bool {
    let has = |b: &[u8], w: &str| b.windows(w.len()).any(|x| x == w.as_bytes());
    fs::read(path).is_ok_and(|b| {
        b.starts_with(b"MBOS sealed journal") && !has(&b, SECRET) && !has(&b, "Anna")
    })
}

pub fn seal(t: &mut T, ctl: &Control) {
    let mut l = window(ctl);
    t.check(state(&mut l) == (false, false), "no account, not sealed");
    let lost = first(&mut l, "Anna", ANNA_PASSWORD);
    drop(l);
    let mut l = window(ctl);
    t.check(
        lost.is_some()
            && state(&mut l) == (false, false)
            && l.call(&LoginRequest::Kept) == Ok(LoginReply::Failed(E::Malformed)),
        "a window closed on the recovery key leaves everything as it was",
    );
    let key = first(&mut l, "Anna", ANNA_PASSWORD).unwrap_or_default();
    t.check(
        lost.is_some_and(|k| k != key) && key.len() == 39 && state(&mut l) == (false, false),
        "another key is told, and nothing is done before it is kept",
    );
    // Asking anything else gives the offer up.
    t.check(
        l.call(&LoginRequest::Kept) == Ok(LoginReply::Failed(E::Malformed)),
        "an offer does not outlive another request",
    );
    let key = first(&mut l, "Anna", ANNA_PASSWORD).unwrap_or_default();
    t.check(
        l.call(&LoginRequest::Kept) == Ok(LoginReply::Ok) && state(&mut l) == (true, false),
        "kept: the account is made and logged in",
    );
    let mut a = Client::from_handle(ctl.bind_backup(ANNA).unwrap());
    let made = a.create("Segreto", SECRET);
    t.check(made.is_ok(), "a document is written");
    // The only copy of the key outside the person's head: for the next phases.
    t.check(fs::write(PAPER, key.as_bytes()).is_ok(), "the key is kept");
    let bytes = a.backup().unwrap_or_default();
    let written = fs::write(BACKUP, &bytes).is_ok();
    let checked = a.check_backup(BACKUP, "");
    t.check(
        written
            && sealed(BACKUP)
            && checked
                .is_ok_and(|(_, records, objects, sealed)| records > 20 && objects == 10 && sealed),
        "a backup is sealed, and the service opens it",
    );
    let cut = "/data/cut.mbos";
    let _ = fs::write(cut, &bytes[..bytes.len().saturating_sub(5)]);
    t.check(
        a.check_backup(cut, "") == Err(Failure::Service(E::Malformed))
            && a.check_backup("/data/none", "") == Err(Failure::Service(E::NotFound)),
        "an incomplete or missing backup is refused",
    );
    let mut plain = Client::from_handle(ctl.bind(ANNA, true).unwrap());
    t.check(
        refused(&plain.check_backup(BACKUP, "")),
        "checking one needs the backup grant",
    );
    let bruno = a.add_account("Bruno", BRUNO_PASSWORD) == Ok(BRUNO);
    let mut b = Client::from_handle(ctl.bind(BRUNO, true).unwrap());
    t.check(
        bruno
            && refused(&b.change_password("not-the-password", BRUNO_NEW))
            && b.change_password(BRUNO_PASSWORD, BRUNO_NEW).is_ok(),
        "Bruno gets a place, and changes his password",
    );
    t.check(
        find(&mut a, "Segreto").is_some() && b.create("Di Bruno", SECRET).is_ok(),
        "the service goes on after the file was written again",
    );
    t.check(
        wrong(&recover(&mut l, "0000-0000", ANNA_PASSWORD))
            && login(&mut l, "Bruno", BRUNO_NEW) == Some(LoginReply::Ok),
        "a wrong recovery key is refused while open too",
    );
}

pub fn seal_again(t: &mut T, ctl: &Control) {
    let mut l = window(ctl);
    t.check(state(&mut l) == (true, true), "after a start, locked");
    let mut a = Client::from_handle(ctl.bind_backup(ANNA).unwrap());
    let gone = Err(Failure::Service(E::Unavailable));
    t.check(
        a.call(&Request::List) == gone
            && a.create("x", "y") == Err(Failure::Service(E::Unavailable))
            && a.call(&Request::Backup { offset: 0 }) == gone
            && refused(&a.check_backup(BACKUP, ""))
            && a.call(&Request::RestoreBackup {
                path: BACKUP.into(),
                head: [0; 32],
                recovery: String::new(),
            }) == Err(Failure::Service(E::Denied)),
        "locked: nothing is read, written, backed up or replaced",
    );
    let first = LoginRequest::FirstAccount {
        name: "Eve".into(),
        password: "eve-password".into(),
    };
    t.check(
        l.call(&first) == Ok(LoginReply::Failed(E::Denied)),
        "locked: no new first account",
    );
    let tries = [
        ("Anna", "guess-guess"),
        ("Zed", ANNA_PASSWORD),
        ("Bruno", BRUNO_PASSWORD),
        ("Anna", BRUNO_NEW),
    ];
    let mut two = window(ctl);
    t.check(
        tries.iter().all(|(n, p)| wrong(&login(&mut l, n, p)))
            && wrong(&recover(&mut two, "0000-0000", ANNA_NEW)),
        "a wrong password, name, former password or recovery key opens nothing",
    );
    t.check(
        matches!(login(&mut two, "Anna", ANNA_PASSWORD), Some(LoginReply::Refused { wait_s }) if wait_s > 0)
            && state(&mut l) == (true, true),
        "after five, over all windows, even the right one waits",
    );
    sleep(Duration::from_secs(31));
    t.check(
        login(&mut l, "bruno", BRUNO_NEW) == Some(LoginReply::Ok) && state(&mut l) == (true, false),
        "any person's password opens it",
    );
    // His own channel, bound after his login, as the launcher does.
    let mut b = Client::from_handle(ctl.bind(BRUNO, true).unwrap());
    t.check(
        find(&mut b, "Di Bruno").is_some() && find(&mut b, "Segreto").is_none(),
        "and shows him what is his",
    );
    t.check(
        login(&mut l, "Anna", ANNA_PASSWORD) == Some(LoginReply::Ok),
        "then Anna logs in as before",
    );
}

pub fn recovery(t: &mut T, ctl: &Control) {
    let key = fs::read_to_string(PAPER).unwrap_or_default();
    let mut l = window(ctl);
    t.check(
        recover(&mut l, &key, "short") == Some(LoginReply::Failed(E::Malformed))
            && state(&mut l) == (true, true),
        "a new password too short changes nothing",
    );
    let typed = key.to_lowercase().replace('-', " ");
    t.check(
        recover(&mut l, &typed, ANNA_NEW) == Some(LoginReply::Ok) && state(&mut l) == (true, false),
        "the recovery key opens it and sets a password for the administrator",
    );
    let mut a = Client::from_handle(ctl.bind(ANNA, true).unwrap());
    t.check(find(&mut a, "Segreto").is_some(), "Anna has her documents");
    t.check(
        wrong(&login(&mut l, "Anna", ANNA_PASSWORD)),
        "her former password is refused",
    );
}

pub fn recovery_again(t: &mut T, ctl: &Control) {
    let mut l = window(ctl);
    t.check(
        wrong(&login(&mut l, "Anna", ANNA_PASSWORD)) && state(&mut l) == (true, true),
        "nor does it open the disk after a start",
    );
    t.check(
        login(&mut l, "Anna", ANNA_NEW) == Some(LoginReply::Ok),
        "the new one does",
    );
}

/// With no room for a second copy of the journal a password does not change, and everyone
/// goes on.
pub fn full(t: &mut T, ctl: &Control) {
    const FILL: &str = "/data/fill";
    let mut l = window(ctl);
    let opened = login(&mut l, "Bruno", BRUNO_NEW) == Some(LoginReply::Ok);
    let mut b = Client::from_handle(ctl.bind(BRUNO, true).unwrap());
    let large = "x".repeat(1024 * 1024);
    let grown = (0..4).all(|i| b.create(&alloc::format!("Grande {i}"), &large).is_ok());
    let _ = fs::create_dir(FILL);
    let mut n = 0;
    while n < 1000 && fs::write(&alloc::format!("{FILL}/{n}"), large.as_bytes()).is_ok() {
        n += 1;
    }
    let _ = fs::remove_file(&alloc::format!("{FILL}/{n}"));
    let _ = (0..2)
        .map(|i| fs::remove_file(&alloc::format!("{FILL}/{i}")))
        .count();
    t.check(
        opened && grown && n > 4,
        "a large journal, a nearly full disk",
    );
    t.check(
        b.change_password(BRUNO_NEW, BRUNO_PASSWORD) == Err(Failure::Service(E::Exhausted)),
        "a change of password finds no room",
    );
    t.check(
        (0..3).all(|i| b.create(&alloc::format!("Dopo {i}"), SECRET).is_ok())
            && login(&mut l, "Bruno", BRUNO_NEW) == Some(LoginReply::Ok),
        "what it wrote is gone: others write and log in",
    );
}

/// Changes Bruno's password while the host cuts the power.
pub fn crash(ctl: &Control) {
    let mut l = window(ctl);
    let _ = login(&mut l, "Bruno", BRUNO_NEW);
    let mut b = Client::from_handle(ctl.bind(BRUNO, true).unwrap());
    let done = b.change_password(BRUNO_NEW, BRUNO_PASSWORD);
    println!("MBOS PASSWORD CHANGED {}", done.is_ok());
    sleep(Duration::from_secs(60));
}

pub fn crash_verify(t: &mut T, ctl: &Control) {
    let mut l = window(ctl);
    let old = login(&mut l, "Bruno", BRUNO_NEW) == Some(LoginReply::Ok);
    println!("MBOS PASSWORD {}", if old { "OLD" } else { "NEW" });
    // The one that opens the disk is the one of the account.
    let now = if old { BRUNO_NEW } else { BRUNO_PASSWORD };
    let other = if old { BRUNO_PASSWORD } else { BRUNO_NEW };
    t.check(
        login(&mut l, "Bruno", now) == Some(LoginReply::Ok)
            && login(&mut l, "Bruno", now) == Some(LoginReply::Ok)
            && wrong(&login(&mut l, "Bruno", other)),
        "exactly one of the two passwords works, for the disk and the account",
    );
    let mut b = Client::from_handle(ctl.bind(BRUNO, true).unwrap());
    t.check(
        find(&mut b, "Di Bruno").is_some(),
        "his documents are there",
    );
}

/// On another installation: the backup carried here opens with its own recovery key.
pub fn elsewhere(t: &mut T, ctl: &Control) {
    let mut l = window(ctl);
    t.check(
        first_account(&mut l, "Carla", "carla-password"),
        "another installation, another key",
    );
    let mut c = Client::from_handle(ctl.bind_backup(ANNA).unwrap());
    let key = fs::read_to_string(PAPER).unwrap_or_default();
    let conflict = Err(Failure::Service(E::Conflict));
    t.check(
        c.check_backup(BACKUP, "") == conflict && c.check_backup(BACKUP, "0000") == conflict,
        "without the recovery key it stays shut",
    );
    let Ok((head, records, ..)) = c.check_backup(BACKUP, &key) else {
        return t.check(false, "with it, it opens");
    };
    let restore = |c: &mut Client, recovery: &str| {
        c.call(&Request::RestoreBackup {
            path: BACKUP.into(),
            head,
            recovery: recovery.into(),
        })
    };
    t.check(
        restore(&mut c, "") == Err(Failure::Service(E::Conflict))
            && restore(&mut c, &key) == Ok(Reply::Restored { records }),
        "with it, it is restored",
    );
    let locked = (0..100).any(|_| {
        sleep(Duration::from_millis(100));
        ctl.locked().is_some()
    });
    t.check(locked, "the launcher is told that the documents are locked");
    let mut l = window(ctl);
    t.check(
        wrong(&login(&mut l, "Carla", "carla-password"))
            && login(&mut l, "Anna", ANNA_PASSWORD) == Some(LoginReply::Ok),
        "its names and passwords are the backup's",
    );
    let mut a = Client::from_handle(ctl.bind(ANNA, true).unwrap());
    let there = find(&mut a, "Segreto").and_then(|(id, _)| a.read(id, 0).ok());
    t.check(
        there.is_some_and(|d| d.text == SECRET),
        "and so are its documents",
    );
}

/// A disk written before journals were sealed.
pub fn before(t: &mut T, ctl: &Control) {
    let mut l = window(ctl);
    t.check(state(&mut l) == (true, false), "an open journal is served");
    // That journal ends in failed logins: the wait they earned holds.
    if let Some(LoginReply::Refused { wait_s }) = login(&mut l, "Bruno", BRUNO_NEW) {
        sleep(Duration::from_secs(wait_s as u64 + 1));
    }
    t.check(
        login(&mut l, "Bruno", BRUNO_NEW) == Some(LoginReply::Ok),
        "a person who is not the administrator logs in as before",
    );
    let key = match login(&mut l, "Anna", ANNA_PASSWORD) {
        Some(LoginReply::Recovery { key, .. }) => key,
        _ => return t.check(false, "the administrator is told a recovery key"),
    };
    t.check(
        key.len() == 39 && l.call(&LoginRequest::Kept) == Ok(LoginReply::Ok),
        "the administrator's login seals it",
    );
    let mut a = Client::from_handle(ctl.bind(ANNA, true).unwrap());
    let names: Vec<String> = a
        .accounts()
        .map_or(Vec::new(), |v| v.into_iter().map(|(_, n, _)| n).collect());
    t.check(
        names.iter().any(|n| n == "Bruno") && find(&mut a, "Anna private").is_some(),
        "accounts and documents are as they were",
    );
}

pub fn before_again(t: &mut T, ctl: &Control) {
    let mut l = window(ctl);
    t.check(
        state(&mut l) == (true, true) && wrong(&login(&mut l, "Bruno", BRUNO_NEW)),
        "who has not logged in since cannot open it",
    );
    t.check(
        login(&mut l, "Anna", ANNA_PASSWORD) == Some(LoginReply::Ok)
            && login(&mut l, "Bruno", BRUNO_NEW) == Some(LoginReply::Ok),
        "after Anna, he logs in and gets his place",
    );
}

pub fn before_last(t: &mut T, ctl: &Control) {
    let mut l = window(ctl);
    t.check(
        login(&mut l, "Bruno", BRUNO_NEW) == Some(LoginReply::Ok),
        "from then on his password opens it",
    );
}
