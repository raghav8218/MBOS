//! Documents with stable identity and immutable revisions. The store is a projection: it is
//! rebuilt only by applying journal records in order, and [`Store::check`] decides whether a
//! record may be applied (the same rule for a new commit and for replay).
//!
//! Besides its text revisions an object has a name, a collection (one label; "" for none)
//! and a trash flag. Changing them ([`Change::Set`]) keeps the identity and the text
//! history; a trashed object is only hidden from ordinary views and can be put back.
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::acl::{self, Account, Acl};
use crate::agent::{self, Agent, Effect, State, Step, What};
use crate::baseline::{self, Baseline};
use crate::bundle::{self, Origin, Past};
use crate::codec::{Reader, Writer};
use crate::governance::{self, Candidate, Content, Draft, Governance};
use crate::{
    Error, MAX_NAME, MAX_TEXT, SYSTEM,
    schema::{self, Schema},
    semantic::{self, Properties, Reference},
};

/// One journal record: who changed what, and (from ADR-0022 on) when, from where and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// None only in journals written before ADR-0022; never after a stamped record.
    pub stamp: Option<Stamp>,
    pub principal: u32,
    pub change: Change,
}

/// Provenance of a record, set by the service at commit (ADR-0022), never by a client:
/// the time comes from the service's wall clock, the source from the request kind and
/// channel, only the reason is the client's own words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp {
    /// Nanoseconds since the Unix epoch (UTC); 0: the machine had no clock to read.
    pub time: u64,
    /// The time is earlier than the previous dated record's (D5): kept as read, marked.
    pub anomaly: bool,
    /// "desktop", "editor", "restore", "system" or "import:<file name>".
    pub source: String,
    /// The user's reason, "" for none.
    pub reason: String,
}

impl Stamp {
    pub fn encode(&self, w: &mut Writer) {
        w.u64(self.time)
            .u8(self.anomaly as u8)
            .str(&self.source)
            .str(&self.reason);
    }
    pub fn decode(r: &mut Reader) -> Result<Stamp, Error> {
        let time = r.u64()?;
        let anomaly = match r.u8()? {
            0 => false,
            1 => true,
            _ => return Err(Error::Malformed),
        };
        Ok(Stamp {
            time,
            anomaly,
            source: r.str(MAX_NAME)?,
            reason: r.str(MAX_NAME)?,
        })
    }
    fn valid(&self) -> bool {
        valid_name(&self.source) && (self.reason.is_empty() || valid_name(&self.reason))
    }
}

/// Bytes a stamp adds to a record body.
pub const STAMP_BYTES: usize = 1 + 8 + 1 + 4 + MAX_NAME + 4 + MAX_NAME;
const STAMPED: u8 = 0x80;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// A new object; `id` is the next unused identity.
    Create {
        id: u64,
        name: String,
        text: String,
    },
    /// A new revision on top of revision `base` (the current one). `restored_from` is 0, or
    /// the earlier revision whose text this one repeats.
    Revise {
        id: u64,
        base: u64,
        text: String,
        restored_from: u64,
    },
    /// One attribute of an existing object; the last such record wins.
    Set {
        id: u64,
        field: Field,
    },
    /// Replace the typed properties in a new immutable revision.
    Properties {
        id: u64,
        base: u64,
        properties: Properties,
    },
    DefineSchema {
        id: u64,
        base: u64,
        schema: Schema,
    },
    BindSchema {
        id: u64,
        base: u64,
        binding: Reference,
        properties: Properties,
    },
    ApprovedText {
        id: u64,
        base: u64,
        text: String,
        approver: u32,
        reason: String,
        baseline: [u8; 32],
    },
    /// File content of any kind, up to `MAX_TEXT` bytes (ADR-0024). `base` 0 creates object
    /// `id` named `name`; otherwise a new revision of `id` on `base` (`name` empty).
    Bytes {
        id: u64,
        base: u64,
        name: String,
        data: Vec<u8>,
    },
    /// A desktop person (ADR-0027). The first is the administrator with principal
    /// [`acl::FIRST_PRINCIPAL`], recorded by [`crate::SYSTEM`]; later ones by an administrator.
    Account {
        principal: u32,
        name: String,
        admin: bool,
        salt: [u8; 16],
        iterations: u32,
        hash: [u8; 32],
    },
    /// The person's own new password.
    Password {
        principal: u32,
        salt: [u8; 16],
        iterations: u32,
        hash: [u8; 32],
    },
    /// An administrator disables an account (never the last enabled administrator).
    Disable {
        principal: u32,
    },
    /// The owner lets `to` read object `id`, or read and write it (`edit`).
    Share {
        id: u64,
        to: u32,
        edit: bool,
    },
    /// The owner withdraws `to`'s share of `id`.
    Unshare {
        id: u64,
        to: u32,
    },
    /// Session outcomes, recorded by [`crate::SYSTEM`] for an account.
    Login {
        principal: u32,
    },
    Logout {
        principal: u32,
    },
    LoginFailed {
        principal: u32,
    },
    /// The owner makes `id` require approval (`on`), or ends it directly when fewer than
    /// two enabled approvers remain (ADR-0028).
    Govern {
        id: u64,
        on: bool,
    },
    /// As [`Change::ProposeObject`], for a new text or (`base` 0, empty text) the end of
    /// governance. Written before ADR-0030; still replayed.
    Propose {
        id: u64,
        base: u64,
        text: String,
        reason: String,
    },
    /// Another approver applies a proposal (`approve`), or an approver refuses it or its
    /// proposer withdraws it. `baseline`: the journal head the approver reviewed.
    Decide {
        proposal: u64,
        approve: bool,
        baseline: [u8; 32],
    },
    /// A named baseline (ADR-0029): `objects`, by identity, at their current revisions.
    /// `id` is a random number no other baseline has.
    Baseline {
        id: u64,
        name: String,
        shared: bool,
        objects: Vec<(u64, u64)>,
    },
    /// A change of any part of governed `id` waiting for approval (ADR-0030), on revision
    /// `base` (0 for the end of governance). It replaces the same person's pending edit of
    /// the object.
    ProposeObject {
        id: u64,
        base: u64,
        candidate: Candidate,
        reason: String,
        /// An edit is added to the same person's pending one made on the same revision
        /// ([`Draft::then`]), instead of taking its place; only what it adds is recorded.
        /// A restore and an edit do not mix: `Conflict` until the first is withdrawn.
        joins: bool,
    },
    /// Each `(object, base)` gets a new revision repeating the one `baseline` froze (and
    /// leaves the trash): all of them, or none.
    RestoreBaseline {
        baseline: u64,
        objects: Vec<(u64, u64)>,
    },
    /// A person's new agent, numbered in order, with what it may read and propose (ADR-0033).
    Agent {
        agent: u32,
        name: String,
        objects: Vec<(u64, bool)>,
    },
    /// Its person ends the grant; what it proposed and still waits is withdrawn.
    AgentEnd {
        agent: u32,
    },
    /// `agent`'s proposal, for its person: a change of any parts of `id`, governed or not, or
    /// an effect. `seen` is the digest of what it previewed, which affects `affects` documents
    /// it could see. It takes the place of its waiting change of the same object.
    AgentPropose {
        agent: u32,
        id: u64,
        base: u64,
        candidate: Candidate,
        reason: String,
        seen: [u8; 32],
        affects: u32,
    },
    /// The approved effect of `proposal` began, was carried out, or its document had changed
    /// and it never will be.
    Outcome {
        proposal: u64,
        state: State,
    },
    /// This installation's random identity, recorded once by [`crate::SYSTEM`] (ADR-0032).
    Instance {
        id: [u8; 16],
    },
    /// A piece of a bundle at `offset` (0 starts again). Without the [`Change::Import`]
    /// that follows the last piece it means nothing.
    ImportPart {
        offset: u64,
        data: Vec<u8>,
    },
    /// The bundle just recorded, sealed with `digest`, is imported by this person: all that
    /// [`bundle::plan`] says, or nothing.
    Import {
        digest: [u8; 32],
    },
}

impl Change {
    /// The object, base revision and candidate a proposal to make this change carries, or
    /// `None` for a change that is not one of an existing object's parts. An attribute is
    /// proposed on the `current` revision.
    pub fn into_candidate(self, current: u64) -> Option<(u64, u64, Candidate)> {
        let d = Draft::default();
        let (id, base, draft) = match self {
            Change::Revise {
                id,
                base,
                text,
                restored_from: 0,
            } => {
                let content = Some(Content::Text(text));
                (id, base, Draft { content, ..d })
            }
            Change::Revise {
                id,
                base,
                restored_from: rev,
                ..
            } => return Some((id, base, Candidate::Restore { rev, baseline: 0 })),
            Change::Bytes { id, base, data, .. } if base != 0 => {
                let content = Some(Content::Bytes(data));
                (id, base, Draft { content, ..d })
            }
            Change::Properties {
                id,
                base,
                properties,
            } => {
                let properties = Some(properties);
                (id, base, Draft { properties, ..d })
            }
            Change::DefineSchema { id, base, schema } => {
                let schema = Some(schema);
                (id, base, Draft { schema, ..d })
            }
            Change::BindSchema {
                id,
                base,
                binding,
                properties,
            } => (
                id,
                base,
                Draft {
                    binding: Some(binding),
                    properties: Some(properties),
                    ..d
                },
            ),
            Change::Set { id, field } => {
                let (mut name, mut collection, mut trashed) = (None, None, None);
                match field {
                    Field::Name(n) => name = Some(n),
                    Field::Collection(c) => collection = Some(c),
                    Field::Trashed(t) => trashed = Some(t),
                }
                (
                    id,
                    current,
                    Draft {
                        name,
                        collection,
                        trashed,
                        ..d
                    },
                )
            }
            _ => return None,
        };
        Some((id, base, Candidate::Edit(draft)))
    }
}

/// An object attribute other than its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Field {
    Name(String),
    /// A collection label, or "" for none.
    Collection(String),
    Trashed(bool),
}

impl Field {
    pub fn encode(&self, w: &mut Writer) {
        match self {
            Field::Name(n) => w.u8(1).str(n),
            Field::Collection(c) => w.u8(2).str(c),
            Field::Trashed(t) => w.u8(3).u8(*t as u8),
        };
    }

    pub fn decode(r: &mut Reader) -> Result<Field, Error> {
        Ok(match r.u8()? {
            1 => Field::Name(r.str(MAX_NAME)?),
            2 => Field::Collection(r.str(MAX_NAME)?),
            3 => match r.u8()? {
                0 => Field::Trashed(false),
                1 => Field::Trashed(true),
                _ => return Err(Error::Malformed),
            },
            _ => return Err(Error::Malformed),
        })
    }

    /// Whether the value may be stored.
    pub fn valid(&self) -> bool {
        match self {
            Field::Name(n) => valid_name(n),
            Field::Collection(c) => c.is_empty() || valid_name(c),
            Field::Trashed(_) => true,
        }
    }
}

const CREATE: u8 = 1;
const REVISE: u8 = 2;
const SET: u8 = 3;
const PROPERTIES: u8 = 4;
const DEFINE_SCHEMA: u8 = 5;
const BIND_SCHEMA: u8 = 6;
const APPROVED_TEXT: u8 = 7;
const BYTES: u8 = 8;
const ACCOUNT: u8 = 9;
const PASSWORD: u8 = 10;
const DISABLE: u8 = 11;
const SHARE: u8 = 12;
const UNSHARE: u8 = 13;
const LOGIN: u8 = 14;
const LOGOUT: u8 = 15;
const LOGIN_FAILED: u8 = 16;
const GOVERN: u8 = 17;
const PROPOSE: u8 = 18;
const DECIDE: u8 = 19;
const BASELINE: u8 = 20;
const RESTORE_BASELINE: u8 = 21;
const PROPOSE_OBJECT: u8 = 22;
const INSTANCE: u8 = 23;
const IMPORT_PART: u8 = 24;
const IMPORT: u8 = 25;
const AGENT: u8 = 26;
const AGENT_END: u8 = 27;
const AGENT_PROPOSE: u8 = 28;
const OUTCOME: u8 = 29;

/// `(object, number)` pairs, as baselines and their restores carry them.
pub(crate) fn encode_pairs(pairs: &[(u64, u64)], w: &mut Writer) {
    w.u32(pairs.len() as u32);
    for (a, b) in pairs {
        w.u64(*a).u64(*b);
    }
}

