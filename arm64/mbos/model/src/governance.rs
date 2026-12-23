//! Mandatory governance (ADR-0028, ADR-0030): objects whose changes need another person's
//! approval, and the proposals waiting for it. Derived on replay, like every other view.
//!
//! A proposal holds one [`Candidate`] for the whole object: any of its content, fields,
//! type, definition, name, collection and trash state, applied together or not at all.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

use crate::codec::{Reader, Writer};
use crate::schema::{self, Schema};
use crate::semantic::{self, Properties, Reference};
use crate::{Error, MAX_NAME, MAX_TEXT};

/// Pending proposals one person may have, and in all.
pub const MAX_PER_PERSON: usize = 8;
pub const MAX_PENDING: usize = 64;
/// Most bytes of an encoded [`Draft`]: the largest text alone, so that every proposal fits
/// the journal's largest record.
pub const MAX_DRAFT: usize = MAX_TEXT + 12;

/// What an object holds: text, or a file of any kind (ADR-0024).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    Text(String),
    Bytes(Vec<u8>),
}

/// A change of any part of an object; `None` leaves that part as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    pub content: Option<Content>,
    /// Every field and link it will have.
    pub properties: Option<Properties>,
    /// The type it gets, or the revision of its type it moves to.
    pub binding: Option<Reference>,
    /// What it defines, becoming or being a type.
    pub schema: Option<Schema>,
    pub name: Option<String>,
    pub collection: Option<String>,
    pub trashed: Option<bool>,
}

impl Draft {
    pub(crate) fn encode(&self, w: &mut Writer) {
        let flags = [
            self.content.is_some(),
            self.properties.is_some(),
            self.binding.is_some(),
            self.schema.is_some(),
            self.name.is_some(),
            self.collection.is_some(),
            self.trashed.is_some(),
        ];
        let bits = |f: &[bool]| f.iter().rev().fold(0, |n, &b| n << 1 | b as u8);
        w.u8(bits(&flags));
        match &self.content {
            Some(Content::Text(t)) => {
                w.u8(1).str(t);
            }
            Some(Content::Bytes(b)) => {
                w.u8(2).bytes(b);
            }
            None => {}
        }
        if let Some(p) = &self.properties {
            semantic::encode(p, w);
        }
        if let Some(b) = &self.binding {
            w.u64(b.id).u64(b.revision);
        }
        if let Some(s) = &self.schema {
            schema::encode(s, w);
        }
        for s in [&self.name, &self.collection].into_iter().flatten() {
            w.str(s);
        }
        if let Some(t) = self.trashed {
            w.u8(t as u8);
        }
    }

    pub(crate) fn decode(r: &mut Reader) -> Result<Draft, Error> {
        let flags = r.u8()?;
        if flags & 0x80 != 0 {
            return Err(Error::Malformed);
        }
        let has = |i: u8| flags & 1 << i != 0;
        Ok(Draft {
            content: match has(0).then(|| r.u8()).transpose()? {
                None => None,
                Some(1) => Some(Content::Text(r.str(MAX_TEXT)?)),
                Some(2) => Some(Content::Bytes(r.bytes(MAX_TEXT)?.into())),
                Some(_) => return Err(Error::Malformed),
            },
            properties: has(1).then(|| semantic::decode(r)).transpose()?,
            binding: if has(2) {
                Some(Reference {
                    id: r.u64()?,
                    revision: r.u64()?,
                })
            } else {
                None
            },
            schema: has(3).then(|| schema::decode(r)).transpose()?,
            name: has(4).then(|| r.str(MAX_NAME)).transpose()?,
            collection: has(5).then(|| r.str(MAX_NAME)).transpose()?,
            trashed: match has(6).then(|| r.u8()).transpose()? {
                None => None,
                Some(0) => Some(false),
                Some(1) => Some(true),
                Some(_) => return Err(Error::Malformed),
            },
        })
    }

    /// This draft with `later` on top: a part `later` changes replaces this one's, except
    /// that of fields only those that differ from `current` do, so two edits made on the
    /// same revision keep each other's fields.
    pub fn then(self, later: Draft, current: &Properties) -> Draft {
        let properties = match (self.properties, later.properties) {
            (Some(mut mine), Some(theirs)) => {
                for (k, v) in &theirs {
                    if current.get(k) != Some(v) {
                        mine.insert(k.clone(), v.clone());
                    }
                }
                mine.retain(|k, _| theirs.contains_key(k) || !current.contains_key(k));
                Some(mine)
            }
            (mine, theirs) => theirs.or(mine),
        };
        Draft {
            content: later.content.or(self.content),
            properties,
            binding: later.binding.or(self.binding),
            schema: later.schema.or(self.schema),
            name: later.name.or(self.name),
            collection: later.collection.or(self.collection),
            trashed: later.trashed.or(self.trashed),
        }
    }
}

