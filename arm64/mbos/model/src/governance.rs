//! Mandatory governance (ADR-0028): documents whose changes need another person's approval,
//! and the proposals waiting for it. Derived on replay, like every other view.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::String;

/// Pending proposals one person may have, and in all.
pub const MAX_PER_PERSON: usize = 8;
pub const MAX_PENDING: usize = 64;

/// A change waiting for approval. `base` 0 (and an empty text) proposes to stop requiring
/// approval; otherwise the text of the revision after `base`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposal {
    pub id: u64,
    pub by: u32,
    pub base: u64,
    pub text: Rc<String>,
    pub reason: String,
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Governance {
    /// Documents that require approval.
    pub governed: BTreeSet<u64>,
    /// Pending proposals by number (journal order, never reused).
    pub pending: BTreeMap<u64, Proposal>,
    /// The number of the last proposal recorded.
    pub last: u64,
}

impl Governance {
    pub fn is_governed(&self, id: u64) -> bool {
        self.governed.contains(&id)
    }

    /// Drops the proposals on `id` that `keep` refuses.
    pub(crate) fn drop_on(&mut self, id: u64, keep: impl Fn(&Proposal) -> bool) {
        self.pending.retain(|_, p| p.id != id || keep(p));
    }
}

/// The index (in characters) of the first character where `proposed` differs from
/// `current`, or `None` when they are equal: where a reviewer should start reading.
pub fn first_difference(current: &str, proposed: &str) -> Option<usize> {
    let mut a = current.chars();
    let mut b = proposed.chars();
    let mut i = 0;
    loop {
        match (a.next(), b.next()) {
            (None, None) => return None,
            (x, y) if x != y => return Some(i),
            _ => i += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acl::FIRST_PRINCIPAL;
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
        // ... and if an administrator disables the other approver, the owner may end it.
        s.apply(rec(ANNA, Change::Disable { principal: BRUNO }))
            .unwrap();
        assert_eq!(
            s.apply(rec(BRUNO, Change::Govern { id, on: false })),
            Err(Error::Denied)
        );
        s.apply(rec(ANNA, Change::Govern { id, on: false }))
            .unwrap();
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

    #[test]
    fn where_a_proposed_text_first_differs() {
        assert_eq!(first_difference("abc", "abc"), None);
        assert_eq!(first_difference("abc", "abd"), Some(2));
        assert_eq!(first_difference("ab", "abc"), Some(2));
        assert_eq!(
            first_difference("caffè!", "caffé!"),
            Some(4),
            "chars, not bytes"
        );
    }
}
