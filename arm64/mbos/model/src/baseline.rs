//! Named baselines (ADR-0029): an exact configuration, frozen by naming revisions.
//!
//! A baseline is one journal record holding `(object, revision)` pairs, never a copy of the
//! data. It is a view like any other: derived on replay, and since revisions are immutable
//! it always shows what it showed when it was made. A **live** link resolves, inside a
//! baseline, to the revision the baseline froze for its target; when the target is not in
//! the baseline the link resolves to nothing ("not in this baseline"), never to the
//! present. A pinned link is the same revision everywhere.
//!
//! A baseline is private to the person who made it unless made `shared`; then another
//! person sees it only if it holds something they may read, and sees only that. Its
//! identity is a random number, so it says nothing about how many others exist. Every
//! function here takes the caller's read policy and leaves out what it refuses: entries,
//! counts, names, links and differences alike.
use alloc::{collections::BTreeMap, rc::Rc, string::String, vec::Vec};
use core::ops::Bound;

use crate::{
    bundle::Past,
    semantic::{Reference, Value},
    store::{Object, Revision, Stamp, Store},
};

/// Most objects one baseline names (its record stays far below the journal's record limit).
pub const MAX_OBJECTS: usize = 16 * 1024;
/// Most baselines one person makes.
pub const MAX_PER_PERSON: usize = 64;
/// Most objects one restore changes (one record, one reply).
pub const MAX_RESTORE: usize = 256;

/// An object as a baseline froze it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frozen {
    pub rev: u64,
    /// Its name then: an index into [`Object::names`].
    pub(crate) name: usize,
    pub(crate) collection: Rc<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Baseline {
    pub by: u32,
    pub name: String,
    pub shared: bool,
    /// When, from where and why it was made.
    pub stamp: Option<Stamp>,
    pub objects: BTreeMap<u64, Frozen>,
    /// The identity it had where it was imported from (0: made here).
    pub origin: u64,
    /// What the bundle says about its making.
    pub past: Option<Rc<Past>>,
}

impl Baseline {
    /// The baseline a checked record makes of `store` as it stands.
    pub(crate) fn new(
        store: &Store,
        by: u32,
        name: String,
        shared: bool,
        stamp: Option<Stamp>,
        objects: &[(u64, u64)],
    ) -> Baseline {
        // One allocation per collection, not per object.
        let mut labels: BTreeMap<&str, Rc<String>> = BTreeMap::new();
        let objects = objects
            .iter()
            .filter_map(|&(id, rev)| {
                let o = store.get(id)?;
                let collection = labels
                    .entry(&o.collection)
                    .or_insert_with(|| Rc::new(o.collection.clone()));
                let frozen = Frozen {
                    rev,
                    name: o.names.len() - 1,
                    collection: Rc::clone(collection),
                };
                Some((id, frozen))
            })
            .collect();
        Baseline {
            by,
            name,
            shared,
            stamp,
            objects,
            origin: 0,
            past: None,
        }
    }
}

/// The objects a baseline made now by `principal` freezes: everything they may read that
/// is not in the trash, at its current revision.
pub fn manifest(store: &Store, readable: impl Fn(u64) -> bool) -> Vec<(u64, u64)> {
    store
        .objects
        .iter()
        .filter(|(id, o)| !o.trashed && readable(**id))
        .map(|(id, o)| (*id, o.revision()))
        .collect()
}

/// Baseline `id` if `principal` may know it exists: their own, or a shared one holding
/// something they may read. Unknown and hidden are the same answer.
pub fn find(
    store: &Store,
    id: u64,
    principal: u32,
    readable: impl Fn(u64) -> bool,
) -> Option<&Baseline> {
    let b = store.baselines.get(&id)?;
    let known = !store.acl.enforced()
        || b.by == principal
        || (b.shared && b.objects.keys().any(|&o| readable(o)));
    known.then_some(b)
}

/// One side of a comparison: a baseline, or the present.
#[derive(Clone, Copy)]
pub enum Side<'a> {
    At(&'a Baseline),
    Now,
}

