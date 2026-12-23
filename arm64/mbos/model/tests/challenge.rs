//! Runnable oracles of the Challenge Suite (docs/ASOT_CHALLENGE_SUITE.md, v0.3).
//!
//! `cargo test --locked -p mbos-model --test challenge -- --nocapture --test-threads=1`
//!
//! Each oracle prints one line, PASS or FAIL, with its fixture and the fixture's SHA-256.
//! What a scenario asks and MBOS cannot do is printed as FAIL with the missing capability:
//! a scenario passes only when all its lines do. The ground truth is in `challenge/`.
use mbos_model::acl::FIRST_PRINCIPAL;
use mbos_model::baseline;
use mbos_model::bundle;
use mbos_model::graph::{self, impact};
use mbos_model::journal::{self, Digest, HEADER, frame, replay, replay_at};
use mbos_model::preview;
use mbos_model::schema::{Kind, Rule, Schema};
use mbos_model::semantic::{Properties, Reference, Value};
use mbos_model::store::{Change, Record, Store};
use mbos_model::trace::{self, Relation};
use mbos_model::{Error, SYSTEM};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const GRAPH: &str = include_str!("../challenge/graph.txt");
const BUDGET: &str = include_str!("../challenge/budget.txt");
const ANNA: u32 = FIRST_PRINCIPAL;
const BRUNO: u32 = FIRST_PRINCIPAL + 1;

/// What the suite asks and this system does not have.
const MISSING: [(&str, &str); 14] = [
    (
        "ASC-01.interfaces",
        "one interface only (the model service): no browser, ModelFS or planning application to agree with",
    ),
    (
        "ASC-01.units",
        "no units or dates as value types: a field is text, integer, boolean or link",
    ),
    (
        "ASC-02.relation-types",
        "relations are named by their field, not declared types with allowed ends",
    ),
    (
        "ASC-03.rules",
        "no field-level rules, thresholds or outcomes (ok, violated, unknown): impact is reachability",
    ),
    (
        "ASC-04.coverage",
        "no evidence lifecycle, coverage computation or release gate",
    ),
    (
        "ASC-05.revalidation",
        "no evidence lifecycle or field-level invalidation; effects are simulated messages only",
    ),
    (
        "ASC-06.checkpoint",
        "no journal head kept outside the machine by the system: ASC-06.tampering is given one by the test",
    ),
    ("ASC-06.render", "no rendering of a baseline as files"),
    (
        "ASC-07.batch",
        "no atomic change of several objects by an application (only restoring a baseline and importing), no operation identifiers",
    ),
    (
        "ASC-07.transfer",
        "ownership of a document cannot be transferred",
    ),
    (
        "ASC-08.system-model",
        "services, configuration and observed state are not model objects",
    ),
    (
        "ASC-09.authority",
        "owners, shares and approval settings do not travel; imported history is a claim beside the importer's record",
    ),
    ("ASC-09.kernel", "one platform only (ADR-0026)"),
    (
        "ASC-10.import",
        "no reading of DOCX or PDF, source anchors, ontology proposals or live AI client",
    ),
];

fn hex(d: &[u8]) -> String {
    d.iter().map(|b| format!("{b:02x}")).collect()
}

fn pass(oracle: &str, name: &str, fixture: &str, what: String) {
    let sha = hex(&bundle::seal(fixture.as_bytes()));
    println!("PASS {oracle} [{name} sha256:{}] {what}", &sha[..16]);
}

/// A model with the journal that made it and the names of its objects.
#[derive(Default)]
struct World {
    store: Store,
    bytes: Vec<u8>,
    head: Digest,
    ids: BTreeMap<String, u64>,
    baselines: BTreeMap<String, (u64, Digest)>,
}

