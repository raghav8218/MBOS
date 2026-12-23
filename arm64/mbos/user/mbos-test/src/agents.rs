//! Agents (ADR-0033) on a disk of their own: the real channel, a scripted agent and a
//! hostile one. The denial matrix: self-approval, widening a grant, reading what is hidden,
//! a stale approval, doing an effect twice. Then a reboot (`agents-again`) with an approved
//! effect that was interrupted after it was sent.
use alloc::format;
use alloc::vec::Vec;

use mbos_client::model::agent::What;
use mbos_client::model::governance::{Content, Draft};
use mbos_client::model::proto::{LoginReply, LoginRequest, Reply, Request};
use mbos_client::model::semantic::{Properties, Reference, Value};
use mbos_client::model::{Error as E, proto::Pending};
use mbos_client::outbox;
use mbos_client::{Asked, Client, Control, Failure};
use vibe_rt::fs;

use super::{ANNA, ANNA_PASSWORD, BRUNO, BRUNO_PASSWORD, T, find, refused};

const OUT: &str = "/data/outbox-test";

fn text(s: &str) -> Asked {
    Asked::Change(Draft {
        content: Some(Content::Text(s.into())),
        ..Draft::default()
    })
}

fn send(to: &str) -> Asked {
    Asked::Effect {
        to: to.into(),
        message: "pronto".into(),
    }
}

/// Preview, then propose exactly that.
fn propose(g: &mut Client, id: u64, base: u64, a: &Asked) -> Result<u64, Failure> {
    let (token, _) = g.agent_preview(id, base, a, "perché")?;
    g.agent_propose(id, base, a, "perché", token)
}

fn approve(k: &mut Client, id: u64, n: u64) -> Result<(), Failure> {
    let digest = k.review(id, n)?.digest;
    k.approve(id, n, digest)
}

fn waiting(c: &mut Client, id: u64) -> Vec<Pending> {
    let all = c.waiting().unwrap_or_default();
    all.into_iter().filter(|p| p.id == id).collect()
}

fn received() -> usize {
    fs::read_dir(OUT).map_or(0, |d| d.filter_map(|e| e.ok()).count())
}

fn agent(c: &mut Client, objects: &[(u64, bool)]) -> Option<(u32, Client)> {
    let n = c.grant_agent("Scriba", objects).ok()?;
    let h = c.delegate_agent(n).ok()?;
    Some((n, Client::from_handle(h)))
}

pub fn agents(t: &mut T, ctl: &Control) {
    let first = ctl.bind_login().ok().map(|(h, _notices)| {
        mbos_client::Login::from_handle(h).call(&LoginRequest::FirstAccount {
            name: "Anna".into(),
            password: ANNA_PASSWORD.into(),
        })
    });
    let mut a = Client::from_handle(ctl.bind_approver(ANNA).unwrap());
    let accounts =
        first == Some(Ok(LoginReply::Ok)) && a.add_account("Bruno", BRUNO_PASSWORD) == Ok(BRUNO);
    let mut b = Client::from_handle(ctl.bind_approver(BRUNO).unwrap());
    let made = (|| {
        let work = a.create("Lavoro", "uno").ok()?.0;
        let context = a.create("Contesto", "due").ok()?.0;
        let hidden = a.create("Diario", "segreto").ok()?.0;
        let live = |id| Value::Reference(Reference { id, revision: 0 });
        let links = Properties::from([
            ("diario".into(), live(hidden)),
            ("vedi".into(), live(context)),
        ]);
        a.write_properties(work, 1, links).ok()?;
        // Two follow the work: the agent may know of one.
        a.write_properties(context, 1, [("da".into(), live(work))].into())
            .ok()?;
        a.write_properties(hidden, 1, [("da".into(), live(work))].into())
            .ok()?;
        a.share(work, BRUNO, true).ok()?;
        Some((work, context, hidden))
    })();
    let Some((work, context, hidden)) = made else {
        return t.check(false, "documents to work on");
    };
    let his = b.create("Di Bruno", "").map_or(0, |v| v.0);
    t.check(
        accounts && his != 0,
        "Anna and Bruno, and documents to work on",
    );
    t.check(
        refused(&a.grant_agent("Scriba", &[(his, false)]))
            && refused(&a.grant_agent("Scriba", &[(9999, false)])),
        "a person cannot give an agent what they cannot read",
    );
    let Some((n, mut g)) = agent(&mut a, &[(work, true), (context, false)]) else {
        return t.check(false, "the agent gets its channel");
    };
    reading(t, &mut g, work, context, hidden);
    nothing_else(t, &mut a, &mut b, &mut g, n, work, his);
    proposing(t, &mut a, &mut b, &mut g, work, context);
    governed(t, &mut a, &mut b, &mut g, work);
    effects(t, &mut a, &mut g, work);
    let last = a.read(work, 0).map_or(0, |d| d.rev);
    let ended = propose(&mut g, work, last, &text("dopo")).is_ok() && a.end_agent(n).is_ok();
    t.check(
        ended
            && waiting(&mut a, work).is_empty()
            && refused(&g.read(work, 0))
            && refused(&g.agent_preview(work, last, &text("x"), ""))
            && refused(&a.delegate_agent(n)),
        "an ended grant leaves the agent nothing, and withdraws what waited",
    );
    interrupted(t, &mut a, work);
}

