//! Export and import between two installations (ADR-0032).
//!
//! * `transfer-export`: on one disk, a small typed and linked model with a baseline, some of
//!   it hidden from the exporter; writes the bundle and what trace and impact say of it;
//! * the host carries both files to a new disk, where `transfer-import` finds hostile and
//!   stale imports refused, imports, and compares trace, impact, history and the baseline;
//! * `transfer-again`: after a reboot it is all there, and importing again does nothing;
//! * `transfer-hammer` and `transfer-verify`: power cuts while bundles of several MiB are
//!   imported: each is there whole or not at all.
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use mbos_client::model::bundle::{self, Verdict, Why};
use mbos_client::model::proto::{LoginReply, LoginRequest, PlanItem, Reply, Request};
use mbos_client::model::schema::{Kind, Rule, Schema};
use mbos_client::model::semantic::{Properties, Reference, Value};
use mbos_client::model::store::{Change, Field, Record, Store};
use mbos_client::model::{Error as E, SYSTEM};
use mbos_client::{Client, Control, Failure};
use vibe_rt::{fs, println};

use super::{ANNA, ANNA_PASSWORD, BRUNO, BRUNO_PASSWORD, T, find, refused};

const BUNDLE: &str = "/data/carried.bundle";
const FACTS: &str = "/data/carried.facts";
const NAMES: [&str; 5] = ["Tipo ordine", "Preventivo", "Ordine", "Foto", "Vuoto"];

fn link(id: u64, revision: u64) -> Value {
    Value::Reference(Reference { id, revision })
}

fn accounts(t: &mut T, ctl: &Control) -> (Client, Client) {
    let made = ctl.bind_login().ok().map(|(h, _notices)| {
        mbos_client::Login::from_handle(h).call(&LoginRequest::FirstAccount {
            name: "Anna".into(),
            password: ANNA_PASSWORD.into(),
        })
    });
    let mut a = Client::from_handle(ctl.bind(ANNA, true).unwrap());
    t.check(
        made == Some(Ok(LoginReply::Ok)) && a.add_account("Bruno", BRUNO_PASSWORD) == Ok(BRUNO),
        "Anna and Bruno have accounts",
    );
    (a, Client::from_handle(ctl.bind(BRUNO, true).unwrap()))
}

/// What the model says of the carried documents, by name: revisions, fields, trace both
/// ways, impact, and the baseline. The same text wherever they are.
fn facts(c: &mut Client) -> Option<String> {
    let Reply::Listing(all) = c.call(&Request::List).ok()? else {
        return None;
    };
    let name = |id: u64| {
        let e = all.iter().find(|e| e.id == id);
        e.map_or_else(|| format!("?{id}"), |e| e.name.clone())
    };
    let mut out = String::new();
    for n in NAMES {
        let e = all.iter().find(|e| e.name == n)?;
        out += &format!("{n}: {} revisions\n", e.rev);
        for rev in 1..=e.rev {
            let (_, p, b) = c.properties(e.id, rev).ok()?;
            for (k, v) in &p {
                match v {
                    Value::Reference(r) => {
                        out += &format!("  r{rev} {k} -> {} {}\n", name(r.id), r.revision)
                    }
                    v => out += &format!("  r{rev} {k} = {v:?}\n"),
                }
            }
            if let Some(b) = b {
                out += &format!("  r{rev} is {} {}\n", name(b.id), b.revision);
            }
            if let Ok((_, bytes)) = c.read_bytes(e.id, rev) {
                out += &format!("  r{rev} file {:?}\n", bundle::seal(&bytes));
            } else {
                out += &format!("  r{rev} text {:?}\n", c.read(e.id, rev).ok()?.text);
            }
        }
        for incoming in [false, true] {
            let at = Reference {
                id: e.id,
                revision: if incoming { 0 } else { e.rev },
            };
            let mut edges: Vec<String> = c
                .trace(at, incoming)
                .ok()?
                .iter()
                .map(|x| {
                    format!(
                        "  {incoming} {} {} -> {} {} ({}) {:?}\n",
                        name(x.source.id),
                        x.source.revision,
                        name(x.target.id),
                        x.target.revision,
                        x.resolved_revision,
                        x.relation
                    )
                })
                .collect();
            edges.sort();
            out += &edges.concat();
        }
        let mut affected: Vec<String> = c
            .impact(e.id)
            .ok()?
            .iter()
            .map(|i| format!("  affects {} at {}\n", name(i.id), i.distance))
            .collect();
        affected.sort();
        out += &affected.concat();
    }
    let b = c
        .baselines()
        .ok()?
        .into_iter()
        .find(|b| b.name == "Firmato")?;
    let mut held: Vec<String> = c
        .open_baseline(b.id)
        .ok()?
        .iter()
        .filter(|o| NAMES.contains(&o.name.as_str()) || o.name == "Bozza")
        .map(|o| format!("  held {} {}\n", o.name, o.rev))
        .collect();
    held.sort();
    Some(out + &format!("Firmato: {}\n", b.past.map_or(b.reason, |p| p.reason)) + &held.concat())
}

