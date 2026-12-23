//! Export and import (ADR-0032): the part of the model one person may read, as one file.
//!
//! A bundle is a small model of its own: objects numbered from 1, each with its whole
//! history, links between them, baselines, and who did what and when. Nothing in it names
//! what the exporter could not read, and no count tells that something was left out.
//!
//! An object's lasting identity is its [`Origin`]: the installation it was made in and its
//! number there. Import keeps it, so the same bundle imported again finds what is there,
//! and a later one adds only the revisions that are missing. What an import would do is a
//! pure function of the store, the person and the bundle ([`plan`]): the same on review,
//! on commit and on replay.
//!
//! The seal at the end finds damage, not forgery: whoever writes a bundle can seal it. What
//! it says about authors and times is therefore kept apart ([`Past`]) and never becomes
//! this installation's own record of who did what.
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use vibe_crypto::hash::{Hash, Sha256};

use crate::baseline::{self, Baseline, Frozen};
use crate::codec::{Reader, Writer};
use crate::governance::{self, Candidate, Content, Draft};
use crate::schema::{self, Schema};
use crate::semantic::{self, Properties, Reference, Value};
use crate::store::{Change, Object, Record, Revision, Stamp, Store, valid_name};
use crate::{Error, MAX_NAME, MAX_TEXT, SYSTEM};

/// Largest bundle: exported, sent and imported whole.
pub const MAX_BUNDLE: usize = 8 * 1024 * 1024;
/// Largest piece of a bundle in one journal record.
pub const MAX_PART: usize = MAX_TEXT / 2;
const MAGIC: &[u8] = b"MBOS bundle 1\n";

/// Where an object was made: the installation's random identity and its number there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Origin {
    pub instance: [u8; 16],
    pub id: u64,
}

/// What a bundle says about how a revision was made elsewhere. A claim, not a record.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Past {
    pub author: String,
    /// 0: not recorded.
    pub time: u64,
    pub source: String,
    pub reason: String,
    /// "" when it was not an approved proposal.
    pub approver: String,
}

impl Past {
    /// Its encoded size.
    pub fn size(&self) -> usize {
        8 + [&self.author, &self.source, &self.reason, &self.approver]
            .iter()
            .map(|s| 4 + s.len())
            .sum::<usize>()
    }

    pub fn encode(&self, w: &mut Writer) {
        w.str(&self.author)
            .u64(self.time)
            .str(&self.source)
            .str(&self.reason)
            .str(&self.approver);
    }

    pub fn decode(r: &mut Reader) -> Result<Past, Error> {
        Ok(Past {
            author: plain(r, MAX_NAME)?,
            time: r.u64()?,
            source: plain(r, MAX_NAME)?,
            reason: plain(r, MAX_NAME)?,
            approver: plain(r, MAX_NAME)?,
        })
    }
}

/// A decoded bundle: `model` holds its objects under the numbers 1.. and its baselines
/// under their identities.
#[derive(Debug, PartialEq, Eq)]
pub struct Bundle {
    pub instance: [u8; 16],
    pub by: String,
    pub time: u64,
    pub model: Store,
    /// The built-in documents among them: matched with the ones every installation has.
    builtin: BTreeSet<u64>,
}

/// Why something in a bundle is left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Why {
    /// It is here, and this person may only read it.
    ReadOnly = 1,
    /// It needs a revision that this import does not bring.
    Depends = 2,
    /// Its fields do not fit the type it has here.
    Type = 3,
    /// Too many proposals or baselines wait or exist already.
    Limit = 4,
    /// The person has another proposal waiting on it.
    Pending = 5,
    /// The person has a baseline of that name.
    Name = 6,
}

/// What an import does with one object or baseline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Create,
    /// It is here with the same content: nothing to do.
    Same,
    /// Here it has later revisions: nothing to do.
    Newer,
    /// The revisions after `from` are added.
    Update {
        from: u64,
        to: u64,
    },
    /// It requires approval here: its last revision becomes a proposal on `from`.
    Propose {
        from: u64,
    },
    /// That proposal is waiting already.
    Waiting,
    /// Here it was changed differently after revision `after`: left as it is.
    Conflict {
        after: u64,
    },
    Refused(Why),
}

impl Verdict {
    pub fn encode(&self, w: &mut Writer) {
        let (tag, a, b) = match *self {
            Verdict::Create => (1, 0, 0),
            Verdict::Same => (2, 0, 0),
            Verdict::Newer => (3, 0, 0),
            Verdict::Update { from, to } => (4, from, to),
            Verdict::Propose { from } => (5, from, 0),
            Verdict::Waiting => (6, 0, 0),
            Verdict::Conflict { after } => (7, after, 0),
            Verdict::Refused(why) => (8, why as u64, 0),
        };
        w.u8(tag).u64(a).u64(b);
    }

    pub fn decode(r: &mut Reader) -> Result<Verdict, Error> {
        Ok(match (r.u8()?, r.u64()?, r.u64()?) {
            (1, 0, 0) => Verdict::Create,
            (2, 0, 0) => Verdict::Same,
            (3, 0, 0) => Verdict::Newer,
            (4, from, to) => Verdict::Update { from, to },
            (5, from, 0) => Verdict::Propose { from },
            (6, 0, 0) => Verdict::Waiting,
            (7, after, 0) => Verdict::Conflict { after },
            (8, why, 0) => Verdict::Refused(
                [
                    Why::ReadOnly,
                    Why::Depends,
                    Why::Type,
                    Why::Limit,
                    Why::Pending,
                    Why::Name,
                ]
                .into_iter()
                .find(|w| *w as u64 == why)
                .ok_or(Error::Malformed)?,
            ),
            _ => return Err(Error::Malformed),
        })
    }

    /// Whether the import changes anything for it.
    pub fn acts(&self) -> bool {
        matches!(
            self,
            Verdict::Create | Verdict::Update { .. } | Verdict::Propose { .. }
        )
    }
}

/// What importing a bundle would do.
#[derive(Debug)]
pub struct Plan {
    /// For each object of the bundle, in its order: the object here (also the number a
    /// created one gets; 0: none) and what happens to it.
    pub objects: Vec<(u64, Verdict)>,
    /// For each baseline, by its identity in the bundle: its identity here.
    pub baselines: BTreeMap<u64, (u64, Verdict)>,
    /// What it adds to the memory budget.
    pub cost: usize,
}

impl Plan {
    pub fn acts(&self) -> bool {
        let objects = self.objects.iter().map(|(_, v)| v);
        objects
            .chain(self.baselines.values().map(|(_, v)| v))
            .any(Verdict::acts)
    }
}

pub fn seal(bytes: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(bytes);
    h.finalize()
}

/// The fields and type of `rev` as a person who may read `readable` sees them. A type whose
/// required link is hidden is left out too: the fields alone would not fit it.
fn seen(
    store: &Store,
    rev: &Revision,
    readable: &dyn Fn(u64) -> bool,
) -> (Properties, Option<Reference>) {
    let shown = |v: &Value| !matches!(v, Value::Reference(r) if !readable(r.id));
    let properties: Properties = rev
        .properties
        .iter()
        .filter(|(_, v)| shown(v))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let binding = rev.binding.filter(|b| {
        readable(b.id)
            && (properties.len() == rev.properties.len()
                || definition(store, *b).is_some_and(|s| conforms(s, &properties)))
    });
    (properties, binding)
}

fn definition(store: &Store, binding: Reference) -> Option<&Schema> {
    store.get(binding.id)?.at(binding.revision)?.schema.as_ref()
}

/// Whether `properties` have the fields and kinds of `schema`, wherever their links lead.
fn conforms(schema: &Schema, properties: &Properties) -> bool {
    schema::check_fields(schema, properties).is_ok()
}

fn references(p: &Properties, binding: Option<Reference>) -> impl Iterator<Item = Reference> + '_ {
    let links = p.values().filter_map(|v| match v {
        Value::Reference(r) => Some(*r),
        _ => None,
    });
    links.chain(binding)
}

fn relink(p: &Properties, to: &dyn Fn(u64) -> u64) -> Properties {
    p.iter()
        .map(|(k, v)| {
            let v = match v {
                Value::Reference(r) => Value::Reference(Reference { id: to(r.id), ..*r }),
                v => v.clone(),
            };
            (k.clone(), v)
        })
        .collect()
}

