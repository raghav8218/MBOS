//! Closed residuals (ADR-0031), on a disk of their own: each check failed before its fix.
//!
//! * an application's write channel cannot decide another person's proposal, even with the
//!   right digest; the approval channel the launcher binds can, and cannot be handed on;
//! * a password being checked does not hold up other persons' requests;
//! * wrong current passwords delay further tries of a password change;
//! * account names are for channels that can share;
//! * nobody makes a document unapprovable by linking to it from many (ADR-0030, review).
use alloc::vec::Vec;

use mbos_client::model::Error as E;
use mbos_client::model::proto::{LoginReply, LoginRequest, Request};
use mbos_client::model::semantic::{Properties, Reference, Value};
use mbos_client::{Client, Control, Failure};
use vibe_rt::channel::Channel;
use vibe_rt::println;
use vibe_rt::time::{Duration, Instant};

use super::{ANNA, ANNA_PASSWORD, BRUNO, BRUNO_PASSWORD, T, find, refused};

pub fn hardening(t: &mut T, ctl: &Control) {
    let Ok((h, _notices)) = ctl.bind_login() else {
        return t.check(false, "login channel bound");
    };
    let first = mbos_client::Login::from_handle(h).call(&LoginRequest::FirstAccount {
        name: "Anna".into(),
        password: ANNA_PASSWORD.into(),
    });
    let mut a = Client::from_handle(ctl.bind(ANNA, true).unwrap());
    t.check(
        first == Ok(LoginReply::Ok) && a.add_account("Bruno", BRUNO_PASSWORD) == Ok(BRUNO),
        "Anna and Bruno have accounts",
    );
    let mut b = Client::from_handle(ctl.bind(BRUNO, true).unwrap());
    trusted_path(t, ctl, &mut a, &mut b);
    names(t, &mut a);
    stall(t, ctl, &mut a);
    guesses(t, &mut b);
    followers(t, ctl, &mut a, &mut b);
}

fn trusted_path(t: &mut T, ctl: &Control, a: &mut Client, b: &mut Client) {
    let made = a.create("Via fidata", "v1").ok().and_then(|(id, _)| {
        a.share(id, BRUNO, true).ok()?;
        a.govern(id, true).ok()?;
        match b.write(id, 1, "v2") {
            Err(Failure::Proposed(n)) => Some((id, n)),
            _ => None,
        }
    });
    let Some((id, n)) = made else {
        return t.check(false, "trusted path: a proposal waits");
    };
    let digest = a.review(id, n).map(|r| r.digest);
    t.check(
        digest.is_ok_and(|d| refused(&a.approve(id, n, d))) && refused(&a.refuse(id, n)),
        "an application with the approver's write channel can neither approve nor refuse",
    );
    let mut k = Client::from_handle(ctl.bind_approver(ANNA).unwrap());
    let handed: Vec<_> = [k.delegate(), k.delegate_object(id, true), k.delegate_read()]
        .into_iter()
        .flatten()
        .collect();
    let digest = k.review(id, n).map(|r| r.digest);
    t.check(
        handed.len() == 3
            && digest.is_ok_and(|d| {
                handed.into_iter().all(|h| {
                    let mut c = Client::from_handle(h);
                    refused(&c.approve(id, n, d)) && refused(&c.refuse(id, n))
                })
            }),
        "what an approval channel hands on cannot decide",
    );
    let digest = k.review(id, n).map(|r| r.digest);
    t.check(
        digest.is_ok_and(|d| k.approve(id, n, d).is_ok())
            && a.read(id, 0).is_ok_and(|d| d.text == "v2"),
        "the approval channel bound by the launcher approves",
    );
    let mine = a.write(id, 2, "v3");
    t.check(
        matches!(mine, Err(Failure::Proposed(m)) if a.refuse(id, m).is_ok()),
        "one's own proposal is withdrawn from any write channel",
    );
}

fn names(t: &mut T, a: &mut Client) {
    let id = find(a, "Via fidata").map_or(0, |v| v.0);
    let ro = a.delegate_read().map(Client::from_handle);
    let one = a.delegate_object(id, true).map(Client::from_handle);
    t.check(
        a.accounts().is_ok_and(|v| v.len() == 2)
            && ro.is_ok_and(|mut c| refused(&c.accounts()))
            && one.is_ok_and(|mut c| refused(&c.accounts())),
        "read-only and one-document channels are not told who has an account",
    );
}