impl World {
    fn new(instance: u8) -> World {
        let mut w = World::default();
        let id = [instance; 16];
        w.go(SYSTEM, Change::Instance { id }).unwrap();
        for (p, name) in [(ANNA, "Anna"), (BRUNO, "Bruno")] {
            let change = Change::Account {
                principal: p,
                name: name.into(),
                admin: p == ANNA,
                salt: [1; 16],
                iterations: 1,
                hash: [2; 32],
            };
            w.go(if p == ANNA { SYSTEM } else { ANNA }, change).unwrap();
        }
        w
    }
    fn go(&mut self, by: u32, change: Change) -> Result<(u64, u64), Error> {
        let rec = Record {
            stamp: None,
            principal: by,
            change,
        };
        let done = self.store.apply(rec.clone())?;
        let (f, h) = frame(&self.head, &rec);
        self.bytes.extend(f);
        self.head = h;
        Ok(done)
    }
    fn create(&mut self, name: &str, text: &str) -> u64 {
        let id = self.store.next_id();
        let (name, text) = (name.into(), text.into());
        self.go(ANNA, Change::Create { id, name, text }).unwrap().0
    }
    fn revise(&mut self, by: u32, id: u64, base: u64, text: &str) -> Result<(u64, u64), Error> {
        let text = text.into();
        self.go(
            by,
            Change::Revise {
                id,
                base,
                text,
                restored_from: 0,
            },
        )
    }
    fn rev(&self, id: u64) -> u64 {
        self.store.get(id).unwrap().revision()
    }
    fn fields(&mut self, id: u64, edit: impl FnOnce(&mut Properties)) {
        let mut properties = self.store.get(id).unwrap().latest().properties.clone();
        edit(&mut properties);
        let base = self.rev(id);
        let change = Change::Properties {
            id,
            base,
            properties,
        };
        self.go(ANNA, change).unwrap();
    }
    fn reads(&self, id: u64) -> bool {
        self.store.can(ANNA, id, false)
    }
    fn name(&self, id: u64) -> &str {
        &self.store.get(id).unwrap().name
    }

    /// The answer to one query of the fixture, in the fixture's words.
    fn ask(&self, q: &[&str]) -> String {
        let at = |id, revision| Reference { id, revision };
        let id = |n: &str| self.ids[n];
        let see = |i: u64| self.reads(i);
        let relation = |r: &Relation| match r {
            Relation::Property(k) => k.clone(),
            r => format!("{r:?}"),
        };
        let mut v: Vec<String> = match q {
            ["out", n] => trace::outgoing(&self.store, at(id(n), 0), see)
                .unwrap()
                .iter()
                .map(|e| {
                    let to = self.name(e.target.id);
                    format!("{}>{to}@{}", relation(&e.relation), e.resolved_revision)
                })
                .collect(),
            ["in", n, by @ ..] => trace::incoming(&self.store, at(id(n), 0), see)
                .unwrap()
                .iter()
                .filter(|e| by.is_empty() || by[1] == relation(&e.relation))
                .map(|e| format!("{}.{}", self.name(e.source.id), relation(&e.relation)))
                .collect(),
            // Distance first, then the order the fixture names them in.
            ["impact", n] => {
                return impact(&self.store, id(n), see)
                    .unwrap()
                    .iter()
                    .map(|i| format!("{}:{}", self.name(i.id), i.distance))
                    .collect::<Vec<_>>()
                    .join(" ");
            }
            // One shortest way back for each object at the largest distance but the cycle's.
            ["trail", n] => ["component", "alternate"]
                .iter()
                .map(|from| self.trail(id(from), id(n)))
                .collect(),
            ["baseline", b] => {
                let b = &self.store.baselines[&self.baselines[*b].0];
                let mut out = Vec::new();
                for (&o, f) in &b.objects {
                    let rev = self.store.get(o).unwrap().at(f.rev).unwrap();
                    for (k, v) in &rev.properties {
                        if let Value::Reference(r) = v {
                            let to = baseline::resolve(&self.store, b, *r);
                            out.push(format!("{}.{k}>{}@{to}", self.name(o), self.name(r.id)));
                        }
                    }
                }
                out
            }
            ["revision", b, n] => {
                let b = &self.store.baselines[&self.baselines[*b].0];
                vec![b.objects[&id(n)].rev.to_string()]
            }
            q => panic!("unknown query {q:?}"),
        };
        if q[0] != "trail" {
            v.sort();
        }
        v.join(" ")
    }

