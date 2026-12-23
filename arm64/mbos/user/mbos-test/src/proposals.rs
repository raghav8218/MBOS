//! Whole-object proposals between persons (ADR-0030), on the persons' disk.
//!
//! * `proposals`: fields, type, file, name, collection, trash and restores of a document that
//!   requires approval become one proposal each person builds up; what a review says; and
//!   hostile clients: a stale head, a swapped candidate, a replayed or borrowed digest, the
//!   proposer as approver, readers, scoped and read-only channels, links the reviewer may
//!   not see.
//! * `proposals-hammer`: proposes and approves changes of text, a field, name and collection
//!   together, over and over; the host kills QEMU mid-way (a power cut).
//! * `proposals-verify`: the document's parts all come from one approved proposal.
use alloc::format;
use alloc::vec::Vec;

use mbos_client::model::Error as E;
use mbos_client::model::baseline::Part;
use mbos_client::model::governance::{Content, Draft};
use mbos_client::model::proto::{Reply, Request};
use mbos_client::model::schema::{Kind, Rule, Schema};
use mbos_client::model::semantic::{Properties, Reference, Value};
use mbos_client::model::store::Field;
use mbos_client::{Client, Control, Failure};
use vibe_rt::println;

use super::{ANNA, BRUNO, T, entry, refused, set};

const CARLA: u32 = BRUNO + 1;

fn number<V: core::fmt::Debug>(r: Result<V, Failure>) -> Option<u64> {
    match r {
        Err(Failure::Proposed(n)) => Some(n),
        r => {
            println!("mbos-test: not proposed: {:?}", r);
            None
        }
    }
}

fn int(key: &str, n: i64) -> Properties {
    Properties::from([(key.into(), Value::Integer(n))])
}

fn link(key: &str, id: u64) -> Properties {
    Properties::from([(key.into(), Value::Reference(Reference { id, revision: 0 }))])
}

/// Anna's document `name`, Bruno edits it, Carla reads it; it requires approval.
fn governed(a: &mut Client, name: &str) -> Option<u64> {
    let id = a.create(name, "v1").ok()?.0;
    a.share(id, BRUNO, true).ok()?;
    a.share(id, CARLA, false).ok()?;
    a.govern(id, true).ok()?;
    Some(id)
}

pub fn proposals(t: &mut T, ctl: &Control) {
    let mut a = Client::from_handle(ctl.bind_approver(ANNA).unwrap());
    let mut b = Client::from_handle(ctl.bind_approver(BRUNO).unwrap());
    let mut c = Client::from_handle(ctl.bind_approver(CARLA).unwrap());
    let Some(id) = governed(&mut a, "Capitolato") else {
        return t.check(false, "proposals: the document is made");
    };
    parts(t, &mut a, &mut b, id);
    hostile(t, &mut a, &mut b, &mut c, id);
    hidden(t, &mut a, &mut b, id);
    restores(t, &mut a, &mut b, id);
}