/// What is exported: `chosen` (nothing: every document this person may read, not the
/// built-in ones) and everything readable that any revision of those leads to.
fn selection(
    store: &Store,
    chosen: &[u64],
    baselines: &[(u64, &Baseline)],
    readable: &dyn Fn(u64) -> bool,
) -> Result<BTreeSet<u64>, Error> {
    let mut open: Vec<u64> = if chosen.is_empty() {
        let all = store.objects.keys().copied();
        let mine = all.filter(|&id| readable(id) && store.owner(id) != Some(SYSTEM));
        mine.chain(
            baselines
                .iter()
                .flat_map(|(_, b)| b.objects.keys().copied()),
        )
        .filter(|&id| readable(id))
        .collect()
    } else if chosen.iter().all(|&id| readable(id)) {
        chosen.into()
    } else {
        return Err(Error::Denied);
    };
    let mut all = BTreeSet::new();
    while let Some(id) = open.pop() {
        if !all.insert(id) {
            continue;
        }
        for rev in &store.get(id).ok_or(Error::NotFound)?.revisions {
            let (p, b) = seen(store, rev, readable);
            open.extend(references(&p, b).map(|r| r.id).filter(|i| !all.contains(i)));
        }
    }
    Ok(all)
}

/// The bundle of what `person` may read: `chosen` documents and what they lead to, or, when
/// `chosen` is empty, all of it with the baselines they see. `Exhausted` when it is larger
/// than [`MAX_BUNDLE`].
pub fn export(
    store: &Store,
    person: u32,
    chosen: &[u64],
    time: u64,
    readable: &dyn Fn(u64) -> bool,
) -> Result<Vec<u8>, Error> {
    let instance = store.instance.ok_or(Error::Unavailable)?;
    let baselines: Vec<(u64, &Baseline)> = if chosen.is_empty() {
        let known = |id: &u64| baseline::find(store, *id, person, readable).map(|b| (*id, b));
        store.baselines.keys().filter_map(known).collect()
    } else {
        Vec::new()
    };
    let ids = selection(store, chosen, &baselines, readable)?;
    let number: BTreeMap<u64, u64> = ids.iter().copied().zip(1..).collect();
    let to = |id: u64| number.get(&id).copied().unwrap_or(0);
    let agent = |n: u32| match store.agents.get(&n) {
        Some(a) => alloc::format!(" (agent {})", a.name),
        None => String::new(),
    };
    let who = |p: u32| match store.acl.accounts.get(&p) {
        Some(a) => a.name.clone(),
        None if p == SYSTEM => "system".into(),
        None => alloc::format!("user {p}"),
    };
    // What was said when it came here from elsewhere, or else what is on record here.
    let told = |past: &Option<Rc<Past>>, by, stamp: &Option<Stamp>, approver: Option<u32>| {
        let s = stamp.as_ref();
        match past {
            Some(p) => Past::clone(p),
            None => Past {
                author: who(by),
                time: s.map_or(0, |s| s.time),
                source: s.map_or(String::new(), |s| s.source.clone()),
                reason: s.map_or(String::new(), |s| s.reason.clone()),
                approver: approver.map_or(String::new(), who),
            },
        }
    };
    let mut w = Writer::default();
    w.0.extend(MAGIC);
    w.0.extend(instance);
    w.u64(time).str(&who(person)).u32(ids.len() as u32);
    for &id in &ids {
        let o = store.get(id).ok_or(Error::NotFound)?;
        let origin = o.origin.unwrap_or(Origin { instance, id });
        let tells = store.allowed(person, id, true);
        w.0.extend(origin.instance);
        w.u64(origin.id)
            .u8((store.owner(id) == Some(SYSTEM)) as u8 | (o.trashed as u8) << 1)
            .str(&o.collection)
            .u32(o.names.len() as u32);
        for (_, name) in &o.names {
            w.str(name);
        }
        w.u32(o.revisions.len() as u32);
        let mut before: Option<&Revision> = None;
        for rev in &o.revisions {
            // Who decided, and for which agent, is for who may change the document.
            let approval = rev.approval.as_ref().filter(|_| tells);
            let approver = approval.map(|a| a.approver);
            let mut past = told(&rev.past, rev.principal, &rev.stamp, approver);
            if let (None, Some(a)) = (&rev.past, approval) {
                past.author.push_str(&agent(a.agent));
            }
            past.encode(&mut w);
            w.u64(rev.restored_from);
            if before.is_some_and(|b| b.text == rev.text && b.data == rev.data) {
                w.u8(0);
            } else if let Some(d) = &rev.data {
                w.u8(2).bytes(d);
            } else {
                w.u8(1).str(&rev.text);
            }
            let (p, b) = seen(store, rev, readable);
            semantic::encode(&relink(&p, &to), &mut w);
            let b = b.unwrap_or(Reference { id: 0, revision: 0 });
            w.u64(to(b.id))
                .u64(b.revision)
                .u8(rev.schema.is_some() as u8);
            if let Some(s) = &rev.schema {
                schema::encode(s, &mut w);
            }
            if w.0.len() > MAX_BUNDLE {
                return Err(Error::Exhausted);
            }
            before = Some(rev);
        }
    }
    w.u32(baselines.len() as u32);
    for (id, b) in baselines {
        let kept = || b.objects.iter().filter(|(id, _)| number.contains_key(id));
        w.u64(if b.origin == 0 { id } else { b.origin })
            .str(&b.name)
            .u32(kept().count() as u32);
        told(&b.past, b.by, &b.stamp, None).encode(&mut w);
        for (&id, f) in kept() {
            w.u64(to(id))
                .u64(f.rev)
                .u32(f.name as u32)
                .str(&f.collection);
        }
    }
    let digest = seal(&w.0);
    w.0.extend(digest);
    if w.0.len() > MAX_BUNDLE {
        return Err(Error::Exhausted);
    }
    Ok(w.0)
}

fn sixteen(r: &mut Reader) -> Result<[u8; 16], Error> {
    let (a, rest) = r.0.split_first_chunk::<16>().ok_or(Error::Malformed)?;
    r.0 = rest;
    Ok(*a)
}

/// At most `max` bytes, no control characters.
fn plain(r: &mut Reader, max: usize) -> Result<String, Error> {
    let s = r.str(max)?;
    if s.chars().any(char::is_control) {
        return Err(Error::Malformed);
    }
    Ok(s)
}

fn revision(r: &mut Reader, before: Option<&Revision>) -> Result<Revision, Error> {
    let mut rev = Revision::first(0, None);
    rev.past = Some(Rc::new(Past::decode(r)?));
    rev.restored_from = r.u64()?;
    match (r.u8()?, before) {
        (0, Some(b)) => (rev.text, rev.data) = (b.text.clone(), b.data.clone()),
        (1, _) => rev.text = Rc::new(r.str(MAX_TEXT)?),
        (2, _) => rev.data = Some(Rc::new(r.bytes(MAX_TEXT)?.into())),
        _ => return Err(Error::Malformed),
    }
    rev.properties = semantic::decode(r)?;
    let binding = Reference {
        id: r.u64()?,
        revision: r.u64()?,
    };
    rev.binding = (binding.id != 0).then_some(binding);
    rev.schema = match r.u8()? {
        0 => None,
        1 => Some(schema::decode(r)?),
        _ => return Err(Error::Malformed),
    };
    Ok(rev)
}

/// Compares contents. A small bundle can name a few large texts very many times, so each is
/// read once, for its digest, and only where its length does not already tell.
#[derive(Default)]
struct Same(RefCell<BTreeMap<usize, [u8; 32]>>);

impl Same {
    /// `at` is the address of `bytes`, which outlives this value.
    fn digest(&self, at: usize, bytes: &[u8]) -> [u8; 32] {
        *self.0.borrow_mut().entry(at).or_insert_with(|| seal(bytes))
    }

    fn bytes(&self, a: (usize, &[u8]), b: (usize, &[u8])) -> bool {
        a.0 == b.0 || a.1.len() == b.1.len() && self.digest(a.0, a.1) == self.digest(b.0, b.1)
    }

    fn content(&self, a: &Revision, b: &Revision) -> bool {
        let text = |r: &Revision| Rc::as_ptr(&r.text) as usize;
        let data = match (&a.data, &b.data) {
            (None, None) => true,
            (Some(x), Some(y)) => {
                self.bytes((Rc::as_ptr(x) as usize, x), (Rc::as_ptr(y) as usize, y))
            }
            _ => false,
        };
        data && self.bytes((text(a), a.text.as_bytes()), (text(b), b.text.as_bytes()))
    }
}