pub(crate) fn decode_pairs(r: &mut Reader, max: usize) -> Result<Vec<(u64, u64)>, Error> {
    let n = r.u32()? as usize;
    if n > max {
        return Err(Error::Malformed);
    }
    (0..n).map(|_| Ok((r.u64()?, r.u64()?))).collect()
}

impl Record {
    /// How much of the journal and of the memory budget this record must leave free
    /// ([`crate::RESERVED`]): nothing for sessions and administration, which use it.
    pub fn leaves_free(&self) -> u64 {
        let kept = self.principal == SYSTEM
            || matches!(
                self.change,
                Change::Disable { .. } | Change::Password { .. } | Change::Unshare { .. }
            );
        if kept { 0 } else { crate::RESERVED }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.u32(self.principal);
        if let Some(t) = &self.stamp {
            w.u8(STAMPED);
            t.encode(&mut w);
        }
        match &self.change {
            Change::Create { id, name, text } => w.u8(CREATE).u64(*id).str(name).str(text),
            Change::Revise {
                id,
                base,
                text,
                restored_from,
            } => w
                .u8(REVISE)
                .u64(*id)
                .u64(*base)
                .u64(*restored_from)
                .str(text),
            Change::ApprovedText {
                id,
                base,
                text,
                approver,
                reason,
                baseline,
            } => w
                .u8(APPROVED_TEXT)
                .u64(*id)
                .u64(*base)
                .str(text)
                .u32(*approver)
                .str(reason)
                .bytes(baseline),
            Change::DefineSchema { id, base, schema } => {
                w.u8(DEFINE_SCHEMA).u64(*id).u64(*base);
                schema::encode(schema, &mut w);
                &mut w
            }
            Change::BindSchema {
                id,
                base,
                binding,
                properties,
            } => {
                w.u8(BIND_SCHEMA)
                    .u64(*id)
                    .u64(*base)
                    .u64(binding.id)
                    .u64(binding.revision);
                semantic::encode(properties, &mut w);
                &mut w
            }
            Change::Properties {
                id,
                base,
                properties,
            } => {
                w.u8(PROPERTIES).u64(*id).u64(*base);
                semantic::encode(properties, &mut w);
                &mut w
            }
            Change::Set { id, field } => {
                w.u8(SET).u64(*id);
                field.encode(&mut w);
                &mut w
            }
            Change::Bytes {
                id,
                base,
                name,
                data,
            } => w.u8(BYTES).u64(*id).u64(*base).str(name).bytes(data),
            Change::Account {
                principal,
                name,
                admin,
                salt,
                iterations,
                hash,
            } => w
                .u8(ACCOUNT)
                .u32(*principal)
                .str(name)
                .u8(*admin as u8)
                .bytes(salt)
                .u32(*iterations)
                .bytes(hash),
            Change::Password {
                principal,
                salt,
                iterations,
                hash,
            } => w
                .u8(PASSWORD)
                .u32(*principal)
                .bytes(salt)
                .u32(*iterations)
                .bytes(hash),
            Change::Disable { principal } => w.u8(DISABLE).u32(*principal),
            Change::Share { id, to, edit } => w.u8(SHARE).u64(*id).u32(*to).u8(*edit as u8),
            Change::Unshare { id, to } => w.u8(UNSHARE).u64(*id).u32(*to),
            Change::Login { principal } => w.u8(LOGIN).u32(*principal),
            Change::Logout { principal } => w.u8(LOGOUT).u32(*principal),
            Change::LoginFailed { principal } => w.u8(LOGIN_FAILED).u32(*principal),
            Change::Govern { id, on } => w.u8(GOVERN).u64(*id).u8(*on as u8),
            Change::Propose {
                id,
                base,
                text,
                reason,
            } => w.u8(PROPOSE).u64(*id).u64(*base).str(text).str(reason),
            Change::Decide {
                proposal,
                approve,
                baseline,
            } => w
                .u8(DECIDE)
                .u64(*proposal)
                .u8(*approve as u8)
                .bytes(baseline),
            Change::Baseline {
                id,
                name,
                shared,
                objects,
            } => {
                w.u8(BASELINE).u64(*id).str(name).u8(*shared as u8);
                encode_pairs(objects, &mut w);
                &mut w
            }
            Change::ProposeObject {
                id,
                base,
                candidate,
                reason,
                joins,
            } => {
                w.u8(PROPOSE_OBJECT)
                    .u64(*id)
                    .u64(*base)
                    .str(reason)
                    .u8(*joins as u8);
                candidate.encode(&mut w);
                &mut w
            }
            Change::RestoreBaseline { baseline, objects } => {
                w.u8(RESTORE_BASELINE).u64(*baseline);
                encode_pairs(objects, &mut w);
                &mut w
            }
            Change::Instance { id } => w.u8(INSTANCE).bytes(id),
            Change::ImportPart { offset, data } => w.u8(IMPORT_PART).u64(*offset).bytes(data),
            Change::Import { digest } => w.u8(IMPORT).bytes(digest),
            Change::Agent {
                agent,
                name,
                objects,
            } => {
                w.u8(AGENT).u32(*agent).str(name);
                agent::encode_grants(objects, &mut w);
                &mut w
            }
            Change::AgentEnd { agent } => w.u8(AGENT_END).u32(*agent),
            Change::AgentPropose {
                agent,
                id,
                base,
                candidate,
                reason,
                seen,
                affects,
            } => {
                w.u8(AGENT_PROPOSE)
                    .u32(*agent)
                    .u64(*id)
                    .u64(*base)
                    .str(reason)
                    .bytes(seen)
                    .u32(*affects);
                candidate.encode(&mut w);
                &mut w
            }
            Change::Outcome { proposal, state } => w.u8(OUTCOME).u64(*proposal).u8(*state as u8),
        };
        w.0
    }