/// Every part of the document, proposed in several steps, is one proposal; approved, one
/// revision.
fn parts(t: &mut T, a: &mut Client, b: &mut Client, id: u64) {
    let ty = a.create("Tipo capitolato", "").ok().and_then(|(ty, _)| {
        let rule = Rule {
            kind: Kind::Integer,
            required: true,
        };
        a.define_schema(ty, 1, Schema::from([("costo".into(), rule)]))
            .ok()?;
        a.share(ty, BRUNO, false).ok()?;
        Some(ty)
    });
    let Some(ty) = ty else {
        return t.check(false, "proposals: the type is made");
    };
    let binding = Reference {
        id: ty,
        revision: 2,
    };
    let steps = [
        number(b.write(id, 1, "nuovo testo")),
        number(set(b, id, Field::Name("Capitolato 2".into()))),
        number(set(b, id, Field::Collection("Gare".into()))),
        number(b.bind_schema(id, 1, binding, int("costo", 7))),
    ];
    t.check(
        steps == [Some(1), Some(2), Some(3), Some(4)],
        "text, name, collection and type with its field are proposed, counted per document",
    );
    let pending = a.waiting().unwrap_or_default();
    t.check(
        pending.iter().filter(|p| p.id == id).count() == 1
            && a.read(id, 0).is_ok_and(|d| d.rev == 1 && d.text == "v1")
            && entry(a, id).is_some_and(|e| e.name == "Capitolato" && e.collection.is_empty()),
        "they are one proposal, and nothing changed yet",
    );
    let Ok(r) = a.review(id, 4) else {
        return t.check(false, "Anna reviews it");
    };
    t.check(
        r.parts
            == [
                Part::Text,
                Part::Type,
                Part::Field("costo".into()),
                Part::Name,
                Part::Collection,
            ]
            && r.was == ("Capitolato".into(), "".into(), false)
            && r.name == "Capitolato 2"
            && r.collection == "Gare"
            && r.binding == Some(binding)
            && r.properties == int("costo", 7)
            && a.proposed_content(id, 4) == Ok(b"nuovo testo".to_vec())
            && !r.blind,
        "the review names every part and gives the whole new object",
    );
    t.check(
        a.approve(id, 4, r.digest).is_ok()
            && a.read(id, 0)
                .is_ok_and(|d| d.rev == 2 && d.text == "nuovo testo")
            && entry(a, id).is_some_and(|e| e.name == "Capitolato 2" && e.collection == "Gare")
            && a.properties(id, 0) == Ok((2, int("costo", 7), Some(binding))),
        "one approval applies all of it as one revision",
    );
    // A file, proposed by the owner: Bruno sees its exact bytes.
    let file: Vec<u8> = (0..100_000u32).map(|i| (i * 31) as u8).collect();
    let n = number(a.put_bytes(id, 2, "", &file));
    let r = n.and_then(|n| b.review(id, n).ok());
    t.check(
        r.is_some_and(|r| {
            r.is_file
                && r.parts == [Part::Text, Part::File]
                && b.proposed_content(id, 5).as_ref() == Ok(&file)
                && b.approve(id, 5, r.digest).is_ok()
        }) && b.read_bytes(id, 0) == Ok((3, file)),
        "a file is proposed, read whole by the reviewer and applied byte for byte",
    );
    let n = number(set(b, id, Field::Trashed(true)));
    let r = n.and_then(|n| a.review(id, n).ok());
    t.check(
        r.is_some_and(|r| r.trashed && r.parts.is_empty() && a.approve(id, 6, r.digest).is_ok())
            && entry(a, id).is_some_and(|e| e.trashed),
        "the Trash is proposed too",
    );
    let back = Draft {
        trashed: Some(false),
        content: Some(Content::Text("di nuovo testo".into())),
        ..Draft::default()
    };
    let n = number(b.propose(id, 4, back));
    let r = n.and_then(|n| a.review(id, n).ok());
    t.check(
        r.is_some_and(|r| a.approve(id, 7, r.digest).is_ok())
            && entry(a, id).is_some_and(|e| !e.trashed && !e.is_file && e.rev == 5),
        "one request proposes several parts at once",
    );
    t.check(
        a.write_properties(id, 5, Properties::new()) == Err(Failure::Service(E::Malformed)),
        "a proposal breaking the document's type is refused when made",
    );
}