/// Whether one object's history could have been made here, links and types aside.
fn check_history(o: &Object) -> Result<(), Error> {
    let same = Same::default();
    let mut kind: Option<u64> = None;
    let mut defines = false;
    for (i, rev) in o.revisions.iter().enumerate() {
        let of = rev.binding.map(|b| b.id);
        let restored = match rev.restored_from {
            0 => true,
            n if n > i as u64 => false,
            n => same.content(&o.revisions[n as usize - 1], rev),
        };
        let ok = restored
            && (!defines || rev.schema.is_some())
            && (rev.schema.is_none() || (kind.or(of).is_none() && rev.properties.is_empty()))
            && (of.is_none() || kind.is_none() || of == kind);
        if !ok {
            return Err(Error::Malformed);
        }
        defines |= rev.schema.is_some();
        kind = kind.or(of);
    }
    Ok(())
}

/// Reads and checks a whole bundle: sealed, canonical, every link and type inside it
/// resolved, every rule of the model met. Anything else is `Malformed` as a whole.
pub fn decode(bytes: &[u8]) -> Result<Bundle, Error> {
    let body = bytes.len().checked_sub(32).ok_or(Error::Malformed)?;
    if bytes.len() > MAX_BUNDLE || seal(&bytes[..body]) != bytes[body..] {
        return Err(Error::Malformed);
    }
    let r = &mut Reader(bytes[..body].strip_prefix(MAGIC).ok_or(Error::Malformed)?);
    let instance = sixteen(r)?;
    let (time, by) = (r.u64()?, plain(r, MAX_NAME)?);
    let mut model = Store::default();
    let mut builtin = BTreeSet::new();
    let mut origins = BTreeSet::new();
    for id in 1..=r.u32()? as u64 {
        let origin = Origin {
            instance: sixteen(r)?,
            id: r.u64()?,
        };
        let flags = r.u8()?;
        let collection = r.str(MAX_NAME)?;
        if flags > 3
            || !origins.insert(origin)
            || !(collection.is_empty() || valid_name(&collection))
        {
            return Err(Error::Malformed);
        }
        let mut names = Vec::new();
        for _ in 0..r.u32()? {
            let name = r.str(MAX_NAME)?;
            if !valid_name(&name) {
                return Err(Error::Malformed);
            }
            names.push((0, name));
        }
        let mut revisions: Vec<Revision> = Vec::new();
        for _ in 0..r.u32()? {
            let rev = revision(r, revisions.last())?;
            revisions.push(rev);
        }
        let name = names.last().ok_or(Error::Malformed)?.1.clone();
        if revisions.is_empty() {
            return Err(Error::Malformed);
        }
        let o = Object {
            name,
            collection,
            trashed: flags & 2 != 0,
            revisions,
            names,
            origin: Some(origin),
        };
        check_history(&o)?;
        if flags & 1 != 0 {
            builtin.insert(id);
        }
        model.objects.insert(id, o);
    }
    for o in model.objects.values() {
        for rev in &o.revisions {
            match rev.binding {
                Some(b) => schema::validate_instance(&model, b, &rev.properties),
                None => semantic::validate(&model, &rev.properties),
            }
            .map_err(|_| Error::Malformed)?;
        }
    }
    for _ in 0..r.u32()? {
        let id = r.u64()?;
        let (name, count) = (r.str(MAX_NAME)?, r.u32()?);
        let past = Some(Rc::new(Past::decode(r)?));
        let mut objects = BTreeMap::new();
        let mut last = 0;
        for _ in 0..count {
            let (o, rev, at) = (r.u64()?, r.u64()?, r.u32()? as usize);
            let collection = Rc::new(r.str(MAX_NAME)?);
            let there = model.get(o).ok_or(Error::Malformed)?;
            if o <= last || there.at(rev).is_none() || at >= there.names.len() {
                return Err(Error::Malformed);
            }
            last = o;
            objects.insert(
                o,
                Frozen {
                    rev,
                    name: at,
                    collection,
                },
            );
        }
        let ok = id != 0 && valid_name(&name) && !objects.is_empty();
        let b = Baseline {
            by: 0,
            name,
            shared: false,
            stamp: None,
            objects,
            origin: id,
            past,
        };
        if !ok || model.baselines.insert(id, b).is_some() {
            return Err(Error::Malformed);
        }
    }
    r.end()?;
    Ok(Bundle {
        instance,
        by,
        time,
        model,
        builtin,
    })
}

/// Stands for an object of the bundle that is not here (yet): no local link leads to it.
const NOWHERE: u64 = 1 << 63;

struct Planner<'a> {
    store: &'a Store,
    by: u32,
    bundle: &'a Bundle,
    /// The object here for each of the bundle's.
    here: BTreeMap<u64, u64>,
    /// How many of the bundle's first revisions the object here has too.
    agreed: BTreeMap<u64, u64>,
    contents: Same,
}

impl Planner<'_> {
    fn reads(&self, id: u64) -> bool {
        self.store.allowed(self.by, id, false)
    }

    /// The objects here for the bundle's, as far as this person can know: one they may not
    /// read is not mentioned, they get their own copy. Among several, their own, else one
    /// they may write.
    fn find(&mut self) {
        let mut known: BTreeMap<Origin, u64> = BTreeMap::new();
        let mut builtin: BTreeMap<&str, u64> = BTreeMap::new();
        for (&id, o) in self.store.objects.iter().filter(|(id, _)| self.reads(**id)) {
            let made_here = self.store.instance.map(|instance| Origin { instance, id });
            if let Some(origin) = o.origin.or(made_here) {
                let at = known.entry(origin).or_insert(id);
                let rank = |id| match self.store.owner(id) {
                    Some(o) if o == self.by => 2,
                    _ => self.store.allowed(self.by, id, true) as u8,
                };
                if rank(id) > rank(*at) {
                    *at = id;
                }
            }
            if o.origin.is_none() && self.store.owner(id) == Some(SYSTEM) {
                builtin.insert(&o.names[0].1, id);
            }
        }
        for (&n, o) in &self.bundle.model.objects {
            let same = |id: &&u64| {
                self.store.objects[*id].revisions[0].text == o.revisions[0].text
                    && self.bundle.builtin.contains(&n)
            };
            let there = o.origin.and_then(|origin| known.get(&origin));
            let name: &str = &o.names[0].1;
            if let Some(&id) = there.or_else(|| builtin.get(name).filter(same)) {
                self.here.insert(n, id);
            }
        }
    }

    fn local(&self, n: u64) -> u64 {
        self.here.get(&n).copied().unwrap_or(NOWHERE | n)
    }

    /// Whether revision `theirs` of the bundle is what this person sees in `ours`.
    fn same(&self, ours: &Revision, theirs: &Revision) -> bool {
        let (p, b) = seen(self.store, ours, &|id| self.reads(id));
        let to = |n: u64| self.local(n);
        self.contents.content(ours, theirs)
            && ours.schema == theirs.schema
            && b == theirs.binding.map(|b| Reference { id: to(b.id), ..b })
            && p == relink(&theirs.properties, &to)
    }

    fn judge(&mut self, n: u64, o: &Object) -> Verdict {
        let Some(&id) = self.here.get(&n) else {
            return Verdict::Create;
        };
        let l = &self.store.objects[&id];
        let agreed = l
            .revisions
            .iter()
            .zip(&o.revisions)
            .take_while(|(a, b)| self.same(a, b))
            .count() as u64;
        self.agreed.insert(n, agreed);
        let (from, to) = (l.revision(), o.revision());
        if agreed == from && agreed == to || self.same(l.latest(), o.latest()) {
            Verdict::Same
        } else if agreed == to {
            Verdict::Newer
        } else if agreed < from {
            Verdict::Conflict { after: agreed }
        } else if !self.store.allowed(self.by, id, true) {
            Verdict::Refused(Why::ReadOnly)
        } else if self.store.governance.is_governed(id) {
            Verdict::Propose { from }
        } else {
            Verdict::Update { from, to }
        }
    }

    /// Whether revision `r.revision` of object `r.id` will be here.
    fn brings(&self, verdicts: &BTreeMap<u64, Verdict>, r: Reference) -> bool {
        match verdicts[&r.id] {
            Verdict::Create | Verdict::Update { .. } => true,
            _ if !self.here.contains_key(&r.id) => false,
            _ => r.revision <= self.agreed.get(&r.id).copied().unwrap_or(0),
        }
    }

    /// The bundle's revisions of `n` that its verdict uses.
    fn used<'b>(&self, o: &'b Object, v: Verdict) -> &'b [Revision] {
        match v {
            Verdict::Create => &o.revisions,
            Verdict::Update { from, .. } => &o.revisions[from as usize..],
            Verdict::Propose { .. } => &o.revisions[o.revisions.len() - 1..],
            _ => &[],
        }
    }
}

