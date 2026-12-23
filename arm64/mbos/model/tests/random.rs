//! Randomized differential checks of the model's invariants (seeded, reproducible):
//! replay rebuilds exactly the live store, a refused record changes nothing, a power cut
//! recovers a prefix, damage is never accepted silently, "as of" equals the prefix it names,
//! impact equals a brute-force search of the visible live graph, and search by a link never
//! reveals an unreadable target; a baseline equals the prefix it was made at, for ever, and
//! comparisons equal a comparison of the two prefixes and name nothing hidden. Run with `MBOS_RANDOM_CASES=N` for more cases.
use mbos_model::SYSTEM;
use mbos_model::baseline::{self, Side};
use mbos_model::bundle;
use mbos_model::graph::impact;
use mbos_model::journal::{Digest, frame, replay, replay_at};
use mbos_model::schema::{Kind, Rule, Schema};
use mbos_model::semantic::{Properties, Reference, Value};
use mbos_model::store::{Change, Field, Record, Stamp, Store};
use std::collections::{BTreeMap, VecDeque};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }
    fn word(&mut self) -> String {
        const W: [&str; 8] = ["alpha", "Beta", "gamma", "Roma", "mario", "x", "dati", "ok"];
        W[self.below(8) as usize].into()
    }
}

const KEYS: [&str; 5] = ["a", "b", "link", "owner", "n"];

fn value(g: &mut Rng, s: &Store) -> Value {
    match g.below(4) {
        0 => Value::Text(g.word()),
        1 => Value::Integer(g.below(50) as i64 - 10),
        2 => Value::Boolean(g.chance(50)),
        _ => {
            // Mostly existing targets, sometimes missing ones; live or pinned.
            let id = g.below(s.next_id() + 1);
            let revision = if g.chance(60) { 0 } else { g.below(4) };
            Value::Reference(Reference { id, revision })
        }
    }
}

fn properties(g: &mut Rng, s: &Store) -> Properties {
    let mut p = Properties::new();
    for _ in 0..g.below(4) {
        p.insert(KEYS[g.below(5) as usize].into(), value(g, s));
    }
    p
}

fn base(g: &mut Rng, s: &Store, id: u64) -> u64 {
    let cur = s.get(id).map_or(0, |o| o.revision());
    if g.chance(85) { cur } else { g.below(cur + 2) } // stale or future bases
}

fn change(g: &mut Rng, s: &Store) -> Change {
    let next = s.next_id();
    let id = if g.chance(90) {
        1 + g.below(next.max(2) - 1)
    } else {
        next + g.below(3)
    };
    match g.below(12) {
        10 => {
            // Mostly the exact present, sometimes a manifest that lies about it.
            let mut objects = baseline::manifest(s, |id| id % 5 != 1);
            if g.chance(20)
                && let Some(o) = objects.last_mut()
            {
                o.1 += g.below(2) * 2;
            }
            Change::Baseline {
                id: if g.chance(90) { g.next() } else { 7 },
                name: format!("{} {}", g.word(), g.below(20)),
                shared: g.chance(50),
                objects,
            }
        }
        11 => {
            let n = g.below(s.baselines.len() as u64 + 1) as usize;
            let (baseline, held) = s.baselines.iter().nth(n).map_or((3, vec![1]), |(id, b)| {
                (*id, b.objects.keys().copied().collect())
            });
            Change::RestoreBaseline {
                baseline,
                objects: held
                    .into_iter()
                    .filter(|_| g.chance(30))
                    .take(3)
                    .map(|id| (id, s.get(id).map_or(0, |o| o.revision())))
                    .collect(),
            }
        }
        0 | 1 => Change::Create {
            id: if g.chance(90) { next } else { id },
            name: g.word(),
            text: g.word(),
        },
        2 => Change::Revise {
            id,
            base: base(g, s, id),
            text: format!("{} {}", g.word(), g.word()),
            restored_from: 0,
        },
        3 => Change::Set {
            id,
            field: match g.below(4) {
                0 => Field::Name(g.word()),
                1 => Field::Name(if g.chance(50) {
                    " ".into()
                } else {
                    "a\nb".into()
                }), // invalid
                2 => Field::Collection(if g.chance(30) {
                    String::new()
                } else {
                    g.word()
                }),
                _ => Field::Trashed(g.chance(50)),
            },
        },
        4 | 5 => Change::Properties {
            id,
            base: base(g, s, id),
            properties: properties(g, s),
        },
        6 => {
            let mut schema = Schema::new();
            for _ in 0..1 + g.below(3) {
                let kind = [Kind::Text, Kind::Integer, Kind::Boolean, Kind::Reference]
                    [g.below(4) as usize];
                schema.insert(
                    KEYS[g.below(5) as usize].into(),
                    Rule {
                        kind,
                        required: g.chance(40),
                    },
                );
            }
            Change::DefineSchema {
                id,
                base: base(g, s, id),
                schema,
            }
        }
        7 => {
            let target = 1 + g.below(next);
            let revision = s.get(target).map_or(1, |o| o.revision());
            Change::BindSchema {
                id,
                base: base(g, s, id),
                binding: Reference {
                    id: target,
                    revision,
                },
                properties: properties(g, s),
            }
        }
        _ => {
            let data: Vec<u8> = (0..g.below(40)).map(|_| g.next() as u8).collect();
            if g.chance(50) {
                Change::Bytes {
                    id: next,
                    base: 0,
                    name: g.word(),
                    data,
                }
            } else {
                Change::Bytes {
                    id,
                    base: base(g, s, id),
                    name: String::new(),
                    data,
                }
            }
        }
    }
}

