//! Pre-commit review bound to an exact journal head, policy generation and
//! candidate record. Not a bearer capability: keep the review in trusted
//! service memory, authenticate approval separately, and serialize recheck
//! with durable append. A changed head conservatively invalidates the review.
use crate::{
    Error,
    governance::Candidate,
    graph::{self, Impact},
    journal::{self, Digest},
    semantic::Value,
    store::{Change, Record, Store},
};
use alloc::vec::Vec;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    head: Digest,
    policy_generation: u64,
    principal: u32,
    candidate: Digest,
    pub impact: Vec<Impact>,
}

fn target(change: &Change) -> u64 {
    match change {
        Change::Create { id, .. }
        | Change::Revise { id, .. }
        | Change::Set { id, .. }
        | Change::Properties { id, .. }
        | Change::DefineSchema { id, .. }
        | Change::BindSchema { id, .. }
        | Change::ApprovedText { id, .. }
        | Change::Bytes { id, .. }
        | Change::Share { id, .. }
        | Change::Unshare { id, .. }
        | Change::Govern { id, .. }
        | Change::Propose { id, .. }
        | Change::ProposeObject { id, .. }
        | Change::AgentPropose { id, .. } => *id,
        // These name no single object; they are never previewed.
        Change::Account { .. }
        | Change::Password { .. }
        | Change::Disable { .. }
        | Change::Login { .. }
        | Change::Logout { .. }
        | Change::LoginFailed { .. }
        | Change::Decide { .. }
        | Change::Baseline { .. }
        | Change::RestoreBaseline { .. }
        | Change::Instance { .. }
        | Change::Agent { .. }
        | Change::AgentEnd { .. }
        | Change::Outcome { .. }
        | Change::ImportPart { .. }
        | Change::Import { .. } => 0,
    }
}

pub fn prepare(
    store: &Store,
    head: Digest,
    policy_generation: u64,
    principal: u32,
    rec: &Record,
    readable: impl Fn(u64) -> bool,
    writable: impl Fn(u64) -> bool,
) -> Result<Preview, Error> {
    validate(
        store,
        policy_generation,
        principal,
        rec,
        &readable,
        writable,
    )?;
    let id = target(&rec.change);
    let impact = if matches!(
        &rec.change,
        Change::Create { .. } | Change::Bytes { base: 0, .. }
    ) {
        Vec::new()
    } else {
        graph::impact(store, id, &readable)?
    };
    Ok(Preview {
        head,
        policy_generation,
        principal,
        candidate: journal::digest(&head, &rec.encode()),
        impact,
    })
}

/// The checks of [`prepare`] without the impact: authorization, visibility of every
/// reference the result would hold, and the store's own rules. For a commit that needs no
/// review, so a widely used object stays writable when its impact is too large to list.
pub fn validate(
    store: &Store,
    policy_generation: u64,
    principal: u32,
    rec: &Record,
    readable: impl Fn(u64) -> bool,
    writable: impl Fn(u64) -> bool,
) -> Result<(), Error> {
    let id = target(&rec.change);
    if principal == 0
        || rec.principal != principal
        || policy_generation == 0
        || !writable(id)
        || (!matches!(
            &rec.change,
            Change::Create { .. } | Change::Bytes { base: 0, .. }
        ) && !readable(id))
    {
        return Err(Error::Denied);
    }
    // Check reference visibility before structural validation can disclose
    // existence. A restore repeats links of an old revision: those are checked; what an
    // edit leaves as it is, is not, so that no answer tells that something hidden is there.
    let mut properties = None;
    let mut binding = None;
    match &rec.change {
        Change::Properties { properties: p, .. } => {
            properties = Some(p);
            binding = store.get(id).and_then(|o| o.latest().binding);
        }
        Change::BindSchema {
            properties: p,
            binding: b,
            ..
        } => {
            properties = Some(p);
            binding = Some(*b);
        }
        Change::ProposeObject {
            candidate: Candidate::Edit(d),
            ..
        }
        | Change::AgentPropose {
            candidate: Candidate::Edit(d),
            ..
        } => {
            // Only what the draft names: refusing for a link it keeps would tell that one
            // the proposer cannot see is there. New fields are checked against the type.
            properties = d.properties.as_ref();
            binding = d.binding.or(properties
                .and_then(|_| store.get(id))
                .and_then(|o| o.latest().binding));
        }
        Change::Revise { restored_from, .. } if *restored_from != 0 => {
            if let Some(rev) = store.get(id).and_then(|o| o.at(*restored_from)) {
                properties = Some(&rev.properties);
                binding = rev.binding;
            }
        }
        _ => {}
    }
    if binding.is_some_and(|b| !readable(b.id))
        || properties.is_some_and(|p| {
            p.values()
                .any(|v| matches!(v,Value::Reference(r) if !readable(r.id)))
        })
    {
        return Err(Error::Denied);
    }
    // The service stamps a record only when it commits it.
    store.check_change(rec)
}

