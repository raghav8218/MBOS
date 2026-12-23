//! Agents (ADR-0033): programs that act for a person inside a grant that person made.
//!
//! A grant names documents and, for each, whether the agent may propose changes of it. The
//! agent reads those documents and nothing else, previews what a change would affect, and
//! proposes: a change of a document, or an [`Effect`] outside the system. It decides
//! nothing. A person does, in Approvals, and never the agent's own person where the
//! document requires approval by another.
//!
//! An effect is carried out at least once and must happen once: it has a key that stays the
//! same however often it is tried, and is not started when the document it was approved for
//! has changed since.
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use crate::codec::{Reader, Writer};
use crate::governance::{Candidate, Proposal};
use crate::store::{Field, Store};
use crate::{Error, MAX_NAME};

/// Documents one grant names, and grants of one person that are in force.
pub const MAX_OBJECTS: usize = 64;
pub const MAX_LIVE: usize = 8;
/// Proposals of one agent that wait at once.
pub const MAX_WAITING: usize = 4;
/// Longest message of an effect.
pub const MAX_MESSAGE: usize = 4096;

/// A grant, by its number (1..).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agent {
    /// The person it acts for.
    pub by: u32,
    pub name: String,
    /// What it may read, and whether it may propose changes of it.
    pub objects: BTreeMap<u64, bool>,
    pub ended: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    /// Approved, not started.
    Approved = 1,
    /// The key was given out: the receiver may have it or not. Tried again until done,
    /// whatever becomes of the document.
    Started = 2,
    Done = 3,
    /// Never started: the document had changed.
    Stale = 4,
}

impl State {
    pub(crate) fn decode(v: u8) -> Result<State, Error> {
        [State::Approved, State::Started, State::Done, State::Stale]
            .into_iter()
            .find(|s| *s as u8 == v)
            .ok_or(Error::Malformed)
    }
}

/// An approved effect outside the system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Effect {
    /// The document and revision it is about, and its proposal's number there.
    pub id: u64,
    pub base: u64,
    pub number: u64,
    pub by: u32,
    pub agent: u32,
    pub approver: u32,
    /// The receiver, and what it gets.
    pub to: String,
    pub message: String,
    /// The same every time it is tried, another for every other approval.
    pub key: [u8; 16],
    pub state: State,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum What {
    Proposed = 1,
    Approved = 2,
    Refused = 3,
    /// By who proposed it, or because the agent's grant ended or it was replaced.
    Withdrawn = 4,
    /// The document changed first: it can no longer be approved, or carried out.
    Stale = 5,
    /// The effect began to be carried out.
    Started = 6,
    Done = 7,
}

impl What {
    pub const ALL: [What; 7] = [
        What::Proposed,
        What::Approved,
        What::Refused,
        What::Withdrawn,
        What::Stale,
        What::Started,
        What::Done,
    ];
}

/// One step in the life of a proposal: a view of the journal, like every other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// 0: no clock.
    pub time: u64,
    pub number: u64,
    pub what: What,
    /// The person who did it (for an agent's proposal, the person it acts for).
    pub who: u32,
    /// The agent that proposed it (0: a person did).
    pub agent: u32,
    pub reason: String,
}

/// The receiver and message of an effect.
pub fn valid(to: &str, message: &str) -> bool {
    crate::store::valid_name(to)
        && !message.trim().is_empty()
        && message.len() <= MAX_MESSAGE
        && !message.chars().any(|c| c.is_control() && c != '\n')
}

/// The key of the effect approved as `proposal` when the journal's head was `head`. The head
/// covers all that came before, so a journal restored from a backup or copied to another
/// installation does not give it again to something else.
pub(crate) fn key(head: &[u8; 32], proposal: u64) -> [u8; 16] {
    let mut w = Writer::default();
    w.0.extend(b"effect");
    w.0.extend(head);
    w.u64(proposal);
    let d = crate::bundle::seal(&w.0);
    core::array::from_fn(|i| d[i])
}

pub(crate) fn encode_grants(v: &[(u64, bool)], w: &mut Writer) {
    w.u32(v.len() as u32);
    for (id, propose) in v {
        w.u64(*id).u8(*propose as u8);
    }
}