/// The visible live graph searched breadth first: what `impact` must return.
fn brute_impact(s: &Store, target: u64, readable: &dyn Fn(u64) -> bool) -> Vec<(u64, usize)> {
    let mut dist = BTreeMap::from([(target, 0usize)]);
    let mut queue = VecDeque::from([target]);
    while let Some(t) = queue.pop_front() {
        let d = dist[&t];
        for (&id, o) in &s.objects {
            if dist.contains_key(&id) || !readable(id) {
                continue;
            }
            let links = o
                .latest()
                .properties
                .values()
                .any(|v| matches!(v, Value::Reference(r) if r.revision == 0 && r.id == t));
            if links && readable(t) {
                dist.insert(id, d + 1);
                queue.push_back(id);
            }
        }
    }
    let mut out: Vec<_> = dist.into_iter().filter(|&(id, _)| id != target).collect();
    out.sort_by_key(|&(id, d)| (d, id));
    out
}

fn run(seed: u64, steps: usize, monotone: bool) {
    let mut g = Rng(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1);
    let mut live = Store::default();
    let mut journal = Vec::new();
    let mut ends = vec![0usize];
    let mut heads: Vec<Digest> = vec![[0; 32]];
    let mut times = vec![0u64];
    let (mut head, mut time, mut last) = ([0u8; 32], 1_000u64, None::<u64>);
    let mut refused = 0;
    for step in 0..steps {
        time = if monotone || g.chance(85) {
            time + 1 + g.below(5)
        } else {
            time.saturating_sub(g.below(20))
        };
        let anomaly = last.is_some_and(|l| time < l);
        let source = ["desktop", "editor", "restore", "import:a.bin"][g.below(4) as usize];
        let reason = if g.chance(50) {
            String::new()
        } else {
            g.word()
        };
        let rec = Record {
            stamp: Some(Stamp {
                time,
                anomaly,
                source: source.into(),
                reason,
            }),
            principal: 1 + g.below(3) as u32,
            change: change(&mut g, &live),
        };
        assert_eq!(
            Record::decode(&rec.encode()).as_ref(),
            Ok(&rec),
            "seed {seed} step {step}: codec round trip"
        );
        if live.apply(rec.clone()).is_err() {
            refused += 1;
            continue;
        }
        last = Some(time); // D5: compared with the previous dated record, not the latest time
        let (f, d) = frame(&head, &rec);
        head = d;
        journal.extend(f);
        ends.push(journal.len());
        heads.push(head);
        times.push(time);
    }
    let n = ends.len() - 1;
    assert!(
        n > steps / 5 && refused > steps / 20,
        "seed {seed}: generator too narrow ({n} accepted, {refused} refused)"
    );

    // Replay is the authority: it rebuilds exactly the live store (so refusals changed nothing).
    let r = replay(&journal).unwrap_or_else(|e| panic!("seed {seed}: replay {e:?}"));
    assert_eq!(
        (r.records as usize, r.torn, r.head),
        (n, 0, head),
        "seed {seed}"
    );
    assert!(
        r.store == live,
        "seed {seed}: replay differs from the live store"
    );

    let prefix = |k: usize| replay(&journal[..ends[k]]).unwrap().store;
    for _ in 0..8 {
        // A power cut anywhere recovers the last whole record, the same state as that prefix.
        let cut = g.below(journal.len() as u64 + 1) as usize;
        let k = ends.iter().rposition(|&e| e <= cut).unwrap();
        let rc = replay(&journal[..cut]).unwrap_or_else(|e| panic!("seed {seed} cut {cut}: {e:?}"));
        assert_eq!(
            (rc.records as usize, rc.valid as usize, rc.torn as usize),
            (k, ends[k], cut - ends[k]),
            "seed {seed} cut {cut}"
        );
        let at = replay_at(&journal, &heads[k]).unwrap();
        assert!(
            rc.store == at.store,
            "seed {seed}: replay_at({k}) differs from the cut"
        );

        // A flipped byte is never accepted as the whole journal.
        let mut bad = journal.clone();
        let pos = g.below(bad.len() as u64) as usize;
        bad[pos] ^= 1 << g.below(8);
        if let Ok(rb) = replay(&bad) {
            assert!(
                (rb.records as usize) < n,
                "seed {seed}: flip at {pos} accepted silently"
            );
        }

        // "As of" a recorded time shows exactly the prefix that ended there.
        if monotone {
            let k = g.below(n as u64 + 1) as usize;
            let p = prefix(k);
            for (id, o) in &live.objects {
                match p.get(*id) {
                    Some(po) => {
                        assert_eq!(
                            o.revision_at(times[k]),
                            po.revision(),
                            "seed {seed} k {k} id {id}"
                        );
                        assert_eq!(o.name_at(times[k]), po.name, "seed {seed} k {k} id {id}");
                    }
                    None => assert_eq!(o.revision_at(times[k]), 0, "seed {seed} k {k} id {id}"),
                }
            }
        }
    }

    // A baseline is the prefix it was made at: revisions, names, collections, and where
    // live links led; comparing two is comparing those two prefixes.
    let made: Vec<(u64, Store)> = (1..=n)
        .filter_map(|k| {
            let b = Record::decode(&journal[ends[k - 1] + mbos_model::journal::HEADER..ends[k]]);
            match b.unwrap().change {
                Change::Baseline { id, .. } => Some((id, prefix(k))),
                _ => None,
            }
        })
        .collect();
    assert_eq!(made.len(), live.baselines.len(), "seed {seed}");
    for (id, then) in &made {
        let b = &live.baselines[id];
        for (&o, f) in &b.objects {
            let t = then.get(o).unwrap();
            assert_eq!(
                baseline::frozen(&live, b, o),
                Some((t.revision(), t.name.as_str(), t.collection.as_str())),
                "seed {seed}: baseline {id} object {o}"
            );
            for v in live.get(o).unwrap().at(f.rev).unwrap().properties.values() {
                if let Value::Reference(r) = v {
                    let want = if r.revision != 0 {
                        r.revision
                    } else if b.objects.contains_key(&r.id) {
                        then.get(r.id).unwrap().revision()
                    } else {
                        0
                    };
                    assert_eq!(baseline::resolve(&live, b, *r), want, "seed {seed}");
                }
            }
        }
    }
    let veil = g.next();
    let shown = move |id: u64| (id ^ veil) % 4 != 0;
    for pair in made.windows(2) {
        let (a, b) = (&live.baselines[&pair[0].0], &live.baselines[&pair[1].0]);
        let seen: BTreeMap<u64, _> = baseline::compare(&live, Side::At(a), Side::At(b), 0, shown)
            .map(|d| (d.id, d))
            .collect();
        for &id in live.objects.keys() {
            let state = |m: &(u64, Store), b: &baseline::Baseline| {
                b.objects.contains_key(&id).then(|| {
                    let o = m.1.get(id).unwrap();
                    (o.revision(), o.name.clone(), o.collection.clone())
                })
            };
            let (x, y) = (state(&pair[0], a), state(&pair[1], b));
            let own = x != y;
            match seen.get(&id) {
                Some(d) => {
                    assert!(shown(id), "seed {seed}: comparison names hidden {id}");
                    assert_eq!(own, d.kind != baseline::Kind::Follows, "seed {seed} {d:?}");
                    for p in &d.parts {
                        if let baseline::Part::Link { before, after, .. } = p {
                            assert!(before.iter().chain(after).all(|e| shown(e.id)));
                        }
                    }
                }
                None => assert!(
                    !own || !shown(id),
                    "seed {seed}: change of {id} not reported"
                ),
            }
        }
    }

    // Impact and search never reveal what the reader cannot read.
    let hidden = g.next();
    let readable = move |id: u64| (id ^ hidden) % 3 != 0;
    for (&id, o) in &live.objects {
        let got = impact(&live, id, readable)
            .map(|v| v.iter().map(|i| (i.id, i.distance)).collect::<Vec<_>>());
        if readable(id) {
            assert_eq!(
                got,
                Ok(brute_impact(&live, id, &readable)),
                "seed {seed}: impact of {id}"
            );
        } else {
            assert!(got.is_err(), "seed {seed}: impact of unreadable {id}");
        }
        for (k, v) in &o.latest().properties {
            if let Value::Reference(r) = v {
                let q = format!("{k}:{}", r.id);
                let by_name = o.name.to_lowercase().contains(&q)
                    || o.latest().text.to_lowercase().contains(&q);
                assert_eq!(
                    o.matches(&q, readable),
                    by_name || readable(r.id),
                    "seed {seed}: search {q} on {id}"
                );
            }
        }
    }
}