fn reading(t: &mut T, g: &mut Client, work: u64, context: u64, hidden: u64) {
    let ids = match g.call(&Request::List) {
        Ok(Reply::Listing(v)) => v.iter().map(|e| e.id).collect(),
        _ => Vec::new(),
    };
    t.check(
        ids.len() == 2 && ids.contains(&work) && ids.contains(&context),
        "the agent lists the two documents of its grant",
    );
    t.check(
        refused(&g.read(hidden, 0))
            && refused(&g.properties(hidden, 0))
            && refused(&g.impact(hidden))
            && refused(&g.read(9999, 0))
            && find(g, "Diario").is_none(),
        "a document it was not given is refused like one that does not exist",
    );
    t.check(
        g.properties(work, 0)
            .is_ok_and(|(_, p, _)| p.len() == 1 && p.contains_key("vedi"))
            && g.impact(work)
                .is_ok_and(|v| v.iter().all(|i| i.id == context) && v.len() == 1),
        "links to it are left out, and so is what it would be affected by",
    );
}

/// Everything an agent might try beside proposing.
fn nothing_else(
    t: &mut T,
    a: &mut Client,
    b: &mut Client,
    g: &mut Client,
    n: u32,
    work: u64,
    his: u64,
) {
    let set = |id| Request::Set {
        id,
        field: mbos_client::model::store::Field::Name("mio".into()),
    };
    let denied = |r: Result<Reply, Failure>| r == Err(Failure::Service(E::Denied));
    let direct = refused(&g.write(work, 2, "x"))
        && refused(&g.create("mio", ""))
        && refused(&g.write_properties(work, 2, Properties::new()))
        && denied(g.call(&set(work)))
        && denied(g.call(&Request::Restore {
            id: work,
            base: 2,
            rev: 1,
        }))
        && refused(&g.propose(
            work,
            2,
            Draft {
                name: Some("mio".into()),
                ..Draft::default()
            },
        ));
    t.check(direct, "the agent changes nothing directly");
    let wider = refused(&g.grant_agent("altro", &[(his, true)]))
        && refused(&g.delegate_agent(n))
        && refused(&g.delegate())
        && refused(&g.delegate_read())
        && refused(&g.delegate_object(work, true))
        && refused(&g.share(work, BRUNO, true))
        && refused(&g.end_agent(n));
    t.check(wider, "it cannot widen its grant, hand it on or share");
    let other = refused(&g.accounts())
        && refused(&g.waiting())
        && refused(&g.audit())
        && refused(&g.agents())
        && refused(&g.effects())
        && refused(&g.govern(work, true))
        && refused(&g.export(&[]))
        && refused(&g.plan_import(b"x"))
        && refused(&g.create_baseline("mia", true))
        && denied(g.call(&Request::Usage))
        && refused(&g.change_password(ANNA_PASSWORD, "un'altra-password"));
    t.check(other, "nor use anything else a person has");
    t.check(
        refused(&b.delegate_agent(n))
            && refused(&b.end_agent(n))
            && b.agents().is_ok_and(|v| v.is_empty())
            && a.agents().is_ok_and(|v| v.len() == 1 && v[0].agent == n),
        "another person can neither use, end nor see it",
    );
}