pub(crate) fn decode_grants(r: &mut Reader) -> Result<Vec<(u64, bool)>, Error> {
    let n = r.u32()? as usize;
    if n > MAX_OBJECTS {
        return Err(Error::Malformed);
    }
    let one = |r: &mut Reader| {
        let id = r.u64()?;
        match r.u8()? {
            0 => Ok((id, false)),
            1 => Ok((id, true)),
            _ => Err(Error::Malformed),
        }
    };
    (0..n).map(|_| one(r)).collect()
}

impl Store {
    /// Whether agent `agent` may read `id` (`propose`: propose changes of it) now: its grant
    /// is in force and names it, and its person still may.
    pub fn agent_can(&self, agent: u32, id: u64, propose: bool) -> bool {
        self.agents.get(&agent).is_some_and(|a| {
            !a.ended
                && a.objects.get(&id).is_some_and(|p| *p || !propose)
                && self.allowed(a.by, id, propose)
        })
    }

    pub(crate) fn check_grant(
        &self,
        by: u32,
        agent: u32,
        name: &str,
        objects: &[(u64, bool)],
    ) -> Result<(), Error> {
        let mine = self.agents.values().filter(|a| a.by == by && !a.ended);
        if agent != self.agents.len() as u32 + 1
            || !crate::store::valid_name(name)
            || name.len() > MAX_NAME / 2
            || objects.is_empty()
            || objects.len() > MAX_OBJECTS
            || !objects.windows(2).all(|w| w[0].0 < w[1].0)
        {
            return Err(Error::Malformed);
        }
        if mine.count() >= MAX_LIVE {
            return Err(Error::Exhausted);
        }
        // Never more than the person has; and only a person with an account answers for it.
        let given = |(id, propose): &(u64, bool)| self.allowed(by, *id, *propose);
        if !self.acl.enforced() || !objects.iter().all(given) {
            return Err(Error::Denied);
        }
        Ok(())
    }

    /// Records a step of the proposals of `id`.
    pub(crate) fn step(&mut self, id: u64, step: Step) {
        self.audit.entry(id).or_default().push(step);
    }

    /// Drops the proposals on `id` made for a revision that is no longer the current one.
    pub(crate) fn drop_stale(&mut self, id: u64, by: u32, time: u64) {
        let now = self.get(id).map_or(0, |o| o.revision());
        let old: Vec<u64> = self
            .governance
            .pending
            .iter()
            .filter(|(_, p)| p.id == id && p.base != 0 && p.base != now)
            .map(|(n, _)| *n)
            .collect();
        for n in old {
            self.close(n, What::Stale, by, time);
        }
    }

    /// Drops the changes agents proposed of the very part a person has just set.
    pub(crate) fn drop_set(&mut self, id: u64, field: &Field, by: u32, time: u64) {
        let sets = |p: &Proposal| match &p.candidate {
            Candidate::Edit(d) => match field {
                Field::Name(_) => d.name.is_some(),
                Field::Collection(_) => d.collection.is_some(),
                Field::Trashed(_) => d.trashed.is_some(),
            },
            _ => false,
        };
        let all = self.governance.pending.iter();
        let old = all.filter(|(_, p)| p.id == id && p.agent != 0 && sets(p));
        for n in old.map(|(n, _)| *n).collect::<Vec<_>>() {
            self.close(n, What::Stale, by, time);
        }
    }

    /// The end of governance of `id`: what persons proposed no longer needs approval. What
    /// agents proposed always does.
    pub(crate) fn withdraw_persons(&mut self, id: u64, by: u32, time: u64) {
        let all = self.governance.pending.iter();
        let theirs = all.filter(|(_, p)| p.id == id && p.agent == 0);
        for n in theirs.map(|(n, _)| *n).collect::<Vec<_>>() {
            self.close(n, What::Withdrawn, by, time);
        }
    }