/// Some object bound to some type at its current revision, with fields that fit it.
fn fitting(g: &mut Rng, s: &Store) -> Option<Change> {
    let types: Vec<(u64, &Schema)> = s
        .objects
        .iter()
        .filter_map(|(id, o)| Some((*id, o.latest().schema.as_ref()?)))
        .collect();
    let (ty, schema) = *types.get(g.below(types.len() as u64) as usize)?;
    let properties = schema
        .iter()
        .map(|(k, r)| {
            let v = match r.kind {
                Kind::Text => Value::Text(g.word()),
                Kind::Integer => Value::Integer(7),
                Kind::Boolean => Value::Boolean(true),
                Kind::Reference => Value::Reference(Reference {
                    id: ty,
                    revision: 0,
                }),
            };
            (k.clone(), v)
        })
        .collect();
    let id = 1 + g.below(s.next_id() - 1);
    Some(Change::BindSchema {
        id,
        base: s.get(id)?.revision(),
        binding: Reference {
            id: ty,
            revision: s.get(ty)?.revision(),
        },
        properties,
    })
}

/// A direct change and the same change proposed and approved are accepted or refused alike
/// and leave the same object; a refused proposal and a pending one change nothing.
#[test]
fn an_approved_proposal_does_exactly_what_the_direct_change_would() {
    const ANNA: u32 = 1000;
    const BRUNO: u32 = 1001;
    let rec = |principal, change| Record {
        stamp: None,
        principal,
        change,
    };
    let account = |principal, name: &str| Change::Account {
        principal,
        name: name.into(),
        admin: principal == ANNA,
        salt: [1; 16],
        iterations: 1,
        hash: [2; 32],
    };
    let (mut same, mut refused, mut kinds) = (0, 0, [0; 7]);
    for seed in 1..=cases() {
        let mut g = Rng(seed.wrapping_mul(0x51_7C_C1_B7_27_22_0A_95) | 1);
        let mut s = Store::default();
        let mut log = vec![
            rec(1, account(ANNA, "Anna")),
            rec(ANNA, account(BRUNO, "Bruno")),
        ];
        for _ in 0..60 {
            log.push(rec(ANNA, change(&mut g, &s)));
            // Kept only if accepted.
            s = Store::default();
            log.retain(|r| s.apply(r.clone()).is_ok());
        }
        let twin = |extra: &[Record]| {
            let mut s = Store::default();
            for r in log.iter().chain(extra) {
                let _ = s.apply(r.clone());
            }
            s
        };
        for _ in 0..40 {
            let c = match fitting(&mut g, &s) {
                Some(c) if g.chance(20) => c,
                _ => change(&mut g, &s),
            };
            // An attribute is set on whatever is current.
            const NOW: u64 = u64::MAX;
            let Some((id, base, candidate)) = c.clone().into_candidate(NOW) else {
                continue;
            };
            let Some(now) = s.get(id).map(|o| o.revision()) else {
                continue;
            };
            // 0 is the base of ending governance only.
            let base = match base {
                0 => continue,
                NOW => now,
                b => b,
            };
            let mut direct = twin(&[]);
            let done = direct.apply(rec(ANNA, c.clone()));
            let mut proposed = twin(&[
                rec(
                    ANNA,
                    Change::Share {
                        id,
                        to: BRUNO,
                        edit: true,
                    },
                ),
                rec(ANNA, Change::Govern { id, on: true }),
            ]);
            let before = proposed.get(id).unwrap().clone();
            let asked = proposed.apply(rec(
                ANNA,
                Change::ProposeObject {
                    id,
                    base,
                    candidate,
                    reason: String::new(),
                    joins: seed % 2 == 0,
                },
            ));
            assert_eq!(
                proposed.get(id),
                Some(&before),
                "seed {seed}: applied early"
            );
            assert_eq!(
                done.is_ok(),
                asked.is_ok(),
                "seed {seed}: {c:?}: {done:?} {asked:?}"
            );
            if done.is_err() {
                assert_eq!(done.err(), asked.err(), "seed {seed}: {c:?}");
                refused += 1;
                continue;
            }
            let baseline = [0; 32];
            let decide = Change::Decide {
                proposal: proposed.governance.last,
                approve: true,
                baseline,
            };
            proposed.apply(rec(BRUNO, decide)).unwrap();
            let (a, b) = (direct.get(id).unwrap(), proposed.get(id).unwrap());
            assert!(
                a.latest().same_content(b.latest())
                    && (&a.name, &a.collection, a.trashed) == (&b.name, &b.collection, b.trashed),
                "seed {seed}: {c:?}"
            );
            same += 1;
            kinds[match c {
                Change::Revise { .. } => 0,
                Change::Bytes { .. } => 1,
                Change::Properties { .. } => 2,
                Change::DefineSchema { .. } => 3,
                Change::BindSchema { .. } => 4,
                _ => 5,
            }] += 1;
        }
    }
    assert!(
        same > 100 && refused > 20 && kinds[..6].iter().all(|&k| k > 0),
        "generator too narrow: {same} {refused} {kinds:?}"
    );
}