    /// The live path from `from` to `to`, following outgoing links breadth first.
    fn trail(&self, from: u64, to: u64) -> String {
        let mut back = BTreeMap::from([(from, 0)]);
        let mut open = VecDeque::from([from]);
        while let Some(x) = open.pop_front() {
            let source = Reference { id: x, revision: 0 };
            for e in trace::outgoing(&self.store, source, |i| self.reads(i)).unwrap() {
                if e.target.revision == 0 && !back.contains_key(&e.target.id) {
                    back.insert(e.target.id, x);
                    open.push_back(e.target.id);
                }
            }
        }
        let (mut path, mut x) = (Vec::new(), to);
        while x != 0 {
            path.push(self.name(x).to_string());
            x = back[&x];
        }
        path.reverse();
        path.join(">")
    }
}

type Expected = (String, String);

/// Plays the fixture; checks each `expect` where it stands. Returns the model at the end
/// and the expectations that hold there (about baselines, and the last word on the rest).
fn play(text: &str) -> (World, usize, Vec<Expected>) {
    let mut w = World::new(1);
    let (mut checks, mut last) = (0, BTreeMap::new());
    let mut names = 0;
    for line in text.lines().map(str::trim) {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            [] => {}
            [c, ..] if c.starts_with('#') => {}
            ["node", n] => {
                let id = w.create(n, "");
                w.ids.insert((*n).into(), id);
            }
            ["link", n, key, to, pin] => {
                let revision = if *pin == "live" {
                    0
                } else {
                    pin.parse().unwrap()
                };
                let id = w.ids[*to];
                w.fields(w.ids[*n], |p| {
                    p.insert((*key).into(), Value::Reference(Reference { id, revision }));
                });
                last.clear();
            }
            ["unlink", n, key] => {
                w.fields(w.ids[*n], |p| {
                    p.remove(*key).unwrap();
                });
                last.clear();
            }
            ["revise", n] => {
                let id = w.ids[*n];
                w.revise(ANNA, id, w.rev(id), &format!("later {}", w.rev(id)))
                    .unwrap();
                last.clear();
            }
            ["baseline", b] => {
                names += 1;
                let objects = baseline::manifest(&w.store, |i| w.reads(i));
                let change = Change::Baseline {
                    id: names,
                    name: (*b).into(),
                    shared: false,
                    objects,
                };
                w.go(ANNA, change).unwrap();
                w.baselines.insert((*b).into(), (names, w.head));
            }
            ["expect", rest @ ..] => {
                let at = rest.iter().position(|x| *x == "=").unwrap();
                let (q, want) = (&rest[..at], rest[at + 1..].join(" "));
                let got = w.ask(q);
                let sorted = |s: &str| s.split(' ').map(String::from).collect::<BTreeSet<_>>();
                // Impact: any order within one distance.
                if q[0] == "impact" {
                    assert_eq!(sorted(&got), sorted(&want), "{line}");
                    assert_eq!(got.split(' ').count(), want.split(' ').count(), "{line}");
                } else {
                    assert_eq!(got, want, "{line}");
                }
                checks += 1;
                last.insert(q.join(" "), got);
            }
            w => panic!("unknown line {w:?}"),
        }
    }
    (w, checks, last.into_iter().collect())
}

/// The numbers of the budget fixture.
fn numbers() -> BTreeMap<&'static str, u64> {
    BUDGET
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once(' '))
        .map(|(k, v)| (k, v.trim().parse().unwrap()))
        .collect()
}