pub fn export(t: &mut T, ctl: &Control) {
    let (mut a, mut b) = accounts(t, ctl);
    let hidden = b.create("Diario di Bruno", "riservatissimo");
    let built = (|| {
        let kind = a.create(NAMES[0], "").ok()?.0;
        let rule = |kind, required| Rule { kind, required };
        let schema = Schema::from([
            ("vivo".into(), rule(Kind::Reference, true)),
            ("fisso".into(), rule(Kind::Reference, false)),
        ]);
        a.define_schema(kind, 1, schema).ok()?;
        let quote = a.create("Bozza", "50000").ok()?.0;
        a.write(quote, 1, "60000").ok()?;
        let order = a.create(NAMES[2], "piastrelle").ok()?.0;
        let is = Reference {
            id: kind,
            revision: 2,
        };
        let links = [
            ("vivo".into(), link(quote, 0)),
            ("fisso".into(), link(quote, 1)),
        ];
        a.bind_schema(order, 1, is, links.into()).ok()?;
        let photo = a.put_bytes(0, 0, NAMES[3], &[0, 255, 1, 254]).ok()?.0;
        let of = Properties::from([("di".into(), link(order, 0))]);
        a.write_properties(photo, 1, of).ok()?;
        a.create(NAMES[4], "").ok()?;
        a.note("", "per la firma").ok()?;
        a.create_baseline("Firmato", false).ok()?;
        // Later than the baseline: the name and one more revision.
        let field = Field::Name(NAMES[1].into());
        a.call(&Request::Set { id: quote, field }).ok()?;
        a.write(quote, 2, "70000").ok()?;
        // A link only Bruno's own export would have.
        a.share(order, BRUNO, false).ok()?;
        Some(order)
    })();
    t.check(built.is_some() && hidden.is_ok(), "a model to carry");
    let bytes = a.export(&[]);
    let clean = |b: &[u8], w: &str| !b.windows(w.len()).any(|x| x == w.as_bytes());
    t.check(
        bytes.as_ref().is_ok_and(|b| {
            clean(b, "Diario") && clean(b, "riservatissimo") && !clean(b, "piastrelle")
        }),
        "the bundle holds what Anna reads and nothing of what she cannot",
    );
    let order = built.unwrap_or(0);
    t.check(
        b.export(&[order])
            .is_ok_and(|x| clean(&x, "Bozza") && clean(&x, "Preventivo"))
            && refused(&b.export(&[order + 1])),
        "Bruno's bundle of the shared document does not tell what it links to",
    );
    // Channels that cannot do all a person may cannot carry the model away or bring any in.
    let narrow: Vec<_> = [a.delegate_read(), a.delegate_object(order, true)]
        .into_iter()
        .flatten()
        .collect();
    t.check(
        narrow.len() == 2
            && narrow.into_iter().all(|h| {
                let mut c = Client::from_handle(h);
                refused(&c.export(&[])) && refused(&c.plan_import(b"x"))
            }),
        "read-only and one-document channels neither export nor import",
    );
    let facts = facts(&mut a);
    let written = bytes.ok().zip(facts).is_some_and(|(b, f)| {
        fs::write_atomic(BUNDLE, &b).is_ok() && fs::write_atomic(FACTS, f.as_bytes()).is_ok()
    });
    t.check(written, "the bundle and the facts are written");
}

