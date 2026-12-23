//! Baselines between persons (ADR-0029), on the persons' disk.
//!
//! * `baselines`: Anna freezes what she sees; changes; the baseline still shows what it
//!   showed; a comparison names each difference and nothing hidden; a restore is all or
//!   none and names the baseline; read-only, scoped and foreign channels are refused.
//! * `baselines-again` (after a reboot): the same baselines, contents and differences.
//! * `baselines-hammer`: revises a document and freezes it, over and over, printing each
//!   acknowledged baseline; the host kills QEMU mid-way (a power cut).
//! * `baselines-verify`: every acknowledged baseline is there, whole and exact.
use alloc::format;
use alloc::vec::Vec;

use mbos_client::model::Error as E;
use mbos_client::model::baseline::{Kind, Part};
use mbos_client::model::proto::BaselineInfo;
use mbos_client::model::semantic::{Properties, Reference, Value};
use mbos_client::model::store::Field;
use mbos_client::{Client, Control, Failure};
use vibe_rt::println;

use super::{ANNA, BRUNO, T, find, refused, set};

const FIRST: &str = "Prima della gara";
const PRIVATE: &str = "Solo Anna";
const SECOND: &str = "Dopo la gara";

fn named(c: &mut Client, name: &str) -> Option<BaselineInfo> {
    c.baselines().ok()?.into_iter().find(|b| b.name == name)
}

fn link(id: u64, revision: u64) -> Value {
    Value::Reference(Reference { id, revision })
}