/// The budget as an integer field of a typed object, and its followers.
fn budget() -> (World, u64, Vec<u64>, Vec<u64>, usize) {
    let n = numbers();
    let mut w = World::new(1);
    let kind = w.create("Budget type", "");
    let rule = Rule {
        kind: Kind::Integer,
        required: true,
    };
    let schema = Schema::from([("amount".into(), rule)]);
    let id = kind;
    w.go(
        ANNA,
        Change::DefineSchema {
            id,
            base: 1,
            schema,
        },
    )
    .unwrap();
    let budget = w.create("Budget", "");
    let binding = Reference {
        id: kind,
        revision: 2,
    };
    let bind = Change::BindSchema {
        id: budget,
        base: 1,
        binding,
        properties: amount(n["before"]),
    };
    w.go(ANNA, bind).unwrap();
    let mut links = 0;
    let mut follow = |w: &mut World, count: u64, revision| -> Vec<u64> {
        (0..count)
            .map(|i| {
                let id = w.create(&format!("Report {i}"), "");
                let to = Value::Reference(Reference {
                    id: budget,
                    revision,
                });
                w.fields(id, |p| {
                    p.insert("budget".into(), to);
                });
                links += 1;
                id
            })
            .collect()
    };
    let live = follow(&mut w, n["live"], 0);
    let pinned = follow(&mut w, n["pinned"], 2);
    for i in 0..n["coincidence"] {
        w.create(&format!("Other {i}"), &format!("{} people", n["before"]));
    }
    (w, budget, live, pinned, links)
}

fn amount(n: u64) -> Properties {
    Properties::from([("amount".into(), Value::Integer(n as i64))])
}

/// What document `id` says the budget is, by following its link.
fn says(s: &Store, id: u64) -> i64 {
    let source = Reference { id, revision: 0 };
    let (_, rev) = graph::resolve_property(s, source, "budget", |_| true).unwrap();
    match &rev.properties["amount"] {
        Value::Integer(n) => *n,
        v => panic!("{v:?}"),
    }
}

#[test]
fn asc_01_one_value_many_documents() {
    let n = numbers();
    let (mut w, budget, live, pinned, _) = budget();
    let (records, before) = (replay(&w.bytes).unwrap().records, w.head);
    let change = |properties, base| Change::Properties {
        id: budget,
        base,
        properties,
    };
    // Not a number, a missing field, an unknown one: refused, nothing changes.
    for bad in [
        Properties::from([("amount".into(), Value::Text("60000".into()))]),
        Properties::new(),
        {
            let mut p = amount(1);
            p.insert("currency".into(), Value::Text("EUR".into()));
            p
        },
    ] {
        assert_eq!(w.go(ANNA, change(bad, 2)), Err(Error::Malformed));
    }
    assert_eq!(w.head, before);
    w.go(ANNA, change(amount(n["after"]), 2)).unwrap();
    let again = replay(&w.bytes).unwrap();
    assert_eq!(again.records, records + 1, "exactly one transaction");
    for s in [&w.store, &again.store] {
        assert!(live.iter().all(|&i| says(s, i) == n["after"] as i64));
        assert!(pinned.iter().all(|&i| says(s, i) == n["before"] as i64));
    }
    pass(
        "ASC-01.single-source",
        "budget.txt",
        BUDGET,
        format!(
            "one record; {} live documents say {}, {} pinned say {}, also after replay; 3 invalid updates refused",
            live.len(),
            n["after"],
            pinned.len(),
            n["before"]
        ),
    );
}

#[test]
fn asc_02_exact_graph() {
    let (w, checks, _) = play(GRAPH);
    pass(
        "ASC-02.exact-graph",
        "graph.txt",
        GRAPH,
        format!(
            "{checks} answers equal the ground truth (links both ways, by relation, impact with distance, cycle, pins, baselines) over {} objects",
            w.ids.len()
        ),
    );
}