fn proposing(t: &mut T, a: &mut Client, b: &mut Client, g: &mut Client, work: u64, context: u64) {
    let conflict = Err(Failure::Service(E::Conflict));
    t.check(
        refused(&g.agent_preview(context, 2, &text("x"), "")),
        "what it may only read it may not propose on",
    );
    let Ok((token, affects)) = g.agent_preview(work, 2, &text("dall'agente"), "perché") else {
        return t.check(false, "the agent previews");
    };
    t.check(
        affects.len() == 1 && waiting(a, work).is_empty(),
        "a preview says what would be affected, and proposes nothing",
    );
    let swapped = g.agent_propose(work, 2, &text("altro"), "perché", token) == conflict
        && g.agent_propose(work, 2, &text("dall'agente"), "altra", token) == conflict;
    let moved = b.create("Nel frattempo", "").is_ok()
        && g.agent_propose(work, 2, &text("dall'agente"), "perché", token) == conflict;
    t.check(
        swapped && moved && waiting(a, work).is_empty(),
        "only what was previewed, as things stand, can be proposed",
    );
    let Ok(n) = propose(g, work, 2, &text("dall'agente")) else {
        return t.check(false, "the agent proposes");
    };
    let w = waiting(a, work);
    t.check(
        w.first().is_some_and(|p| {
            p.agent == "Scriba" && p.by == ANNA && p.decide && p.reason == "perché"
        }) && a.read(work, 0).is_ok_and(|d| d.text == "uno"),
        "the proposal waits with agent and reason, and changes nothing",
    );
    let review = a.review(work, n);
    t.check(
        review
            .as_ref()
            .is_ok_and(|r| r.agent == "Scriba" && r.affects == 1 && r.impact.len() == 2),
        "the review says what the agent saw, and what it could not see",
    );
    let digest = review.map_or([0; 32], |r| r.digest);
    t.check(
        refused(&g.approve(work, n, digest))
            && refused(&g.refuse(work, n))
            && refused(&g.review(work, n)),
        "the agent cannot decide its own proposal, even with the right digest",
    );
    // The document changes first: the approval in hand does nothing.
    let changed = a.write(work, 2, "di Anna").is_ok();
    t.check(
        changed
            && a.approve(work, n, digest).is_err()
            && a.read(work, 0).is_ok_and(|d| d.text == "di Anna")
            && waiting(a, work).is_empty(),
        "a stale approval changes nothing",
    );
    let done = propose(g, work, 3, &text("dall'agente"));
    t.check(
        done.is_ok_and(|n| approve(a, work, n).is_ok() && a.approve(work, n, digest).is_err())
            && a.read(work, 0)
                .is_ok_and(|d| d.rev == 4 && d.text == "dall'agente"),
        "approved, it happens, once",
    );
    let kept = a.properties(work, 0);
    t.check(
        kept.is_ok_and(|(_, p, _)| p.contains_key("diario")),
        "links the agent could not see are kept",
    );
    let fields = Asked::Change(Draft {
        properties: Some([("nota".into(), Value::Text("x".into()))].into()),
        ..Draft::default()
    });
    let done = propose(g, work, 4, &fields);
    t.check(
        done.is_ok_and(|n| approve(a, work, n).is_ok())
            && a.properties(work, 0)
                .is_ok_and(|(_, p, _)| p.contains_key("diario") && p.contains_key("nota")),
        "also when it proposes the fields",
    );
}

/// Where another person must approve, the agent's own person is not another.
fn governed(t: &mut T, a: &mut Client, b: &mut Client, g: &mut Client, work: u64) {
    let base = a.read(work, 0).map_or(0, |d| d.rev);
    let on = a.govern(work, true).is_ok();
    let Ok(n) = propose(g, work, base, &text("governato")) else {
        return t.check(false, "the agent proposes on a governed document");
    };
    t.check(
        on && refused(&a.review(work, n))
            && refused(&a.approve(work, n, [0; 32]))
            && waiting(a, work).first().is_some_and(|p| !p.decide),
        "its person cannot approve it for them",
    );
    t.check(
        approve(b, work, n).is_ok() && a.read(work, 0).is_ok_and(|d| d.text == "governato"),
        "another person does",
    );
    let n = propose(g, work, base + 1, &text("no"));
    t.check(
        n.is_ok_and(|n| b.refuse(work, n).is_ok())
            && a.read(work, 0).is_ok_and(|d| d.rev == base + 1),
        "or refuses it",
    );
    // Ending governance: proposed by Anna, approved by Bruno.
    let _ = a.govern(work, false);
    let end = waiting(b, work).first().map(|p| p.number);
    t.check(
        end.is_some_and(|n| approve(b, work, n).is_ok()),
        "governance ends as before",
    );
    let steps = a.audit().map_or(Vec::new(), |v| v.0);
    let had = |what, who: &str, agent: &str| {
        steps
            .iter()
            .any(|s| s.id == work && s.what == what && s.who == who && s.agent == agent)
    };
    t.check(
        had(What::Proposed, "Anna", "Scriba")
            && had(What::Approved, "Anna", "Scriba")
            && had(What::Approved, "Bruno", "Scriba")
            && had(What::Refused, "Bruno", "Scriba")
            && had(What::Stale, "Anna", "Scriba")
            && had(What::Proposed, "Anna", "")
            && b.audit().is_ok_and(|(v, _)| v.iter().all(|s| s.id == work)),
        "the audit says who proposed, approved and refused, to who may change the document",
    );
}