/// Sends a login on `ch` without waiting for the answer.
fn ask(ch: &Channel, seq: u32, name: &str, password: &str) {
    let req = LoginRequest::Login {
        name: name.into(),
        password: password.into(),
    };
    let _ = ch.write(&req.encode(seq), &mut Vec::new());
}

fn answer(ch: &Channel) -> Option<LoginReply> {
    let (mut buf, mut hs) = (Vec::new(), Vec::new());
    let deadline = Some(Instant::now() + Duration::from_secs(60));
    ch.recv(&mut buf, &mut hs, deadline).ok()?;
    LoginReply::decode(&buf).ok().map(|r| r.1)
}

/// One password check is a long computation; meanwhile others are served.
fn stall(t: &mut T, ctl: &Control, a: &mut Client) {
    let (Ok((h, _n)), Ok((h2, _n2))) = (ctl.bind_login(), ctl.bind_login()) else {
        return t.check(false, "login channels bound");
    };
    let (one, two) = (Channel::from_handle(h), Channel::from_handle(h2));
    let start = Instant::now();
    ask(&one, 2, "Bruno", BRUNO_PASSWORD);
    let ok = answer(&one) == Some(LoginReply::Ok);
    let check = Instant::now().as_nanos() - start.as_nanos();
    ask(&one, 3, "Bruno", BRUNO_PASSWORD);
    let start = Instant::now();
    let served = (0..5).all(|_| a.call(&Request::List).is_ok());
    let others = Instant::now().as_nanos() - start.as_nanos();
    println!(
        "mbos-test: password check {} us, five lists meanwhile {} us",
        check / 1000,
        others / 1000
    );
    t.check(
        ok && served && others < check / 2 && answer(&one) == Some(LoginReply::Ok),
        "a password being checked does not hold up other requests",
    );
    // Two login windows cannot guess in parallel: the failures are counted one by one.
    for i in 0..5 {
        ask(
            if i % 2 == 0 { &one } else { &two },
            10 + i,
            "Bruno",
            "sbagliata",
        );
    }
    let mut waits = Vec::new();
    for i in 0..5 {
        waits.push(answer(if i % 2 == 0 { &one } else { &two }));
    }
    let delayed =
        |r: &Option<LoginReply>| matches!(r, Some(LoginReply::Refused { wait_s }) if *wait_s > 0);
    t.check(
        waits.iter().filter(|r| delayed(r)).count() == 1,
        "attempts sent together from two windows are counted one by one",
    );
}

fn guesses(t: &mut T, b: &mut Client) {
    let wrong = (0..5).all(|_| refused(&b.change_password("sbagliata", "nuova-password")));
    t.check(
        wrong
            && b.change_password(BRUNO_PASSWORD, "nuova-password")
                == Err(Failure::Service(E::Exhausted)),
        "after five wrong current passwords even the right one waits",
    );
    t.check(
        b.who_am_i().is_ok() && b.create("Dopo i tentativi", "").is_ok(),
        "the person's other requests are served meanwhile",
    );
}

/// More documents follow it than a review lists: it says so, and can still be approved.
fn followers(t: &mut T, ctl: &Control, a: &mut Client, b: &mut Client) {
    let mut follow = |id: u64| {
        for _ in 0..257 {
            let f = b.create("Seguito", "").ok()?.0;
            let link = Value::Reference(Reference { id, revision: 0 });
            b.write_properties(f, 1, Properties::from([("segue".into(), link)]))
                .ok()?;
            b.share(f, ANNA, false).ok()?;
        }
        match b.write(id, 1, "v2") {
            Err(Failure::Proposed(n)) => Some(n),
            _ => None,
        }
    };
    let made = a.create("Molto seguito", "v1").ok().and_then(|(id, _)| {
        a.share(id, BRUNO, true).ok()?;
        a.govern(id, true).ok()?;
        Some((id, follow(id)?))
    });
    let mut k = Client::from_handle(ctl.bind_approver(ANNA).unwrap());
    let r = made.and_then(|(id, n)| Some((id, n, k.review(id, n).ok()?)));
    t.check(
        r.is_some_and(|(id, n, r)| {
            r.more && r.impact.len() == 256 && k.approve(id, n, r.digest).is_ok()
        }),
        "a document with more followers than a review lists is still approvable",
    );
}