/// 10,000 objects and 50,000 links: every answer is exact or says that it was cut.
#[test]
fn asc_02_large_graph() {
    let (nodes, each) = (10_000u64, 5u64);
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    let mut next = |n: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % n
    };
    let mut w = World::new(1);
    let mut truth: Vec<Vec<u64>> = vec![Vec::new(); nodes as usize + 1];
    let mut into: Vec<Vec<u64>> = vec![Vec::new(); nodes as usize + 1];
    for i in 1..=nodes {
        assert_eq!(w.create("n", ""), i);
    }
    for i in 1..=nodes {
        let mut p = Properties::new();
        for k in 0..each {
            // Small groups for the most part, so that many answers are complete.
            let to = if i % 100 == 0 {
                1 + next(nodes)
            } else {
                (i - 1) / 50 * 50 + 1 + next(50)
            };
            p.insert(
                format!("k{k}"),
                Value::Reference(Reference {
                    id: to,
                    revision: 0,
                }),
            );
            truth[i as usize].push(to);
            into[to as usize].push(i);
        }
        w.fields(i, |f| *f = p);
    }
    let (mut exact, mut cut) = (0, 0);
    for t in (1..=nodes).step_by(97) {
        let source = Reference { id: t, revision: 0 };
        let mut out: Vec<u64> = trace::outgoing(&w.store, source, |_| true)
            .unwrap()
            .iter()
            .map(|e| e.target.id)
            .collect();
        let mut want = truth[t as usize].clone();
        (out.sort(), want.sort());
        assert_eq!(out, want);
        let mut dist = BTreeMap::from([(t, 0)]);
        let mut open = VecDeque::from([t]);
        while let Some(y) = open.pop_front() {
            for &f in &into[y as usize] {
                if !dist.contains_key(&f) {
                    dist.insert(f, dist[&y] + 1);
                    open.push_back(f);
                }
            }
        }
        dist.remove(&t);
        match impact(&w.store, t, |_| true) {
            Ok(v) => {
                let got: BTreeMap<u64, usize> = v.iter().map(|i| (i.id, i.distance)).collect();
                assert_eq!((got.len(), got), (v.len(), dist));
                exact += 1;
            }
            Err(e) => {
                assert_eq!(e, Error::Exhausted);
                assert!(dist.len() > graph::MAX_IMPACT || dist.len() * 50_000 > 4 << 20);
                cut += 1;
            }
        }
    }
    assert!(exact > 10, "{exact} exact, {cut} cut");
    pass(
        "ASC-02.large-graph",
        "generated, seed 0x2545F4914F6CDD1D",
        "0x2545F4914F6CDD1D",
        format!(
            "{nodes} objects, {} links: links exact for {} objects; impact exact for {exact}, refused as too large for {cut}, never partial",
            nodes * each,
            exact + cut
        ),
    );
}

#[test]
fn asc_03_simulation_changes_nothing() {
    let (mut w, _, _) = play(GRAPH);
    let need = w.ids["need"];
    let base = w.rev(need);
    let candidate = |text: &str| Record {
        stamp: None,
        principal: ANNA,
        change: Change::Revise {
            id: need,
            base,
            text: text.into(),
            restored_from: 0,
        },
    };
    let (before, head) = (replay(&w.bytes).unwrap().store, w.head);
    let ask = |w: &World, r: &Record| {
        preview::prepare(
            &w.store,
            w.head,
            1,
            ANNA,
            r,
            |i| w.reads(i),
            |i| w.store.can(ANNA, i, true),
        )
    };
    let (a, b) = (candidate("3500 kg"), candidate("4000 kg"));
    let (pa, pb) = (ask(&w, &a).unwrap(), ask(&w, &b).unwrap());
    // The same snapshot, two proposals: each its own, both with the exact followers.
    let want = w.ask(&["impact", "need"]);
    for p in [&pa, &pb] {
        let got: Vec<String> = p
            .impact
            .iter()
            .map(|i| format!("{}:{}", w.name(i.id), i.distance))
            .collect();
        assert_eq!(got.join(" "), want);
    }
    assert_eq!((&w.store, w.head), (&before, head));
    pass(
        "ASC-03.no-mutation",
        "graph.txt",
        GRAPH,
        format!(
            "two proposals previewed on one snapshot, {} followers each; model and journal head unchanged",
            pa.impact.len()
        ),
    );
    let check = |w: &World, p, r: &Record| {
        preview::recheck(
            p,
            &w.store,
            w.head,
            1,
            ANNA,
            r,
            |i| w.reads(i),
            |i| w.store.can(ANNA, i, true),
        )
    };
    assert!(check(&w, &pa, &a).is_ok());
    assert!(check(&w, &pa, &b).is_err(), "another candidate");
    // Something else changes, anywhere: neither preview authorizes any more.
    let other = w.ids["unrelated"];
    w.revise(ANNA, other, w.rev(other), "meanwhile").unwrap();
    assert!(check(&w, &pa, &a).is_err() && check(&w, &pb, &b).is_err());
    pass(
        "ASC-03.stale-preview",
        "graph.txt",
        GRAPH,
        "a preview authorizes neither another candidate nor its own after any other change".into(),
    );
}