/// An object on one side.
struct Seen<'a> {
    rev: u64,
    name: &'a str,
    collection: &'a str,
    value: &'a Revision,
}

impl Side<'_> {
    fn see<'a>(&'a self, id: u64, o: &'a Object) -> Option<Seen<'a>> {
        let (rev, name, collection) = match self {
            Side::At(b) => {
                let f = b.objects.get(&id)?;
                (f.rev, o.names[f.name].1.as_str(), f.collection.as_str())
            }
            Side::Now if o.trashed => return None,
            Side::Now => (o.revision(), o.name.as_str(), o.collection.as_str()),
        };
        Some(Seen {
            rev,
            name,
            collection,
            value: o.at(rev)?,
        })
    }

    /// The revision `r` names on this side (0: its target is not there).
    fn resolve(&self, store: &Store, r: Reference) -> u64 {
        if r.revision != 0 {
            return r.revision;
        }
        match self {
            Side::At(b) => b.objects.get(&r.id).map_or(0, |f| f.rev),
            Side::Now => store.get(r.id).map_or(0, Object::revision),
        }
    }
}

/// Where a link leads on one side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct End {
    pub id: u64,
    pub pinned: bool,
    /// The revision it resolves to there (0: the target is not in that baseline).
    pub rev: u64,
}

/// One aspect of an object that differs between two sides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    Text,
    File,
    /// The type it has, or the revision of it.
    Type,
    /// What it defines, being a type.
    Definition,
    Name,
    Collection,
    /// A field that is not a link on either side.
    Field(String),
    /// A link: changed itself, or (live) leading to another revision.
    Link {
        key: String,
        before: Option<End>,
        after: Option<End>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Added,
    Removed,
    Changed,
    /// The object itself is the same; a live link of it leads to another revision.
    Follows,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Difference {
    pub id: u64,
    pub kind: Kind,
    /// Its revision on each side (0: not there).
    pub before: u64,
    pub after: u64,
    /// Its name on the later side it is on.
    pub name: String,
    pub parts: Vec<Part>,
}

/// What differs between two revisions, as someone allowed `readable` may know it. A link
/// to an object they cannot read counts as no link at all. `resolve` gives where a link
/// leads on each side.
pub fn parts(
    before: &Revision,
    after: &Revision,
    readable: impl Fn(u64) -> bool,
    resolve: [&dyn Fn(Reference) -> u64; 2],
) -> Vec<Part> {
    let mut out = Vec::new();
    if before.text != after.text {
        out.push(Part::Text);
    }
    if before.data != after.data {
        out.push(Part::File);
    }
    let seen = |b: Option<Reference>| b.filter(|b| readable(b.id));
    if seen(before.binding) != seen(after.binding) {
        out.push(Part::Type);
    }
    if before.schema != after.schema {
        out.push(Part::Definition);
    }
    let shown = |r: &Revision, key: &str| {
        r.properties
            .get(key)
            .filter(|v| !matches!(v, Value::Reference(r) if !readable(r.id)))
            .cloned()
    };
    let mut keys: Vec<&String> = before
        .properties
        .keys()
        .chain(after.properties.keys())
        .collect();
    keys.sort_unstable();
    keys.dedup();
    for key in keys {
        let (old, new) = (shown(before, key), shown(after, key));
        let end = |v: &Option<Value>, side: usize| match v {
            Some(Value::Reference(r)) => Some(End {
                id: r.id,
                pinned: r.revision != 0,
                rev: resolve[side](*r),
            }),
            _ => None,
        };
        let (a, b) = (end(&old, 0), end(&new, 1));
        if a.is_some() || b.is_some() {
            if a != b {
                out.push(Part::Link {
                    key: key.clone(),
                    before: a,
                    after: b,
                });
            }
            // A field that was or becomes a plain value besides.
            let plain = |v: &Option<Value>| v.is_some() && !matches!(v, Some(Value::Reference(_)));
            if plain(&old) || plain(&new) {
                out.push(Part::Field(key.clone()));
            }
        } else if old != new {
            out.push(Part::Field(key.clone()));
        }
    }
    out
}

/// How object `id` differs from `a` to `b`, or `None` when it does not (or is hidden).
pub fn difference(
    store: &Store,
    a: Side,
    b: Side,
    id: u64,
    readable: impl Fn(u64) -> bool,
) -> Option<Difference> {
    if !readable(id) {
        return None;
    }
    let o = store.get(id)?;
    let (before, after) = (a.see(id, o), b.see(id, o));
    let (kind, parts) = match (&before, &after) {
        (None, None) => return None,
        (None, Some(_)) => (Kind::Added, Vec::new()),
        (Some(_), None) => (Kind::Removed, Vec::new()),
        (Some(x), Some(y)) => {
            let mut p = parts(
                x.value,
                y.value,
                &readable,
                [&|r| a.resolve(store, r), &|r| b.resolve(store, r)],
            );
            if x.name != y.name {
                p.push(Part::Name);
            }
            if x.collection != y.collection {
                p.push(Part::Collection);
            }
            // A new revision can repeat the old content (a restore): still a change of it.
            let own = x.rev != y.rev || x.name != y.name || x.collection != y.collection;
            if !own && p.is_empty() {
                return None;
            }
            (if own { Kind::Changed } else { Kind::Follows }, p)
        }
    };
    let name = after.as_ref().or(before.as_ref())?.name.into();
    Some(Difference {
        id,
        kind,
        before: before.map_or(0, |s| s.rev),
        after: after.map_or(0, |s| s.rev),
        name,
        parts,
    })
}

/// Every difference from `a` to `b`, by identity, for objects after identity `after`.
pub fn compare<'a>(
    store: &'a Store,
    a: Side<'a>,
    b: Side<'a>,
    after: u64,
    readable: impl Fn(u64) -> bool + 'a,
) -> impl Iterator<Item = Difference> + 'a {
    store
        .objects
        .range((Bound::Excluded(after), Bound::Unbounded))
        .filter_map(move |(&id, _)| difference(store, a, b, id, &readable))
}