/// A revision of the bundle as it will be here, after `now`: links lead to the objects
/// here, and what this person cannot see of `now` stays.
fn adapt(
    store: &Store,
    rev: &Revision,
    now: Option<&Revision>,
    to: &dyn Fn(u64) -> u64,
    readable: &dyn Fn(u64) -> bool,
) -> Revision {
    let mut made = rev.clone();
    made.properties = relink(&rev.properties, to);
    made.binding = rev.binding.map(|b| Reference { id: to(b.id), ..b });
    if let Some(now) = now {
        let (shown, _) = seen(store, now, readable);
        for (k, v) in &now.properties {
            if !shown.contains_key(k) && !made.properties.contains_key(k) {
                made.properties.insert(k.clone(), v.clone());
            }
        }
        made.binding = made.binding.or(now.binding);
    }
    made
}

/// The change of an object that makes `made` of `now`.
fn draft(now: &Revision, made: &Revision) -> Draft {
    let content = match &made.data {
        Some(d) => Content::Bytes(d.to_vec()),
        None => Content::Text(String::clone(&made.text)),
    };
    Draft {
        content: (now.text != made.text || now.data != made.data).then_some(content),
        properties: (now.properties != made.properties).then(|| made.properties.clone()),
        binding: made.binding.filter(|b| now.binding != Some(*b)),
        schema: made
            .schema
            .clone()
            .filter(|s| now.schema.as_ref() != Some(s)),
        ..Draft::default()
    }
}

/// What importing `bundle` for `by` does to `store`. Changes nothing.
pub fn plan(store: &Store, by: u32, bundle: &Bundle) -> Result<Plan, Error> {
    let mut p = Planner {
        store,
        by,
        bundle,
        here: BTreeMap::new(),
        agreed: BTreeMap::new(),
        contents: Same::default(),
    };
    p.find();
    let mut verdicts: BTreeMap<u64, Verdict> = bundle
        .model
        .objects
        .iter()
        .map(|(&n, o)| (n, p.judge(n, o)))
        .collect();
    let readable = |id: u64| store.allowed(by, id, false);
    let mut proposals = 0;
    let (mut waiting, mut mine) = (0, 0);
    for q in store.governance.pending.values() {
        waiting += 1;
        mine += (q.by == by && q.agent == 0) as usize;
    }
    // What is refused takes with it what needs it, and that what needs it in turn.
    let mut needed: BTreeMap<u64, Vec<(u64, u64)>> = BTreeMap::new();
    let mut fallen = Vec::new();
    for (&n, o) in &bundle.model.objects {
        let v = verdicts[&n];
        let mut missing = false;
        for rev in p.used(o, v) {
            for r in references(&rev.properties, rev.binding) {
                missing |= !p.brings(&verdicts, r);
                needed.entry(r.id).or_default().push((n, r.revision));
            }
        }
        let why = if missing {
            Why::Depends
        } else if v.acts() && !fits(&p, n, o, v, &readable) {
            Why::Type
        } else {
            continue;
        };
        verdicts.insert(n, Verdict::Refused(why));
        fallen.push(n);
    }
    while let Some(id) = fallen.pop() {
        for (n, revision) in needed.remove(&id).unwrap_or_default() {
            if verdicts[&n].acts() && !p.brings(&verdicts, Reference { id, revision }) {
                verdicts.insert(n, Verdict::Refused(Why::Depends));
                fallen.push(n);
            }
        }
    }
    let mut next = store.next_id();
    for (&n, v) in &verdicts {
        if *v == Verdict::Create {
            p.here.insert(n, next);
            next += 1;
        }
    }
    let mut cost = 0;
    for (&n, o) in &bundle.model.objects {
        let v = verdicts[&n];
        let to = |n: u64| p.local(n);
        if let Verdict::Propose { from } = v {
            let id = p.here[&n];
            let now = store.objects[&id].latest();
            let made = adapt(store, o.latest(), Some(now), &to, &readable);
            let change = draft(now, &made);
            // All that differs is what this person cannot see, or a type that stays.
            if change == Draft::default() {
                verdicts.insert(n, Verdict::Same);
                continue;
            }
            let candidate = Candidate::Edit(change);
            let pending = store.governance.edit_of(id, by);
            let v = match pending {
                Some(q) if q.base == from && q.candidate == candidate => Verdict::Waiting,
                Some(q) if q.base == from => Verdict::Refused(Why::Pending),
                _ => {
                    let freed = pending.is_some() as usize;
                    if mine + proposals + 1 - freed > governance::MAX_PER_PERSON
                        || waiting + proposals + 1 - freed > governance::MAX_PENDING
                        || candidate.size() > governance::MAX_DRAFT + 1
                    {
                        Verdict::Refused(Why::Limit)
                    } else {
                        proposals += 1;
                        cost += 512 + MAX_NAME + candidate.size();
                        v
                    }
                }
            };
            verdicts.insert(n, v);
            continue;
        }
        if v == Verdict::Create {
            cost += 256 + o.names.iter().map(|(_, n)| 64 + n.len()).sum::<usize>() + MAX_NAME;
        }
        let used = p.used(o, v);
        let mut before = o.revisions.len().checked_sub(used.len() + 1);
        for rev in used {
            let repeats = before.is_some_and(|b| {
                let b = &o.revisions[b];
                Rc::ptr_eq(&b.text, &rev.text) && b.data == rev.data
            });
            let size = rev.data.as_ref().map_or(rev.text.len(), |d| d.len());
            // The stamp of the import is repeated in each revision, beside the past one.
            cost += 1024
                + 2 * MAX_NAME
                + crate::store::revision_cost(
                    if repeats { 0 } else { size },
                    &rev.properties,
                    rev.schema.as_ref(),
                );
            before = Some(before.map_or(0, |b| b + 1));
        }
    }
    let mut names: BTreeSet<String> = BTreeSet::new();
    for b in store.baselines.values().filter(|b| b.by == by) {
        names.insert(b.name.to_lowercase());
    }
    let mut baselines = BTreeMap::new();
    let mut taken = BTreeSet::new();
    for (&origin, b) in &bundle.model.baselines {
        let known = store.baselines.iter().find(|(id, l)| {
            (**id == origin || l.origin == origin)
                && baseline::find(store, **id, by, readable).is_some()
        });
        let whole = b.objects.iter().all(|(&n, f)| {
            let r = Reference {
                id: n,
                revision: f.rev,
            };
            p.brings(&verdicts, r)
        });
        let entry = if let Some((id, _)) = known {
            (*id, Verdict::Same)
        } else if !whole {
            (0, Verdict::Refused(Why::Depends))
        } else if names.contains(&b.name.to_lowercase()) {
            (0, Verdict::Refused(Why::Name))
        } else if names.len() >= baseline::MAX_PER_PERSON {
            (0, Verdict::Refused(Why::Limit))
        } else {
            // The person's own copy: whether someone else has it is not said.
            let mut w = Writer::default();
            w.u32(by).u64(origin);
            let d = seal(&w.0);
            let mut id = u64::from_le_bytes(core::array::from_fn(|i| d[i]));
            while id == 0 || store.baselines.contains_key(&id) || !taken.insert(id) {
                id = id.wrapping_add(1);
            }
            names.insert(b.name.to_lowercase());
            cost += 512 + 2 * MAX_NAME + (96 + 32) * b.objects.len();
            (id, Verdict::Create)
        };
        baselines.insert(origin, entry);
    }
    Ok(Plan {
        objects: verdicts
            .iter()
            .map(|(n, v)| (p.here.get(n).copied().unwrap_or(0), *v))
            .collect(),
        baselines,
        cost,
    })
}