/// A random model exported and imported elsewhere is the same model under other numbers:
/// history, links, types, effects; again it does nothing; what is hidden is not in it.
#[test]
fn a_random_model_survives_the_journey() {
    for seed in 1..=cases() {
        let mut g = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let rec = |principal, change| Record {
            stamp: None,
            principal,
            change,
        };
        let new = |n: u8| {
            let mut s = Store::default();
            s.apply(rec(SYSTEM, Change::Instance { id: [n; 16] }))
                .unwrap();
            s
        };
        let mut a = new(1);
        for _ in 0..60 {
            let c = if g.chance(25) {
                fitting(&mut g, &a)
            } else {
                None
            };
            let c = c.unwrap_or_else(|| change(&mut g, &a));
            let _ = a.apply(rec(2, c));
        }
        let all = g.chance(50);
        let see = |id: u64| all || id % 5 != 1;
        let bytes = bundle::export(&a, 2, &[], 0, &see).unwrap();
        let b = bundle::decode(&bytes).unwrap();
        assert!(b.model.objects.values().all(|o| see(o.origin.unwrap().id)));
        assert_eq!(
            b.model.objects.len(),
            a.objects.keys().filter(|id| see(**id)).count()
        );
        let mut j = new(2);
        let _ = j.apply(rec(
            2,
            Change::Create {
                id: 1,
                name: "First".into(),
                text: "".into(),
            },
        ));
        if b.model.objects.is_empty() {
            continue;
        }
        for r in bundle::records(2, &bytes) {
            j.apply(r).unwrap();
        }
        let here: BTreeMap<u64, u64> = j
            .objects
            .iter()
            .filter_map(|(id, o)| Some((o.origin?.id, *id)))
            .collect();
        for (&old, &id) in &here {
            let effects = |s: &Store, id: u64, see: &dyn Fn(u64) -> bool| {
                let mut v: Vec<_> = impact(s, id, see)
                    .unwrap()
                    .iter()
                    .map(|i| (i.id, i.distance))
                    .collect();
                v.sort();
                v
            };
            let mut before = effects(&a, old, &see);
            before.iter_mut().for_each(|i| i.0 = here[&i.0]);
            before.sort();
            assert_eq!(before, effects(&j, id, &|_| true), "seed {seed}");
            let (x, y) = (&a.objects[&old], &j.objects[&id]);
            assert_eq!((&x.name, x.trashed), (&y.name, y.trashed));
            assert_eq!(x.revision(), y.revision());
        }
        let p = bundle::plan(&j, 2, &b).unwrap();
        assert!(!p.acts(), "seed {seed}");
        if all {
            assert!(!bundle::plan(&a, 2, &b).unwrap().acts(), "seed {seed}");
        }
    }
}