#[test]
fn asc_06_baselines_and_tampering() {
    let (w, _, _) = play(GRAPH);
    // Each baseline equals the model as it was when it was made, rebuilt from the journal.
    let mut compared = 0;
    for (id, head) in w.baselines.values() {
        let then = replay_at(&w.bytes, head).unwrap().store;
        for (o, f) in &w.store.baselines[id].objects {
            let old = then.get(*o).unwrap();
            assert_eq!(old.revision(), f.rev);
            let now = w.store.get(*o).unwrap().at(f.rev).unwrap();
            assert_eq!(old.latest(), now);
            compared += 1;
        }
    }
    pass(
        "ASC-06.baseline-traversal",
        "graph.txt",
        GRAPH,
        format!(
            "{} baselines, {compared} frozen revisions equal the model rebuilt at their journal head, after later writes and replay",
            w.baselines.len()
        ),
    );
    // Damage inside the journal is found from the inside.
    let mut frames = Vec::new();
    let mut at = 0;
    while at < w.bytes.len() {
        let len = u32::from_le_bytes(w.bytes[at..at + 4].try_into().unwrap()) as usize;
        frames.push(at..at + HEADER + len);
        at += HEADER + len;
    }
    for f in &frames[..frames.len() - 1] {
        let mut edited = w.bytes.clone();
        edited[f.end - 1] ^= 1;
        assert!(replay(&edited).is_err(), "edited record");
        let removed = [&w.bytes[..f.start], &w.bytes[f.end..]].concat();
        assert!(replay(&removed).is_err(), "removed record");
    }
    let mut edited = w.bytes.clone();
    *edited.last_mut().unwrap() ^= 1;
    assert_eq!(replay(&edited).unwrap().records, frames.len() as u64 - 1);
    // Cut at a record, or written again from the start: only a head kept elsewhere tells.
    let kept = w.head;
    let cut = replay(&w.bytes[..frames[frames.len() - 2].end]).unwrap();
    assert_ne!(cut.head, kept);
    let mut forged = (Vec::new(), [0; 32]);
    for f in &frames {
        let mut r = Record::decode(&w.bytes[f.start + HEADER..f.end]).unwrap();
        if let Change::Create { text, .. } = &mut r.change {
            *text = "rewritten".into();
        }
        let (bytes, head) = journal::frame(&forged.1, &r);
        forged.0.extend(bytes);
        forged.1 = head;
    }
    assert_ne!(replay(&forged.0).unwrap().head, kept);
    pass(
        "ASC-06.tampering",
        "graph.txt",
        GRAPH,
        format!(
            "each of {} records but the last edited or removed: refused; the last one, damaged, is dropped as an interrupted write; a cut tail and a journal written again are told apart by a head kept elsewhere (supplied by the test)",
            frames.len() - 1
        ),
    );
}