/// Whether every revision `v` uses fits the type the object has, with what stays hidden.
fn fits(p: &Planner, n: u64, o: &Object, v: Verdict, readable: &dyn Fn(u64) -> bool) -> bool {
    let Some(id) = p.here.get(&n) else {
        return true;
    };
    let mut now = p.store.objects[id].latest().clone();
    for rev in p.used(o, v) {
        let made = adapt(p.store, rev, Some(&now), &|n| p.local(n), readable);
        // The definition: here, or in the bundle when it comes with it.
        let schema = match (made.binding, rev.binding) {
            (_, Some(theirs)) => definition(&p.bundle.model, theirs),
            (Some(ours), None) => definition(p.store, ours),
            (None, None) => None,
        };
        let changes_type = now
            .binding
            .is_some_and(|b| Some(b.id) != made.binding.map(|m| m.id));
        let ok = made.properties.len() <= semantic::MAX_PROPERTIES
            && !changes_type
            && (now.schema.is_none() || made.schema.is_some())
            && (made.schema.is_none() || (made.binding.is_none() && made.properties.is_empty()))
            // A definition takes no file (as in every other change of one).
            && (made.schema.is_none() || made.data.is_none() || made.data == now.data)
            && (made.binding.is_none() || schema.is_some_and(|s| conforms(s, &made.properties)));
        if !ok {
            return false;
        }
        now = made;
    }
    true
}

impl Store {
    /// The bundle staged by the records just before this one, and what it does.
    pub(crate) fn staged_plan(&self, by: u32, digest: &[u8; 32]) -> Result<(Bundle, Plan), Error> {
        let (who, bytes) = self.staged.as_ref().ok_or(Error::Malformed)?;
        if *who != by || seal(bytes) != *digest {
            return Err(Error::Malformed);
        }
        let bundle = decode(bytes)?;
        let plan = plan(self, by, &bundle)?;
        if !plan.acts() {
            return Err(Error::Malformed);
        }
        Ok((bundle, plan))
    }

    /// Does what `plan` says, for `by`. Every created or changed object, with its revision
    /// (0: a proposal waits).
    pub(crate) fn import(
        &mut self,
        by: u32,
        stamp: Option<Stamp>,
        bundle: Bundle,
        plan: Plan,
    ) -> Vec<(u64, u64)> {
        let time = stamp.as_ref().map_or(0, |s| s.time);
        let here: Vec<u64> = plan.objects.iter().map(|(id, _)| *id).collect();
        let to = |n: u64| n.checked_sub(1).map_or(0, |i| here[i as usize]);
        let mut touched = Vec::new();
        for (o, &(id, v)) in bundle.model.objects.into_values().zip(&plan.objects) {
            let total = o.revisions.len();
            let skip = match v {
                Verdict::Create => 0,
                Verdict::Update { from, .. } => from as usize,
                Verdict::Propose { .. } => total - 1,
                _ => continue,
            };
            let mut made = Vec::with_capacity(total - skip);
            let mut now = self.objects.get(&id).map(|l| l.latest().clone());
            for rev in &o.revisions[skip..] {
                let mut rev = adapt(self, rev, now.as_ref(), &to, &|i| {
                    self.allowed(by, i, false)
                });
                (rev.principal, rev.stamp) = (by, stamp.clone());
                if now.is_some() {
                    now = Some(rev.clone());
                }
                made.push(rev);
            }
            match v {
                Verdict::Create => {
                    let names = o.names.into_iter().map(|(_, n)| (time, n)).collect();
                    self.objects.insert(
                        id,
                        Object {
                            revisions: made,
                            names,
                            ..o
                        },
                    );
                    touched.push((id, total as u64));
                }
                Verdict::Update { to, .. } => {
                    if let Some(l) = self.objects.get_mut(&id) {
                        l.revisions.append(&mut made);
                    }
                    self.drop_stale(id, by, time);
                    touched.push((id, to));
                }
                Verdict::Propose { from } => {
                    let Some(l) = self.objects.get(&id) else {
                        continue;
                    };
                    let candidate = Candidate::Edit(draft(l.latest(), &made[0]));
                    self.propose(by, id, from, candidate, "import".into(), time);
                    touched.push((id, 0));
                }
                _ => {}
            }
        }
        for (origin, b) in bundle.model.baselines {
            let Some(&(id, Verdict::Create)) = plan.baselines.get(&origin) else {
                continue;
            };
            let objects = b
                .objects
                .into_iter()
                .map(|(n, f)| {
                    // An object that was here may have had fewer names, or others.
                    let names = self.objects.get(&to(n)).map_or(0, |o| o.names.len());
                    let name = f.name.min(names.saturating_sub(1));
                    (to(n), Frozen { name, ..f })
                })
                .collect();
            let stamp = stamp.clone();
            self.baselines.insert(
                id,
                Baseline {
                    by,
                    objects,
                    stamp,
                    ..b
                },
            );
        }
        touched
    }
}