pub fn baselines(t: &mut T, ctl: &Control) {
    let mut a = Client::from_handle(ctl.bind(ANNA, true).unwrap());
    let mut b = Client::from_handle(ctl.bind(BRUNO, true).unwrap());
    let made = (|| {
        let budget = a.create("Gara budget", "50000").ok()?.0;
        let order = a.create("Gara ordine", "piastrelle").ok()?.0;
        let diary = a.create("Gara diario", "segreto").ok()?.0;
        let links = Properties::from([
            ("budget".into(), link(budget, 0)),
            ("offerta".into(), link(budget, 1)),
            ("perche".into(), link(diary, 0)),
        ]);
        a.write_properties(order, 1, links).ok()?;
        a.share(budget, BRUNO, false).ok()?;
        a.share(order, BRUNO, true).ok()?;
        Some((budget, order, diary))
    })();
    let Some((budget, order, diary)) = made else {
        return t.check(false, "baselines: the documents are made");
    };
    let _ = a.note("", "prima della firma");
    let (Ok(first), Ok(private)) = (
        a.create_baseline(FIRST, true),
        a.create_baseline(PRIVATE, false),
    ) else {
        return t.check(false, "Anna makes two baselines");
    };
    t.check(
        named(&mut a, FIRST).is_some_and(|i| {
            i.id == first && i.by == ANNA && i.reason == "prima della firma" && i.time != 0
        }),
        "a baseline carries who made it, when and why",
    );
    t.check(
        a.create_baseline("prima DELLA gara", false) == Err(Failure::Service(E::Conflict)),
        "a name is used once",
    );
    let count = a.open_baseline(first).map_or(0, |v| v.len());
    let seen = b.open_baseline(first).unwrap_or_default();
    t.check(
        count > seen.len()
            && seen.iter().any(|o| o.id == order && o.rev == 2)
            && seen.iter().any(|o| o.id == budget && o.rev == 1)
            && seen.iter().all(|o| o.id != diary)
            && named(&mut b, FIRST).is_some_and(|i| i.objects as usize == seen.len()),
        "Bruno sees a shared baseline, and in it (and its count) only what he may read",
    );
    t.check(
        named(&mut b, PRIVATE).is_none()
            && refused(&b.open_baseline(private))
            && refused(&b.compare_baselines(private, 0))
            && refused(&b.open_baseline(first ^ 1)),
        "a private baseline is unknown to him, like one that does not exist",
    );
    // The present moves on.
    let moved = a.write(budget, 1, "60000") == Ok(2)
        && a.write(order, 2, "marmo") == Ok(3)
        && a.write(diary, 1, "altro segreto") == Ok(2)
        && set(&mut a, budget, Field::Name("Gara costi".into())).is_ok();
    let later = a.create("Gara verbale", "").map(|v| v.0);
    let (true, Ok(later)) = (moved, later) else {
        return t.check(false, "the documents change");
    };
    let budget_then = a.as_of_baseline(first, budget);
    t.check(
        budget_then == Ok((1, "Gara budget".into(), Vec::new()))
            && a.read(budget, 1).is_ok_and(|d| d.text == "50000"),
        "the baseline still shows the first budget, under its name then",
    );
    let links = a.as_of_baseline(first, order).map(|v| v.2);
    t.check(
        links.is_ok_and(|v| {
            v.len() == 3
                && v[0].id == budget
                && (v[0].rev, v[0].pinned) == (1, false)
                && (v[1].rev, v[1].pinned) == (1, true)
        }),
        "inside it the live link leads to the revision it froze, as the pin does",
    );
    t.check(
        a.as_of_baseline(first, later) == Err(Failure::Service(E::NotFound))
            && refused(&b.as_of_baseline(first, diary))
            && b.as_of_baseline(first, order).is_ok_and(|v| v.2.len() == 2),
        "what it does not hold is not answered from the present; a hidden link is not shown",
    );
    let Ok(second) = a.create_baseline(SECOND, true) else {
        return t.check(false, "Anna makes a third baseline");
    };
    let diff = a.compare_baselines(first, second).unwrap_or_default();
    let kinds: Vec<_> = diff.iter().map(|d| (d.id, d.kind)).collect();
    t.check(
        kinds
            == [
                (budget, Kind::Changed),
                (order, Kind::Changed),
                (diary, Kind::Changed),
                (later, Kind::Added),
            ]
            && diff[0].parts == [Part::Text, Part::Name]
            && diff[1].parts.len() == 3,
        "comparing two baselines names what was added and each change",
    );
    let his = b.compare_baselines(first, 0).unwrap_or_default();
    t.check(
        his.iter().all(|d| {
            d.id != diary
                && d.id != later
                && d.parts
                    .iter()
                    .all(|p| !matches!(p, Part::Link { key, .. } if key == "perche"))
        }) && his.iter().filter(|d| d.kind == Kind::Changed).count() == 2,
        "Bruno's comparison names neither the hidden documents nor the link to one",
    );
    // Who may not.
    let ro = a.delegate_read().map(Client::from_handle);
    let scoped = a.delegate_object(order, true).map(Client::from_handle);
    t.check(
        ro.is_ok_and(|mut c| {
            c.open_baseline(first).is_ok()
                && refused(&c.create_baseline("ro", false))
                && refused(&c.restore_baseline(first, &[(order, 3)]))
        }) && scoped.is_ok_and(|mut c| {
            refused(&c.baselines())
                && refused(&c.open_baseline(first))
                && refused(&c.create_baseline("scoped", false))
                && refused(&c.restore_baseline(first, &[(order, 3)]))
        }),
        "a read-only channel only looks; a one-document channel sees no baseline",
    );
    t.check(
        refused(&b.restore_baseline(first, &[(budget, 2), (order, 3)]))
            && a.restore_baseline(first, &[(budget, 1), (order, 3)])
                == Err(Failure::Service(E::Conflict))
            && refused(&a.restore_baseline(first, &[(order, 3), (later, 1)]))
            && a.read(order, 0).is_ok_and(|d| d.rev == 3)
            && a.read(budget, 0).is_ok_and(|d| d.rev == 2),
        "a restore beyond one's rights, stale or of something not in it changes nothing",
    );
    let _ = b.take_changes();
    let _ = a.note("", "torna all'offerta");
    t.check(
        a.restore_baseline(first, &[(budget, 2), (order, 3)])
            .is_ok()
            && a.read(budget, 0)
                .is_ok_and(|d| d.rev == 3 && d.text == "50000")
            && a.read(order, 0)
                .is_ok_and(|d| d.rev == 4 && d.text == "piastrelle")
            && a.read(budget, 2).is_ok_and(|d| d.text == "60000"),
        "both documents are back as new revisions; the ones between are kept",
    );
    let back = a.open_baseline(first).unwrap_or_default();
    t.check(
        back.iter()
            .all(|o| o.same == (o.id != diary) && (o.latest != o.rev || o.same)),
        "the baseline tells which of its documents still differ",
    );
    let told = b.take_changes();
    t.check(
        told.contains(&(budget, 3)) && told.contains(&(order, 4)),
        "their readers are told of each",
    );
    let source = format!("baseline:{first:016x}");
    t.check(
        super::stamps(&mut b, order)
            .last()
            .is_some_and(|s| s.0 == source && s.1 == "torna all'offerta"),
        "the new revision names the baseline and the reason",
    );
    // A governed document keeps its rule.
    t.check(
        a.govern(order, true).is_ok()
            && refused(&a.restore_baseline(second, &[(budget, 3), (order, 4)]))
            && a.read(budget, 0).is_ok_and(|d| d.rev == 3),
        "a document that requires approval is not restored directly, nor the others with it",
    );
}