/// What a client that does not play along gets.
fn hostile(t: &mut T, a: &mut Client, b: &mut Client, c: &mut Client, id: u64) {
    let Some(n) = number(b.write(id, 5, "onesto")) else {
        return t.check(false, "Bruno proposes");
    };
    let Ok(r) = a.review(id, n) else {
        return t.check(false, "Anna reviews");
    };
    t.check(
        refused(&b.review(id, n))
            && refused(&b.approve(id, n, r.digest))
            && refused(&b.proposed_content(id, n)),
        "the proposer neither reviews nor approves, even with the right digest",
    );
    t.check(
        refused(&c.review(id, n))
            && refused(&c.approve(id, n, r.digest))
            && refused(&c.refuse(id, n))
            && refused(&c.proposed_content(id, n))
            && c.proposals(id) == Ok((true, Vec::new()))
            && c.waiting() == Ok(Vec::new()),
        "a reader decides nothing and is not told who proposed what, or that anyone did",
    );
    // Swapped: approved text replaced after the review by the proposer.
    let Some(m) = number(b.write(id, 5, "disonesto")) else {
        return t.check(false, "Bruno replaces his proposal");
    };
    t.check(
        m != n
            && refused(&a.approve(id, n, r.digest))
            && a.approve(id, m, r.digest) == Err(Failure::Service(E::Conflict)),
        "a candidate swapped after the review is not approved by the old digest",
    );
    let Ok(r) = a.review(id, m) else {
        return t.check(false, "Anna reviews again");
    };
    let _ = b.create("Rumore", "");
    t.check(
        a.approve(id, m, r.digest) == Err(Failure::Service(E::Conflict)),
        "an approval is stale after any other record",
    );
    t.check(
        a.approve(id, m, [0; 32]) == Err(Failure::Service(E::Conflict))
            && a.call(&Request::ApproveProposal {
                id: id + 1,
                number: m,
                digest: r.digest,
            }) == Err(Failure::Service(E::Denied)),
        "an invented digest and another document's proposal are refused",
    );
    let ro = a.delegate_read().map(Client::from_handle);
    let scoped = a.delegate_object(id, true).map(Client::from_handle);
    let fresh = a.review(id, m).map(|r| r.digest);
    t.check(
        ro.is_ok_and(|mut k| {
            refused(&k.review(id, m)) && refused(&k.refuse(id, m)) && refused(&k.waiting())
        }) && scoped.is_ok_and(|mut k| {
            refused(&k.review(id, m))
                && fresh.is_ok_and(|d| refused(&k.approve(id, m, d)))
                && refused(&k.refuse(id, m))
                && refused(&k.waiting())
        }),
        "an approver's read-only and one-document channels decide nothing",
    );
    // Carla may now approve too: Anna's digest is not hers.
    let shared = a.share(id, CARLA, true).is_ok();
    let (Ok(anna), Ok(carla)) = (a.review(id, m), c.review(id, m)) else {
        return t.check(false, "both approvers review");
    };
    t.check(
        shared
            && anna.digest != carla.digest
            && c.approve(id, m, anna.digest) == Err(Failure::Service(E::Conflict)),
        "a digest approves only for the person it was given to",
    );
    t.check(
        c.approve(id, m, carla.digest).is_ok()
            && refused(&c.approve(id, m, carla.digest))
            && refused(&a.approve(id, m, anna.digest))
            && a.read(id, 0)
                .is_ok_and(|d| d.rev == 6 && d.text == "disonesto"),
        "an approval is used once",
    );
    let _ = a.share(id, CARLA, false);
    t.check(
        a.call(&Request::Propose {
            id,
            base: 6,
            draft: Draft::default(),
            content: mbos_client::model::proto::Staged::None,
        }) == Err(Failure::Service(E::Malformed)),
        "an empty proposal is refused",
    );
}