fn plan(c: &mut Client, b: &[u8]) -> Option<([u8; 32], Vec<PlanItem>)> {
    match c.plan_import(b) {
        Ok(Reply::Plan { token, items, .. }) => Some((token, items)),
        _ => None,
    }
}

fn verdict(items: &[PlanItem], name: &str) -> Option<Verdict> {
    items.iter().find(|i| i.name == name).map(|i| i.verdict)
}

pub fn import(t: &mut T, ctl: &Control) {
    let (mut a, mut b) = accounts(t, ctl);
    let (Ok(bytes), Ok(expected)) = (fs::read(BUNDLE), fs::read(FACTS)) else {
        return t.check(false, "the carried files are there");
    };
    let malformed = |r: &Result<Reply, Failure>| *r == Err(Failure::Service(E::Malformed));
    let mut damaged = bytes.clone();
    damaged[bytes.len() / 2] ^= 1;
    t.check(
        malformed(&a.plan_import(&damaged))
            && malformed(&a.plan_import(&bytes[..bytes.len() - 1]))
            && malformed(&a.plan_import(&[0; 100]))
            && a.import([0; 32]) == Err(Failure::Service(E::Malformed)),
        "a changed, cut or foreign file is refused whole",
    );
    let Some((token, items)) = plan(&mut a, &bytes) else {
        return t.check(false, "the plan is made");
    };
    t.check(
        NAMES
            .iter()
            .all(|n| verdict(&items, n) == Some(Verdict::Create))
            && items
                .iter()
                .any(|i| i.baseline && i.verdict == Verdict::Create)
            && items.iter().filter(|i| i.verdict == Verdict::Same).count() > 0,
        "the plan creates the documents and the baseline, and finds the guide here",
    );
    let count = |c: &mut Client| match c.call(&Request::List) {
        Ok(Reply::Listing(v)) => v.len(),
        _ => 0,
    };
    let before = count(&mut a);
    let mut bad = token;
    bad[0] ^= 1;
    let conflict = Err(Failure::Service(E::Conflict));
    let swapped = a.import(bad) == conflict;
    let elsewhere = b.create("Nel frattempo", "").is_ok() && a.import(token) == conflict;
    t.check(
        swapped && elsewhere && count(&mut a) == before,
        "a wrong token, or anything changed since the plan, imports nothing",
    );
    t.check(
        b.import(token) == Err(Failure::Service(E::NotFound)),
        "another person's plan is not there for Bruno",
    );
    let done = plan(&mut a, &bytes).map(|(token, _)| a.import(token));
    t.check(done == Some(Ok(())), "the reviewed plan is carried out");
    let now = facts(&mut a);
    let same = now.as_deref().map(str::as_bytes) == Some(&expected[..]);
    if !same {
        println!("expected:\n{}", String::from_utf8_lossy(&expected));
        println!("found:\n{}", now.unwrap_or_default());
    }
    t.check(
        same,
        "history, fields, types, trace, impact and baseline are those of the source",
    );
    t.check(
        NAMES.iter().all(|n| find(&mut b, n).is_none()),
        "what was imported is private to who imported it",
    );
    again(t, &mut a, &bytes);
    // Bruno brings the same file: nothing tells him that Anna has it.
    let his = plan(&mut b, &bytes);
    t.check(
        his.is_some_and(|(_, i)| {
            NAMES
                .iter()
                .all(|n| verdict(&i, n) == Some(Verdict::Create))
        }),
        "the plan does not mention another person's copy",
    );
    // What the bundle says of the past is kept apart from who did what here.
    let id = find(&mut a, NAMES[2]).map_or(0, |v| v.0);
    let told = match a.call(&Request::History { id }) {
        Ok(Reply::History { revisions, .. }) => revisions.iter().all(|r| {
            r.principal == ANNA
                && r.past
                    .as_ref()
                    .is_some_and(|p| p.author == "Anna" && p.time > 0)
        }),
        _ => false,
    };
    t.check(told, "each revision keeps what the source said of it");
    governed(t, ctl, &mut a, &bytes);
}