pub fn baselines_again(t: &mut T, ctl: &Control) {
    let mut a = Client::from_handle(ctl.bind(ANNA, true).unwrap());
    let mut b = Client::from_handle(ctl.bind(BRUNO, true).unwrap());
    let ids = (
        named(&mut a, FIRST).map(|i| i.id),
        named(&mut a, SECOND).map(|i| i.id),
        find(&mut a, "Gara costi").map(|v| v.0),
        find(&mut a, "Gara ordine").map(|v| v.0),
    );
    let (Some(first), Some(second), Some(budget), Some(order)) = ids else {
        return t.check(false, "the baselines and documents are there after reboot");
    };
    t.check(
        a.as_of_baseline(first, budget) == Ok((1, "Gara budget".into(), Vec::new()))
            && a.as_of_baseline(second, budget) == Ok((2, "Gara costi".into(), Vec::new()))
            && a.as_of_baseline(second, order)
                .is_ok_and(|v| v.0 == 3 && v.2[0].rev == 2),
        "both baselines hold the same revisions, names and links after reboot",
    );
    let diff = a.compare_baselines(first, second).unwrap_or_default();
    t.check(
        diff.len() == 4 && diff[0].parts == [Part::Text, Part::Name],
        "and compare the same",
    );
    t.check(
        named(&mut b, PRIVATE).is_none() && named(&mut b, FIRST).is_some(),
        "and are hidden from the same persons",
    );
}

const CUT: &str = "Taglio";

pub fn hammer(ctl: &Control) {
    let mut a = Client::from_handle(ctl.bind(ANNA, true).unwrap());
    let Ok((id, mut rev)) = a.create(CUT, "0") else {
        println!("MBOS MODEL BASELINES-HAMMER FAIL: no document");
        return;
    };
    for n in 1u64.. {
        match a.write(id, rev, &format!("{n}")) {
            Ok(r) => rev = r,
            Err(_) => return,
        }
        if a.create_baseline(&format!("{CUT} {n}"), false).is_err() {
            return;
        }
        println!("MBOS COMMITTED {}", n);
    }
}

pub fn verify(t: &mut T, ctl: &Control) {
    let mut a = Client::from_handle(ctl.bind(ANNA, true).unwrap());
    let Some((id, _)) = find(&mut a, CUT) else {
        return t.check(false, "the document of the cut is there");
    };
    let mut cuts: Vec<(u64, BaselineInfo)> = a
        .baselines()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|b| Some((b.name.strip_prefix(CUT)?.trim().parse().ok()?, b)))
        .collect();
    cuts.sort_by_key(|c| c.0);
    let last = cuts.last().map_or(0, |c| c.0);
    println!("MBOS RECOVERED REVISION {}", last);
    t.check(
        cuts.iter().map(|c| c.0).eq(1..=last),
        "no recovered baseline is missing",
    );
    let everything = cuts.first().map_or(0, |c| c.1.objects);
    let mut exact = everything > 0;
    for (n, info) in &cuts {
        // Whole (as many objects as the first) and exact (the text written just before).
        let held = a.open_baseline(info.id).unwrap_or_default();
        let rev = held.iter().find(|o| o.id == id).map_or(0, |o| o.rev);
        exact &= info.objects == everything
            && held.len() == everything as usize
            && a.read(id, rev).is_ok_and(|d| d.text == format!("{n}"));
    }
    t.check(exact, "every baseline is whole and holds what was current");
}