/// Links and types someone may not see.
fn hidden(t: &mut T, a: &mut Client, b: &mut Client, id: u64) {
    let (Ok((secret, _)), Ok((his, _))) = (
        a.create("Riservato Anna", ""),
        b.create("Riservato Bruno", ""),
    ) else {
        return t.check(false, "the private documents are made");
    };
    let doc = a.create("Lettera", "testo").ok().and_then(|(d, _)| {
        a.write_properties(d, 1, link("privato", secret)).ok()?;
        a.share(d, BRUNO, true).ok()?;
        a.govern(d, true).ok()?;
        Some(d)
    });
    let Some(d) = doc else {
        return t.check(false, "the document with a hidden link is made");
    };
    // Bruno does not see the link and his edit of the fields keeps it.
    let n = number(b.write_properties(d, 2, int("costo", 3)));
    let r = n.and_then(|n| Some((n, a.review(d, n).ok()?)));
    t.check(
        r.is_some_and(|(n, r)| {
            r.parts == [Part::Field("costo".into())]
                && !r.blind
                && r.properties.len() == 2
                && a.approve(d, n, r.digest).is_ok()
        }) && a
            .properties(d, 0)
            .is_ok_and(|(_, p, _)| p.contains_key("privato") && p.contains_key("costo")),
        "an edit keeps the link its proposer cannot see",
    );
    // Nothing he may ask tells him that it is there.
    let free = a.create("Lettera libera", "testo").ok().and_then(|(f, _)| {
        a.write_properties(f, 1, link("privato", secret)).ok()?;
        a.share(f, BRUNO, true).ok()?;
        Some(f)
    });
    let previewed = free.is_some_and(|f| b.preview_text(f, 2, "x").is_ok());
    let named = |n: &str| Draft {
        name: Some(n.into()),
        ..Draft::default()
    };
    let n = number(b.propose(d, 3, named("Lettera 2")));
    t.check(
        n.is_some_and(|n| b.refuse(d, n).is_ok()) && previewed,
        "a proposal or preview that leaves the hidden link alone is not refused for it",
    );
    // The other way: Anna removes it. Bruno would approve something he cannot see.
    let n = number(a.write_properties(d, 3, int("costo", 3)));
    let r = n.and_then(|n| Some((n, b.review(d, n).ok()?)));
    t.check(
        r.is_some_and(|(n, r)| {
            r.blind
                && r.parts.is_empty()
                && r.properties == int("costo", 3)
                && refused(&b.approve(d, n, r.digest))
                && b.refuse(d, n).is_ok()
        }),
        "a change of a hidden link is told without naming it, and cannot be approved",
    );
    // A link to the proposer's own private document.
    let n = number(b.write_properties(d, 3, {
        let mut p = int("costo", 3);
        p.extend(link("mio", his));
        p
    }));
    let r = n.and_then(|n| Some((n, a.review(d, n).ok()?)));
    t.check(
        r.is_some_and(|(n, r)| {
            r.blind
                && r.parts.is_empty()
                && r.impact.is_empty()
                && !r.properties.contains_key("mio")
                && refused(&a.approve(d, n, r.digest))
        }) && a.impact(his) == Err(Failure::Service(E::Denied)),
        "a proposed link to a document the approver cannot see is not approvable by them",
    );
    t.check(
        refused(&b.write_properties(id, 6, link("x", secret))),
        "a proposal cannot name what its proposer may not see",
    );
    // What follows the document, as each sees it.
    let follower = b.create("Seguito", "").ok().and_then(|(f, _)| {
        b.write_properties(f, 1, link("segue", d)).ok()?;
        Some(f)
    });
    let n = number(b.write(d, 3, "altro testo"));
    let r = n.and_then(|n| a.review(d, n).ok());
    t.check(
        follower.is_some()
            && r.is_some_and(|r| r.impact.is_empty())
            && b.impact(d)
                .is_ok_and(|v| v.len() == 1 && Some(v[0].id) == follower),
        "the impact in a review leaves out what the approver may not see",
    );
}