/// Revalidate all inputs. The service must only call this on a review held
/// server-side and consume it once after independent approval when required.
pub fn recheck(
    review: &Preview,
    store: &Store,
    head: Digest,
    policy_generation: u64,
    principal: u32,
    rec: &Record,
    readable: impl Fn(u64) -> bool,
    writable: impl Fn(u64) -> bool,
) -> Result<(), Error> {
    if review.principal != principal {
        return Err(Error::Denied);
    }
    if review.head != head
        || review.policy_generation != policy_generation
        || review.candidate != journal::digest(&head, &rec.encode())
    {
        return Err(Error::Conflict);
    }
    let now = prepare(
        store,
        head,
        policy_generation,
        principal,
        rec,
        readable,
        writable,
    )?;
    if now != *review {
        return Err(Error::Conflict);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::semantic::{Properties, Reference};
    #[test]
    fn preview_is_nonmutating_and_bound_to_candidate_head_and_policy() {
        let mut store = Store::default();
        for id in 1..=2 {
            store
                .apply(Record {
                    stamp: None,
                    principal: 7,
                    change: Change::Create {
                        id,
                        name: "Note".into(),
                        text: "old".into(),
                    },
                })
                .unwrap();
        }
        store
            .apply(Record {
                stamp: None,
                principal: 7,
                change: Change::Properties {
                    id: 2,
                    base: 1,
                    properties: Properties::from([(
                        "ref".into(),
                        Value::Reference(Reference { id: 1, revision: 0 }),
                    )]),
                },
            })
            .unwrap();
        let head = [7; 32];
        let rec = Record {
            stamp: None,
            principal: 7,
            change: Change::Revise {
                id: 1,
                base: 1,
                text: "new".into(),
                restored_from: 0,
            },
        };
        let review = prepare(&store, head, 1, 7, &rec, |_| true, |_| true).unwrap();
        assert_eq!(review.impact, alloc::vec![Impact { id: 2, distance: 1 }]);
        assert_eq!(store.get(1).unwrap().revision(), 1);
        assert_eq!(
            recheck(&review, &store, head, 1, 7, &rec, |_| true, |_| true),
            Ok(())
        );
        assert_eq!(
            recheck(&review, &store, [8; 32], 1, 7, &rec, |_| true, |_| true),
            Err(Error::Conflict)
        );
        assert_eq!(
            recheck(&review, &store, head, 2, 7, &rec, |_| true, |_| true),
            Err(Error::Conflict)
        );
        assert_eq!(
            recheck(&review, &store, head, 1, 8, &rec, |_| true, |_| true),
            Err(Error::Denied)
        );
        assert_eq!(
            recheck(&review, &store, head, 1, 7, &rec, |_| true, |_| false),
            Err(Error::Denied)
        );
        assert_eq!(
            recheck(&review, &store, head, 1, 7, &rec, |id| id != 2, |_| true),
            Err(Error::Conflict)
        );
        let mut other = rec.clone();
        if let Change::Revise { text, .. } = &mut other.change {
            *text = "different".into();
        }
        assert_eq!(
            recheck(&review, &store, head, 1, 7, &other, |_| true, |_| true),
            Err(Error::Conflict)
        );
        let hidden = Record {
            stamp: None,
            principal: 7,
            change: Change::Properties {
                id: 1,
                base: 1,
                properties: Properties::from([(
                    "ref".into(),
                    Value::Reference(Reference {
                        id: 99,
                        revision: 0,
                    }),
                )]),
            },
        };
        assert_eq!(
            prepare(&store, head, 1, 7, &hidden, |id| id != 99, |_| true),
            Err(Error::Denied)
        );
        store.apply(rec).unwrap();
        assert_eq!(store.get(1).unwrap().revision(), 2);
    }

    /// Object 2 holds a link to 1, which the person cannot see: an edit that leaves it
    /// alone is answered as if it were not there (finding A6 of the ADR-0030 review).
    #[test]
    fn an_edit_is_not_refused_for_a_hidden_link_it_keeps() {
        let mut store = Store::default();
        for id in 1..=2 {
            let (name, text) = ("Note".into(), "old".into());
            let change = Change::Create { id, name, text };
            store.apply(rec(change)).unwrap();
        }
        let link = Value::Reference(Reference { id: 1, revision: 0 });
        store
            .apply(rec(Change::Properties {
                id: 2,
                base: 1,
                properties: Properties::from([("ref".into(), link)]),
            }))
            .unwrap();
        let text = rec(Change::Revise {
            id: 2,
            base: 2,
            text: "new".into(),
            restored_from: 0,
        });
        let ask = |r: &Record| validate(&store, 1, 7, r, |id| id != 1, |id| id != 1);
        assert_eq!(ask(&text), Ok(()));
        // Going back to a revision that holds it is naming it.
        let again = rec(Change::Revise {
            id: 2,
            base: 2,
            text: "".into(),
            restored_from: 2,
        });
        assert_eq!(ask(&again), Err(Error::Denied));
    }

    fn rec(change: Change) -> Record {
        Record {
            stamp: None,
            principal: 7,
            change,
        }
    }
}