/// What a proposal would do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Candidate {
    /// Stop requiring approval.
    End,
    Edit(Draft),
    /// Repeat revision `rev` (from baseline `baseline`, 0: none) and leave the trash.
    Restore {
        rev: u64,
        baseline: u64,
    },
    /// Not a change: `message` sent to `to`, about the object as it is (ADR-0033). Only an
    /// agent proposes it.
    Effect {
        to: String,
        message: String,
    },
}

impl Candidate {
    pub fn encode(&self, w: &mut Writer) {
        match self {
            Candidate::End => {
                w.u8(0);
            }
            Candidate::Edit(d) => {
                w.u8(1);
                d.encode(w);
            }
            Candidate::Restore { rev, baseline } => {
                w.u8(2).u64(*rev).u64(*baseline);
            }
            Candidate::Effect { to, message } => {
                w.u8(3).str(to).str(message);
            }
        }
    }

    pub fn decode(r: &mut Reader) -> Result<Candidate, Error> {
        Ok(match r.u8()? {
            0 => Candidate::End,
            1 => Candidate::Edit(Draft::decode(r)?),
            2 => Candidate::Restore {
                rev: r.u64()?,
                baseline: r.u64()?,
            },
            3 => Candidate::Effect {
                to: r.str(MAX_NAME)?,
                message: r.str(crate::agent::MAX_MESSAGE)?,
            },
            _ => return Err(Error::Malformed),
        })
    }

    /// Bytes it takes in a record, and about as many in memory.
    pub fn size(&self) -> usize {
        let mut w = Writer::default();
        self.encode(&mut w);
        w.0.len()
    }
}

/// A change waiting for approval: `candidate` on top of revision `base` of `id` (0 for
/// [`Candidate::End`], which depends on no revision).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposal {
    pub id: u64,
    /// Its number among the proposals ever made on `id`: what persons see.
    pub number: u64,
    pub by: u32,
    pub base: u64,
    pub candidate: Candidate,
    pub reason: String,
    /// The agent that made it for `by` (0: the person did), and how many documents it was
    /// shown to affect.
    pub agent: u32,
    pub affects: u32,
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Governance {
    /// Objects that require approval.
    pub governed: BTreeSet<u64>,
    /// Pending proposals by their number in the journal, which is global: it is used in
    /// records only and never shown, since it would count other objects' proposals.
    pub pending: BTreeMap<u64, Proposal>,
    /// The global number of the last proposal recorded.
    pub last: u64,
    /// How many proposals each object has had.
    made: BTreeMap<u64, u64>,
}

impl Governance {
    pub fn is_governed(&self, id: u64) -> bool {
        self.governed.contains(&id)
    }

    /// Pending proposal `number` of object `id`, with its global number.
    pub fn find(&self, id: u64, number: u64) -> Option<(u64, &Proposal)> {
        self.pending
            .iter()
            .find(|(_, p)| p.id == id && p.number == number)
            .map(|(n, p)| (*n, p))
    }

    /// `by`'s pending edit of `id`, which the next one replaces.
    pub fn edit_of(&self, id: u64, by: u32) -> Option<&Proposal> {
        self.pending
            .values()
            .find(|p| p.id == id && p.by == by && p.agent == 0 && p.candidate != Candidate::End)
    }

    /// Adds a proposal; returns its number on its object.
    pub(crate) fn add(
        &mut self,
        id: u64,
        by: u32,
        base: u64,
        candidate: Candidate,
        reason: String,
    ) -> u64 {
        self.last += 1;
        let made = self.made.entry(id).or_default();
        *made += 1;
        let number = *made;
        let p = Proposal {
            id,
            number,
            by,
            base,
            candidate,
            reason,
            agent: 0,
            affects: 0,
        };
        self.pending.insert(self.last, p);
        number
    }