fn again(t: &mut T, a: &mut Client, bytes: &[u8]) {
    let p = plan(a, bytes);
    t.check(
        p.is_some_and(|(token, i)| {
            i.iter().all(|i| i.verdict == Verdict::Same)
                && a.import(token) == Err(Failure::Service(E::Malformed))
        }),
        "the same bundle again: nothing to do, and nothing done",
    );
}

/// A later bundle for a document that requires approval here, and one changed here.
fn governed(t: &mut T, ctl: &Control, a: &mut Client, bytes: &[u8]) {
    // A later state of the source: made here from the bundle itself, with more revisions.
    let Ok(source) = bundle::decode(bytes) else {
        return t.check(false, "the bundle reads back");
    };
    let mut s = source.model;
    let by_name = |s: &Store, n: &str| {
        let mut all = s.objects.iter();
        all.find(|(_, o)| o.name == n).map_or(0, |(id, _)| *id)
    };
    s.apply(rec(
        SYSTEM,
        Change::Instance {
            id: source.instance,
        },
    ))
    .ok();
    for n in [NAMES[1], NAMES[4]] {
        let id = by_name(&s, n);
        let base = s.get(id).map_or(0, |o| o.revision());
        let change = Change::Revise {
            id,
            base,
            text: "dalla sorgente".into(),
            restored_from: 0,
        };
        s.apply(rec(ANNA, change)).ok();
    }
    let chosen = NAMES.map(|n| by_name(&s, n));
    let later = bundle::export(&s, ANNA, &chosen, 0, &|_| true).unwrap_or_default();
    let (quote, empty) = (find(a, NAMES[1]), find(a, NAMES[4]));
    let (Some((quote, rev)), Some((empty, first))) = (quote, empty) else {
        return t.check(false, "the imported documents are found");
    };
    let ready = a.share(quote, BRUNO, true).is_ok()
        && a.govern(quote, true).is_ok()
        && a.write(empty, first, "cambiato qui").is_ok();
    let Some((token, items)) = plan(a, &later) else {
        return t.check(false, "the plan of the later bundle is made");
    };
    t.check(
        ready
            && verdict(&items, NAMES[1]) == Some(Verdict::Propose { from: rev })
            && verdict(&items, NAMES[4]) == Some(Verdict::Conflict { after: first })
            && verdict(&items, NAMES[0]) == Some(Verdict::Same),
        "a governed document gets a proposal; one changed here is a conflict",
    );
    t.check(
        a.import(token).is_ok()
            && a.read(quote, 0).is_ok_and(|d| d.rev == rev)
            && a.read(empty, 0).is_ok_and(|d| d.text == "cambiato qui"),
        "importing changes neither of them",
    );
    let waits = a
        .waiting()
        .ok()
        .and_then(|v| v.into_iter().find(|p| p.id == quote));
    let mut own = Client::from_handle(ctl.bind_approver(ANNA).unwrap());
    let mut other = Client::from_handle(ctl.bind_approver(BRUNO).unwrap());
    let n = waits.map_or(0, |p| p.number);
    let theirs = other.review(quote, n);
    t.check(
        theirs
            .as_ref()
            .is_ok_and(|r| refused(&own.approve(quote, n, r.digest)))
            && theirs.is_ok_and(|r| other.approve(quote, n, r.digest).is_ok())
            && a.read(quote, 0).is_ok_and(|d| d.text == "dalla sorgente"),
        "who imported cannot approve it; another person does",
    );
    let after = plan(a, &later);
    t.check(
        after.is_some_and(|(_, i)| verdict(&i, NAMES[1]) == Some(Verdict::Same)),
        "once approved, the bundle has nothing more for it",
    );
    t.check(
        plan(&mut other, &later).is_some_and(|(_, i)| {
            verdict(&i, NAMES[2]) == Some(Verdict::Create)
                || verdict(&i, NAMES[2]) == Some(Verdict::Refused(Why::Depends))
        }),
        "Bruno's own plan is made of what he may read",
    );
}