/// Object `id` in baseline `b`: its revision, its name and collection then.
pub fn frozen<'a>(store: &'a Store, b: &'a Baseline, id: u64) -> Option<(u64, &'a str, &'a str)> {
    let s = b.objects.get(&id)?;
    let o = store.get(id)?;
    Some((s.rev, &o.names[s.name].1, &s.collection))
}

/// The revision `r` leads to inside `b` (0: its target is not in the baseline).
pub fn resolve(store: &Store, b: &Baseline, r: Reference) -> u64 {
    Side::At(b).resolve(store, r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acl::FIRST_PRINCIPAL;
    use crate::journal::{frame, replay};
    use crate::semantic::Properties;
    use crate::store::{Change, Field, Record};
    use crate::{Error, SYSTEM};

    const ANNA: u32 = FIRST_PRINCIPAL;
    const BRUNO: u32 = FIRST_PRINCIPAL + 1;
    const B: u64 = 0xB0B0;

    fn rec(principal: u32, change: Change) -> Record {
        Record {
            stamp: None,
            principal,
            change,
        }
    }

    /// A store and the journal that made it.
    #[derive(Default)]
    struct J {
        store: Store,
        bytes: Vec<u8>,
        head: [u8; 32],
    }

    impl J {
        fn try_commit(&mut self, by: u32, change: Change) -> Result<(u64, u64), Error> {
            let r = rec(by, change);
            let done = self.store.apply(r.clone())?;
            let (f, h) = frame(&self.head, &r);
            self.bytes.extend(f);
            self.head = h;
            Ok(done)
        }
        fn commit(&mut self, by: u32, change: Change) -> (u64, u64) {
            self.try_commit(by, change).unwrap()
        }
        fn create(&mut self, by: u32, name: &str, text: &str) -> u64 {
            let id = self.store.next_id();
            let change = Change::Create {
                id,
                name: name.into(),
                text: text.into(),
            };
            self.commit(by, change).0
        }
        fn write(&mut self, by: u32, id: u64, text: &str) -> u64 {
            let base = self.store.get(id).unwrap().revision();
            let change = Change::Revise {
                id,
                base,
                text: text.into(),
                restored_from: 0,
            };
            self.commit(by, change).1
        }
        fn link(&mut self, by: u32, id: u64, links: &[(&str, u64, u64)]) -> u64 {
            let base = self.store.get(id).unwrap().revision();
            let properties: Properties = links
                .iter()
                .map(|&(k, id, revision)| (k.into(), Value::Reference(Reference { id, revision })))
                .collect();
            let change = Change::Properties {
                id,
                base,
                properties,
            };
            self.commit(by, change).1
        }
        fn freeze(&mut self, by: u32, id: u64, name: &str, shared: bool) -> Result<(), Error> {
            let objects = manifest(&self.store, |o| self.store.can(by, o, false));
            let change = Change::Baseline {
                id,
                name: name.into(),
                shared,
                objects,
            };
            self.try_commit(by, change).map(|_| ())
        }
        fn see(&self, who: u32) -> impl Fn(u64) -> bool + '_ {
            move |id| self.store.can(who, id, false)
        }
        fn diff(&self, from: u64, to: Option<u64>, who: u32) -> Vec<Difference> {
            let at = |b: u64| Side::At(&self.store.baselines[&b]);
            compare(
                &self.store,
                at(from),
                to.map_or(Side::Now, at),
                0,
                self.see(who),
            )
            .collect()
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

    /// Anna's Budget and Order (which links to Budget, live and pinned) and her Diary;
    /// Budget and Order shared with Bruno, Order for editing.
    fn world() -> (J, u64, u64, u64) {
        let mut j = J::default();
        j.commit(SYSTEM, account(ANNA, "Anna", true));
        j.commit(ANNA, account(BRUNO, "Bruno", false));
        let budget = j.create(ANNA, "Budget", "50000");
        let order = j.create(ANNA, "Order", "tiles");
        let diary = j.create(ANNA, "Diary", "secret");
        j.link(
            ANNA,
            order,
            &[("live", budget, 0), ("pin", budget, 1), ("why", diary, 0)],
        );
        for (id, edit) in [(budget, false), (order, true)] {
            j.commit(
                ANNA,
                Change::Share {
                    id,
                    to: BRUNO,
                    edit,
                },
            );
        }
        (j, budget, order, diary)
    }

    #[test]
    fn a_baseline_freezes_revisions_names_and_live_links_and_later_changes_do_not_touch_it() {
        let (mut j, budget, order, _) = world();
        j.freeze(ANNA, B, "Offer", false).unwrap();
        j.write(ANNA, budget, "60000");
        j.commit(
            ANNA,
            Change::Set {
                id: budget,
                field: Field::Name("Money".into()),
            },
        );
        j.commit(
            ANNA,
            Change::Set {
                id: budget,
                field: Field::Collection("Home".into()),
            },
        );
        let late = j.create(ANNA, "Late", "");
        let b = &j.store.baselines[&B];
        assert_eq!(frozen(&j.store, b, budget), Some((1, "Budget", "")));
        assert_eq!(frozen(&j.store, b, order), Some((2, "Order", "")));
        assert_eq!(frozen(&j.store, b, late), None, "never the present");
        let live = Reference {
            id: budget,
            revision: 0,
        };
        assert_eq!(resolve(&j.store, b, live), 1);
        let pin = Reference {
            id: budget,
            revision: 2,
        };
        assert_eq!(resolve(&j.store, b, pin), 2, "a pin is the same everywhere");
        let gone = Reference {
            id: late,
            revision: 0,
        };
        assert_eq!(resolve(&j.store, b, gone), 0, "not in the baseline");
    }

    #[test]
    fn replay_rebuilds_baselines_and_a_cut_leaves_the_whole_record_or_nothing() {
        let (mut j, budget, ..) = world();
        let before = j.bytes.len();
        j.freeze(ANNA, B, "Offer", true).unwrap();
        let after = j.bytes.len();
        j.write(ANNA, budget, "60000");
        assert!(replay(&j.bytes).unwrap().store == j.store);
        for cut in before..after {
            let r = replay(&j.bytes[..cut]).unwrap();
            assert!(
                r.store.baselines.is_empty(),
                "cut {cut}: a partial baseline"
            );
        }
        let whole = replay(&j.bytes[..after]).unwrap();
        assert_eq!(whole.store.baselines.get(&B), j.store.baselines.get(&B));
        // One flipped bit anywhere in the record, with history after it: the journal is
        // refused, not served without (or with another) baseline.
        for at in before..after {
            let mut bad = j.bytes.clone();
            bad[at] ^= 1;
            assert!(replay(&bad).is_err(), "byte {at}");
        }
    }

    #[test]
    fn a_manifest_that_is_not_the_exact_present_is_refused_even_with_a_valid_chain() {
        let (mut j, budget, order, diary) = world();
        let trashed = j.create(ANNA, "Old", "");
        j.commit(
            ANNA,
            Change::Set {
                id: trashed,
                field: Field::Trashed(true),
            },
        );
        for (by, objects, want) in [
            (ANNA, alloc::vec![], Error::Malformed),
            (ANNA, alloc::vec![(order, 1)], Error::Conflict),
            (ANNA, alloc::vec![(order, 3)], Error::Conflict),
            (ANNA, alloc::vec![(order, 2), (budget, 1)], Error::Malformed),
            (ANNA, alloc::vec![(order, 2), (order, 2)], Error::Malformed),
            (ANNA, alloc::vec![(trashed, 1)], Error::Conflict),
            (ANNA, alloc::vec![(99, 1)], Error::Denied),
            (BRUNO, alloc::vec![(diary, 1)], Error::Denied),
        ] {
            let change = Change::Baseline {
                id: B,
                name: "X".into(),
                shared: false,
                objects: objects.clone(),
            };
            assert_eq!(
                j.try_commit(by, change.clone()),
                Err(want),
                "{by} {objects:?}"
            );
            // The same record forged into a correctly chained journal.
            let (f, _) = frame(&j.head, &rec(by, change));
            let forged = [&j.bytes[..], &f[..]].concat();
            assert_eq!(replay(&forged).err().map(|c| c.error), Some(want));
        }
        j.freeze(ANNA, B, "Offer", false).unwrap();
        assert_eq!(j.freeze(ANNA, B, "Other", false), Err(Error::Malformed));
        assert_eq!(j.freeze(ANNA, B + 1, "offer", false), Err(Error::Conflict));
        assert_eq!(j.freeze(ANNA, 0, "Zero", false), Err(Error::Malformed));
        assert!(
            j.freeze(BRUNO, B + 1, "Offer", false).is_ok(),
            "names are one's own: another person's is not revealed"
        );
        for i in 2..=MAX_PER_PERSON as u64 {
            j.freeze(ANNA, B + i, &alloc::format!("n{i}"), false)
                .unwrap();
        }
        assert_eq!(j.freeze(ANNA, 5, "more", false), Err(Error::Exhausted));
    }

    #[test]
    fn hidden_objects_leak_through_no_entry_link_or_difference() {
        let (mut j, budget, order, diary) = world();
        j.freeze(ANNA, B, "Offer", true).unwrap();
        j.freeze(ANNA, B + 1, "Private", false).unwrap();
        j.write(ANNA, budget, "60000");
        j.write(ANNA, diary, "more secrets");
        j.freeze(ANNA, B + 2, "Later", true).unwrap();
        let find = |j: &J, id, who| find(&j.store, id, who, j.see(who)).is_some();
        assert!(find(&j, B, ANNA) && find(&j, B, BRUNO));
        assert!(find(&j, B + 1, ANNA) && !find(&j, B + 1, BRUNO), "private");
        assert!(!find(&j, 77, ANNA));
        // Anna sees her diary move, by itself and through the order that links to it.
        let names = |v: &[Difference]| v.iter().map(|d| d.id).collect::<Vec<_>>();
        assert_eq!(names(&j.diff(B, Some(B + 2), ANNA)), [budget, order, diary]);
        for d in [j.diff(B, Some(B + 2), BRUNO), j.diff(B, None, BRUNO)] {
            assert_eq!(names(&d), [budget, order]);
            assert_eq!(d[1].kind, Kind::Follows);
            assert_eq!(
                d[1].parts,
                [Part::Link {
                    key: "live".into(),
                    before: Some(End {
                        id: budget,
                        pinned: false,
                        rev: 1
                    }),
                    after: Some(End {
                        id: budget,
                        pinned: false,
                        rev: 2
                    }),
                }],
                "neither the pin (unmoved) nor the hidden link"
            );
        }
        // Nothing left that Bruno may read: the shared baseline is gone for him too.
        for id in [budget, order] {
            j.commit(ANNA, Change::Unshare { id, to: BRUNO });
        }
        assert!(!find(&j, B, BRUNO) && find(&j, B, ANNA));
        assert!(j.diff(B, None, BRUNO).is_empty());
    }

    #[test]
    fn a_comparison_tells_added_removed_and_each_changed_aspect() {
        let (mut j, budget, order, diary) = world();
        j.freeze(ANNA, B, "Offer", false).unwrap();
        let new = j.create(ANNA, "New", "");
        j.write(ANNA, order, "tiles and grout");
        let base = j.store.get(order).unwrap().revision();
        let properties = Properties::from([
            ("live".into(), Value::Integer(3)),
            (
                "pin".into(),
                Value::Reference(Reference {
                    id: budget,
                    revision: 0,
                }),
            ),
            ("note".into(), Value::Text("x".into())),
        ]);
        j.commit(
            ANNA,
            Change::Properties {
                id: order,
                base,
                properties,
            },
        );
        for (id, field) in [
            (order, Field::Name("Order 7".into())),
            (order, Field::Collection("Work".into())),
            (diary, Field::Trashed(true)),
        ] {
            j.commit(ANNA, Change::Set { id, field });
        }
        let d = j.diff(B, None, ANNA);
        let kinds: Vec<_> = d.iter().map(|d| (d.id, d.kind)).collect();
        assert_eq!(
            kinds,
            [
                (order, Kind::Changed),
                (diary, Kind::Removed),
                (new, Kind::Added)
            ]
        );
        assert_eq!((d[0].before, d[0].after, &*d[0].name), (2, 4, "Order 7"));
        let end = |pinned, rev| {
            Some(End {
                id: budget,
                pinned,
                rev,
            })
        };
        assert_eq!(
            d[0].parts,
            [
                Part::Text,
                Part::Link {
                    key: "live".into(),
                    before: end(false, 1),
                    after: None
                },
                Part::Field("live".into()),
                Part::Field("note".into()),
                Part::Link {
                    key: "pin".into(),
                    before: end(true, 1),
                    after: end(false, 1)
                },
                Part::Link {
                    key: "why".into(),
                    before: Some(End {
                        id: diary,
                        pinned: false,
                        rev: 1
                    }),
                    after: None
                },
                Part::Name,
                Part::Collection,
            ]
        );
        assert!(j.diff(B, Some(B), ANNA).is_empty());
    }

    #[test]
    fn a_restore_adds_revisions_naming_the_baseline_to_all_or_none() {
        let (mut j, budget, order, diary) = world();
        j.freeze(ANNA, B, "Offer", true).unwrap();
        j.write(ANNA, budget, "60000");
        j.write(ANNA, order, "marble");
        j.commit(
            ANNA,
            Change::Set {
                id: diary,
                field: Field::Trashed(true),
            },
        );
        let restore = |objects: &[(u64, u64)]| Change::RestoreBaseline {
            baseline: B,
            objects: objects.to_vec(),
        };
        let before = (j.bytes.clone(), j.store.projected());
        for (by, objects, want) in [
            (ANNA, &[][..], Error::Malformed),
            (ANNA, &[(budget, 2), (order, 2)], Error::Conflict),
            (ANNA, &[(order, 3), (budget, 2)], Error::Malformed),
            (ANNA, &[(budget, 2), (99, 1)], Error::Denied),
            (BRUNO, &[(budget, 2)], Error::Denied),
            (BRUNO, &[(order, 3), (diary, 1)], Error::Denied),
        ] {
            assert_eq!(j.try_commit(by, restore(objects)), Err(want), "{objects:?}");
        }
        assert_eq!((j.bytes.clone(), j.store.projected()), before);
        assert_eq!(j.store.get(budget).unwrap().revision(), 2, "none applied");
        j.commit(ANNA, restore(&[(budget, 2), (order, 3), (diary, 1)]));
        for (id, rev, text, from) in [
            (budget, 3, "50000", 1),
            (order, 4, "tiles", 2),
            (diary, 2, "secret", 1),
        ] {
            let o = j.store.get(id).unwrap();
            let l = o.latest();
            assert_eq!(
                (o.revision(), l.text.as_str(), l.restored_from, l.baseline),
                (rev, text, from, B)
            );
            assert!(!o.trashed);
        }
        assert_eq!(
            j.store.get(order).unwrap().latest().properties.len(),
            3,
            "fields come back with the text"
        );
        assert_eq!(
            j.store.get(budget).unwrap().at(2).unwrap().text.as_str(),
            "60000",
            "history is never rewritten"
        );
        assert_eq!(
            j.try_commit(ANNA, restore(&[(budget, 1)])),
            Err(Error::Conflict)
        );
        // Bruno may edit the order, and the baseline is shared.
        j.write(BRUNO, order, "wood");
        j.commit(BRUNO, restore(&[(order, 5)]));
        assert!(replay(&j.bytes).unwrap().store == j.store);
    }

    #[test]
    fn a_governed_object_is_not_restored_past_its_approvers() {
        let (mut j, budget, order, _) = world();
        j.freeze(ANNA, B, "Offer", false).unwrap();
        j.write(ANNA, budget, "60000");
        j.write(ANNA, order, "marble");
        j.commit(
            ANNA,
            Change::Govern {
                id: order,
                on: true,
            },
        );
        let change = Change::RestoreBaseline {
            baseline: B,
            objects: alloc::vec![(budget, 2), (order, 3)],
        };
        assert_eq!(j.try_commit(ANNA, change), Err(Error::Denied));
        assert_eq!(j.store.get(budget).unwrap().revision(), 2);
    }

    #[test]
    fn a_restore_never_turns_a_type_into_a_document_or_an_entity_loose() {
        use crate::schema::{Kind as Of, Rule, Schema};
        let mut j = J::default();
        let ty = j.create(7, "Person", "");
        let someone = j.create(7, "Anna", "");
        j.freeze(7, B, "Before types", false).unwrap();
        let rule = Rule {
            kind: Of::Text,
            required: false,
        };
        j.commit(
            7,
            Change::DefineSchema {
                id: ty,
                base: 1,
                schema: Schema::from([("mail".into(), rule)]),
            },
        );
        let binding = Reference {
            id: ty,
            revision: 2,
        };
        j.commit(
            7,
            Change::BindSchema {
                id: someone,
                base: 1,
                binding,
                properties: Properties::new(),
            },
        );
        for (id, base) in [(ty, 2), (someone, 2)] {
            let change = Change::RestoreBaseline {
                baseline: B,
                objects: alloc::vec![(id, base)],
            };
            assert_eq!(j.try_commit(7, change), Err(Error::Malformed), "{id}");
        }
        let d = j.diff(B, None, 7);
        assert_eq!(d[0].parts, [Part::Definition]);
        assert_eq!(d[1].parts, [Part::Type]);
    }

    #[test]
    fn records_round_trip() {
        for c in [
            Change::Baseline {
                id: u64::MAX,
                name: "Prima".into(),
                shared: true,
                objects: alloc::vec![(1, 2), (3, 4)],
            },
            Change::RestoreBaseline {
                baseline: 9,
                objects: alloc::vec![(1, 2)],
            },
        ] {
            let r = rec(3, c);
            let b = r.encode();
            assert_eq!(Record::decode(&b), Ok(r));
            assert_eq!(Record::decode(&b[..b.len() - 1]), Err(Error::Malformed));
        }
        let many = Change::RestoreBaseline {
            baseline: 9,
            objects: (0..=MAX_RESTORE as u64).map(|i| (i, 1)).collect(),
        };
        assert_eq!(
            Record::decode(&rec(3, many).encode()),
            Err(Error::Malformed)
        );
    }
}