    pub fn decode(b: &[u8]) -> Result<Record, Error> {
        let mut r = Reader(b);
        let principal = r.u32()?;
        let mut kind = r.u8()?;
        let stamp = if kind == STAMPED {
            let t = Stamp::decode(&mut r)?;
            kind = r.u8()?;
            Some(t)
        } else {
            None
        };
        let change = match kind {
            CREATE => Change::Create {
                id: r.u64()?,
                name: r.str(MAX_NAME)?,
                text: r.str(MAX_TEXT)?,
            },
            REVISE => {
                let (id, base, restored_from) = (r.u64()?, r.u64()?, r.u64()?);
                Change::Revise {
                    id,
                    base,
                    restored_from,
                    text: r.str(MAX_TEXT)?,
                }
            }
            APPROVED_TEXT => Change::ApprovedText {
                id: r.u64()?,
                base: r.u64()?,
                text: r.str(crate::proto::CHUNK)?,
                approver: r.u32()?,
                reason: r.str(MAX_NAME)?,
                baseline: r.bytes(32)?.try_into().map_err(|_| Error::Malformed)?,
            },
            DEFINE_SCHEMA => Change::DefineSchema {
                id: r.u64()?,
                base: r.u64()?,
                schema: schema::decode(&mut r)?,
            },
            BIND_SCHEMA => Change::BindSchema {
                id: r.u64()?,
                base: r.u64()?,
                binding: Reference {
                    id: r.u64()?,
                    revision: r.u64()?,
                },
                properties: semantic::decode(&mut r)?,
            },
            PROPERTIES => Change::Properties {
                id: r.u64()?,
                base: r.u64()?,
                properties: semantic::decode(&mut r)?,
            },
            SET => Change::Set {
                id: r.u64()?,
                field: Field::decode(&mut r)?,
            },
            BYTES => Change::Bytes {
                id: r.u64()?,
                base: r.u64()?,
                name: r.str(MAX_NAME)?,
                data: r.bytes(MAX_TEXT)?.into(),
            },
            ACCOUNT => Change::Account {
                principal: r.u32()?,
                name: r.str(acl::MAX_PERSON)?,
                admin: flag(r.u8()?)?,
                salt: array(r.bytes(16)?)?,
                iterations: r.u32()?,
                hash: array(r.bytes(32)?)?,
            },
            PASSWORD => Change::Password {
                principal: r.u32()?,
                salt: array(r.bytes(16)?)?,
                iterations: r.u32()?,
                hash: array(r.bytes(32)?)?,
            },
            DISABLE => Change::Disable {
                principal: r.u32()?,
            },
            SHARE => Change::Share {
                id: r.u64()?,
                to: r.u32()?,
                edit: flag(r.u8()?)?,
            },
            UNSHARE => Change::Unshare {
                id: r.u64()?,
                to: r.u32()?,
            },
            LOGIN => Change::Login {
                principal: r.u32()?,
            },
            LOGOUT => Change::Logout {
                principal: r.u32()?,
            },
            LOGIN_FAILED => Change::LoginFailed {
                principal: r.u32()?,
            },
            GOVERN => Change::Govern {
                id: r.u64()?,
                on: flag(r.u8()?)?,
            },
            PROPOSE => Change::Propose {
                id: r.u64()?,
                base: r.u64()?,
                text: r.str(MAX_TEXT)?,
                reason: r.str(MAX_NAME)?,
            },
            DECIDE => Change::Decide {
                proposal: r.u64()?,
                approve: flag(r.u8()?)?,
                baseline: array(r.bytes(32)?)?,
            },
            BASELINE => Change::Baseline {
                id: r.u64()?,
                name: r.str(MAX_NAME)?,
                shared: flag(r.u8()?)?,
                objects: decode_pairs(&mut r, baseline::MAX_OBJECTS)?,
            },
            PROPOSE_OBJECT => Change::ProposeObject {
                id: r.u64()?,
                base: r.u64()?,
                reason: r.str(MAX_NAME)?,
                joins: flag(r.u8()?)?,
                candidate: Candidate::decode(&mut r)?,
            },
            RESTORE_BASELINE => Change::RestoreBaseline {
                baseline: r.u64()?,
                objects: decode_pairs(&mut r, baseline::MAX_RESTORE)?,
            },
            INSTANCE => Change::Instance {
                id: array(r.bytes(16)?)?,
            },
            IMPORT_PART => Change::ImportPart {
                offset: r.u64()?,
                data: r.bytes(bundle::MAX_PART)?.into(),
            },
            IMPORT => Change::Import {
                digest: array(r.bytes(32)?)?,
            },
            AGENT => Change::Agent {
                agent: r.u32()?,
                name: r.str(MAX_NAME)?,
                objects: agent::decode_grants(&mut r)?,
            },
            AGENT_END => Change::AgentEnd { agent: r.u32()? },
            AGENT_PROPOSE => Change::AgentPropose {
                agent: r.u32()?,
                id: r.u64()?,
                base: r.u64()?,
                reason: r.str(MAX_NAME)?,
                seen: array(r.bytes(32)?)?,
                affects: r.u32()?,
                candidate: Candidate::decode(&mut r)?,
            },
            OUTCOME => Change::Outcome {
                proposal: r.u64()?,
                state: State::decode(r.u8()?)?,
            },
            _ => return Err(Error::Malformed),
        };
        r.end()?;
        Ok(Record {
            stamp,
            principal,
            change,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approval {
    pub approver: u32,
    pub reason: String,
    pub baseline: [u8; 32],
    /// The agent that proposed it for the revision's principal (0: the person did).
    pub agent: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revision {
    pub principal: u32,
    /// When, from where and why (None: written before ADR-0022, "time not recorded").
    pub stamp: Option<Stamp>,
    pub approval: Option<Approval>,
    pub restored_from: u64,
    /// The baseline a restore took `restored_from` from (0: none).
    pub baseline: u64,
    pub text: Rc<String>,
    pub properties: Properties,
    pub schema: Option<Schema>,
    pub binding: Option<Reference>,
    /// File content of any kind (then `text` is empty), shared by the revisions that keep it.
    pub data: Option<Rc<Vec<u8>>>,
    /// What the bundle it was imported from says about its making (ADR-0032).
    pub past: Option<Rc<Past>>,
}

impl Revision {
    /// An empty first revision.
    pub(crate) fn first(principal: u32, stamp: Option<Stamp>) -> Revision {
        Revision {
            principal,
            stamp,
            approval: None,
            restored_from: 0,
            baseline: 0,
            text: Rc::new(String::new()),
            properties: Properties::new(),
            schema: None,
            binding: None,
            data: None,
            past: None,
        }
    }

    /// A revision with this one's content, made by `principal`.
    fn again(&self, principal: u32, stamp: Option<Stamp>) -> Revision {
        Revision {
            principal,
            stamp,
            approval: None,
            restored_from: 0,
            baseline: 0,
            past: None,
            ..self.clone()
        }
    }

    /// Whether this revision holds what `other` holds, whoever made it.
    pub fn same_content(&self, other: &Revision) -> bool {
        self.text == other.text
            && self.data == other.data
            && self.properties == other.properties
            && self.schema == other.schema
            && self.binding == other.binding
    }

    /// `text` as this revision's text, sharing the memory when it repeats it.
    fn share(&self, text: String) -> Rc<String> {
        if self.text.as_str() == text.as_str() {
            Rc::clone(&self.text)
        } else {
            Rc::new(text)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Object {
    pub name: String,
    pub collection: String,
    pub trashed: bool,
    /// Revision `n` is `revisions[n - 1]`; never empty, never rewritten.
    pub revisions: Vec<Revision>,
    /// Every name it had, in order, with the time it was given (0: not dated).
    pub names: Vec<(u64, String)>,
    /// Where it was made, if it was imported.
    pub origin: Option<Origin>,
}

/// The number of entries in effect at `time`: those before the first one dated after it
/// (ADR-0022 amendment: journal order, never reordered by time).
fn count_at(times: impl Iterator<Item = u64>, time: u64) -> usize {
    times.take_while(|&t| t == 0 || t <= time).count()
}

impl Object {
    fn new(name: String, first: Revision) -> Object {
        Object {
            names: alloc::vec![(first.stamp.as_ref().map_or(0, |t| t.time), name.clone())],
            name,
            collection: String::new(),
            trashed: false,
            revisions: alloc::vec![first],
            origin: None,
        }
    }

    /// Whether revision `rev` may become current again: the object stays what it is (a
    /// type, an entity of one type, or neither).
    fn can_repeat(&self, rev: &Revision) -> bool {
        let now = self.latest();
        rev.schema.is_some() == now.schema.is_some()
            && rev.binding.map(|b| b.id) == now.binding.map(|b| b.id)
    }

    pub fn revision(&self) -> u64 {
        self.revisions.len() as u64
    }
    pub fn at(&self, rev: u64) -> Option<&Revision> {
        rev.checked_sub(1)
            .and_then(|i| self.revisions.get(i as usize))
    }
    pub fn latest(&self) -> &Revision {
        &self.revisions[self.revisions.len() - 1]
    }

    /// The revision that was current at `time` (0: the object did not exist yet).
    pub fn revision_at(&self, time: u64) -> u64 {
        count_at(
            self.revisions
                .iter()
                .map(|r| r.stamp.as_ref().map_or(0, |s| s.time)),
            time,
        ) as u64
    }

    /// The name it had at `time` (its first name if it did not exist yet).
    pub fn name_at(&self, time: u64) -> &str {
        let n = count_at(self.names.iter().map(|(t, _)| *t), time).max(1);
        &self.names[n - 1].1
    }

    /// Whether the name or the current text contains `query`, ignoring case, or a field
    /// matches it. A link matches only when `readable` allows its target: its number must
    /// not reveal a hidden object (T03).
    pub fn matches(&self, query: &str, readable: impl Fn(u64) -> bool) -> bool {
        if query.is_empty() {
            return true;
        }
        let q = query.to_lowercase();
        self.name.to_lowercase().contains(&q)
            || self.latest().text.to_lowercase().contains(&q)
            || self.field_matches(&q, readable)
    }

    /// "key:value" (lowercase): the current field `key` contains `value` (a link: its
    /// object number).
    fn field_matches(&self, q: &str, readable: impl Fn(u64) -> bool) -> bool {
        let Some((key, want)) = q.split_once(':') else {
            return false;
        };
        let (key, want) = (key.trim(), want.trim());
        self.latest().properties.iter().any(|(k, v)| {
            k.to_lowercase() == key
                && match v {
                    semantic::Value::Text(t) => t.to_lowercase().contains(want),
                    semantic::Value::Integer(n) => alloc::format!("{n}") == want,
                    semantic::Value::Boolean(b) => want == if *b { "yes" } else { "no" },
                    semantic::Value::Reference(r) => {
                        alloc::format!("{}", r.id) == want && readable(r.id)
                    }
                }
        })
    }
}

/// A displayable name: 1..=`MAX_NAME` bytes, no control characters, not only spaces.
pub fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= MAX_NAME && !name.chars().any(char::is_control)
}

fn flag(b: u8) -> Result<bool, Error> {
    match b {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(Error::Malformed),
    }
}

fn array<const N: usize>(b: &[u8]) -> Result<[u8; N], Error> {
    b.try_into().map_err(|_| Error::Malformed)
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Store {
    /// Persons, shares and login failures (ADR-0027).
    pub acl: Acl,
    /// Documents that require approval and the pending proposals (ADR-0028).
    pub governance: Governance,
    /// Named baselines (ADR-0029), by their random identity.
    pub baselines: BTreeMap<u64, Baseline>,
    /// Grants to agents, their approved effects by proposal, and every step of the
    /// proposals of each object (ADR-0033).
    pub agents: BTreeMap<u32, Agent>,
    pub effects: BTreeMap<u64, Effect>,
    pub audit: BTreeMap<u64, Vec<Step>>,
    pub objects: BTreeMap<u64, Object>,
    /// This installation's random identity (ADR-0032); copied with its journal.
    pub instance: Option<[u8; 16]>,
    /// The pieces of a bundle recorded so far, by whom: gone at the next other record.
    pub(crate) staged: Option<(u32, Vec<u8>)>,
    /// What the last record, if an import, created or changed (revision 0: a proposal).
    pub imported: Vec<(u64, u64)>,
    projected_bytes: usize,
    /// A stamped record was applied: every later one must be stamped too.
    dated: bool,
    /// The time of the last record that had one (non-zero).
    last_time: Option<u64>,
    /// The time of the first record that had one (non-zero): nothing is known before it.
    pub first_time: Option<u64>,
}

// Conservative payload budget; fixed per-revision allowance covers typical metadata,
// not a precise allocator measurement. Prevent tiny records amplifying large text clones.
const MAX_PROJECTED_BYTES: usize = 96 * 1024 * 1024;
pub(crate) fn revision_cost(
    text: usize,
    properties: &Properties,
    schema: Option<&Schema>,
) -> usize {
    512 + text
        + properties
            .iter()
            .map(|(key, v)| {
                128 + key.len()
                    + match v {
                        semantic::Value::Text(s) => s.len(),
                        _ => 0,
                    }
            })
            .sum::<usize>()
        + schema.map_or(0, |s| s.keys().map(|k| 128 + k.len()).sum::<usize>())
}

fn stamp_cost(rec: &Record) -> usize {
    rec.stamp
        .as_ref()
        .map_or(0, |t| 64 + t.source.len() + t.reason.len())
}

impl Store {
    /// The identity the next created object gets (identities are never reused).
    pub fn next_id(&self) -> u64 {
        self.objects.keys().next_back().map_or(1, |k| k + 1)
    }

    pub fn get(&self, id: u64) -> Option<&Object> {
        self.objects.get(&id)
    }

    /// The stamp for a record committed now: `time` as read from the clock (0: none),
    /// marked as an anomaly when it is earlier than the last dated record (D5).
    pub fn stamp(&self, time: u64, source: &str, reason: &str) -> Stamp {
        Stamp {
            time,
            anomaly: time != 0 && self.last_time.is_some_and(|t| time < t),
            source: source.into(),
            reason: reason.into(),
        }
    }

    /// Whether `rec` is a valid next record.
    pub fn check(&self, rec: &Record) -> Result<(), Error> {
        if rec.principal == 0 {
            return Err(Error::Malformed);
        }
        // Pieces of a bundle say nothing by themselves, not even a time.
        if let Change::ImportPart { offset, data } = &rec.change {
            let so_far = match &self.staged {
                Some((by, b)) if *by == rec.principal => b.len(),
                _ => 0,
            };
            let ok = rec.stamp.is_none()
                && (*offset == 0 || *offset == so_far as u64)
                && !data.is_empty()
                && data.len() <= bundle::MAX_PART
                && *offset as usize + data.len() <= bundle::MAX_BUNDLE;
            return if ok { Ok(()) } else { Err(Error::Malformed) };
        }
        match &rec.stamp {
            None if self.dated => return Err(Error::Malformed),
            None => {}
            Some(t) => {
                if !t.valid() || *t != self.stamp(t.time, &t.source, &t.reason) {
                    return Err(Error::Malformed);
                }
            }
        }
        self.check_change(rec)
    }

    /// [`Store::check`] without the stamp: whether `rec`'s change may follow, for a
    /// candidate the service has not stamped yet (a preview).
    pub fn check_change(&self, rec: &Record) -> Result<(), Error> {
        if rec.principal == 0 {
            return Err(Error::Malformed);
        }
        // A governed document changes only through an approved proposal, whoever writes.
        if direct_target(&rec.change).is_some_and(|id| self.governance.is_governed(id)) {
            return Err(Error::Denied);
        }
        match &rec.change {
            Change::Create { id, name, text } => {
                if *id != self.next_id() || !valid_name(name) || text.len() > MAX_TEXT {
                    return Err(Error::Malformed);
                }
            }
            Change::Revise {
                id,
                base,
                text,
                restored_from,
            } => {
                let o = self.get(*id).ok_or(Error::NotFound)?;
                if *base != o.revision() {
                    return Err(Error::Conflict);
                }
                if text.len() > MAX_TEXT || base.checked_add(1).is_none() {
                    return Err(Error::Malformed);
                }
                if *restored_from != 0
                    && o.at(*restored_from)
                        .is_none_or(|r| r.text.as_str() != text.as_str() || !o.can_repeat(r))
                {
                    return Err(Error::Malformed);
                }
            }
            Change::ApprovedText {
                id,
                base,
                text,
                approver,
                reason,
                ..
            } => {
                if *approver == 0
                    || *approver == crate::SYSTEM
                    || *approver == rec.principal
                    || !valid_name(reason)
                    || text.len() > crate::proto::CHUNK
                {
                    return Err(Error::Malformed);
                }
                let o = self.get(*id).ok_or(Error::NotFound)?;
                if *base != o.revision() {
                    return Err(Error::Conflict);
                }
            }
            Change::Properties {
                id,
                base,
                properties,
            } => {
                let o = self.get(*id).ok_or(Error::NotFound)?;
                if *base != o.revision() {
                    return Err(Error::Conflict);
                }
                self.check_fields(o, properties)?;
            }
            Change::DefineSchema { id, base, schema } => {
                let o = self.get(*id).ok_or(Error::NotFound)?;
                if *base != o.revision() {
                    return Err(Error::Conflict);
                }
                check_definition(o, schema)?;
            }
            Change::BindSchema {
                id,
                base,
                binding,
                properties,
            } => {
                let o = self.get(*id).ok_or(Error::NotFound)?;
                if *base != o.revision() {
                    return Err(Error::Conflict);
                }
                self.check_type(o, *id, *binding, properties)?;
            }
            Change::Set { id, field } => {
                self.get(*id).ok_or(Error::NotFound)?;
                if !field.valid() {
                    return Err(Error::Malformed);
                }
            }
            Change::Bytes {
                id,
                base: 0,
                name,
                data,
            } => {
                if *id != self.next_id() || !valid_name(name) || data.len() > MAX_TEXT {
                    return Err(Error::Malformed);
                }
            }
            Change::Bytes {
                id,
                base,
                name,
                data,
            } => {
                let o = self.get(*id).ok_or(Error::NotFound)?;
                if *base != o.revision() {
                    return Err(Error::Conflict);
                }
                if !name.is_empty() || data.len() > MAX_TEXT || o.latest().schema.is_some() {
                    return Err(Error::Malformed);
                }
            }
            Change::Govern { .. }
            | Change::Propose { .. }
            | Change::ProposeObject { .. }
            | Change::Decide { .. } => self.check_governance(rec.principal, &rec.change)?,
            Change::Agent { .. }
            | Change::AgentEnd { .. }
            | Change::AgentPropose { .. }
            | Change::Outcome { .. } => self.check_agent(rec.principal, &rec.change)?,
            Change::Baseline { .. } | Change::RestoreBaseline { .. } => {
                self.check_baseline(rec.principal, &rec.change)?
            }
            Change::Instance { id } => {
                if rec.principal != SYSTEM || self.instance.is_some() || *id == [0; 16] {
                    return Err(Error::Malformed);
                }
            }
            // Only [`Store::check`] takes a piece; the rest of an import is in its cost.
            Change::ImportPart { .. } => return Err(Error::Malformed),
            Change::Import { digest } => {
                self.staged_plan(rec.principal, digest)?;
            }
            change => self.check_acl(rec.principal, change)?,
        }
        let cost = self.cost(&rec.change)? + stamp_cost(rec);
        if self
            .projected_bytes
            .checked_add(cost)
            .is_none_or(|n| n > MAX_PROJECTED_BYTES - rec.leaves_free() as usize)
        {
            return Err(Error::Exhausted);
        }
        Ok(())
    }

    /// Whether an import of `cost` fits what the service may hold.
    pub fn affords(&self, cost: usize) -> bool {
        let most = MAX_PROJECTED_BYTES - crate::RESERVED as usize;
        self.projected_bytes + cost + 1024 + 2 * MAX_NAME <= most
    }

    /// The checks of the person and share records (ADR-0027); `by` is the record's principal.
    fn check_acl(&self, by: u32, change: &Change) -> Result<(), Error> {
        let acl = &self.acl;
        let hashed = |iterations: u32| (1..=crate::password::MAX_ITERATIONS).contains(&iterations);
        let session = |principal: u32| by == SYSTEM && acl.accounts.contains_key(&principal);
        let ok = match change {
            Change::Account {
                principal,
                name,
                admin,
                iterations,
                ..
            } => {
                let first = !acl.enforced();
                acl::valid_person(name)
                    && acl.by_name(name).is_none()
                    && hashed(*iterations)
                    && *principal == acl.next_principal()
                    && if first {
                        by == SYSTEM && *admin
                    } else {
                        acl.is_admin(by)
                    }
            }
            Change::Password {
                principal,
                iterations,
                ..
            } => {
                by == *principal
                    && hashed(*iterations)
                    && acl.accounts.get(principal).is_some_and(|a| a.enabled)
            }
            Change::Disable { principal } => {
                let target = acl.accounts.get(principal);
                acl.is_admin(by)
                    && target.is_some_and(|a| a.enabled)
                    && !(target.is_some_and(|a| a.admin) && acl.enabled_admins() == 1)
            }
            Change::Share { id, to, .. } | Change::Unshare { id, to } => {
                let owner = self.owner(*id).ok_or(Error::NotFound)?;
                // Only to another person: a share to a principal without an account would
                // also move the next account's principal (`max_principal`).
                if owner != by || *to == owner || !acl.accounts.contains_key(to) {
                    return Err(Error::Denied);
                }
                // A governed document keeps two approvers (ADR-0028).
                let demoted = !matches!(change, Change::Share { edit: true, .. });
                if demoted
                    && self.governance.is_governed(*id)
                    && acl.shares.get(&(*id, *to)) == Some(&true)
                    && self.approvers(*id) <= 2
                {
                    return Err(Error::Denied);
                }
                !matches!(change, Change::Unshare { .. }) || acl.shares.contains_key(&(*id, *to))
            }
            Change::Login { principal } => session(*principal) && acl.accounts[principal].enabled,
            Change::Logout { principal } => session(*principal),
            // 0: a name no account has (recorded so the delay survives restarts).
            Change::LoginFailed { principal } => {
                by == SYSTEM && (*principal == 0 || acl.accounts.contains_key(principal))
            }
            _ => unreachable!("object changes are checked by check_change"),
        };
        if ok { Ok(()) } else { Err(Error::Malformed) }
    }

    /// Whether `o` may have `properties`, under the type it has.
    fn check_fields(&self, o: &Object, properties: &Properties) -> Result<(), Error> {
        match (&o.latest().schema, o.latest().binding) {
            (Some(_), _) => Err(Error::Malformed),
            (None, Some(binding)) => schema::validate_instance(self, binding, properties),
            (None, None) => semantic::validate(self, properties),
        }
    }

    /// Whether `o` (object `id`) may get type revision `binding` with `properties`.
    fn check_type(
        &self,
        o: &Object,
        id: u64,
        binding: Reference,
        properties: &Properties,
    ) -> Result<(), Error> {
        let now = o.latest();
        if now.schema.is_some()
            || binding.id == id
            || now.binding.is_some_and(|old| old.id != binding.id)
        {
            return Err(Error::Malformed);
        }
        schema::validate_instance(self, binding, properties)
    }

    /// Whether `candidate` may follow the current revision of `id`: the rules of the direct
    /// changes, for all its parts together.
    pub fn check_candidate(&self, id: u64, candidate: &Candidate) -> Result<(), Error> {
        let o = self.get(id).ok_or(Error::NotFound)?;
        let d = match candidate {
            Candidate::End => return Ok(()),
            Candidate::Effect { to, message } => {
                return if agent::valid(to, message) {
                    Ok(())
                } else {
                    Err(Error::Malformed)
                };
            }
            Candidate::Restore { rev, .. } => {
                let source = o.at(*rev).ok_or(Error::NotFound)?;
                return if o.can_repeat(source) {
                    Ok(())
                } else {
                    Err(Error::Malformed)
                };
            }
            Candidate::Edit(d) => d,
        };
        let file = matches!(d.content, Some(Content::Bytes(_)));
        if *d == Draft::default()
            || candidate.size() > governance::MAX_DRAFT + 1
            || (file && (o.latest().schema.is_some() || d.schema.is_some()))
            || d.name.as_deref().is_some_and(|n| !valid_name(n))
            || d.collection
                .as_deref()
                .is_some_and(|c| !c.is_empty() && !valid_name(c))
        {
            return Err(Error::Malformed);
        }
        if let Some(schema) = &d.schema {
            if d.properties.is_some() || d.binding.is_some() {
                return Err(Error::Malformed);
            }
            check_definition(o, schema)?;
        }
        let properties = d.properties.as_ref().unwrap_or(&o.latest().properties);
        match d.binding {
            Some(b) => self.check_type(o, id, b, properties),
            None if d.properties.is_some() => self.check_fields(o, properties),
            None => Ok(()),
        }
    }

    /// The object `candidate` would make of `id`, holding only the new revision (made by
    /// `by`): what a review shows and an approval applies.
    pub fn outcome(
        &self,
        id: u64,
        candidate: &Candidate,
        by: u32,
        stamp: Option<Stamp>,
    ) -> Result<Object, Error> {
        let o = self.get(id).ok_or(Error::NotFound)?;
        let old = o.latest();
        let (mut name, mut collection, mut trashed) =
            (o.name.clone(), o.collection.clone(), o.trashed);
        let revision = match candidate {
            Candidate::End | Candidate::Effect { .. } => old.again(by, stamp),
            Candidate::Restore { rev, baseline } => {
                trashed = false;
                Revision {
                    restored_from: *rev,
                    baseline: *baseline,
                    ..o.at(*rev).ok_or(Error::NotFound)?.again(by, stamp)
                }
            }
            Candidate::Edit(d) => {
                let mut r = old.again(by, stamp);
                match &d.content {
                    Some(Content::Text(t)) => (r.text, r.data) = (old.share(t.clone()), None),
                    Some(Content::Bytes(b)) => {
                        (r.text, r.data) = (Rc::default(), Some(Rc::new(b.clone())))
                    }
                    None => {}
                }
                if let Some(p) = &d.properties {
                    r.properties = p.clone();
                }
                r.binding = d.binding.or(r.binding);
                r.schema = d.schema.clone().or(r.schema);
                name = d.name.clone().unwrap_or(name);
                collection = d.collection.clone().unwrap_or(collection);
                trashed = d.trashed.unwrap_or(trashed);
                r
            }
        };
        Ok(Object {
            name,
            collection,
            trashed,
            revisions: alloc::vec![revision],
            names: Vec::new(),
            origin: None,
        })
    }

    /// Whether `by` may read (`write`: write) `id`, as [`Store::can`], and is not a person
    /// whose account is disabled.
    pub(crate) fn allowed(&self, by: u32, id: u64, write: bool) -> bool {
        self.can(by, id, write)
            && (!self.acl.enforced() || self.acl.accounts.get(&by).is_some_and(|a| a.enabled))
    }

    /// The checks of the baseline records (ADR-0029). A baseline names each object once, at
    /// the revision current in this very record: a manifest that says anything else is
    /// refused on commit and is damage on replay.
    fn check_baseline(&self, by: u32, change: &Change) -> Result<(), Error> {
        let (Change::Baseline { objects, .. } | Change::RestoreBaseline { objects, .. }) = change
        else {
            unreachable!("only baseline records");
        };
        if objects.is_empty() || !objects.windows(2).all(|w| w[0].0 < w[1].0) {
            return Err(Error::Malformed);
        }
        match change {
            Change::Baseline { id, name, .. } => {
                if *id == 0
                    || self.baselines.contains_key(id)
                    || !valid_name(name)
                    || objects.len() > baseline::MAX_OBJECTS
                {
                    return Err(Error::Malformed);
                }
                let mine = || self.baselines.values().filter(|b| b.by == by);
                if mine().count() >= baseline::MAX_PER_PERSON {
                    return Err(Error::Exhausted);
                }
                let lower = name.to_lowercase();
                if mine().any(|b| b.name.to_lowercase() == lower) {
                    return Err(Error::Conflict);
                }
                for &(id, rev) in objects {
                    if !self.allowed(by, id, false) {
                        return Err(Error::Denied);
                    }
                    let o = self.get(id).ok_or(Error::NotFound)?;
                    if o.trashed || rev != o.revision() {
                        return Err(Error::Conflict);
                    }
                }
            }
            Change::RestoreBaseline { baseline, .. } => {
                if objects.len() > baseline::MAX_RESTORE {
                    return Err(Error::Malformed);
                }
                let b = baseline::find(self, *baseline, by, |id| self.allowed(by, id, false))
                    .ok_or(Error::Denied)?;
                for &(id, base) in objects {
                    // Not in the baseline, hidden and governed alike.
                    let frozen = b.objects.get(&id).ok_or(Error::Denied)?;
                    if !self.allowed(by, id, true) || self.governance.is_governed(id) {
                        return Err(Error::Denied);
                    }
                    let o = self.get(id).ok_or(Error::NotFound)?;
                    if base != o.revision() {
                        return Err(Error::Conflict);
                    }
                    let source = o.at(frozen.rev).ok_or(Error::NotFound)?;
                    if (frozen.rev == base && !o.trashed) || !o.can_repeat(source) {
                        return Err(Error::Malformed);
                    }
                }
            }
            _ => unreachable!("only baseline records"),
        }
        Ok(())
    }

    /// The checks of the agent records (ADR-0033).
    fn check_agent(&self, by: u32, change: &Change) -> Result<(), Error> {
        match change {
            Change::Agent {
                agent,
                name,
                objects,
            } => self.check_grant(by, *agent, name, objects)?,
            Change::AgentEnd { agent } => {
                let mine = self.agents.get(agent).filter(|a| a.by == by);
                if mine.ok_or(Error::Denied)?.ended {
                    return Err(Error::Malformed);
                }
            }
            Change::AgentPropose {
                agent,
                id,
                base,
                candidate,
                reason,
                ..
            } => {
                let for_whom = self.agents.get(agent).map(|a| a.by);
                if for_whom != Some(by) || !self.agent_can(*agent, *id, true) {
                    return Err(Error::Denied);
                }
                if !(reason.is_empty() || valid_name(reason)) {
                    return Err(Error::Malformed);
                }
                if *base != self.get(*id).ok_or(Error::NotFound)?.revision() {
                    return Err(Error::Conflict);
                }
                match candidate {
                    Candidate::Edit(_) | Candidate::Effect { .. } => {
                        self.check_candidate(*id, candidate)?
                    }
                    _ => return Err(Error::Malformed),
                }
                let g = &self.governance;
                let freed = self.replaced(*agent, *id, candidate).is_some() as usize;
                let waiting = g.pending.values().filter(|p| p.agent == *agent).count();
                let mine = g.pending.values().filter(|p| p.agent != 0 && p.by == by);
                if waiting - freed >= agent::MAX_WAITING
                    || mine.count() - freed >= governance::MAX_PER_PERSON
                    || g.pending.len() - freed >= governance::MAX_PENDING
                {
                    return Err(Error::Exhausted);
                }
            }
            Change::Outcome { proposal, state } => {
                let e = self.effects.get(proposal).ok_or(Error::NotFound)?;
                if !self.allowed(by, e.id, true) {
                    return Err(Error::Denied);
                }
                let stale = self.get(e.id).is_none_or(|o| o.revision() != e.base);
                let ok = match (e.state, state) {
                    (State::Approved, State::Started) => !stale,
                    (State::Approved, State::Stale) => stale,
                    (State::Started, State::Done) => true,
                    _ => false,
                };
                if !ok {
                    return Err(Error::Malformed);
                }
            }
            _ => unreachable!("only agent records"),
        }
        Ok(())
    }

    /// The waiting proposal that `candidate` of `agent` takes the place of.
    fn replaced(&self, agent: u32, id: u64, candidate: &Candidate) -> Option<u64> {
        let effect = |c: &Candidate| matches!(c, Candidate::Effect { .. });
        let mut all = self.governance.pending.iter();
        all.find(|(_, p)| {
            p.agent == agent && p.id == id && !effect(candidate) && !effect(&p.candidate)
        })
        .map(|(n, _)| *n)
    }

    /// Whether `by` may decide `p`: another person who may change the object; or, for what
    /// their own agent proposes where no approval by another is required, they themselves.
    pub fn decides(&self, by: u32, p: &governance::Proposal) -> bool {
        self.acl.accounts.get(&by).is_some_and(|a| a.enabled)
            && self.can(by, p.id, true)
            && (by != p.by || (p.agent != 0 && !self.governance.is_governed(p.id)))
    }

    /// Records `by`'s proposal, in place of their waiting change of the object; returns its
    /// number there.
    pub(crate) fn propose(
        &mut self,
        by: u32,
        id: u64,
        base: u64,
        candidate: Candidate,
        reason: String,
        time: u64,
    ) -> u64 {
        if candidate != Candidate::End {
            let old = self.governance.edit_of(id, by).map(|p| p.number);
            if let Some((n, _)) = old.and_then(|n| self.governance.find(id, n)) {
                self.close(n, What::Withdrawn, by, time);
            }
        }
        let why = reason.clone();
        let number = self.governance.add(id, by, base, candidate, reason);
        self.step(
            id,
            Step {
                time,
                number,
                what: What::Proposed,
                who: by,
                agent: 0,
                reason: why,
            },
        );
        number
    }

    /// The checks of the governance records (ADR-0028); `by` is the record's principal.
    fn check_governance(&self, by: u32, change: &Change) -> Result<(), Error> {
        let g = &self.governance;
        let writer = |id: u64| {
            self.acl.accounts.get(&by).is_some_and(|a| a.enabled) && self.can(by, id, true)
        };
        match change {
            Change::Govern { id, on } => {
                let owner = self.owner(*id).ok_or(Error::NotFound)?;
                if !self.acl.enforced() {
                    return Err(Error::Denied);
                }
                if g.is_governed(*id) == *on {
                    return Err(Error::Malformed);
                }
                // On: the owner, when someone else can approve. Off directly: only when no
                // one else can, by a remaining approver (the owner may be disabled), and
                // never by who made it so by disabling another approver (ADR-0031): they
                // need someone else to approve it.
                let approvers = self.approvers(*id);
                let allowed = if *on {
                    by == owner && approvers >= 2
                } else {
                    approvers < 2 && writer(*id) && !self.disabled_an_approver(by, *id)
                };
                if !allowed {
                    return Err(Error::Denied);
                }
            }
            Change::Propose {
                id,
                base,
                text,
                reason,
            } => {
                if (*base == 0 && !text.is_empty()) || text.len() > MAX_TEXT {
                    return Err(Error::Malformed);
                }
                self.check_proposal(by, *id, *base, reason, false)?;
            }
            Change::ProposeObject {
                id,
                base,
                candidate,
                reason,
                joins,
            } => {
                if (*base == 0) != (*candidate == Candidate::End)
                    || matches!(candidate, Candidate::Effect { .. })
                {
                    return Err(Error::Malformed);
                }
                let edits = *candidate != Candidate::End;
                self.check_proposal(by, *id, *base, reason, edits)?;
                match self.joined(by, *id, *base, candidate, *joins)? {
                    Some((all, _)) => self.check_candidate(*id, &all)?,
                    None => self.check_candidate(*id, candidate)?,
                }
                // A baseline is named only by who may see that it holds this revision.
                if let Candidate::Restore { rev, baseline } = candidate
                    && *baseline != 0
                    && baseline::find(self, *baseline, by, |o| self.allowed(by, o, false))
                        .and_then(|b| b.objects.get(id))
                        .is_none_or(|f| f.rev != *rev)
                {
                    return Err(Error::Denied);
                }
            }
            Change::Decide {
                proposal, approve, ..
            } => {
                let p = g.pending.get(proposal).ok_or(Error::NotFound)?;
                let approver = self.decides(by, p);
                if *approve {
                    // The proposer must still be allowed to make the change.
                    let proposer = self.acl.accounts.get(&p.by).is_some_and(|a| a.enabled)
                        && self.can(p.by, p.id, true);
                    if !approver || !proposer {
                        return Err(Error::Denied);
                    }
                    if p.base != 0 && p.base != self.get(p.id).ok_or(Error::NotFound)?.revision() {
                        return Err(Error::Conflict);
                    }
                    self.check_candidate(p.id, &p.candidate)?;
                } else if !approver && by != p.by {
                    return Err(Error::Denied);
                }
            }
            _ => unreachable!("only governance records"),
        }
        Ok(())
    }

    /// `candidate` added to the pending edit it joins, with that one's reason; `None` when
    /// it stands alone.
    fn joined(
        &self,
        by: u32,
        id: u64,
        base: u64,
        candidate: &Candidate,
        joins: bool,
    ) -> Result<Option<(Candidate, String)>, Error> {
        let waiting = self.governance.edit_of(id, by);
        let Some(p) = waiting.filter(|p| joins && base != 0 && p.base == base) else {
            return Ok(None);
        };
        match (&p.candidate, candidate) {
            (_, Candidate::Edit(later)) if *later == Draft::default() => Err(Error::Malformed),
            (Candidate::Edit(earlier), Candidate::Edit(later)) => {
                let now = &self.get(id).ok_or(Error::NotFound)?.latest().properties;
                let all = earlier.clone().then(later.clone(), now);
                Ok(Some((Candidate::Edit(all), p.reason.clone())))
            }
            (Candidate::Restore { .. }, Candidate::Restore { .. }) => Ok(None),
            _ => Err(Error::Conflict),
        }
    }

    /// Who may propose on `id`, on which revision, and how many (`replaces`: this proposal
    /// takes the place of the person's pending edit of it).
    fn check_proposal(
        &self,
        by: u32,
        id: u64,
        base: u64,
        reason: &str,
        replaces: bool,
    ) -> Result<(), Error> {
        let g = &self.governance;
        let o = self.get(id).ok_or(Error::NotFound)?;
        if !g.is_governed(id) || !(reason.is_empty() || valid_name(reason)) {
            return Err(Error::Malformed);
        }
        if !self.acl.enforced() || !self.allowed(by, id, true) {
            return Err(Error::Denied);
        }
        if base != 0 && base != o.revision() {
            return Err(Error::Conflict);
        }
        let freed = (replaces && g.edit_of(id, by).is_some()) as usize;
        let mine = g
            .pending
            .values()
            .filter(|p| p.by == by && p.agent == 0)
            .count();
        if mine - freed >= governance::MAX_PER_PERSON
            || g.pending.len() - freed >= governance::MAX_PENDING
        {
            return Err(Error::Exhausted);
        }
        Ok(())
    }

    /// The enabled persons who may approve a change of `id`: its owner and edit shares.
    pub fn approvers(&self, id: u64) -> usize {
        let enabled = |p: &u32| self.acl.accounts.get(p).is_some_and(|a| a.enabled);
        let owner = self.owner(id).filter(enabled).into_iter();
        let edits = self
            .acl
            .shares
            .iter()
            .filter(|((i, p), edit)| *i == id && **edit && enabled(p))
            .map(|((_, p), _)| *p);
        owner.chain(edits).count()
    }

    /// Whether `by` disabled the account of someone who could approve changes of `id`.
    fn disabled_an_approver(&self, by: u32, id: u64) -> bool {
        self.acl.accounts.iter().any(|(&p, a)| {
            a.disabled_by == Some(by)
                && (self.owner(id) == Some(p) || self.acl.shares.get(&(id, p)) == Some(&true))
        })
    }

    /// The projection budget spent so far (tests).
    #[cfg(test)]
    pub(crate) fn projected(&self) -> usize {
        self.projected_bytes
    }

    /// The principal of the object's first revision: its owner, which never changes.
    pub fn owner(&self, id: u64) -> Option<u32> {
        self.get(id).map(|o| o.revisions[0].principal)
    }

    /// Whether `principal` may read (`write`: write) object `id` under the ACL; `false` for a
    /// missing object.
    /// Every object alike, types included (a type keeps its text and history, and any
    /// document can become one): share a type to let another person use it. Without
    /// accounts everything is allowed; a missing object is allowed to no one.
    pub fn can(&self, principal: u32, id: u64, write: bool) -> bool {
        self.owner(id)
            .is_some_and(|owner| self.acl.can(principal, id, owner, write))
    }

    fn cost(&self, change: &Change) -> Result<usize, Error> {
        let cost = match change {
            Change::Create { text, .. } => 512 + MAX_NAME * 2 + text.len(),
            // A collection or trash flag replaces a bounded value charged at creation; a
            // name is also kept in the object's name history.
            Change::Set {
                field: Field::Name(_),
                ..
            } => 64 + MAX_NAME,
            Change::Set { .. } => 0,
            Change::Revise {
                id,
                text,
                restored_from,
                ..
            } => {
                let o = self.get(*id).ok_or(Error::NotFound)?;
                let rev = if *restored_from == 0 {
                    o.latest()
                } else {
                    o.at(*restored_from).ok_or(Error::NotFound)?
                };
                revision_cost(
                    if rev.text.as_str() == text.as_str() {
                        0
                    } else {
                        text.len()
                    },
                    &rev.properties,
                    rev.schema.as_ref(),
                )
            }
            Change::ApprovedText { id, text, .. } => {
                let rev = self.get(*id).ok_or(Error::NotFound)?.latest();
                revision_cost(
                    if rev.text.as_str() == text.as_str() {
                        0
                    } else {
                        text.len()
                    },
                    &rev.properties,
                    rev.schema.as_ref(),
                ) + MAX_NAME
                    + 64
            }
            Change::Properties { properties, .. } | Change::BindSchema { properties, .. } => {
                revision_cost(0, properties, None)
            }
            Change::DefineSchema { schema, .. } => {
                revision_cost(0, &Properties::new(), Some(schema))
            }
            Change::Bytes { base: 0, data, .. } => {
                revision_cost(data.len(), &Properties::new(), None) + 256 + 2 * MAX_NAME
            }
            Change::Bytes { id, data, .. } => {
                let rev = self.get(*id).ok_or(Error::NotFound)?.latest();
                revision_cost(data.len(), &rev.properties, None)
            }
            Change::Account { .. } => 256 + acl::MAX_PERSON,
            Change::Share { .. } => 64,
            Change::Password { .. }
            | Change::Disable { .. }
            | Change::Unshare { .. }
            | Change::Login { .. }
            | Change::Logout { .. }
            | Change::LoginFailed { .. } => 0,
            Change::Govern { .. } => 64,
            Change::Propose { text, .. } => 512 + MAX_NAME + text.len(),
            Change::ProposeObject { candidate, .. } => 512 + MAX_NAME + candidate.size(),
            // The candidate's content was charged when proposed; the revision it makes
            // holds its fields and type besides, as any revision does.
            Change::Decide {
                proposal,
                approve: true,
                ..
            } => {
                let p = self.governance.pending.get(proposal);
                match p.filter(|p| p.candidate != Candidate::End) {
                    Some(p) if matches!(p.candidate, Candidate::Effect { .. }) => {
                        512 + p.candidate.size()
                    }
                    Some(p) => {
                        let made = self.outcome(p.id, &p.candidate, p.by, None)?;
                        let r = made.latest();
                        revision_cost(0, &r.properties, r.schema.as_ref()) + 2 * MAX_NAME + 64
                    }
                    None => 64,
                }
            }
            Change::Decide { .. } => 64,
            Change::Baseline { objects, .. } => 512 + 2 * MAX_NAME + 96 * objects.len(),
            Change::RestoreBaseline { baseline, objects } => {
                let b = self.baselines.get(baseline).ok_or(Error::Denied)?;
                let mut n = 0;
                for (id, _) in objects {
                    let rev = b.objects.get(id).map_or(0, |f| f.rev);
                    let rev = self.get(*id).and_then(|o| o.at(rev));
                    let rev = rev.ok_or(Error::NotFound)?;
                    n += revision_cost(0, &rev.properties, rev.schema.as_ref());
                }
                n
            }
            Change::Instance { .. } | Change::ImportPart { .. } | Change::AgentEnd { .. } => 0,
            Change::Agent { objects, .. } => 256 + MAX_NAME + 32 * objects.len(),
            Change::AgentPropose { candidate, .. } => 512 + MAX_NAME + candidate.size(),
            Change::Outcome { .. } => 128,
            Change::Import { digest } => {
                let by = self.staged.as_ref().map_or(0, |s| s.0);
                self.staged_plan(by, digest)?.1.cost
            }
        };
        Ok(cost)
    }

    /// Checks and applies `rec`; returns the object and its new revision.
    pub fn apply(&mut self, rec: Record) -> Result<(u64, u64), Error> {
        self.check(&rec)?;
        self.imported.clear();
        if let Change::ImportPart { offset, data } = rec.change {
            let staged = self.staged.get_or_insert_default();
            if offset == 0 {
                *staged = (rec.principal, Vec::new());
            }
            staged.1.extend(data);
            return Ok((0, 0));
        }
        self.projected_bytes += self.cost(&rec.change)? + stamp_cost(&rec);
        let principal = rec.principal;
        if let Some(t) = &rec.stamp {
            self.dated = true;
            if t.time != 0 {
                self.last_time = Some(t.time);
                self.first_time.get_or_insert(t.time);
            }
        }
        self.acl.max_principal = self.acl.max_principal.max(principal);
        let stamp = rec.stamp;
        if let Change::Import { digest } = &rec.change {
            let (bundle, plan) = self.staged_plan(principal, digest)?;
            self.staged = None;
            self.imported = self.import(principal, stamp, bundle, plan);
            return Ok((0, 0));
        }
        self.staged = None;
        let time = stamp.as_ref().map_or(0, |t| t.time);
        let direct = direct_target(&rec.change);
        let done = self.make(principal, stamp, rec.change)?;
        // A change made directly leaves what agents proposed before it behind.
        if let Some(id) = direct {
            self.drop_stale(id, principal, time);
        }
        Ok(done)
    }

    /// Makes a checked change.
    fn make(
        &mut self,
        principal: u32,
        stamp: Option<Stamp>,
        change: Change,
    ) -> Result<(u64, u64), Error> {
        let by = principal;
        let time = stamp.as_ref().map_or(0, |t| t.time);
        Ok(match change {
            Change::Create { id, name, text } => {
                let first = Revision {
                    text: Rc::new(text),
                    ..Revision::first(principal, stamp)
                };
                self.objects.insert(id, Object::new(name, first));
                (id, 1)
            }
            Change::Revise {
                id,
                text,
                restored_from,
                ..
            } => {
                let o = self.objects.get_mut(&id).ok_or(Error::NotFound)?;
                // A restore brings back what it restores; a new text replaces a file's content.
                let revision = if restored_from == 0 {
                    let old = o.latest();
                    Revision {
                        text: old.share(text),
                        data: None,
                        ..old.again(principal, stamp)
                    }
                } else {
                    let source = o.at(restored_from).ok_or(Error::NotFound)?;
                    Revision {
                        restored_from,
                        ..source.again(principal, stamp)
                    }
                };
                o.revisions.push(revision);
                (id, o.revision())
            }
            Change::ApprovedText {
                id,
                text,
                approver,
                reason,
                baseline,
                ..
            } => {
                let o = self.objects.get_mut(&id).ok_or(Error::NotFound)?;
                let old = o.latest();
                let revision = Revision {
                    approval: Some(Approval {
                        approver,
                        reason,
                        baseline,
                        agent: 0,
                    }),
                    text: old.share(text),
                    data: None,
                    ..old.again(principal, stamp)
                };
                o.revisions.push(revision);
                (id, o.revision())
            }
            Change::Properties { id, properties, .. } => {
                let o = self.objects.get_mut(&id).ok_or(Error::NotFound)?;
                let revision = Revision {
                    properties,
                    ..o.latest().again(principal, stamp)
                };
                o.revisions.push(revision);
                (id, o.revision())
            }
            Change::DefineSchema { id, schema, .. } => {
                let o = self.objects.get_mut(&id).ok_or(Error::NotFound)?;
                let revision = Revision {
                    schema: Some(schema),
                    ..o.latest().again(principal, stamp)
                };
                o.revisions.push(revision);
                (id, o.revision())
            }
            Change::BindSchema {
                id,
                binding,
                properties,
                ..
            } => {
                let o = self.objects.get_mut(&id).ok_or(Error::NotFound)?;
                let revision = Revision {
                    properties,
                    binding: Some(binding),
                    ..o.latest().again(principal, stamp)
                };
                o.revisions.push(revision);
                (id, o.revision())
            }
            Change::Bytes {
                id,
                base: 0,
                name,
                data,
            } => {
                let first = Revision {
                    data: Some(Rc::new(data)),
                    ..Revision::first(principal, stamp)
                };
                self.objects.insert(id, Object::new(name, first));
                (id, 1)
            }
            Change::Bytes { id, data, .. } => {
                let o = self.objects.get_mut(&id).ok_or(Error::NotFound)?;
                let revision = Revision {
                    text: Rc::new(String::new()),
                    data: Some(Rc::new(data)),
                    ..o.latest().again(principal, stamp)
                };
                o.revisions.push(revision);
                (id, o.revision())
            }
            Change::Set { id, field } => {
                self.drop_set(id, &field, by, time);
                let o = self.objects.get_mut(&id).ok_or(Error::NotFound)?;
                match field {
                    Field::Name(n) => {
                        o.names
                            .push((stamp.as_ref().map_or(0, |t| t.time), n.clone()));
                        o.name = n;
                    }
                    Field::Collection(c) => o.collection = c,
                    Field::Trashed(t) => o.trashed = t,
                }
                (id, o.revision())
            }
            Change::Account {
                principal,
                name,
                admin,
                salt,
                iterations,
                hash,
            } => {
                self.acl.max_principal = self.acl.max_principal.max(principal);
                self.acl.accounts.insert(
                    principal,
                    Account {
                        name,
                        admin,
                        enabled: true,
                        disabled_by: None,
                        salt,
                        iterations,
                        hash,
                    },
                );
                (0, 0)
            }
            Change::Password {
                principal,
                salt,
                iterations,
                hash,
            } => {
                let a = self
                    .acl
                    .accounts
                    .get_mut(&principal)
                    .ok_or(Error::NotFound)?;
                (a.salt, a.iterations, a.hash) = (salt, iterations, hash);
                (0, 0)
            }
            Change::Disable { principal } => {
                if let Some(a) = self.acl.accounts.get_mut(&principal) {
                    a.enabled = false;
                    a.disabled_by = Some(by);
                }
                (0, 0)
            }
            Change::Share { id, to, edit } => {
                self.acl.max_principal = self.acl.max_principal.max(to);
                self.acl.shares.insert((id, to), edit);
                (id, self.get(id).map_or(0, Object::revision))
            }
            Change::Unshare { id, to } => {
                self.acl.shares.remove(&(id, to));
                (id, self.get(id).map_or(0, Object::revision))
            }
            Change::Login { .. } => {
                self.acl.failures = 0;
                (0, 0)
            }
            Change::Logout { .. } => (0, 0),
            Change::LoginFailed { .. } => {
                self.acl.failures = self.acl.failures.saturating_add(1);
                (0, 0)
            }
            Change::Govern { id, on } => {
                if on {
                    self.governance.governed.insert(id);
                } else {
                    self.governance.governed.remove(&id);
                    self.withdraw_persons(id, by, time);
                }
                (id, 0)
            }
            Change::Propose {
                id,
                base,
                text,
                reason,
            } => {
                let candidate = if base == 0 {
                    Candidate::End
                } else {
                    Candidate::Edit(Draft {
                        content: Some(Content::Text(text)),
                        ..Draft::default()
                    })
                };
                // Before ADR-0030 a new proposal did not take the place of another.
                let number = self
                    .governance
                    .add(id, principal, base, candidate, reason.clone());
                self.step(
                    id,
                    Step {
                        time,
                        number,
                        what: What::Proposed,
                        who: principal,
                        agent: 0,
                        reason,
                    },
                );
                (id, number)
            }
            Change::ProposeObject {
                id,
                base,
                mut candidate,
                mut reason,
                joins,
            } => {
                if let Some((all, why)) = self.joined(principal, id, base, &candidate, joins)? {
                    candidate = all;
                    if reason.is_empty() {
                        reason = why;
                    }
                }
                (
                    id,
                    self.propose(principal, id, base, candidate, reason, time),
                )
            }
            Change::Decide {
                proposal,
                approve,
                baseline,
            } => {
                let p = self
                    .governance
                    .pending
                    .get(&proposal)
                    .ok_or(Error::NotFound)?
                    .clone();
                let what = match approve {
                    true => What::Approved,
                    false if by == p.by && p.agent == 0 => What::Withdrawn,
                    false => What::Refused,
                };
                self.close(proposal, what, by, time);
                if !approve {
                    return Ok((p.id, 0));
                }
                if p.candidate == Candidate::End {
                    self.governance.governed.remove(&p.id);
                    self.withdraw_persons(p.id, by, time);
                    return Ok((p.id, 0));
                }
                if let Candidate::Effect { to, message } = p.candidate {
                    let effect = Effect {
                        id: p.id,
                        base: p.base,
                        number: p.number,
                        by: p.by,
                        agent: p.agent,
                        approver: by,
                        to,
                        message,
                        key: agent::key(&baseline, proposal),
                        state: State::Approved,
                    };
                    self.effects.insert(proposal, effect);
                    return Ok((p.id, 0));
                }
                let mut made = self.outcome(p.id, &p.candidate, p.by, stamp)?;
                let mut revision = made.revisions.remove(0);
                revision.approval = Some(Approval {
                    approver: principal,
                    reason: p.reason,
                    baseline,
                    agent: p.agent,
                });
                let o = self.objects.get_mut(&p.id).ok_or(Error::NotFound)?;
                if made.name != o.name {
                    o.names.push((time, made.name.clone()));
                }
                (o.name, o.collection, o.trashed) = (made.name, made.collection, made.trashed);
                o.revisions.push(revision);
                let rev = o.revision();
                // Proposals on the replaced revision can no longer apply.
                self.drop_stale(p.id, by, time);
                (p.id, rev)
            }
            Change::Agent {
                agent,
                name,
                objects,
            } => {
                let grant = Agent {
                    by,
                    name,
                    objects: objects.into_iter().collect(),
                    ended: false,
                };
                self.agents.insert(agent, grant);
                (0, agent as u64)
            }
            Change::AgentEnd { agent } => {
                if let Some(a) = self.agents.get_mut(&agent) {
                    a.ended = true;
                }
                let waiting = self.governance.pending.iter();
                let its = waiting.filter(|(_, p)| p.agent == agent);
                for n in its.map(|(n, _)| *n).collect::<Vec<_>>() {
                    self.close(n, What::Withdrawn, by, time);
                }
                (0, 0)
            }
            Change::AgentPropose {
                agent,
                id,
                base,
                candidate,
                reason,
                affects,
                ..
            } => {
                if let Some(old) = self.replaced(agent, id, &candidate) {
                    self.close(old, What::Withdrawn, by, time);
                }
                let why = reason.clone();
                let number = self.governance.add(id, by, base, candidate, reason);
                if let Some(p) = self.governance.newest() {
                    (p.agent, p.affects) = (agent, affects);
                }
                self.step(
                    id,
                    Step {
                        time,
                        number,
                        what: What::Proposed,
                        who: by,
                        agent,
                        reason: why,
                    },
                );
                (id, number)
            }
            Change::Outcome { proposal, state } => {
                let e = self.effects.get_mut(&proposal).ok_or(Error::NotFound)?;
                e.state = state;
                let (id, number, agent) = (e.id, e.number, e.agent);
                self.step(
                    id,
                    Step {
                        time,
                        number,
                        what: match state {
                            State::Started => What::Started,
                            State::Done => What::Done,
                            _ => What::Stale,
                        },
                        who: by,
                        agent,
                        reason: String::new(),
                    },
                );
                (id, 0)
            }
            Change::Baseline {
                id,
                name,
                shared,
                objects,
            } => {
                let b = Baseline::new(self, principal, name, shared, stamp, &objects);
                self.baselines.insert(id, b);
                (0, id)
            }
            Change::RestoreBaseline { baseline, objects } => {
                for (id, _) in objects {
                    let b = self.baselines.get(&baseline).ok_or(Error::Denied)?;
                    let from = b.objects.get(&id).ok_or(Error::Denied)?.rev;
                    let o = self.objects.get_mut(&id).ok_or(Error::NotFound)?;
                    let source = o.at(from).ok_or(Error::NotFound)?;
                    let revision = Revision {
                        restored_from: from,
                        baseline,
                        ..source.again(principal, stamp.clone())
                    };
                    o.revisions.push(revision);
                    o.trashed = false;
                    self.drop_stale(id, principal, time);
                }
                (0, baseline)
            }
            Change::Instance { id } => {
                self.instance = Some(id);
                (0, 0)
            }
            Change::ImportPart { .. } | Change::Import { .. } => {
                unreachable!("applied above")
            }
        })
    }
}

/// Whether `o` may become a type defined by `schema`, or have its definition changed.
fn check_definition(o: &Object, schema: &Schema) -> Result<(), Error> {
    if o.latest().binding.is_some() || !o.latest().properties.is_empty() {
        return Err(Error::Malformed);
    }
    schema::check(schema)
}

/// The object a change modifies directly (not through governance), if any.
fn direct_target(change: &Change) -> Option<u64> {
    match change {
        Change::Revise { id, .. }
        | Change::Set { id, .. }
        | Change::Properties { id, .. }
        | Change::DefineSchema { id, .. }
        | Change::BindSchema { id, .. }
        | Change::ApprovedText { id, .. }
        | Change::Bytes { id, .. } => Some(*id),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create(id: u64, name: &str, text: &str) -> Record {
        Record {
            stamp: None,
            principal: 1,
            change: Change::Create {
                id,
                name: name.into(),
                text: text.into(),
            },
        }
    }
    fn revise(id: u64, base: u64, text: &str, from: u64) -> Record {
        Record {
            stamp: None,
            principal: 2,
            change: Change::Revise {
                id,
                base,
                text: text.into(),
                restored_from: from,
            },
        }
    }

    #[test]
    fn records_round_trip_and_reject_trailing_or_unknown_bytes() {
        for r in [
            create(1, "Note", "Caffè"),
            revise(1, 1, "", 0),
            revise(9, 3, "x", 2),
        ] {
            let b = r.encode();
            assert_eq!(Record::decode(&b), Ok(r));
            let mut longer = b.clone();
            longer.push(0);
            assert_eq!(Record::decode(&longer), Err(Error::Malformed));
            assert_eq!(Record::decode(&b[..b.len() - 1]), Err(Error::Malformed));
        }
        let mut bad = create(1, "a", "b").encode();
        bad[4] = 9;
        assert_eq!(Record::decode(&bad), Err(Error::Malformed));
    }

    #[test]
    fn identities_revisions_and_restore() {
        let mut s = Store::default();
        assert_eq!(s.apply(create(1, "Note", "one")), Ok((1, 1)));
        assert_eq!(s.apply(create(1, "Again", "x")), Err(Error::Malformed));
        assert_eq!(s.apply(revise(1, 1, "two", 0)), Ok((1, 2)));
        assert_eq!(s.apply(revise(1, 1, "stale", 0)), Err(Error::Conflict));
        assert_eq!(s.apply(revise(1, 2, "not one", 1)), Err(Error::Malformed));
        assert_eq!(s.apply(revise(1, 2, "one", 1)), Ok((1, 3)));
        assert_eq!(s.apply(revise(2, 0, "none", 0)), Err(Error::NotFound));
        let o = s.get(1).unwrap();
        assert_eq!(o.at(1).unwrap().text.as_str(), "one");
        assert_eq!(o.latest().restored_from, 1);
        assert_eq!(o.at(2).unwrap().principal, 2);
        assert_eq!(s.next_id(), 2);
    }

    fn set(id: u64, field: Field) -> Record {
        Record {
            stamp: None,
            principal: 3,
            change: Change::Set { id, field },
        }
    }

    #[test]
    fn attributes_change_without_touching_identity_or_history() {
        let mut s = Store::default();
        s.apply(create(1, "Note", "Caffè list")).unwrap();
        s.apply(revise(1, 1, "Caffè and tea", 0)).unwrap();
        for f in [
            Field::Name("Shopping".into()),
            Field::Collection("Home".into()),
            Field::Trashed(true),
        ] {
            let r = set(1, f);
            assert_eq!(Record::decode(&r.encode()), Ok(r.clone()));
            assert_eq!(s.apply(r), Ok((1, 2)));
        }
        let o = s.get(1).unwrap();
        assert_eq!(
            (o.name.as_str(), o.collection.as_str(), o.trashed),
            ("Shopping", "Home", true)
        );
        assert_eq!(o.revisions.len(), 2);
        assert_eq!(s.apply(set(1, Field::Trashed(false))), Ok((1, 2)));
        assert_eq!(
            s.apply(set(1, Field::Collection(String::new()))),
            Ok((1, 2))
        );
        assert!(!s.get(1).unwrap().trashed);
        for bad in [Field::Name(String::new()), Field::Collection(" ".into())] {
            assert_eq!(s.apply(set(1, bad)), Err(Error::Malformed));
        }
        assert_eq!(
            s.apply(set(2, Field::Name("x".into()))),
            Err(Error::NotFound)
        );
        assert_eq!(s.next_id(), 2);
        let mut b = set(1, Field::Trashed(true)).encode();
        *b.last_mut().unwrap() = 2;
        assert_eq!(Record::decode(&b), Err(Error::Malformed));
    }

    #[test]
    fn search_ignores_case_and_sees_name_and_current_text() {
        let mut s = Store::default();
        s.apply(create(1, "Meeting", "Budget CAFFÈ")).unwrap();
        s.apply(revise(1, 1, "minutes", 0)).unwrap();
        let o = s.get(1).unwrap();
        let all = |_| true;
        assert!(o.matches("meet", all) && o.matches("MINUTES", all) && o.matches("", all));
        assert!(
            !o.matches("caffè", all),
            "only the current revision is searched"
        );
    }

    #[test]
    fn documents_leave_room_for_sessions_and_administration() {
        let rec = |principal, change| Record {
            stamp: None,
            principal,
            change,
        };
        let create = rec(
            7,
            Change::Create {
                id: 1,
                name: "n".into(),
                text: "".into(),
            },
        );
        let login = rec(SYSTEM, Change::Login { principal: 1000 });
        let disable = rec(1000, Change::Disable { principal: 1001 });
        assert_eq!(create.leaves_free(), crate::RESERVED);
        assert_eq!((login.leaves_free(), disable.leaves_free()), (0, 0));
        let mut s = Store {
            projected_bytes: MAX_PROJECTED_BYTES - crate::RESERVED as usize,
            ..Store::default()
        };
        assert_eq!(s.apply(create.clone()), Err(Error::Exhausted));
        s.projected_bytes -= 64 * 1024;
        assert!(s.apply(create).is_ok());
    }

    #[test]
    fn projection_budget_rejects_before_mutation() {
        let mut s = Store::default();
        s.apply(create(1, "large", "text")).unwrap();
        s.projected_bytes = MAX_PROJECTED_BYTES - 1;
        let before = s.get(1).unwrap().clone();
        let rec = Record {
            stamp: None,
            principal: 2,
            change: Change::Properties {
                id: 1,
                base: 1,
                properties: Properties::new(),
            },
        };
        assert_eq!(s.check(&rec), Err(Error::Exhausted));
        assert_eq!(s.apply(rec), Err(Error::Exhausted));
        assert_eq!(s.get(1), Some(&before));
        assert_eq!(s.projected_bytes, MAX_PROJECTED_BYTES - 1);
    }

    #[test]
    fn names_and_principals() {
        let s = Store::default();
        for n in ["", "   ", "a\nb", &"n".repeat(MAX_NAME + 1)] {
            assert_eq!(s.check(&create(1, n, "")), Err(Error::Malformed), "{n:?}");
        }
        assert_eq!(
            s.check(&Record {
                stamp: None,
                principal: 0,
                ..create(1, "ok", "")
            }),
            Err(Error::Malformed)
        );
        assert_eq!(s.check(&create(1, &"é".repeat(MAX_NAME / 2), "")), Ok(()));
    }
}

#[cfg(test)]
mod shared_payload_tests {
    use super::*;
    #[test]
    fn property_revisions_share_text_and_replay_preserves_sharing() {
        let mut store = Store::default();
        let create = Record {
            stamp: None,
            principal: 2,
            change: Change::Create {
                id: 1,
                name: "Note".into(),
                text: "x".repeat(128 * 1024),
            },
        };
        let (mut bytes, mut head) = crate::journal::frame(&[0; 32], &create);
        store.apply(create).unwrap();
        for base in 1..=128 {
            let rec = Record {
                stamp: None,
                principal: 2,
                change: Change::Properties {
                    id: 1,
                    base,
                    properties: Properties::new(),
                },
            };
            let (frame, next) = crate::journal::frame(&head, &rec);
            bytes.extend(frame);
            head = next;
            store.apply(rec).unwrap();
        }
        let replay = crate::journal::replay(&bytes).unwrap();
        assert_eq!(replay.store, store);
        for projection in [&store, &replay.store] {
            let obj = projection.get(1).unwrap();
            assert_eq!(obj.revision(), 129);
            assert!(
                obj.revisions
                    .iter()
                    .all(|r| Rc::ptr_eq(&r.text, &obj.at(1).unwrap().text))
            );
            assert!(projection.projected_bytes < 256 * 1024);
        }
    }
}

#[cfg(test)]
mod provenance_tests {
    use super::*;
    use crate::journal::{frame, replay};

    fn rec(stamp: Option<Stamp>, change: Change) -> Record {
        Record {
            stamp,
            principal: 2,
            change,
        }
    }
    fn at(store: &Store, time: u64) -> Option<Stamp> {
        Some(store.stamp(time, "desktop", "agreed with Mario"))
    }
    fn revise(id: u64, base: u64) -> Change {
        Change::Revise {
            id,
            base,
            text: alloc::format!("v{}", base + 1),
            restored_from: 0,
        }
    }
    fn journal(records: &[Record]) -> Vec<u8> {
        let (mut out, mut head) = (Vec::new(), [0; 32]);
        for r in records {
            let (f, d) = frame(&head, r);
            out.extend(f);
            head = d;
        }
        out
    }

    #[test]
    fn stamps_round_trip_and_reach_the_revision() {
        let mut s = Store::default();
        let r = rec(
            at(&s, 1_000),
            Change::Create {
                id: 1,
                name: "Quote".into(),
                text: "v1".into(),
            },
        );
        assert_eq!(Record::decode(&r.encode()), Ok(r.clone()));
        s.apply(r).unwrap();
        let t = s.get(1).unwrap().latest().stamp.clone().unwrap();
        assert_eq!(
            (t.time, t.anomaly, t.source.as_str(), t.reason.as_str()),
            (1_000, false, "desktop", "agreed with Mario")
        );
        let mut b = rec(at(&s, 5), revise(1, 1)).encode();
        b[4 + 1 + 8] = 2; // anomaly byte neither 0 nor 1
        assert_eq!(Record::decode(&b), Err(Error::Malformed));
    }

    #[test]
    fn a_clock_going_backwards_is_committed_and_marked() {
        let mut s = Store::default();
        s.apply(rec(
            at(&s, 1_000),
            Change::Create {
                id: 1,
                name: "Quote".into(),
                text: "v1".into(),
            },
        ))
        .unwrap();
        let back = at(&s, 400);
        assert!(back.as_ref().unwrap().anomaly);
        s.apply(rec(back, revise(1, 1))).unwrap();
        // Compared with the previous dated record, not the largest time seen.
        let after = at(&s, 700);
        assert!(!after.as_ref().unwrap().anomaly);
        s.apply(rec(after, revise(1, 2))).unwrap();
        // No clock: time 0, never an anomaly, and it does not move the reference.
        s.apply(rec(at(&s, 0), revise(1, 3))).unwrap();
        assert!(at(&s, 600).unwrap().anomaly);
        let times: Vec<_> = s
            .get(1)
            .unwrap()
            .revisions
            .iter()
            .map(|r| r.stamp.as_ref().map(|t| (t.time, t.anomaly)))
            .collect();
        assert_eq!(
            times,
            [
                Some((1_000, false)),
                Some((400, true)),
                Some((700, false)),
                Some((0, false))
            ]
        );
    }

    #[test]
    fn replay_refuses_a_wrong_or_missing_anomaly_mark_and_undated_records_after_dated() {
        let s = Store::default();
        let first = rec(
            at(&s, 1_000),
            Change::Create {
                id: 1,
                name: "Quote".into(),
                text: "v1".into(),
            },
        );
        let unmarked = rec(
            Some(Stamp {
                time: 400,
                anomaly: false,
                source: "desktop".into(),
                reason: "".into(),
            }),
            revise(1, 1),
        );
        let marked_forward = rec(
            Some(Stamp {
                time: 2_000,
                anomaly: true,
                source: "desktop".into(),
                reason: "".into(),
            }),
            revise(1, 1),
        );
        let undated = rec(None, revise(1, 1));
        for bad in [unmarked, marked_forward, undated] {
            let j = journal(&[first.clone(), bad.clone()]);
            assert_eq!(replay(&j).unwrap_err().error, Error::Malformed, "{bad:?}");
        }
        for bad in [
            Stamp {
                time: 1,
                anomaly: false,
                source: "".into(),
                reason: "".into(),
            },
            Stamp {
                time: 1,
                anomaly: false,
                source: "desktop".into(),
                reason: "a\nb".into(),
            },
        ] {
            assert_eq!(
                Store::default().check(&rec(
                    Some(bad),
                    Change::Create {
                        id: 1,
                        name: "Q".into(),
                        text: "".into()
                    }
                )),
                Err(Error::Malformed)
            );
        }
    }

    #[test]
    fn a_candidate_is_previewed_before_the_service_stamps_it() {
        let mut s = Store::default();
        s.apply(rec(
            at(&s, 10),
            Change::Create {
                id: 1,
                name: "Quote".into(),
                text: "v1".into(),
            },
        ))
        .unwrap();
        let candidate = rec(None, revise(1, 1));
        assert_eq!(s.check(&candidate), Err(Error::Malformed));
        assert_eq!(s.check_change(&candidate), Ok(()));
        assert!(crate::preview::prepare(&s, [0; 32], 1, 2, &candidate, |_| true, |_| true).is_ok());
    }

    #[test]
    fn a_legacy_journal_keeps_replaying_and_continues_dated() {
        let legacy = [
            rec(
                None,
                Change::Create {
                    id: 1,
                    name: "Old".into(),
                    text: "v1".into(),
                },
            ),
            rec(None, revise(1, 1)),
        ];
        let mut store = replay(&journal(&legacy)).unwrap().store;
        assert!(
            store
                .get(1)
                .unwrap()
                .revisions
                .iter()
                .all(|r| r.stamp.is_none())
        );
        let next = rec(at(&store, 50), revise(1, 2));
        let mut all = legacy.to_vec();
        all.push(next.clone());
        store.apply(next).unwrap();
        let replayed = replay(&journal(&all)).unwrap();
        assert_eq!(replayed.store, store);
        assert_eq!(
            replayed
                .store
                .get(1)
                .unwrap()
                .latest()
                .stamp
                .as_ref()
                .unwrap()
                .time,
            50
        );
    }
}

#[cfg(test)]
mod as_of_tests {
    use super::*;

    fn stamped(time: u64, change: Change) -> Record {
        Record {
            stamp: Some(Stamp {
                time,
                anomaly: false,
                source: "desktop".into(),
                reason: String::new(),
            }),
            principal: 2,
            change,
        }
    }

    #[test]
    fn revision_and_name_at_a_time_follow_journal_order() {
        let mut s = Store::default();
        s.apply(Record {
            stamp: None,
            principal: 2,
            change: Change::Create {
                id: 1,
                name: "Old".into(),
                text: "legacy".into(),
            },
        })
        .unwrap();
        for (time, change) in [
            (
                100,
                Change::Revise {
                    id: 1,
                    base: 1,
                    text: "a".into(),
                    restored_from: 0,
                },
            ),
            (
                200,
                Change::Set {
                    id: 1,
                    field: Field::Name("Quote".into()),
                },
            ),
            (
                300,
                Change::Revise {
                    id: 1,
                    base: 2,
                    text: "b".into(),
                    restored_from: 0,
                },
            ),
            (
                400,
                Change::Create {
                    id: 2,
                    name: "Later".into(),
                    text: "".into(),
                },
            ),
        ] {
            let mut r = stamped(time, change);
            r.stamp = Some(s.stamp(time, "desktop", ""));
            s.apply(r).unwrap();
        }
        let o = s.get(1).unwrap();
        assert_eq!(s.first_time, Some(100));
        assert_eq!(
            [50, 100, 250, 300, 999].map(|t| o.revision_at(t)),
            [1, 2, 2, 3, 3]
        );
        assert_eq!(
            [50, 199, 200].map(|t| o.name_at(t)),
            ["Old", "Old", "Quote"]
        );
        let later = s.get(2).unwrap();
        assert_eq!(
            (
                later.revision_at(399),
                later.revision_at(400),
                later.name_at(10)
            ),
            (0, 1, "Later")
        );
        // A clock that went backwards: the marked record still comes after the earlier one.
        let mut r = stamped(
            250,
            Change::Revise {
                id: 1,
                base: 3,
                text: "c".into(),
                restored_from: 0,
            },
        );
        r.stamp = Some(s.stamp(250, "desktop", ""));
        assert!(r.stamp.as_ref().unwrap().anomaly);
        s.apply(r).unwrap();
        assert_eq!(s.get(1).unwrap().revision_at(260), 2);
        assert_eq!(s.get(1).unwrap().revision_at(400), 4);
    }
}

#[cfg(test)]
mod field_search_tests {
    use super::*;
    use crate::semantic::{Properties, Value};

    #[test]
    fn search_finds_by_field_value_as_well_as_name_and_text() {
        let mut s = Store::default();
        let rec = |change| Record {
            stamp: None,
            principal: 2,
            change,
        };
        s.apply(rec(Change::Create {
            id: 1,
            name: "Mario Rossi".into(),
            text: "".into(),
        }))
        .unwrap();
        s.apply(rec(Change::Create {
            id: 2,
            name: "Quote".into(),
            text: "email: none".into(),
        }))
        .unwrap();
        let p = Properties::from([
            ("email".into(), Value::Text("m.rossi@example.org".into())),
            ("age".into(), Value::Integer(40)),
        ]);
        s.apply(rec(Change::Properties {
            id: 1,
            base: 1,
            properties: p,
        }))
        .unwrap();
        let found = |q: &str| {
            s.objects
                .iter()
                .filter(|(_, o)| o.matches(q, |_| true))
                .map(|(id, _)| *id)
                .collect::<alloc::vec::Vec<_>>()
        };
        assert_eq!(found("email:ROSSI"), [1]);
        assert_eq!(found("age:40"), [1]);
        assert_eq!(found("age:4"), Vec::<u64>::new());
        assert_eq!(found("email: none"), [2]); // text search still applies
        assert_eq!(found("phone:rossi"), Vec::<u64>::new());
    }

    #[test]
    fn search_by_link_never_reveals_a_target_the_searcher_cannot_read() {
        let mut s = Store::default();
        let rec = |change| Record {
            stamp: None,
            principal: 2,
            change,
        };
        for (id, name) in [(1, "Notes"), (2, "Hidden"), (3, "Seen")] {
            s.apply(rec(Change::Create {
                id,
                name: name.into(),
                text: "".into(),
            }))
            .unwrap();
        }
        let link = |id| Value::Reference(crate::semantic::Reference { id, revision: 0 });
        let p = Properties::from([("a".into(), link(2)), ("b".into(), link(3))]);
        s.apply(rec(Change::Properties {
            id: 1,
            base: 1,
            properties: p,
        }))
        .unwrap();
        let readable = |id: u64| id != 2;
        let found = |q: &str| {
            s.objects
                .iter()
                .filter(|(_, o)| o.matches(q, readable))
                .map(|(id, _)| *id)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            found("b:3"),
            [1],
            "a readable target is found by its number"
        );
        assert_eq!(
            found("a:2"),
            Vec::<u64>::new(),
            "a hidden target's number must not match"
        );
    }
}

#[cfg(test)]
mod bytes_tests {
    use super::*;
    use crate::journal;

    fn rec(change: Change) -> Record {
        Record {
            stamp: None,
            principal: 2,
            change,
        }
    }

    #[test]
    fn file_content_is_created_revised_restored_and_replayed_without_copies() {
        let png: Vec<u8> = alloc::vec![0x89, b'P', b'N', b'G', 0, 0xff, 0xfe];
        let mut s = Store::default();
        let mut bytes = Vec::new();
        let mut head = [0; 32];
        for r in [
            rec(Change::Bytes {
                id: 1,
                base: 0,
                name: "Quote.pdf".into(),
                data: png.clone(),
            }),
            rec(Change::Properties {
                id: 1,
                base: 1,
                properties: Properties::from([("n".into(), semantic::Value::Integer(1))]),
            }),
            rec(Change::Bytes {
                id: 1,
                base: 2,
                name: String::new(),
                data: alloc::vec![1, 2, 3],
            }),
            rec(Change::Revise {
                id: 1,
                base: 3,
                text: String::new(),
                restored_from: 1,
            }),
        ] {
            assert_eq!(Record::decode(&r.encode()), Ok(r.clone()));
            let (frame, next) = journal::frame(&head, &r);
            bytes.extend(frame);
            head = next;
            s.apply(r).unwrap();
        }
        let o = s.get(1).unwrap();
        assert_eq!(o.at(1).unwrap().data.as_deref(), Some(&png));
        assert!(Rc::ptr_eq(
            o.at(1).unwrap().data.as_ref().unwrap(),
            o.at(2).unwrap().data.as_ref().unwrap()
        ));
        assert_eq!(
            o.at(3).unwrap().data.as_deref().map(Vec::as_slice),
            Some(&[1u8, 2, 3][..])
        );
        assert_eq!(
            o.at(3).unwrap().properties.len(),
            1,
            "a new content keeps the fields"
        );
        assert!(
            Rc::ptr_eq(
                o.at(1).unwrap().data.as_ref().unwrap(),
                o.latest().data.as_ref().unwrap()
            ),
            "a restore shares, never copies"
        );
        assert_eq!(journal::replay(&bytes).unwrap().store, s);
        // A power cut while the last record was written: that revision is absent, whole.
        let cut = journal::replay(&bytes[..bytes.len() - 2]).unwrap();
        assert!(cut.torn > 0 && cut.store.get(1).unwrap().revision() == 3);
        // A text revision replaces the file content.
        s.apply(rec(Change::Revise {
            id: 1,
            base: 4,
            text: "now text".into(),
            restored_from: 0,
        }))
        .unwrap();
        assert!(s.get(1).unwrap().latest().data.is_none());
    }

    #[test]
    fn file_content_refusals_change_nothing() {
        let mut s = Store::default();
        s.apply(rec(Change::Create {
            id: 1,
            name: "Doc".into(),
            text: "".into(),
        }))
        .unwrap();
        for (r, e) in [
            (
                Change::Bytes {
                    id: 1,
                    base: 0,
                    name: "x".into(),
                    data: alloc::vec![],
                },
                Error::Malformed,
            ),
            (
                Change::Bytes {
                    id: 2,
                    base: 0,
                    name: "".into(),
                    data: alloc::vec![],
                },
                Error::Malformed,
            ),
            (
                Change::Bytes {
                    id: 2,
                    base: 0,
                    name: "big".into(),
                    data: alloc::vec![0; MAX_TEXT + 1],
                },
                Error::Malformed,
            ),
            (
                Change::Bytes {
                    id: 1,
                    base: 2,
                    name: "".into(),
                    data: alloc::vec![1],
                },
                Error::Conflict,
            ),
            (
                Change::Bytes {
                    id: 1,
                    base: 1,
                    name: "renamed".into(),
                    data: alloc::vec![1],
                },
                Error::Malformed,
            ),
            (
                Change::Bytes {
                    id: 9,
                    base: 1,
                    name: "".into(),
                    data: alloc::vec![1],
                },
                Error::NotFound,
            ),
        ] {
            assert_eq!(s.apply(rec(r)), Err(e));
        }
        assert_eq!((s.objects.len(), s.get(1).unwrap().revision()), (1, 1));
    }
}