fn cases() -> u64 {
    std::env::var("MBOS_RANDOM_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(40)
}

#[test]
fn random_histories_keep_every_model_invariant() {
    for seed in 1..=cases() {
        run(seed, 300, true);
    }
}

#[test]
fn random_histories_with_clock_jumps_still_replay_and_recover() {
    for seed in 1..=cases() {
        run(seed + 1_000_000, 300, false);
    }
}

/// Every decoder that sees bytes from a client, a disk or a guide file: no panic on any
/// input, and what decodes re-encodes to the same value (one encoding per value).
#[test]
fn decoders_never_panic_and_round_trip_what_they_accept() {
    use mbos_model::proto::{Control, Reply, Request};
    let mut g = Rng(0xD1CE);
    let mut live = Store::default();
    let mut valid: Vec<Vec<u8>> = Vec::new();
    for _ in 0..400 {
        let rec = Record {
            stamp: Some(Stamp {
                time: 5,
                anomaly: false,
                source: "desktop".into(),
                reason: g.word(),
            }),
            principal: 1,
            change: change(&mut g, &live),
        };
        valid.push(rec.encode());
        let _ = live.apply(rec);
    }
    let (mut accepted, mut tried) = (0, 0);
    for i in 0..cases() * 5_000 {
        let mut b: Vec<u8> = if i % 2 == 0 {
            let mut b = valid[g.below(valid.len() as u64) as usize].clone();
            for _ in 0..1 + g.below(3) {
                let p = g.below(b.len() as u64) as usize;
                b[p] ^= 1 << g.below(8);
            }
            b.truncate(b.len() - g.below(3).min(b.len() as u64) as usize);
            b
        } else {
            (0..g.below(64)).map(|_| g.next() as u8).collect()
        };
        if b.len() > 4 && g.chance(70) {
            b[4] = g.below(64) as u8;
        } // reach every request kind
        tried += 1;
        if let Ok(rec) = Record::decode(&b) {
            accepted += 1;
            assert_eq!(Record::decode(&rec.encode()), Ok(rec));
        }
        if let Ok((seq, req)) = Request::decode(&b) {
            assert_eq!(Request::decode(&req.encode(seq)), Ok((seq, req)));
        }
        if let Ok((seq, rep)) = Reply::decode(&b) {
            assert_eq!(Reply::decode(&rep.encode(seq)), Ok((seq, rep)));
        }
        if let Ok((seq, req)) = mbos_model::proto::LoginRequest::decode(&b) {
            assert_eq!(
                mbos_model::proto::LoginRequest::decode(&req.encode(seq)),
                Ok((seq, req))
            );
        }
        if let Ok((seq, rep)) = mbos_model::proto::LoginReply::decode(&b) {
            assert_eq!(
                mbos_model::proto::LoginReply::decode(&rep.encode(seq)),
                Ok((seq, rep))
            );
        }
        if let Ok(n) = mbos_model::proto::SessionNotice::decode(&b) {
            assert_eq!(mbos_model::proto::SessionNotice::decode(&n.encode()), Ok(n));
        }
        if let Ok(c) = Control::decode(&b) {
            assert_eq!(Control::decode(&c.encode()), Ok(c));
        }
        let _ = replay(&b);
        if let Ok(s) = std::str::from_utf8(&b) {
            let _ = mbos_model::guide::parse(s);
        }
    }
    assert!(
        accepted > 0 && accepted < tried,
        "fuzz reached no decoded record ({accepted}/{tried})"
    );
}
