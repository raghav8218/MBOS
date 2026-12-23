//! Query-time graph derived from the authoritative store. No persisted index.
//! Only readable vertices participate: hidden vertices cannot leak via paths,
//! counts, distance, or dependency names. Policy must come from the service.
use crate::{
    Error,
    semantic::{Reference, Value},
    store::Store,
};
use alloc::{collections::BTreeSet, vec::Vec};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Impact {
    pub id: u64,
    /// Shortest visible live path to the changed object.
    pub distance: usize,
}

/// Most objects one impact query returns; past it the query is `Exhausted`.
pub const MAX_IMPACT: usize = crate::proto::MAX_ENTRIES;
/// Most reference checks one impact query makes (a scan of every live reference per level
/// of the breadth-first search); past it the query is `Exhausted`.
pub const MAX_IMPACT_WORK: usize = 4 << 20;

/// Current live references propagate potential impact. Pinned references and
/// schema bindings deliberately do not. This is reachability, not evaluation
/// of derived expressions; cycles are allowed and visited only once.
/// Output order is breadth-first, ascending IDs within each distance.
/// The changed object itself is never included.
///
/// Bounded independently of the store's size: memory holds at most [`MAX_IMPACT`] + 1
/// objects (no reverse index of the whole graph), and the work at most
/// [`MAX_IMPACT_WORK`] reference checks; either limit gives `Exhausted`, never a partial
/// answer.
pub fn impact(
    store: &Store,
    target: u64,
    readable: impl Fn(u64) -> bool,
) -> Result<Vec<Impact>, Error> {
    match walk(store, target, readable, MAX_IMPACT, MAX_IMPACT_WORK)? {
        (v, true) => Ok(v),
        (_, false) => Err(Error::Exhausted),
    }
}

/// As [`impact`] for a decision that must stay possible: at either limit the nearest found
/// so far, and `false`: there are more. Never to be shown as the whole answer.
pub fn nearest_impact(
    store: &Store,
    target: u64,
    readable: impl Fn(u64) -> bool,
) -> Result<(Vec<Impact>, bool), Error> {
    walk(store, target, readable, MAX_IMPACT, MAX_IMPACT_WORK)
}

/// What follows `target`, nearest first, and whether that is all of it.
fn walk(
    store: &Store,
    target: u64,
    readable: impl Fn(u64) -> bool,
    limit: usize,
    budget: usize,
) -> Result<(Vec<Impact>, bool), Error> {
    if !readable(target) {
        return Err(Error::Denied);
    }
    if store.get(target).is_none() {
        return Err(Error::NotFound);
    }
    let mut seen = BTreeSet::from([target]);
    let mut frontier = BTreeSet::from([target]);
    let mut result = Vec::new();
    let mut work = 0usize;
    let mut distance = 0;
    while !frontier.is_empty() {
        distance += 1;
        let mut next = BTreeSet::new();
        for (&id, object) in &store.objects {
            if seen.contains(&id) || !readable(id) {
                continue;
            }
            for value in object.latest().properties.values() {
                work += 1;
                if work > budget {
                    return Ok((result, false));
                }
                if let Value::Reference(r) = value
                    && r.revision == 0
                    && frontier.contains(&r.id)
                    && readable(r.id)
                {
                    next.insert(id);
                    break;
                }
            }
        }
        for &id in &next {
            if result.len() == limit {
                return Ok((result, false));
            }
            seen.insert(id);
            result.push(Impact { id, distance });
        }
        frontier = next;
    }
    Ok((result, true))
}