/// The records of an import: the bundle in pieces, then the one that makes it happen. A
/// journal that ends before that one holds no import.
pub fn records(by: u32, bytes: &[u8]) -> Vec<Record> {
    let rec = |change| Record {
        stamp: None,
        principal: by,
        change,
    };
    let mut out: Vec<Record> = bytes
        .chunks(MAX_PART)
        .enumerate()
        .map(|(i, part)| {
            rec(Change::ImportPart {
                offset: (i * MAX_PART) as u64,
                data: part.into(),
            })
        })
        .collect();
    out.push(rec(Change::Import {
        digest: seal(bytes),
    }));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acl::FIRST_PRINCIPAL;
    use crate::graph::impact;
    use crate::journal::{HEADER, frame, replay};
    use crate::schema::{Kind, Rule};
    use crate::store::Field;

    const ANNA: u32 = FIRST_PRINCIPAL;
    const BRUNO: u32 = FIRST_PRINCIPAL + 1;

    /// A store and the journal that made it.
    #[derive(Default)]
    struct J {
        store: Store,
        bytes: Vec<u8>,
        head: [u8; 32],
        time: u64,
    }

    impl J {
        /// A new installation with Anna, Bruno and one built-in document.
        fn new(instance: u8) -> J {
            let mut j = J {
                time: instance as u64 * 1000,
                ..J::default()
            };
            let id = [instance; 16];
            j.commit(SYSTEM, Change::Instance { id });
            j.create(SYSTEM, "Guide", "welcome");
            for (p, name) in [(ANNA, "Anna"), (BRUNO, "Bruno")] {
                let change = Change::Account {
                    principal: p,
                    name: name.into(),
                    admin: p == ANNA,
                    salt: [1; 16],
                    iterations: 1,
                    hash: [2; 32],
                };
                j.commit(if p == ANNA { SYSTEM } else { ANNA }, change);
            }
            j
        }
        fn try_commit(&mut self, by: u32, change: Change) -> Result<(u64, u64), Error> {
            self.time += 1;
            let part = matches!(change, Change::ImportPart { .. });
            let r = Record {
                stamp: (!part).then(|| self.store.stamp(self.time, "test", "why")),
                principal: by,
                change,
            };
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
        fn write(&mut self, by: u32, id: u64, text: &str) {
            let base = self.store.get(id).unwrap().revision();
            let text = text.into();
            let change = Change::Revise {
                id,
                base,
                text,
                restored_from: 0,
            };
            self.commit(by, change);
        }
        fn fields(&mut self, by: u32, id: u64, p: &[(&str, Value)]) {
            let base = self.store.get(id).unwrap().revision();
            let properties = p.iter().map(|(k, v)| ((*k).into(), v.clone())).collect();
            let change = Change::Properties {
                id,
                base,
                properties,
            };
            self.commit(by, change);
        }
        fn share(&mut self, id: u64, edit: bool) {
            let to = BRUNO;
            self.commit(ANNA, Change::Share { id, to, edit });
        }
        fn export(&self, who: u32, chosen: &[u64]) -> Result<Vec<u8>, Error> {
            export(&self.store, who, chosen, 7, &|id| {
                self.store.can(who, id, false)
            })
        }
        fn verdicts(&self, who: u32, b: &[u8]) -> Vec<(String, Verdict)> {
            let b = decode(b).unwrap();
            let p = plan(&self.store, who, &b).unwrap();
            let names = b.model.objects.values().map(|o| o.name.clone());
            names.zip(p.objects.iter().map(|(_, v)| *v)).collect()
        }
        fn import(&mut self, who: u32, b: &[u8]) -> Result<(), Error> {
            for r in records(who, b) {
                self.try_commit(who, r.change)?;
            }
            assert_eq!(replay(&self.bytes).unwrap().store, self.store);
            Ok(())
        }
        fn named(&self, who: u32, name: &str) -> u64 {
            let mut all = self.store.objects.iter();
            *all.find(|(id, o)| o.name == name && self.store.can(who, **id, false))
                .unwrap()
                .0
        }
    }

    fn link(id: u64, revision: u64) -> Value {
        Value::Reference(Reference { id, revision })
    }
    fn text(s: &str) -> Value {
        Value::Text(s.into())
    }

    /// Anna's typed Order (links to Budget live and pinned, to the guide, to Bruno's hidden
    /// Diary's neighbour), a file, and a baseline; Bruno's private Diary.
    fn world() -> J {
        let mut j = J::new(1);
        let diary = j.create(BRUNO, "Diary", "secret");
        let kind = j.create(ANNA, "Order type", "");
        let rule = |kind, required| Rule { kind, required };
        let schema = Schema::from([
            ("live".into(), rule(Kind::Reference, true)),
            ("pinned".into(), rule(Kind::Reference, false)),
            ("note".into(), rule(Kind::Text, false)),
        ]);
        j.commit(
            ANNA,
            Change::DefineSchema {
                id: kind,
                base: 1,
                schema,
            },
        );
        let budget = j.create(ANNA, "Budget", "50000");
        j.write(ANNA, budget, "60000");
        let order = j.create(ANNA, "Order", "tiles");
        j.commit(
            ANNA,
            Change::BindSchema {
                id: order,
                base: 1,
                binding: Reference {
                    id: kind,
                    revision: 2,
                },
                properties: [
                    ("live".into(), link(budget, 0)),
                    ("pinned".into(), link(budget, 1)),
                ]
                .into(),
            },
        );
        j.commit(
            ANNA,
            Change::Bytes {
                id: order + 1,
                base: 0,
                name: "photo.bin".into(),
                data: alloc::vec![0, 255, 7],
            },
        );
        j.fields(
            ANNA,
            order + 1,
            &[("of", link(order, 0)), ("guide", link(1, 0))],
        );
        let objects = baseline::manifest(&j.store, |o| j.store.can(ANNA, o, false));
        let change = Change::Baseline {
            id: 0xBA5E,
            name: "Signed".into(),
            shared: false,
            objects,
        };
        j.commit(ANNA, change);
        let field = Field::Name("Budget 2027".into());
        j.commit(ANNA, Change::Set { id: budget, field });
        j.write(ANNA, budget, "70000");
        assert!(!j.store.can(ANNA, diary, false));
        j
    }

    #[test]
    fn a_fresh_installation_gets_the_same_model() {
        let a = world();
        let b = a.export(ANNA, &[]).unwrap();
        let find = |s: &str| b.windows(s.len()).any(|w| w == s.as_bytes());
        assert!(find("Budget 2027") && !find("Diary") && !find("secret"));
        let mut j = J::new(2);
        j.create(BRUNO, "Already here", "");
        let v = j.verdicts(ANNA, &b);
        assert_eq!(v[0], ("Guide".into(), Verdict::Same), "matched, not copied");
        assert!(v[1..].iter().all(|(_, v)| *v == Verdict::Create) && v.len() == 5);
        j.import(ANNA, &b).unwrap();
        assert!(
            !j.store.can(BRUNO, j.named(ANNA, "Order"), false),
            "private"
        );
        // Same names, content, links, history, effects; the origin and what was said of
        // the past are kept, and the importer is who brought it.
        let to = |id: u64| {
            let name = &a.store.get(id).unwrap().name;
            j.named(ANNA, name)
        };
        for (&id, o) in a.store.objects.iter().filter(|(_, o)| o.name != "Diary") {
            let n = j.store.get(to(id)).unwrap();
            if id != 1 {
                let instance = [1; 16];
                assert_eq!(n.origin, Some(Origin { instance, id }));
                assert_eq!(n.revision(), o.revision());
                for (x, y) in o.revisions.iter().zip(&n.revisions) {
                    assert_eq!((&x.text, &x.data, &x.schema), (&y.text, &y.data, &y.schema));
                    assert_eq!(relink(&x.properties, &to), y.properties);
                    let binding = x.binding.map(|b| Reference { id: to(b.id), ..b });
                    assert_eq!(binding, y.binding);
                    let past = y.past.as_ref().unwrap();
                    let stamp = x.stamp.as_ref().unwrap();
                    assert_eq!((past.author.as_str(), past.time), ("Anna", stamp.time));
                    assert_eq!(y.principal, ANNA);
                    assert!(y.stamp.as_ref().unwrap().time > 2000);
                }
            }
            let see = |s: &Store, id| s.can(ANNA, id, false);
            let mut before: Vec<_> = impact(&a.store, id, |i| see(&a.store, i))
                .unwrap()
                .iter()
                .map(|i| (to(i.id), i.distance))
                .collect();
            let mut after: Vec<_> = impact(&j.store, to(id), |i| see(&j.store, i))
                .unwrap()
                .iter()
                .map(|i| (i.id, i.distance))
                .collect();
            before.sort();
            after.sort();
            assert_eq!(before, after);
        }
        // The baseline froze Budget at revision 2, under its old name.
        let (_, base) = j.store.baselines.iter().next().unwrap();
        assert_eq!((base.name.as_str(), base.origin), ("Signed", 0xBA5E));
        let budget = j.named(ANNA, "Budget 2027");
        let (rev, name, _) = baseline::frozen(&j.store, base, budget).unwrap();
        assert_eq!((rev, name), (2, "Budget"));
        // Again: nothing to do, here or where it came from.
        for s in [&j, &a] {
            let b = decode(&b).unwrap();
            assert!(!plan(&s.store, ANNA, &b).unwrap().acts());
        }
        assert_eq!(j.import(ANNA, &b), Err(Error::Malformed));
        // And what leaves again is what came, but for who sends it.
        let again = j.export(ANNA, &[]).unwrap();
        let (again, b) = (decode(&again).unwrap(), decode(&b).unwrap());
        let own = |b: &Bundle| b.model.objects.range(2..).map(|(_, o)| o.clone()).collect();
        let (x, y): (Vec<_>, Vec<_>) = (own(&again), own(&b));
        assert_eq!(x, y);
        assert_eq!(again.model.baselines, b.model.baselines);
    }

    #[test]
    fn a_chosen_document_brings_what_it_leads_to() {
        let a = world();
        let order = a.named(ANNA, "Order");
        let b = decode(&a.export(ANNA, &[order]).unwrap()).unwrap();
        let names: Vec<_> = b.model.objects.values().map(|o| o.name.as_str()).collect();
        assert_eq!(names, ["Order type", "Budget 2027", "Order"]);
        assert!(b.model.baselines.is_empty());
        let diary = a.named(BRUNO, "Diary");
        assert_eq!(a.export(ANNA, &[diary]), Err(Error::Denied));
        assert_eq!(a.export(ANNA, &[99]), Err(Error::Denied));
    }

    #[test]
    fn what_cannot_be_read_is_left_out_without_a_word() {
        let mut a = world();
        let (order, kind) = (a.named(ANNA, "Order"), a.named(ANNA, "Order type"));
        a.share(order, false);
        // Bruno sees neither the budget nor the type: no link, no type, no trace of them.
        let b = a.export(BRUNO, &[order]).unwrap();
        let d = decode(&b).unwrap();
        assert_eq!(d.model.objects.len(), 1);
        let o = &d.model.objects[&1];
        assert!(
            o.revisions
                .iter()
                .all(|r| r.binding.is_none() && r.properties.is_empty())
        );
        // With the type but not the link it requires, the type goes too.
        a.share(kind, false);
        let d = decode(&a.export(BRUNO, &[order]).unwrap()).unwrap();
        assert!(
            d.model
                .objects
                .values()
                .all(|o| o.latest().binding.is_none())
        );
        // Importing it where it came from finds the same document, as Bruno sees it.
        assert_eq!(a.verdicts(BRUNO, &b), [("Order".into(), Verdict::Same)]);
    }

    #[test]
    fn later_revisions_are_added_and_differences_left_alone() {
        let mut a = J::new(1);
        let (x, y) = (a.create(ANNA, "X", "1"), a.create(ANNA, "Y", "1"));
        a.fields(ANNA, y, &[("x", link(x, 1))]);
        let old = a.export(ANNA, &[]).unwrap();
        let mut j = J::new(2);
        j.import(ANNA, &old).unwrap();
        a.write(ANNA, x, "2");
        a.write(ANNA, x, "3");
        a.fields(ANNA, y, &[("x", link(x, 3))]);
        let new = a.export(ANNA, &[]).unwrap();
        let (jx, jy) = (j.named(ANNA, "X"), j.named(ANNA, "Y"));
        // A name given here is not taken back.
        let field = Field::Name("My X".into());
        j.commit(ANNA, Change::Set { id: jx, field });
        assert_eq!(
            j.verdicts(ANNA, &new)
                .iter()
                .map(|(_, v)| *v)
                .collect::<Vec<_>>(),
            [
                Verdict::Update { from: 1, to: 3 },
                Verdict::Update { from: 2, to: 3 }
            ]
        );
        let mut updated = J {
            store: replay(&j.bytes).unwrap().store,
            bytes: j.bytes.clone(),
            ..j
        };
        updated.import(ANNA, &new).unwrap();
        assert_eq!(updated.store.get(jx).unwrap().latest().text.as_str(), "3");
        assert_eq!(updated.store.get(jx).unwrap().name, "My X");
        assert_eq!(
            updated.store.get(jy).unwrap().latest().properties["x"],
            link(jx, 3)
        );
        assert_eq!(
            updated.verdicts(ANNA, &old)[0].1,
            Verdict::Newer,
            "an older bundle takes nothing back"
        );
        // Changed here meanwhile: it stays, and what needs the other revision stays out.
        let mut j = J::new(2);
        j.import(ANNA, &old).unwrap();
        j.write(ANNA, jx, "mine");
        let v: Vec<_> = j.verdicts(ANNA, &new).iter().map(|(_, v)| *v).collect();
        assert_eq!(
            v,
            [
                Verdict::Conflict { after: 1 },
                Verdict::Refused(Why::Depends)
            ]
        );
        assert_eq!(j.import(ANNA, &new), Err(Error::Malformed), "nothing to do");
        assert_eq!(j.store.get(jx).unwrap().latest().text.as_str(), "mine");
    }

    #[test]
    fn a_governed_document_gets_a_proposal() {
        let mut a = J::new(1);
        let x = a.create(ANNA, "X", "1");
        let old = a.export(ANNA, &[]).unwrap();
        let mut j = J::new(2);
        j.import(ANNA, &old).unwrap();
        let jx = j.named(ANNA, "X");
        j.share(jx, true);
        j.commit(ANNA, Change::Govern { id: jx, on: true });
        a.write(ANNA, x, "2");
        a.write(ANNA, x, "3");
        a.create(ANNA, "New", "");
        let new = a.export(ANNA, &[]).unwrap();
        assert_eq!(j.verdicts(ANNA, &new)[0].1, Verdict::Propose { from: 1 });
        j.import(ANNA, &new).unwrap();
        let o = j.store.get(jx).unwrap();
        assert_eq!((o.revision(), o.latest().text.as_str()), (1, "1"));
        assert_eq!(j.store.imported[0], (jx, 0));
        let p = j.store.governance.edit_of(jx, ANNA).unwrap();
        let content = Some(Content::Text("3".into()));
        let d = Draft {
            content,
            ..Draft::default()
        };
        assert_eq!((p.base, &p.candidate), (1, &Candidate::Edit(d)));
        // Again while it waits, then after Bruno approved it: nothing.
        let states = |j: &J| {
            let v = j.verdicts(ANNA, &new);
            (v[0].1, v[1].1)
        };
        assert_eq!(states(&j), (Verdict::Waiting, Verdict::Same));
        let proposal = j.store.governance.last;
        let baseline = j.head;
        let approve = |approve| Change::Decide {
            proposal,
            approve,
            baseline,
        };
        assert_eq!(j.try_commit(ANNA, approve(true)), Err(Error::Denied));
        j.commit(BRUNO, approve(true));
        assert_eq!(states(&j), (Verdict::Same, Verdict::Same));
        // Someone who may only read it cannot propose, and is told so.
        let mut j = J::new(2);
        j.import(ANNA, &old).unwrap();
        j.share(jx, false);
        assert_eq!(
            j.verdicts(BRUNO, &new)[0].1,
            Verdict::Refused(Why::ReadOnly)
        );
    }

    #[test]
    fn another_persons_copy_is_not_mentioned() {
        let mut a = world();
        let order = a.named(ANNA, "Order");
        let b = a.export(ANNA, &[]).unwrap();
        let mut j = J::new(2);
        j.import(ANNA, &b).unwrap();
        // Bruno brings the same bundle: to him nothing of it is here.
        let fresh = J::new(2);
        assert_eq!(j.verdicts(BRUNO, &b), fresh.verdicts(BRUNO, &b));
        let (d, mine) = (decode(&b).unwrap(), |s: &J| {
            s.store.baselines.keys().copied().collect::<Vec<_>>()
        });
        let p = plan(&j.store, BRUNO, &d).unwrap();
        assert!(p.baselines.values().all(|(_, v)| *v == Verdict::Create));
        let before = mine(&j);
        j.import(BRUNO, &b).unwrap();
        assert_eq!(mine(&j).len(), before.len() + 1);
        assert_ne!(j.named(ANNA, "Order"), j.named(BRUNO, "Order"));
        // Also in the installation where it was made.
        assert_eq!(a.verdicts(BRUNO, &b)[3], ("Order".into(), Verdict::Create));
        a.import(BRUNO, &b).unwrap();
        assert_ne!(a.named(BRUNO, "Order"), order);
    }

    #[test]
    fn an_interrupted_import_leaves_nothing() {
        let mut a = J::new(1);
        for i in 0..3 {
            let big = alloc::format!("{i}").repeat(MAX_PART - 100);
            a.create(ANNA, "Big", &big);
        }
        let b = a.export(ANNA, &[]).unwrap();
        let mut j = J::new(2);
        let (before, start) = (replay(&j.bytes).unwrap(), j.bytes.len());
        j.import(ANNA, &b).unwrap();
        let mut at = start;
        let mut ends = Vec::new();
        while at < j.bytes.len() {
            let len = u32::from_le_bytes(j.bytes[at..at + 4].try_into().unwrap());
            at += HEADER + len as usize;
            ends.push(at);
        }
        assert_eq!(ends.len(), 4 + 1);
        for (i, &end) in ends.iter().enumerate() {
            let last = i + 1 == ends.len();
            for cut in [end - 1, end, end + 20] {
                if last && cut >= end {
                    continue;
                }
                let r = replay(&j.bytes[..cut]).unwrap();
                assert_eq!(r.store, before.store, "cut at {cut}");
                assert_eq!((r.valid, r.head), (start as u64, before.head));
                assert_eq!(r.torn, (cut - start) as u64);
            }
        }
        assert_eq!(replay(&j.bytes).unwrap().store, j.store);
        // Pieces followed by another record are nothing either; so are someone else's.
        let mut k = J::new(2);
        let mut parts = records(ANNA, &b);
        let done = parts.pop().unwrap();
        for p in &parts {
            k.commit(ANNA, p.change.clone());
        }
        assert_eq!(
            k.try_commit(BRUNO, done.change.clone()),
            Err(Error::Malformed)
        );
        k.create(BRUNO, "Between", "");
        assert_eq!(k.try_commit(ANNA, done.change), Err(Error::Malformed));
        assert_eq!(k.store.objects.len(), before.store.objects.len() + 1);
        assert_eq!(replay(&k.bytes).unwrap().store, k.store);
    }

    #[test]
    fn a_changed_bundle_is_refused_whole() {
        let a = world();
        let b = a.export(ANNA, &[]).unwrap();
        for i in 0..b.len() {
            let mut bad = b.clone();
            bad[i] ^= 1;
            assert_eq!(decode(&bad), Err(Error::Malformed), "byte {i}");
        }
        for n in [0, 10, b.len() - 1] {
            assert_eq!(decode(&b[..n]), Err(Error::Malformed));
        }
        // Sealed again by whoever changed it: nothing that is not a valid model gets in.
        let mut accepted = 0;
        for i in 0..b.len() - 32 {
            for flip in [1, 0x80] {
                let mut forged = b[..b.len() - 32].to_vec();
                forged[i] ^= flip;
                let d = seal(&forged);
                forged.extend(d);
                let Ok(d) = decode(&forged) else { continue };
                accepted += 1;
                let mut j = J::new(2);
                if plan(&j.store, ANNA, &d).unwrap().acts() {
                    j.import(ANNA, &forged).unwrap();
                }
                for o in j.store.objects.values() {
                    for r in &o.revisions {
                        match r.binding {
                            Some(b) => schema::validate_instance(&j.store, b, &r.properties),
                            None => semantic::validate(&j.store, &r.properties),
                        }
                        .unwrap();
                    }
                }
            }
        }
        assert!(accepted > 100, "texts and claims can be forged: {accepted}");
    }

    #[test]
    fn hidden_parts_of_a_document_here_are_kept() {
        let mut a = J::new(1);
        let x = a.create(ANNA, "X", "1");
        let secret = a.create(ANNA, "Secret", "");
        a.share(x, true);
        a.fields(ANNA, x, &[("secret", link(secret, 0))]);
        // Bruno takes it away, works on it elsewhere and brings it back.
        let b = a.export(BRUNO, &[]).unwrap();
        let mut j = J::new(2);
        j.import(BRUNO, &b).unwrap();
        let jx = j.named(BRUNO, "X");
        j.fields(BRUNO, jx, &[("note", text("done"))]);
        let back = j.export(BRUNO, &[]).unwrap();
        assert_eq!(
            a.verdicts(BRUNO, &back)[0].1,
            Verdict::Update { from: 2, to: 3 }
        );
        a.import(BRUNO, &back).unwrap();
        let p = &a.store.get(x).unwrap().latest().properties;
        assert_eq!(p["note"], text("done"));
        assert_eq!(p["secret"], link(secret, 0));
    }

    /// An object of a bundle written by hand: `revs` revisions of `text`, the last one with
    /// `last`, all with `p`.
    fn object(
        w: &mut Writer,
        from: (u8, u64),
        name: &str,
        texts: &[&str],
        restored: u64,
        p: &Properties,
    ) {
        w.0.extend([from.0; 16]);
        w.u64(from.1).u8(0).str("").u32(1).str(name);
        w.u32(texts.len() as u32);
        for (i, t) in texts.iter().enumerate() {
            w.str("").u64(0).str("").str("").str("");
            w.u64(if i + 1 == texts.len() { restored } else { 0 });
            match i > 0 && texts[i - 1] == *t {
                true => w.u8(0),
                false => w.u8(1).str(t),
            };
            semantic::encode(p, w);
            w.u64(0).u64(0).u8(0);
        }
    }
    fn by_hand(n: u32, objects: impl Fn(&mut Writer)) -> Vec<u8> {
        let mut w = Writer::default();
        w.0.extend(MAGIC);
        w.0.extend([7; 16]);
        w.u64(0).str("x").u32(n);
        objects(&mut w);
        w.u32(0);
        let d = seal(&w.0);
        w.0.extend(d);
        w.0
    }

    #[test]
    fn a_long_chain_of_what_falls_is_planned_at_once() {
        let mut j = J::new(1);
        let here = j.create(ANNA, "X", "here");
        // Each pins the next; the last pins what is different here. All fall, one by one.
        let n = 20_000;
        let b = by_hand(n as u32 + 2, |w| {
            for i in 1..=n {
                let p = [("a".into(), link(i + 1, 1))].into();
                object(w, (7, i), "n", &[""], 0, &p);
            }
            object(w, (1, here), "X", &["there"], 0, &Properties::new());
            object(w, (7, n + 9), "new", &[""], 0, &Properties::new());
        });
        let v = j.verdicts(ANNA, &b);
        let falls = |v: &(String, Verdict)| v.1 == Verdict::Refused(Why::Depends);
        assert_eq!(v.iter().filter(|v| falls(v)).count(), n as usize);
        assert_eq!(v[n as usize].1, Verdict::Conflict { after: 0 });
        assert_eq!(v[n as usize + 1].1, Verdict::Create);
    }

    #[test]
    fn a_large_text_repeated_many_times_is_compared_once() {
        let mut j = J::new(1);
        let large = "t".repeat(MAX_TEXT);
        let texts = alloc::vec![large.as_str(); 20_000];
        let b = by_hand(1, |w| object(w, (7, 1), "L", &texts, 1, &Properties::new()));
        j.import(ANNA, &b).unwrap();
        assert_eq!(j.verdicts(ANNA, &b)[0].1, Verdict::Same);
    }

    #[test]
    fn large_texts_restored_in_turn_are_read_once() {
        // Three equal texts sent apart, then very many revisions restoring the first two.
        let large = "t".repeat(MAX_TEXT);
        let b = by_hand(1, |w| {
            w.0.extend([7; 16]);
            w.u64(1).u8(0).str("").u32(1).str("L").u32(20_003);
            for i in 0..20_003u64 {
                w.str("").u64(0).str("").str("").str("");
                w.u64(if i < 3 { 0 } else { 1 + i % 2 });
                match i < 3 {
                    true => w.u8(1).str(&large),
                    false => w.u8(0),
                };
                semantic::encode(&Properties::new(), w);
                w.u64(0).u64(0).u8(0);
            }
        });
        let d = decode(&b).unwrap();
        let o = d.model.get(1).unwrap();
        let same = Same::default();
        for r in &o.revisions {
            assert!(same.content(&o.revisions[0], r));
        }
        assert_eq!(same.0.borrow().len(), 3, "one digest for each text");
    }

    #[test]
    fn a_restored_revision_holds_what_it_restores() {
        let b = |last| {
            by_hand(1, |w| {
                object(w, (7, 1), "D", &["pay 10", last], 1, &Properties::new())
            })
        };
        assert!(decode(&b("pay 10")).is_ok());
        assert_eq!(decode(&b("pay 9999")).err(), Some(Error::Malformed));
    }

    #[test]
    fn an_update_goes_to_ones_own_copy_first() {
        let mut there = J::new(2);
        let id = there.create(ANNA, "Plan", "v1");
        let first = there.export(ANNA, &[id]).unwrap();
        let mut j = J::new(1);
        j.import(ANNA, &first).unwrap();
        let hers = j.named(ANNA, "Plan");
        j.import(BRUNO, &first).unwrap();
        let his = j.named(BRUNO, "Plan");
        assert_ne!(hers, his);
        j.share(hers, true);
        there.write(ANNA, id, "v2");
        j.import(BRUNO, &there.export(ANNA, &[id]).unwrap())
            .unwrap();
        assert_eq!(*j.store.get(his).unwrap().latest().text, "v2");
        assert_eq!(*j.store.get(hers).unwrap().latest().text, "v1");
    }

    #[test]
    fn a_reader_is_not_told_who_approved() {
        let mut j = J::new(1);
        let id = j.create(ANNA, "Doc", "x");
        j.share(id, true);
        let (name, objects) = ("Scribe".into(), alloc::vec![(id, true)]);
        j.commit(
            ANNA,
            Change::Agent {
                agent: 1,
                name,
                objects,
            },
        );
        let candidate = Candidate::Edit(Draft {
            content: Some(Content::Text("y".into())),
            ..Draft::default()
        });
        let change = Change::AgentPropose {
            agent: 1,
            id,
            base: 1,
            candidate,
            reason: String::new(),
            seen: [0; 32],
            affects: 0,
        };
        j.commit(ANNA, change);
        let (proposal, baseline) = (j.store.governance.last, j.head);
        let approve = true;
        j.commit(
            ANNA,
            Change::Decide {
                proposal,
                approve,
                baseline,
            },
        );
        let told = |j: &J| {
            let b = decode(&j.export(BRUNO, &[id]).unwrap()).unwrap();
            let past = b.model.get(1).unwrap().latest().past.clone().unwrap();
            (past.author.clone(), past.approver.clone())
        };
        assert_eq!(told(&j), ("Anna (agent Scribe)".into(), "Anna".into()));
        j.share(id, false);
        assert_eq!(told(&j), ("Anna".into(), String::new()));
    }

    #[test]
    fn what_does_not_fit_in_memory_is_known_before() {
        let j = J::new(1);
        let texts = alloc::vec!["x"; 120_000];
        let b = by_hand(1, |w| object(w, (7, 1), "n", &texts, 0, &Properties::new()));
        let cost = plan(&j.store, ANNA, &decode(&b).unwrap()).unwrap().cost;
        assert!(!j.store.affords(cost));
        assert!(j.store.affords(1024));
    }
}