    /// The last proposal added.
    pub(crate) fn newest(&mut self) -> Option<&mut Proposal> {
        self.pending.get_mut(&self.last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acl::FIRST_PRINCIPAL;
    use crate::semantic::Value;
    use crate::store::{Change, Field, Record, Store};
    use crate::{Error, SYSTEM};

    const ANNA: u32 = FIRST_PRINCIPAL;
    const BRUNO: u32 = FIRST_PRINCIPAL + 1;
    const CARLA: u32 = FIRST_PRINCIPAL + 2;

    fn rec(principal: u32, change: Change) -> Record {
        Record {
            stamp: None,
            principal,
            change,
        }
    }

    fn account(principal: u32, name: &str, admin: bool) -> Change {
        Change::Account {
            principal,
            name: name.into(),
            admin,
            salt: [1; 16],
            iterations: 1,
            hash: [2; 32],
        }
    }

    /// Anna (administrator) owns "Contratto", shared for editing to Bruno and for reading
    /// to Carla.
    fn shared() -> (Store, u64) {
        let mut s = Store::default();
        s.apply(rec(SYSTEM, account(ANNA, "Anna", true))).unwrap();
        s.apply(rec(ANNA, account(BRUNO, "Bruno", false))).unwrap();
        s.apply(rec(ANNA, account(CARLA, "Carla", false))).unwrap();
        let id = s.next_id();
        s.apply(rec(
            ANNA,
            Change::Create {
                id,
                name: "Contratto".into(),
                text: "v1".into(),
            },
        ))
        .unwrap();
        for (to, edit) in [(BRUNO, true), (CARLA, false)] {
            s.apply(rec(ANNA, Change::Share { id, to, edit })).unwrap();
        }
        (s, id)
    }

    fn governed() -> (Store, u64) {
        let (mut s, id) = shared();
        s.apply(rec(ANNA, Change::Govern { id, on: true })).unwrap();
        (s, id)
    }

    fn propose(s: &mut Store, by: u32, id: u64, base: u64, text: &str) -> Result<u64, Error> {
        s.apply(rec(
            by,
            Change::Propose {
                id,
                base,
                text: text.into(),
                reason: "clausola 3".into(),
            },
        ))
        .map(|(_, n)| n)
    }

    fn decide(s: &mut Store, by: u32, proposal: u64, approve: bool) -> Result<(u64, u64), Error> {
        s.apply(rec(
            by,
            Change::Decide {
                proposal,
                approve,
                baseline: [7; 32],
            },
        ))
    }

    #[test]
    fn only_the_owner_governs_and_only_with_two_approvers() {
        let (mut s, id) = shared();
        let on = Change::Govern { id, on: true };
        assert_eq!(s.apply(rec(BRUNO, on.clone())), Err(Error::Denied));
        s.apply(rec(ANNA, Change::Unshare { id, to: BRUNO }))
            .unwrap();
        assert_eq!(
            s.apply(rec(ANNA, on.clone())),
            Err(Error::Denied),
            "a reader does not count: no one could approve"
        );
        s.apply(rec(
            ANNA,
            Change::Share {
                id,
                to: BRUNO,
                edit: true,
            },
        ))
        .unwrap();
        s.apply(rec(ANNA, on.clone())).unwrap();
        assert!(s.governance.is_governed(id));
        assert_eq!(s.apply(rec(ANNA, on)), Err(Error::Malformed), "already");
    }

    #[test]
    fn a_governed_document_refuses_every_direct_change_even_from_its_owner() {
        let (mut s, id) = governed();
        let base = 1;
        for (by, change) in [
            (
                ANNA,
                Change::Revise {
                    id,
                    base,
                    text: "x".into(),
                    restored_from: 0,
                },
            ),
            (
                BRUNO,
                Change::Revise {
                    id,
                    base,
                    text: "v1".into(),
                    restored_from: 1,
                },
            ),
            (
                ANNA,
                Change::Set {
                    id,
                    field: Field::Name("Altro".into()),
                },
            ),
            (
                ANNA,
                Change::Set {
                    id,
                    field: Field::Trashed(true),
                },
            ),
            (
                ANNA,
                Change::Set {
                    id,
                    field: Field::Collection("Casa".into()),
                },
            ),
            (
                ANNA,
                Change::Properties {
                    id,
                    base,
                    properties: Default::default(),
                },
            ),
            (
                ANNA,
                Change::Bytes {
                    id,
                    base,
                    name: "".into(),
                    data: alloc::vec![1],
                },
            ),
            (
                BRUNO,
                Change::ApprovedText {
                    id,
                    base,
                    text: "x".into(),
                    approver: ANNA,
                    reason: "r".into(),
                    baseline: [0; 32],
                },
            ),
            (ANNA, Change::Govern { id, on: false }),
        ] {
            assert_eq!(
                s.apply(rec(by, change.clone())),
                Err(Error::Denied),
                "{change:?}"
            );
        }
        assert_eq!(s.get(id).unwrap().revision(), 1);
    }

    #[test]
    fn another_approver_applies_a_proposal_attributed_to_its_proposer() {
        let (mut s, id) = governed();
        let n = propose(&mut s, BRUNO, id, 1, "v2").unwrap();
        assert_eq!(s.get(id).unwrap().revision(), 1, "nothing changes yet");
        assert_eq!(
            decide(&mut s, BRUNO, n, true),
            Err(Error::Denied),
            "no self-approval"
        );
        assert_eq!(
            decide(&mut s, CARLA, n, true),
            Err(Error::Denied),
            "a reader"
        );
        assert_eq!(decide(&mut s, ANNA, n, true), Ok((id, 2)));
        let o = s.get(id).unwrap();
        let r = o.latest();
        assert_eq!((r.text.as_str(), r.principal), ("v2", BRUNO));
        let a = r.approval.as_ref().unwrap();
        assert_eq!(
            (a.approver, a.reason.as_str(), a.baseline),
            (ANNA, "clausola 3", [7; 32])
        );
        assert!(s.governance.pending.is_empty(), "consumed");
        assert_eq!(decide(&mut s, ANNA, n, true), Err(Error::NotFound), "once");
        // The owner's own proposal needs Bruno.
        let n = propose(&mut s, ANNA, id, 2, "v3").unwrap();
        assert_eq!(decide(&mut s, ANNA, n, true), Err(Error::Denied));
        assert_eq!(decide(&mut s, BRUNO, n, true), Ok((id, 3)));
    }

    #[test]
    fn who_may_propose_and_which_proposals_are_well_formed() {
        let (mut s, id) = governed();
        assert_eq!(
            propose(&mut s, CARLA, id, 1, "x"),
            Err(Error::Denied),
            "a reader"
        );
        assert_eq!(
            propose(&mut s, BRUNO, id, 2, "x"),
            Err(Error::Conflict),
            "stale base"
        );
        assert_eq!(
            propose(&mut s, BRUNO, id, 0, "x"),
            Err(Error::Malformed),
            "end with text"
        );
        let (mut u, free) = shared();
        assert_eq!(
            propose(&mut u, BRUNO, free, 1, "x"),
            Err(Error::Malformed),
            "not governed"
        );
        for i in 0..MAX_PER_PERSON {
            propose(&mut s, BRUNO, id, 1, &alloc::format!("{i}")).unwrap();
        }
        assert_eq!(propose(&mut s, BRUNO, id, 1, "x"), Err(Error::Exhausted));
        assert!(propose(&mut s, ANNA, id, 1, "x").is_ok(), "per person");
    }

    #[test]
    fn approving_one_drops_the_proposals_it_made_stale() {
        let (mut s, id) = governed();
        let a = propose(&mut s, BRUNO, id, 1, "bruno").unwrap();
        let b = propose(&mut s, ANNA, id, 1, "anna").unwrap();
        decide(&mut s, ANNA, a, true).unwrap();
        assert!(!s.governance.pending.contains_key(&b));
        assert_eq!(decide(&mut s, BRUNO, b, true), Err(Error::NotFound));
    }

    #[test]
    fn refused_by_an_approver_or_withdrawn_by_its_proposer() {
        let (mut s, id) = governed();
        let n = propose(&mut s, BRUNO, id, 1, "v2").unwrap();
        assert_eq!(decide(&mut s, CARLA, n, false), Err(Error::Denied));
        decide(&mut s, BRUNO, n, false).unwrap();
        let n = propose(&mut s, BRUNO, id, 1, "v2").unwrap();
        decide(&mut s, ANNA, n, false).unwrap();
        assert!(s.governance.pending.is_empty());
        assert_eq!(s.get(id).unwrap().revision(), 1);
    }

    #[test]
    fn governance_ends_by_approval_or_when_too_few_approvers_remain() {
        let (mut s, id) = governed();
        let n = propose(&mut s, ANNA, id, 0, "").unwrap();
        let other = propose(&mut s, BRUNO, id, 1, "v2").unwrap();
        decide(&mut s, BRUNO, n, true).unwrap();
        assert!(!s.governance.is_governed(id));
        assert!(
            !s.governance.pending.contains_key(&other),
            "dropped with it"
        );
        // An approver's edit share stays while it is needed ...
        s.apply(rec(ANNA, Change::Govern { id, on: true })).unwrap();
        for change in [
            Change::Unshare { id, to: BRUNO },
            Change::Share {
                id,
                to: BRUNO,
                edit: false,
            },
        ] {
            assert_eq!(s.apply(rec(ANNA, change)), Err(Error::Denied));
        }
        s.apply(rec(ANNA, Change::Unshare { id, to: CARLA }))
            .unwrap();
        // ... and an administrator who disables the other approver cannot end it alone.
        s.apply(rec(ANNA, Change::Disable { principal: BRUNO }))
            .unwrap();
        assert_eq!(
            s.apply(rec(BRUNO, Change::Govern { id, on: false })),
            Err(Error::Denied)
        );
        assert_eq!(
            s.apply(rec(ANNA, Change::Govern { id, on: false })),
            Err(Error::Denied),
            "not alone by who disabled the other approver (ADR-0031)"
        );
        // Unsharing the disabled person does not hide what was done ...
        assert_eq!(
            s.apply(rec(ANNA, Change::Unshare { id, to: BRUNO })),
            Err(Error::Denied)
        );
        // ... with another approver, ending it is again a decision of two.
        let share = Change::Share {
            id,
            to: CARLA,
            edit: true,
        };
        s.apply(rec(ANNA, share)).unwrap();
        propose(&mut s, ANNA, id, 0, "").unwrap();
        let n = s.governance.last;
        assert_eq!(decide(&mut s, ANNA, n, true), Err(Error::Denied));
        decide(&mut s, CARLA, n, true).unwrap();
        assert!(!s.governance.is_governed(id));
    }

    #[test]
    fn a_proposer_who_lost_the_edit_share_is_not_applied() {
        let (mut s, id) = governed();
        s.apply(rec(
            ANNA,
            Change::Share {
                id,
                to: CARLA,
                edit: true,
            },
        ))
        .unwrap();
        let n = propose(&mut s, CARLA, id, 1, "carla").unwrap();
        s.apply(rec(
            ANNA,
            Change::Share {
                id,
                to: CARLA,
                edit: false,
            },
        ))
        .unwrap();
        assert_eq!(decide(&mut s, ANNA, n, true), Err(Error::Denied));
    }

    #[test]
    fn records_round_trip_and_replay_rebuilds_the_same_view() {
        let (mut s, id) = governed();
        let n = propose(&mut s, BRUNO, id, 1, "v2").unwrap();
        propose(&mut s, ANNA, id, 1, "anna").unwrap();
        for c in [
            Change::Govern { id, on: true },
            Change::Govern { id, on: false },
            Change::Propose {
                id,
                base: 0,
                text: "".into(),
                reason: "".into(),
            },
            Change::Decide {
                proposal: n,
                approve: true,
                baseline: [3; 32],
            },
        ] {
            let r = rec(BRUNO, c);
            assert_eq!(Record::decode(&r.encode()), Ok(r));
        }
        assert_eq!(s.governance.pending.len(), 2);
        assert_eq!(s.governance.last, n + 1);
    }

    #[test]
    fn a_disabled_owner_does_not_freeze_the_document() {
        let mut s = Store::default();
        s.apply(rec(SYSTEM, account(ANNA, "Anna", true))).unwrap();
        s.apply(rec(ANNA, account(BRUNO, "Bruno", false))).unwrap();
        s.apply(rec(ANNA, account(CARLA, "Carla", false))).unwrap();
        let id = s.next_id();
        let create = Change::Create {
            id,
            name: "Diario".into(),
            text: "v1".into(),
        };
        s.apply(rec(BRUNO, create)).unwrap();
        s.apply(rec(
            BRUNO,
            Change::Share {
                id,
                to: CARLA,
                edit: true,
            },
        ))
        .unwrap();
        s.apply(rec(BRUNO, Change::Govern { id, on: true }))
            .unwrap();
        s.apply(rec(ANNA, Change::Disable { principal: BRUNO }))
            .unwrap();
        let off = Change::Govern { id, on: false };
        assert_eq!(
            s.apply(rec(ANNA, off.clone())),
            Err(Error::Denied),
            "not an approver"
        );
        s.apply(rec(CARLA, off)).unwrap();
        assert!(!s.governance.is_governed(id), "the last approver ends it");
    }

    #[test]
    fn an_approval_is_charged_like_the_revision_it_makes() {
        let (mut s, id) = shared();
        let big: crate::semantic::Properties = (0..30)
            .map(|i| {
                (
                    alloc::format!("k{i}"),
                    crate::semantic::Value::Text("x".repeat(1000)),
                )
            })
            .collect();
        s.apply(rec(
            ANNA,
            Change::Properties {
                id,
                base: 1,
                properties: big,
            },
        ))
        .unwrap();
        s.apply(rec(ANNA, Change::Govern { id, on: true })).unwrap();
        let n = propose(&mut s, BRUNO, id, 2, "v1").unwrap();
        let before = s.projected();
        decide(&mut s, ANNA, n, true).unwrap();
        assert!(
            s.projected() - before > 30_000,
            "the copied fields are charged"
        );
    }

    fn propose_object(
        s: &mut Store,
        by: u32,
        id: u64,
        base: u64,
        candidate: Candidate,
    ) -> Result<u64, Error> {
        s.apply(rec(
            by,
            Change::ProposeObject {
                id,
                base,
                candidate,
                reason: "tutto insieme".into(),
                joins: false,
            },
        ))
        .map(|(_, n)| n)
    }

    fn fields(pairs: &[(&str, Value)]) -> Properties {
        pairs
            .iter()
            .map(|(k, v)| ((*k).into(), v.clone()))
            .collect()
    }

    /// Everything of the object at once, but its type.
    fn whole() -> Draft {
        Draft {
            content: Some(Content::Bytes(alloc::vec![0, 0xff, 1])),
            properties: Some(fields(&[("costo", Value::Integer(7))])),
            name: Some("Contratto firmato".into()),
            collection: Some("Casa".into()),
            trashed: Some(true),
            ..Draft::default()
        }
    }

    /// Edits made one after the other are one proposal, and the journal holds each once: a
    /// large text is not written again with every small change (finding A5).
    #[test]
    fn joined_edits_record_only_what_they_add() {
        let (mut s, id) = governed();
        let ask = |s: &mut Store, candidate: Candidate, reason: &str| {
            let r = rec(
                BRUNO,
                Change::ProposeObject {
                    id,
                    base: 1,
                    candidate,
                    reason: reason.into(),
                    joins: true,
                },
            );
            let size = r.encode().len();
            s.apply(r).map(|_| size)
        };
        let edit = Candidate::Edit;
        let text = Draft {
            content: Some(Content::Text("x".repeat(MAX_TEXT - 100))),
            ..Draft::default()
        };
        ask(&mut s, edit(text.clone()), "perch\u{e9}").unwrap();
        let before = s.projected();
        for i in 0..64 {
            let name = Some(alloc::format!("Nome {i}"));
            let d = Draft {
                name,
                ..Draft::default()
            };
            assert!(ask(&mut s, edit(d), "").unwrap() < 100);
        }
        assert!(s.projected() - before < 64 * 1024);
        assert_eq!(s.governance.pending.len(), 1);
        let p = s.governance.edit_of(id, BRUNO).unwrap().clone();
        let all = Draft {
            name: Some("Nome 63".into()),
            ..text
        };
        assert_eq!((p.candidate, p.number), (edit(all), 65));
        assert_eq!(p.reason, "perch\u{e9}", "kept");
        // Nothing asked, and a restore: the waiting edit is not lost.
        let kept = s.governance.clone();
        assert_eq!(
            ask(&mut s, edit(Draft::default()), ""),
            Err(Error::Malformed)
        );
        let back = Candidate::Restore {
            rev: 1,
            baseline: 0,
        };
        assert_eq!(ask(&mut s, back.clone(), ""), Err(Error::Conflict));
        assert_eq!(s.governance, kept);
        // The other way round too.
        decide(&mut s, BRUNO, kept.last, false).unwrap();
        ask(&mut s, back.clone(), "").unwrap();
        let d = Draft {
            name: Some("Altro".into()),
            ..Draft::default()
        };
        assert_eq!(ask(&mut s, edit(d), ""), Err(Error::Conflict));
        assert_eq!(s.governance.edit_of(id, BRUNO).unwrap().candidate, back);
    }

    #[test]
    fn one_approval_applies_every_part_together_in_one_revision() {
        let (mut s, id) = governed();
        propose_object(&mut s, BRUNO, id, 1, Candidate::Edit(whole())).unwrap();
        assert_eq!(
            (
                s.get(id).unwrap().name.as_str(),
                s.get(id).unwrap().revision()
            ),
            ("Contratto", 1),
            "nothing changes yet"
        );
        let global = s.governance.last;
        assert_eq!(decide(&mut s, ANNA, global, true), Ok((id, 2)));
        let o = s.get(id).unwrap();
        assert_eq!(
            (o.name.as_str(), o.collection.as_str(), o.trashed),
            ("Contratto firmato", "Casa", true)
        );
        assert_eq!(o.names.len(), 2);
        let r = o.latest();
        assert_eq!(r.data.as_deref(), Some(&alloc::vec![0, 0xff, 1]));
        assert_eq!((r.text.as_str(), r.properties.len()), ("", 1));
        assert_eq!(
            (r.principal, r.approval.as_ref().unwrap().approver),
            (BRUNO, ANNA)
        );
    }

    #[test]
    fn a_candidate_wrong_in_any_part_is_refused_whole() {
        let (mut s, id) = governed();
        let edit = |f: fn(&mut Draft)| {
            let mut d = whole();
            f(&mut d);
            Candidate::Edit(d)
        };
        let to = |id, revision| Reference { id, revision };
        let missing = fields(&[("a", Value::Reference(to(99, 0)))]);
        let mut dangling = whole();
        dangling.properties = Some(missing);
        for (candidate, want) in [
            (Candidate::Edit(Draft::default()), Error::Malformed),
            (edit(|d| d.name = Some(" ".into())), Error::Malformed),
            (
                edit(|d| d.collection = Some("a\nb".into())),
                Error::Malformed,
            ),
            (Candidate::Edit(dangling), Error::NotFound),
            (
                edit(|d| d.binding = Some(Reference { id: 1, revision: 1 })),
                Error::Malformed,
            ),
            (
                edit(|d| d.schema = Some(Schema::from([("x".into(), rule())]))),
                Error::Malformed,
            ),
            (
                Candidate::Restore {
                    rev: 9,
                    baseline: 0,
                },
                Error::NotFound,
            ),
            (
                Candidate::Restore {
                    rev: 1,
                    baseline: 5,
                },
                Error::Denied,
            ),
            (Candidate::End, Error::Malformed),
        ] {
            assert_eq!(
                propose_object(&mut s, BRUNO, id, 1, candidate.clone()),
                Err(want),
                "{candidate:?}"
            );
        }
        assert_eq!(
            propose_object(&mut s, BRUNO, id, 2, Candidate::Edit(whole())),
            Err(Error::Conflict)
        );
        assert_eq!(
            propose_object(&mut s, CARLA, id, 1, Candidate::Edit(whole())),
            Err(Error::Denied)
        );
        assert!(s.governance.pending.is_empty());
    }

    fn rule() -> crate::schema::Rule {
        crate::schema::Rule {
            kind: crate::schema::Kind::Integer,
            required: true,
        }
    }

    #[test]
    fn a_type_with_its_fields_is_proposed_as_one_and_checked_again_when_applied() {
        let (mut s, id) = shared();
        let ty = s.next_id();
        let create = Change::Create {
            id: ty,
            name: "Contratto tipo".into(),
            text: "".into(),
        };
        s.apply(rec(ANNA, create)).unwrap();
        let schema = Schema::from([("costo".into(), rule())]);
        s.apply(rec(
            ANNA,
            Change::DefineSchema {
                id: ty,
                base: 1,
                schema,
            },
        ))
        .unwrap();
        s.apply(rec(ANNA, Change::Govern { id, on: true })).unwrap();
        let binding = Some(Reference {
            id: ty,
            revision: 2,
        });
        let bare = Draft {
            binding,
            ..Draft::default()
        };
        assert_eq!(
            propose_object(&mut s, BRUNO, id, 1, Candidate::Edit(bare.clone())),
            Err(Error::Malformed),
            "the required field is missing"
        );
        let typed = Draft {
            properties: Some(fields(&[("costo", Value::Integer(7))])),
            ..bare
        };
        propose_object(&mut s, BRUNO, id, 1, Candidate::Edit(typed)).unwrap();
        let n = s.governance.last;
        decide(&mut s, ANNA, n, true).unwrap();
        assert_eq!(s.get(id).unwrap().latest().binding, binding);
        // From then on the type holds for proposals too.
        let wrong = Draft {
            properties: Some(Properties::new()),
            ..Draft::default()
        };
        assert_eq!(
            propose_object(&mut s, BRUNO, id, 2, Candidate::Edit(wrong)),
            Err(Error::Malformed)
        );
    }

    #[test]
    fn a_proposed_restore_repeats_a_revision_and_leaves_the_trash() {
        let (mut s, id) = shared();
        let revise = Change::Revise {
            id,
            base: 1,
            text: "v2".into(),
            restored_from: 0,
        };
        s.apply(rec(ANNA, revise)).unwrap();
        s.apply(rec(
            ANNA,
            Change::Set {
                id,
                field: Field::Trashed(true),
            },
        ))
        .unwrap();
        s.apply(rec(ANNA, Change::Govern { id, on: true })).unwrap();
        let c = Candidate::Restore {
            rev: 1,
            baseline: 0,
        };
        propose_object(&mut s, ANNA, id, 2, c).unwrap();
        let n = s.governance.last;
        assert_eq!(decide(&mut s, BRUNO, n, true), Ok((id, 3)));
        let o = s.get(id).unwrap();
        assert_eq!(
            (
                o.latest().text.as_str(),
                o.latest().restored_from,
                o.trashed
            ),
            ("v1", 1, false)
        );
    }

    #[test]
    fn a_new_edit_replaces_ones_own_only_and_numbers_count_per_object() {
        let (mut s, id) = governed();
        let other = s.next_id();
        let create = Change::Create {
            id: other,
            name: "Altro".into(),
            text: "x".into(),
        };
        s.apply(rec(ANNA, create)).unwrap();
        s.apply(rec(
            ANNA,
            Change::Share {
                id: other,
                to: BRUNO,
                edit: true,
            },
        ))
        .unwrap();
        s.apply(rec(
            ANNA,
            Change::Govern {
                id: other,
                on: true,
            },
        ))
        .unwrap();
        let edit = |t: &str| {
            Candidate::Edit(Draft {
                content: Some(Content::Text(t.into())),
                ..Draft::default()
            })
        };
        for _ in 0..3 {
            propose_object(&mut s, ANNA, other, 1, edit("noise")).unwrap();
        }
        assert_eq!(propose_object(&mut s, BRUNO, id, 1, edit("one")), Ok(1));
        assert_eq!(propose_object(&mut s, ANNA, id, 1, edit("anna")), Ok(2));
        assert_eq!(propose_object(&mut s, BRUNO, id, 0, Candidate::End), Ok(3));
        assert_eq!(propose_object(&mut s, BRUNO, id, 1, edit("two")), Ok(4));
        let g = &s.governance;
        let left: Vec<u64> = g
            .pending
            .values()
            .filter(|p| p.id == id)
            .map(|p| p.number)
            .collect();
        assert_eq!(left, [2, 3, 4], "Bruno's first edit gave way to his second");
        assert!(g.find(id, 1).is_none() && g.find(other, 3).is_some());
        assert_eq!(g.find(id, 4).unwrap().1.candidate, edit("two"));
        // The limit counts what is left, and a replacement always fits.
        for _ in 0..2 * MAX_PER_PERSON {
            propose_object(&mut s, BRUNO, id, 1, edit("again")).unwrap();
        }
        assert_eq!(s.governance.pending.len(), 4);
    }

    #[test]
    fn a_second_edit_on_the_same_revision_keeps_the_first_ones_other_parts() {
        let int = Value::Integer;
        let current = fields(&[("a", int(1)), ("b", int(2)), ("c", int(3))]);
        let first = Draft {
            content: Some(Content::Text("t".into())),
            properties: Some(fields(&[("a", int(9)), ("c", int(3)), ("d", int(4))])),
            name: Some("n".into()),
            ..Draft::default()
        };
        let second = Draft {
            properties: Some(fields(&[("a", int(1)), ("b", int(2)), ("e", int(5))])),
            name: Some("m".into()),
            ..Draft::default()
        };
        let both = first.then(second, &current);
        assert_eq!(
            both.properties,
            Some(fields(&[("a", int(9)), ("d", int(4)), ("e", int(5))])),
            "a and d from the first, e from the second; b and c each removed once"
        );
        assert_eq!(both.name.as_deref(), Some("m"));
        assert_eq!(both.content, Some(Content::Text("t".into())));
    }

    #[test]
    fn the_largest_proposal_fits_the_largest_record_and_a_larger_one_is_refused() {
        let (mut s, id) = governed();
        let text = |n| {
            Candidate::Edit(Draft {
                content: Some(Content::Text("x".repeat(n))),
                ..Draft::default()
            })
        };
        // Every draft that is accepted, not only the one that is all text: a journal that
        // took a larger record would not open again.
        assert!(
            4 + crate::store::STAMP_BYTES + 256 + MAX_NAME + MAX_DRAFT < crate::journal::MAX_BODY
        );
        let largest = Record {
            stamp: Some(crate::store::Stamp {
                time: 1,
                anomaly: false,
                source: "s".repeat(MAX_NAME),
                reason: "r".repeat(MAX_NAME),
            }),
            principal: BRUNO,
            change: Change::ProposeObject {
                id,
                base: 1,
                candidate: text(MAX_TEXT),
                reason: "r".repeat(MAX_NAME),
                joins: true,
            },
        };
        assert!(largest.encode().len() <= crate::journal::MAX_BODY);
        assert_eq!(Record::decode(&largest.encode()).as_ref(), Ok(&largest));
        s.apply(largest).unwrap();
        let Candidate::Edit(mut d) = text(MAX_TEXT) else {
            unreachable!()
        };
        d.name = Some("n".repeat(MAX_NAME));
        assert_eq!(
            propose_object(&mut s, ANNA, id, 1, Candidate::Edit(d)),
            Err(Error::Malformed)
        );
    }

    #[test]
    fn object_proposals_round_trip_and_reject_cuts() {
        let typed = Draft {
            binding: Some(Reference { id: 3, revision: 2 }),
            schema: Some(Schema::from([("x".into(), rule())])),
            ..whole()
        };
        for candidate in [
            Candidate::End,
            Candidate::Edit(typed),
            Candidate::Edit(Draft::default()),
            Candidate::Restore {
                rev: 3,
                baseline: 8,
            },
        ] {
            let r = rec(
                BRUNO,
                Change::ProposeObject {
                    id: 1,
                    base: 2,
                    candidate,
                    reason: "".into(),
                    joins: true,
                },
            );
            let b = r.encode();
            for cut in 0..b.len() {
                assert_eq!(Record::decode(&b[..cut]), Err(Error::Malformed));
            }
            assert_eq!(Record::decode(&b), Ok(r));
        }
    }
}