/// Inspect a reference on a specific source revision, authorizing both ends
/// before returning the resolved target. An unreadable target is indistinguishable
/// from other denied targets, even if the reference is pinned.
pub fn resolve_property<'a>(
    store: &'a Store,
    source: Reference,
    key: &str,
    readable: impl Fn(u64) -> bool,
) -> Result<(u64, &'a crate::store::Revision), Error> {
    if !readable(source.id) {
        return Err(Error::Denied);
    }
    let (_, rev) = crate::semantic::resolve(store, source)?;
    let Value::Reference(target) = rev.properties.get(key).ok_or(Error::NotFound)? else {
        return Err(Error::Malformed);
    };
    if !readable(target.id) {
        return Err(Error::Denied);
    }
    crate::semantic::resolve(store, *target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        journal,
        semantic::Properties,
        store::{Change, Record},
    };
    fn rec(change: Change) -> Record {
        Record {
            stamp: None,
            principal: 2,
            change,
        }
    }
    fn edge(id: u64, base: u64, targets: &[(u64, u64)]) -> Record {
        let properties: Properties = targets
            .iter()
            .enumerate()
            .map(|(i, &(id, revision))| {
                (
                    alloc::format!("ref{i}"),
                    Value::Reference(Reference { id, revision }),
                )
            })
            .collect();
        rec(Change::Properties {
            id,
            base,
            properties,
        })
    }
    fn fixture() -> (Store, Vec<u8>) {
        let mut store = Store::default();
        let mut records = Vec::new();
        for id in 1..=7 {
            records.push(rec(Change::Create {
                id,
                name: alloc::format!("Object {id}"),
                text: alloc::format!("Text {id}"),
            }));
        }
        // Diamond, duplicate edge, cycle, historical branch and disconnected node.
        records.extend([
            edge(2, 1, &[(1, 0), (1, 0)]),
            edge(3, 1, &[(1, 0)]),
            edge(4, 1, &[(2, 0), (3, 0)]),
            edge(1, 1, &[(4, 0)]),
            edge(5, 1, &[(1, 1)]),
            edge(6, 1, &[(5, 0)]),
        ]);
        let mut bytes = Vec::new();
        let mut head = [0; 32];
        for record in records {
            let (frame, next) = journal::frame(&head, &record);
            bytes.extend(frame);
            head = next;
            store.apply(record).unwrap();
        }
        (store, bytes)
    }
    #[test]
    fn transitive_impact_deduplicates_cycles_and_ignores_pins() {
        let (store, bytes) = fixture();
        let want = alloc::vec![
            Impact { id: 2, distance: 1 },
            Impact { id: 3, distance: 1 },
            Impact { id: 4, distance: 2 }
        ];
        assert_eq!(impact(&store, 1, |_| true).unwrap(), want);
        let recovered = journal::replay(&bytes).unwrap();
        assert_eq!(impact(&recovered.store, 1, |_| true).unwrap(), want);
        assert_eq!(impact(&store, 7, |_| true).unwrap(), Vec::new());
    }
    #[test]
    fn hidden_paths_do_not_leak_and_shortest_visible_path_survives() {
        let (store, _) = fixture();
        assert_eq!(
            impact(&store, 1, |id| id != 2).unwrap(),
            alloc::vec![Impact { id: 3, distance: 1 }, Impact { id: 4, distance: 2 }]
        );
        assert!(
            impact(&store, 1, |id| id != 2 && id != 3)
                .unwrap()
                .is_empty()
        );
        assert_eq!(impact(&store, 1, |id| id != 1), Err(Error::Denied));
        assert_eq!(impact(&store, 99, |_| false), Err(Error::Denied));
        assert_eq!(impact(&store, 99, |_| true), Err(Error::NotFound));
    }
    #[test]
    fn resolution_checks_both_ends_and_exact_revision() {
        let (store, _) = fixture();
        let source = Reference { id: 5, revision: 0 };
        let (rev, value) = resolve_property(&store, source, "ref0", |_| true).unwrap();
        assert_eq!(rev, 1);
        assert_eq!(value.text.as_str(), "Text 1");
        assert_eq!(
            resolve_property(&store, source, "ref0", |id| id != 1),
            Err(Error::Denied)
        );
        assert_eq!(
            resolve_property(&store, source, "ref0", |id| id != 5),
            Err(Error::Denied)
        );
        assert_eq!(
            resolve_property(&store, Reference { id: 2, revision: 1 }, "ref0", |_| true),
            Err(Error::NotFound)
        );
    }
    #[test]
    fn impact_is_bounded_in_results_and_work_whatever_the_store_size() {
        let mut store = Store::default();
        store
            .apply(rec(Change::Create {
                id: 1,
                name: "Hub".into(),
                text: "".into(),
            }))
            .unwrap();
        for id in 2..=400 {
            store
                .apply(rec(Change::Create {
                    id,
                    name: "Leaf".into(),
                    text: "".into(),
                }))
                .unwrap();
            store.apply(edge(id, 1, &[(1, 0)])).unwrap();
        }
        assert_eq!(impact(&store, 1, |_| true), Err(Error::Exhausted));
        // A decision still gets the nearest ones, and that they are not all.
        let (v, all) = nearest_impact(&store, 1, |_| true).unwrap();
        assert!(!all && v.len() == MAX_IMPACT, "{} {all}", v.len());
        assert_eq!(
            crate::trace::incoming(&store, Reference { id: 1, revision: 0 }, |_| true),
            Err(Error::Exhausted)
        );
        assert_eq!(
            walk(&store, 1, |_| true, 399, usize::MAX).map(|(v, all)| (v.len(), all)),
            Ok((399, true))
        );
        assert_eq!(
            walk(&store, 1, |_| true, 398, usize::MAX).map(|(v, all)| (v.len(), all)),
            Ok((398, false))
        );
        // Every reference checked counts, even with nothing affected.
        assert_eq!(walk(&store, 2, |_| true, 10, 1000), Ok((Vec::new(), true)));
        assert_eq!(walk(&store, 2, |_| true, 10, 100), Ok((Vec::new(), false)));
        let mut chain = Store::default();
        for id in 1..=200u64 {
            chain
                .apply(rec(Change::Create {
                    id,
                    name: "Step".into(),
                    text: "".into(),
                }))
                .unwrap();
            if id > 1 {
                chain.apply(edge(id, 1, &[(id - 1, 0)])).unwrap();
            }
        }
        // A long chain costs one scan per level: refused once the work budget is spent.
        assert_eq!(impact(&chain, 1, |_| true).unwrap().len(), 199);
        let (v, all) = walk(&chain, 1, |_| true, 256, 1000).unwrap();
        assert!(!all && v.iter().enumerate().all(|(i, x)| x.distance == i + 1));
    }
    #[test]
    fn replacing_edges_changes_impact_without_rewriting_history() {
        let (mut store, _) = fixture();
        store.apply(edge(2, 2, &[])).unwrap();
        store.apply(edge(3, 2, &[])).unwrap();
        assert!(impact(&store, 1, |_| true).unwrap().is_empty());
        assert_eq!(
            resolve_property(&store, Reference { id: 2, revision: 2 }, "ref0", |_| true)
                .unwrap()
                .0,
            2
        );
    }
}