    /// Takes proposal `proposal` out, recording why.
    pub(crate) fn close(&mut self, proposal: u64, what: What, who: u32, time: u64) {
        if let Some(p) = self.governance.pending.remove(&proposal) {
            self.step(
                p.id,
                Step {
                    time,
                    number: p.number,
                    what,
                    who,
                    agent: p.agent,
                    reason: String::new(),
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SYSTEM;
    use crate::acl::FIRST_PRINCIPAL;
    use crate::governance::{Content, Draft};
    use crate::journal::{frame, replay};
    use crate::store::{Change, Record};

    const ANNA: u32 = FIRST_PRINCIPAL;
    const BRUNO: u32 = FIRST_PRINCIPAL + 1;

    #[derive(Default)]
    struct J {
        store: Store,
        bytes: Vec<u8>,
        head: [u8; 32],
    }

    impl J {
        fn go(&mut self, by: u32, change: Change) -> Result<(u64, u64), Error> {
            let r = Record {
                stamp: None,
                principal: by,
                change,
            };
            let done = self.store.apply(r.clone())?;
            let (f, h) = frame(&self.head, &r);
            self.bytes.extend(f);
            self.head = h;
            assert_eq!(replay(&self.bytes).unwrap().store, self.store);
            Ok(done)
        }
        fn propose(&mut self, agent: u32, id: u64, c: Candidate) -> Result<u64, Error> {
            let base = self.store.get(id).map_or(1, |o| o.revision());
            self.propose_on(agent, id, base, c)
        }
        fn propose_on(
            &mut self,
            agent: u32,
            id: u64,
            base: u64,
            c: Candidate,
        ) -> Result<u64, Error> {
            let change = Change::AgentPropose {
                agent,
                id,
                base,
                candidate: c,
                reason: "why".into(),
                seen: [1; 32],
                affects: 2,
            };
            self.go(ANNA, change)?;
            Ok(self.store.governance.last)
        }
        fn decide(&mut self, by: u32, proposal: u64, approve: bool) -> Result<(u64, u64), Error> {
            let baseline = self.head;
            self.go(
                by,
                Change::Decide {
                    proposal,
                    approve,
                    baseline,
                },
            )
        }
        fn steps(&self, id: u64) -> Vec<(u64, What, u32, u32)> {
            let all = self.store.audit[&id].iter();
            all.map(|s| (s.number, s.what, s.who, s.agent)).collect()
        }
        fn write(&mut self, id: u64, text: &str) {
            let base = self.store.get(id).unwrap().revision();
            let text = text.into();
            let change = Change::Revise {
                id,
                base,
                text,
                restored_from: 0,
            };
            self.go(ANNA, change).unwrap();
        }
    }

    fn edit(text: &str) -> Candidate {
        Candidate::Edit(Draft {
            content: Some(Content::Text(text.into())),
            ..Draft::default()
        })
    }
    fn effect(to: &str) -> Candidate {
        Candidate::Effect {
            to: to.into(),
            message: "ready".into(),
        }
    }

    /// Anna's documents 1 and 2 (Bruno may edit 1) and Bruno's 3; agent 1 may propose on 1
    /// and read 2.
    fn world() -> J {
        let mut j = J::default();
        j.go(SYSTEM, Change::Instance { id: [9; 16] }).unwrap();
        for (p, name) in [(ANNA, "Anna"), (BRUNO, "Bruno")] {
            let change = Change::Account {
                principal: p,
                name: name.into(),
                admin: p == ANNA,
                salt: [1; 16],
                iterations: 1,
                hash: [2; 32],
            };
            j.go(if p == ANNA { SYSTEM } else { ANNA }, change).unwrap();
        }
        for (id, by) in [(1, ANNA), (2, ANNA), (3, BRUNO)] {
            let change = Change::Create {
                id,
                name: "Doc".into(),
                text: "v1".into(),
            };
            j.go(by, change).unwrap();
        }
        let share = Change::Share {
            id: 1,
            to: BRUNO,
            edit: true,
        };
        j.go(ANNA, share).unwrap();
        j.go(ANNA, grant(1, &[(1, true), (2, false)])).unwrap();
        j
    }

    fn grant(agent: u32, objects: &[(u64, bool)]) -> Change {
        Change::Agent {
            agent,
            name: "Scribe".into(),
            objects: objects.into(),
        }
    }

    #[test]
    fn a_grant_is_never_more_than_the_person_has() {
        let mut j = world();
        for (objects, e) in [
            (&[(3, false)][..], Error::Denied),
            (&[(99, false)], Error::Denied),
            (&[], Error::Malformed),
            (&[(2, true), (1, true)], Error::Malformed),
        ] {
            assert_eq!(j.go(ANNA, grant(2, objects)), Err(e));
        }
        assert_eq!(j.go(ANNA, grant(3, &[(1, true)])), Err(Error::Malformed));
        let s = &j.store;
        assert!(s.agent_can(1, 1, true) && s.agent_can(1, 2, false));
        assert!(!s.agent_can(1, 2, true) && !s.agent_can(1, 3, false) && !s.agent_can(2, 1, false));
        // Bruno cannot end or use Anna's agent.
        let end = Change::AgentEnd { agent: 1 };
        assert_eq!(j.go(BRUNO, end.clone()), Err(Error::Denied));
        assert_eq!(j.propose(1, 2, edit("x")), Err(Error::Denied), "read only");
        assert_eq!(
            j.propose(1, 3, edit("x")),
            Err(Error::Denied),
            "not granted"
        );
        // Ended: nothing any more, and what waited is withdrawn.
        j.propose(1, 1, edit("v2")).unwrap();
        j.go(ANNA, end.clone()).unwrap();
        assert!(j.store.governance.pending.is_empty() && !j.store.agent_can(1, 1, false));
        assert_eq!(j.propose(1, 1, edit("v2")), Err(Error::Denied));
        assert_eq!(j.go(ANNA, end), Err(Error::Malformed));
        assert_eq!(
            j.steps(1),
            [(1, What::Proposed, ANNA, 1), (1, What::Withdrawn, ANNA, 1)]
        );
    }

    #[test]
    fn a_grant_ends_with_what_the_person_loses() {
        let mut j = world();
        let change = Change::Agent {
            agent: 2,
            name: "His".into(),
            objects: alloc::vec![(1, true)],
        };
        j.go(BRUNO, change).unwrap();
        assert!(j.store.agent_can(2, 1, true));
        j.go(ANNA, Change::Unshare { id: 1, to: BRUNO }).unwrap();
        assert!(!j.store.agent_can(2, 1, false));
    }

    #[test]
    fn who_decides_depends_on_the_document() {
        // Not governed: her own agent's proposal is Anna's to decide, or Bruno's.
        let mut j = world();
        let n = j.propose(1, 1, edit("v2")).unwrap();
        assert_eq!(j.store.get(1).unwrap().revision(), 1, "nothing changed yet");
        assert_eq!(j.decide(ANNA, n, true), Ok((1, 2)));
        let r = j.store.get(1).unwrap().latest().clone();
        assert_eq!((r.text.as_str(), r.principal), ("v2", ANNA));
        assert_eq!(r.approval.map(|a| (a.approver, a.agent)), Some((ANNA, 1)));
        // Governed: hers too, so another person decides. She cannot approve it herself.
        j.go(ANNA, Change::Govern { id: 1, on: true }).unwrap();
        let n = j.propose(1, 1, edit("v3")).unwrap();
        assert_eq!(j.decide(ANNA, n, true), Err(Error::Denied));
        assert_eq!(j.decide(BRUNO, n, true), Ok((1, 3)));
        assert_eq!(
            j.steps(1),
            [
                (1, What::Proposed, ANNA, 1),
                (1, What::Approved, ANNA, 1),
                (2, What::Proposed, ANNA, 1),
                (2, What::Approved, BRUNO, 1)
            ]
        );
    }

    #[test]
    fn a_change_leaves_older_proposals_behind() {
        let mut j = world();
        let n = j.propose(1, 1, edit("v2")).unwrap();
        j.propose(1, 1, effect("supplier")).unwrap();
        j.write(1, "mine");
        assert!(j.store.governance.pending.is_empty());
        assert_eq!(j.decide(ANNA, n, true), Err(Error::NotFound));
        assert_eq!(
            j.steps(1)[2..],
            [(1, What::Stale, ANNA, 1), (2, What::Stale, ANNA, 1)]
        );
        assert_eq!(j.propose_on(1, 1, 1, edit("v2")), Err(Error::Conflict));
        assert_eq!(j.store.get(1).unwrap().latest().text.as_str(), "mine");
    }

    #[test]
    fn an_agent_has_a_few_places_and_leaves_the_persons_alone() {
        let mut j = world();
        j.go(ANNA, Change::Govern { id: 1, on: true }).unwrap();
        let draft = Change::ProposeObject {
            id: 1,
            base: 1,
            candidate: edit("Anna's"),
            reason: "".into(),
            joins: true,
        };
        j.go(ANNA, draft.clone()).unwrap();
        j.propose(1, 1, edit("a")).unwrap();
        j.propose(1, 1, edit("b")).unwrap();
        assert_eq!(j.store.governance.pending.len(), 2, "its own is replaced");
        for i in 0..MAX_WAITING - 1 {
            j.propose(1, 1, effect(&alloc::format!("to {i}"))).unwrap();
        }
        assert_eq!(j.propose(1, 1, effect("more")), Err(Error::Exhausted));
        j.go(ANNA, draft).unwrap();
        let hers = j.store.governance.edit_of(1, ANNA).unwrap();
        assert_eq!((hers.agent, &hers.candidate), (0, &edit("Anna's")));
        // Neither path takes what belongs to the other.
        for c in [
            Candidate::End,
            Candidate::Restore {
                rev: 1,
                baseline: 0,
            },
        ] {
            assert_eq!(j.propose(1, 1, c), Err(Error::Malformed));
        }
        let forged = Change::ProposeObject {
            id: 1,
            base: 1,
            candidate: effect("supplier"),
            reason: "".into(),
            joins: false,
        };
        assert_eq!(j.go(ANNA, forged), Err(Error::Malformed));
    }

    #[test]
    fn an_effect_is_approved_once_and_done_once() {
        let mut j = world();
        let n = j.propose(1, 1, effect("supplier")).unwrap();
        j.decide(ANNA, n, true).unwrap();
        assert_eq!(j.store.get(1).unwrap().revision(), 1, "not a change");
        assert_eq!(j.store.effects[&n].state, State::Approved);
        assert_eq!(j.decide(ANNA, n, true), Err(Error::NotFound), "once");
        let outcome = |proposal, state| Change::Outcome { proposal, state };
        for no in [State::Approved, State::Done, State::Stale] {
            assert_eq!(j.go(ANNA, outcome(n, no)), Err(Error::Malformed));
        }
        j.go(ANNA, outcome(n, State::Started)).unwrap();
        // The receiver may have it: a change of the document does not make it unsent.
        j.write(1, "changed meanwhile");
        for no in [State::Approved, State::Started, State::Stale] {
            assert_eq!(j.go(ANNA, outcome(n, no)), Err(Error::Malformed));
        }
        j.go(ANNA, outcome(n, State::Done)).unwrap();
        for no in [State::Started, State::Done, State::Stale] {
            assert_eq!(j.go(ANNA, outcome(n, no)), Err(Error::Malformed), "once");
        }
        assert_eq!(j.steps(1).last(), Some(&(1, What::Done, ANNA, 1)));
        // Approved, then the document changed before it was started.
        let n = j.propose(1, 1, effect("supplier")).unwrap();
        j.decide(ANNA, n, true).unwrap();
        j.write(1, "changed");
        let started = outcome(n, State::Started);
        assert_eq!(j.go(ANNA, started), Err(Error::Malformed));
        j.go(ANNA, outcome(n, State::Stale)).unwrap();
        assert_eq!(j.store.effects[&n].state, State::Stale);
        for (to, message) in [("", "x"), ("a", " "), ("a\n", "x"), ("a", "\u{7}")] {
            assert!(!valid(to, message));
        }
    }

    #[test]
    fn a_restored_backup_does_not_give_a_key_again() {
        let mut j = world();
        let (backup, head) = (j.bytes.clone(), j.head);
        let n = j.propose(1, 1, effect("supplier")).unwrap();
        j.decide(ANNA, n, true).unwrap();
        let mut again = J {
            store: replay(&backup).unwrap().store,
            bytes: backup,
            head,
        };
        let m = again.propose(1, 1, effect("another")).unwrap();
        again.decide(ANNA, m, true).unwrap();
        assert_eq!(n, m);
        assert_ne!(j.store.effects[&n].key, again.store.effects[&m].key);
    }

    #[test]
    fn a_direct_rename_outdates_the_name_an_agent_proposed() {
        let mut j = world();
        let name = |n: &str| {
            Candidate::Edit(Draft {
                name: Some(n.into()),
                ..Draft::default()
            })
        };
        let field = Field::Name("a person's".into());
        let n = j.propose(1, 1, name("an agent's")).unwrap();
        j.go(ANNA, Change::Set { id: 1, field }).unwrap();
        assert_eq!(j.decide(ANNA, n, true), Err(Error::NotFound));
        assert_eq!(j.store.get(1).unwrap().name, "a person's");
        assert_eq!(j.steps(1).last(), Some(&(1, What::Stale, ANNA, 1)));
        j.propose(1, 1, edit("text")).unwrap();
        let field = Field::Collection("c".into());
        j.go(ANNA, Change::Set { id: 1, field }).unwrap();
        assert_eq!(j.store.governance.pending.len(), 1, "another part");
    }
}