fn rec(principal: u32, change: Change) -> Record {
    Record {
        stamp: None,
        principal,
        change,
    }
}

/// After a reboot: it is all there and still known.
pub fn import_again(t: &mut T, ctl: &Control) {
    let mut a = Client::from_handle(ctl.bind(ANNA, true).unwrap());
    let Ok(bytes) = fs::read(BUNDLE) else {
        return t.check(false, "the carried file is there");
    };
    let p = plan(&mut a, &bytes);
    t.check(
        p.is_some_and(|(_, i)| {
            i.iter().all(|i| !i.verdict.acts()) && i.iter().any(|i| i.verdict == Verdict::Same)
        }),
        "after a reboot the bundle has nothing to do",
    );
}

const LOAD: usize = 5;

/// A bundle of [`LOAD`] documents of half a MiB, all different.
fn load(n: u64) -> Vec<u8> {
    let mut s = Store::default();
    let mut id = [7; 16];
    id[..8].copy_from_slice(&n.to_le_bytes());
    s.apply(rec(SYSTEM, Change::Instance { id })).ok();
    for i in 0..LOAD {
        let change = Change::Create {
            id: i as u64 + 1,
            name: format!("Carico {n}"),
            text: format!("{n} {i} ").repeat(80_000),
        };
        s.apply(rec(ANNA, change)).ok();
    }
    bundle::export(&s, ANNA, &[], 0, &|_| true).unwrap_or_default()
}

pub fn hammer(ctl: &Control) {
    let mut a = Client::from_handle(ctl.bind(ANNA, true).unwrap());
    for n in 1.. {
        let Some((token, _)) = plan(&mut a, &load(n)) else {
            println!("mbos-test: hammer: no plan for {n}");
            return;
        };
        if a.import(token).is_err() {
            return;
        }
        println!("MBOS COMMITTED {}", n);
    }
}

pub fn verify(t: &mut T, ctl: &Control) {
    let mut a = Client::from_handle(ctl.bind(ANNA, true).unwrap());
    let Ok(Reply::Listing(all)) = a.call(&Request::List) else {
        return t.check(false, "the documents are listed");
    };
    let numbers: Vec<u64> = all
        .iter()
        .filter_map(|e| e.name.strip_prefix("Carico ")?.parse().ok())
        .collect();
    let last = numbers.iter().copied().max().unwrap_or(0);
    println!("MBOS RECOVERED REVISION {}", last);
    let distinct: BTreeSet<u64> = numbers.iter().copied().collect();
    t.check(
        distinct.into_iter().eq(1..=last)
            && (1..=last).all(|n| numbers.iter().filter(|m| **m == n).count() == LOAD),
        "every import is there whole, and none is missing",
    );
    t.check(
        plan(&mut a, &load(last + 1)).is_some_and(|(token, _)| a.import(token).is_ok()),
        "and the next one can be made",
    );
}