fn effects(t: &mut T, a: &mut Client, g: &mut Client, work: u64) {
    let base = a.read(work, 0).map_or(0, |d| d.rev);
    let Ok(n) = propose(g, work, base, &send("fornitore")) else {
        return t.check(false, "the agent proposes to send something");
    };
    let before = a.effects().is_ok_and(|v| v.is_empty())
        && a.carry_out(work, n, |_| true) == Err(Failure::Service(E::NotFound));
    t.check(
        before && received() == 0,
        "nothing is sent before it is approved",
    );
    let approved = approve(a, work, n).is_ok();
    // Sent, and then the machine stops before it is recorded: it is tried again.
    let mut keys = Vec::new();
    let mut once = |c: &mut Client, record: bool| {
        c.carry_out(work, n, |e| {
            keys.push(e.key);
            outbox::receive(OUT, e).is_ok() && record
        })
    };
    let interrupted = once(a, false).is_err() && once(a, false).is_err();
    let again = once(a, true).is_ok();
    t.check(
        approved
            && interrupted
            && again
            && received() == 1
            && keys.windows(2).all(|w| w[0] == w[1]),
        "tried three times, it is received once",
    );
    t.check(
        a.carry_out(work, n, |_| true) == Err(Failure::Service(E::NotFound))
            && a.effects().is_ok_and(|v| v.is_empty()),
        "done, it is not done again",
    );
    // Approved, then the document changes: never sent.
    let n = propose(g, work, base, &send("fornitore")).unwrap_or(0);
    let mut sent = false;
    let stale = approve(a, work, n).is_ok()
        && a.write(work, base, "cambiato").is_ok()
        && a.carry_out(work, n, |_| {
            sent = true;
            true
        }) == Err(Failure::Service(E::Conflict));
    t.check(
        stale && !sent && received() == 1 && a.effects().is_ok_and(|v| v.is_empty()),
        "approved for a document that changed since, it is never sent",
    );
    t.check(
        refused(&g.agent_preview(work, base + 1, &send(""), ""))
            || g.agent_preview(work, base + 1, &send(""), "")
                == Err(Failure::Service(E::Malformed)),
        "an effect without a receiver is refused",
    );
}

/// Leaves an approved effect sent but not recorded, for `agents-again`.
fn interrupted(t: &mut T, a: &mut Client, work: u64) {
    let left = agent(a, &[(work, true)]).and_then(|(_, mut g)| {
        let base = a.read(work, 0).ok()?.rev;
        let n = propose(&mut g, work, base, &send("dopo il riavvio")).ok()?;
        approve(a, work, n).ok()?;
        let r = a.carry_out(work, n, |e| {
            let _ = outbox::receive(OUT, e);
            false
        });
        r.is_err().then_some(())
    });
    t.check(
        left.is_some() && received() == 2,
        "an effect is left unrecorded",
    );
}

pub fn agents_again(t: &mut T, ctl: &Control) {
    let mut a = Client::from_handle(ctl.bind_approver(ANNA).unwrap());
    let left = a.effects().unwrap_or_default();
    // A change of the document does not make what was sent unsent.
    let changed = left.iter().all(|e| {
        let base = a.read(e.id, 0).map_or(0, |d| d.rev);
        a.write(e.id, base, "dopo").is_ok()
    });
    let mut new = 0;
    let done = left.iter().all(|e| {
        a.carry_out(e.id, e.number, |e| match outbox::receive(OUT, e) {
            Ok(first) => {
                new += first as usize;
                true
            }
            Err(_) => false,
        })
        .is_ok()
    });
    t.check(
        left.len() == 1 && changed && done && new == 0 && received() == 2,
        "after a reboot and a change the effect is tried again, and received once",
    );
    let live = a.agents().unwrap_or_default();
    let states: Vec<bool> = live.iter().map(|a| a.ended).collect();
    t.check(
        states == [false, true],
        &format!("grants and their ends survive ({states:?})"),
    );
    let ended = live.iter().find(|a| a.ended).map_or(0, |a| a.agent);
    t.check(
        refused(&a.delegate_agent(ended)),
        "an ended one still gets no channel",
    );
}