#[test]
fn asc_07_authority() {
    let (mut w, _, _) = play(GRAPH);
    let id = w.ids["need"];
    let before = w.head;
    // What the engine itself refuses to record from anyone but the owner.
    let records = [
        Change::Share {
            id,
            to: BRUNO,
            edit: true,
        },
        Change::Share {
            id,
            to: BRUNO,
            edit: false,
        },
        Change::Unshare { id, to: BRUNO },
        Change::Govern { id, on: true },
    ];
    let refused = records.len();
    for change in records {
        assert_eq!(w.go(BRUNO, change), Err(Error::Denied));
    }
    // Reading and writing are refused by the service, which asks this rule first.
    let hidden: Vec<u64> = w.ids.values().copied().collect();
    let can = |i: &&u64| w.store.can(BRUNO, **i, false) || w.store.can(BRUNO, **i, true);
    assert_eq!(hidden.iter().filter(can).count(), 0);
    assert_eq!(w.head, before);
    let share = Change::Share {
        id,
        to: BRUNO,
        edit: true,
    };
    w.go(ANNA, share).unwrap();
    let base = w.rev(id);
    let first = w.revise(BRUNO, id, base, "Bruno's");
    let second = w.revise(ANNA, id, base, "Anna's");
    assert_eq!((first, second), (Ok((id, base + 1)), Err(Error::Conflict)));
    pass(
        "ASC-07.authority",
        "graph.txt",
        GRAPH,
        format!(
            "{refused} records sharing or governing another's document refused; the access rule denies reading and writing all {} (that the service applies it: mbos-test persons); of two edits on one revision exactly one wins",
            hidden.len()
        ),
    );
}

#[test]
fn asc_09_portability() {
    let (a, _, last) = play(GRAPH);
    let bytes = bundle::export(&a.store, ANNA, &[], 0, &|i| a.reads(i)).unwrap();
    let mut b = World::new(2);
    b.create("Already here", "");
    for r in bundle::records(ANNA, &bytes) {
        b.go(ANNA, r.change).unwrap();
    }
    b.store = replay(&b.bytes).unwrap().store;
    for (name, id) in &a.ids {
        let mut all = b.store.objects.iter();
        let here = all.find(|(_, o)| o.origin.is_some_and(|x| x.id == *id));
        b.ids.insert(name.clone(), *here.unwrap().0);
    }
    for (name, (id, _)) in &a.baselines {
        let mut all = b.store.baselines.iter();
        let here = all.find(|(_, x)| x.origin == *id).unwrap();
        b.baselines.insert(name.clone(), (*here.0, [0; 32]));
    }
    assert!(!last.is_empty());
    let mut asked = 0;
    for (q, want) in &last {
        let q: Vec<&str> = q.split(' ').collect();
        assert_eq!(&b.ask(&q), want, "{q:?}");
        asked += 1;
    }
    for n in a.ids.keys() {
        for q in ["in", "out", "impact"] {
            assert_eq!(a.ask(&[q, n]), b.ask(&[q, n]), "{q} {n}");
            asked += 1;
        }
    }
    let d = bundle::decode(&bytes).unwrap();
    assert!(!bundle::plan(&b.store, ANNA, &d).unwrap().acts());
    // And work goes on there.
    let id = b.ids["need"];
    b.revise(ANNA, id, b.rev(id), "continued").unwrap();
    pass(
        "ASC-09.portability",
        "graph.txt",
        GRAPH,
        format!(
            "{asked} answers on another installation equal those here (links, impact, three baselines); again it does nothing; editing goes on"
        ),
    );
}

#[test]
fn what_is_missing_is_said() {
    for (oracle, why) in MISSING {
        println!("FAIL {oracle} missing: {why}");
    }
}

/// The model's side of `arm64/challenge/compare.py`.
#[test]
fn comparator() {
    let n = numbers();
    let (mut w, budget, live, pinned, links) = budget();
    let known = impact(&w.store, budget, |i| w.reads(i)).unwrap().len();
    let before = replay(&w.bytes).unwrap().records;
    let change = Change::Properties {
        id: budget,
        base: 2,
        properties: amount(n["after"]),
    };
    w.go(ANNA, change).unwrap();
    let steps = replay(&w.bytes).unwrap().records - before;
    let wrong_live = live
        .iter()
        .filter(|&&i| says(&w.store, i) != n["after"] as i64)
        .count();
    let wrong_pinned = pinned
        .iter()
        .filter(|&&i| says(&w.store, i) != n["before"] as i64)
        .count();
    println!(
        "COMPARATOR setup={} steps={steps} stale={wrong_live} overwritten={wrong_pinned} known_before={known}",
        // The type, its definition, the budget and its binding.
        links + 4,
    );
}