/// Restoring a revision, or what a baseline froze, is a proposal too.
fn restores(t: &mut T, a: &mut Client, b: &mut Client, id: u64) {
    let n = number(b.call(&Request::Restore {
        id,
        base: 6,
        rev: 2,
    }));
    let r = n.and_then(|n| Some((n, a.review(id, n).ok()?)));
    t.check(
        r.is_some_and(|(n, r)| {
            r.restores == 2
                && a.proposed_content(id, n) == Ok(b"nuovo testo".to_vec())
                && a.approve(id, n, r.digest).is_ok()
        }) && a
            .read(id, 0)
            .is_ok_and(|d| d.rev == 7 && d.text == "nuovo testo"),
        "restoring a revision is proposed and applied with its fields",
    );
    let Ok(base) = b.create_baseline("Capitolato firmato", false) else {
        return t.check(false, "Bruno makes a baseline");
    };
    let n = number(b.write(id, 7, "dopo la firma"));
    t.check(
        b.call(&Request::Restore {
            id,
            base: 7,
            rev: 2,
        }) == Err(Failure::Service(E::Conflict)),
        "a restore does not take the place of an edit that waits",
    );
    let r = n.and_then(|n| Some((n, a.review(id, n).ok()?)));
    let moved = r.is_some_and(|(n, r)| a.approve(id, n, r.digest).is_ok());
    let n = number(b.restore_baseline(base, &[(id, 8)]));
    let r = n.and_then(|n| Some((n, a.review(id, n).ok()?)));
    t.check(
        moved
            && r.is_some_and(|(n, r)| r.restores == 7 && a.approve(id, n, r.digest).is_ok())
            && a.read(id, 0)
                .is_ok_and(|d| d.rev == 9 && d.text == "nuovo testo"),
        "so is restoring what a baseline kept",
    );
    t.check(
        a.create("Libero", "x")
            .is_ok_and(|(free, _)| refused(&b.restore_baseline(base, &[(id, 9), (free, 1)]))),
        "together with other documents it is refused: it could not be all or none",
    );
}

const CUT: &str = "Taglio proposte";

/// What proposal `n` makes of the document, every part naming `n`.
fn draft(n: u64) -> Draft {
    Draft {
        content: Some(Content::Text(format!("{n}"))),
        properties: Some(int("n", n as i64)),
        name: Some(format!("{CUT} {n}")),
        collection: Some(format!("c{n}")),
        ..Draft::default()
    }
}

pub fn hammer(ctl: &Control) {
    let mut a = Client::from_handle(ctl.bind_approver(ANNA).unwrap());
    let mut b = Client::from_handle(ctl.bind_approver(BRUNO).unwrap());
    let Some(id) = governed(&mut a, CUT) else {
        println!("MBOS MODEL PROPOSALS-HAMMER FAIL: no document");
        return;
    };
    for n in 1u64.. {
        let Some(p) = number(b.propose(id, n, draft(n))) else {
            return;
        };
        let Ok(r) = a.review(id, p) else { return };
        if a.approve(id, p, r.digest).is_err() {
            return;
        }
        println!("MBOS COMMITTED {}", n);
    }
}

pub fn verify(t: &mut T, ctl: &Control) {
    let mut a = Client::from_handle(ctl.bind_approver(ANNA).unwrap());
    let found = match a.call(&Request::List) {
        Ok(Reply::Listing(v)) => v.into_iter().find(|e| e.name.starts_with(CUT)),
        _ => None,
    };
    let Some(e) = found else {
        return t.check(false, "the document of the cut is there");
    };
    let n = e.rev - 1;
    println!("MBOS RECOVERED REVISION {}", n);
    let whole = |a: &mut Client, rev: u64, n: u64| {
        a.read(e.id, rev).is_ok_and(|d| d.text == format!("{n}"))
            && a.properties(e.id, rev)
                .is_ok_and(|(_, p, _)| p == int("n", n as i64))
    };
    t.check(
        (1..=n).all(|n| whole(&mut a, n + 1, n)),
        "text and field of every revision come from one proposal",
    );
    t.check(
        n > 0 && e.name == format!("{CUT} {n}") && e.collection == format!("c{n}"),
        "name and collection come from the same proposal as the last revision",
    );
    let pending = a.proposals(e.id).map(|(g, p)| (g, p.len()));
    t.check(
        matches!(pending, Ok((true, 0 | 1))),
        "it still requires approval; at most the proposal being decided is left",
    );
    // And the way on is open: what was pending can still be decided.
    if let Ok((true, 1)) = pending {
        let next = a.proposals(e.id).map(|(_, p)| p[0].number).unwrap_or(0);
        let done = a
            .review(e.id, next)
            .and_then(|r| a.approve(e.id, next, r.digest));
        t.check(
            done.is_ok() && whole(&mut a, n + 2, n + 1),
            "the pending proposal survived whole and is applied",
        );
    }
}
