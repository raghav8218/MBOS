#![no_std]
//! Talking to the MBOS model service (`/bin/modeld`) over vibeOS channels.
//!
//! Nothing here names or discovers the service: the only ways to reach it are handles that
//! init created. A launcher holds the **control** channel (exactly [`CONTROL_RIGHTS`]: init
//! gives it to the session and to a `run=` program, nothing else) and binds a new **client**
//! channel to a principal for each app it starts ([`Control::bind`]); the app receives the
//! client end as a startup handle with exactly [`CLIENT_RIGHTS`] ([`Client::from_startup`]).
//! The service knows who is calling from the channel a message arrives on, never from the
//! message.
extern crate alloc;

pub mod outbox;

use alloc::vec::Vec;

use alloc::string::String;

use mbos_model::proto::{CHUNK, Control as Ctl, Reply, Request, part};
use vibe_rt::abi::{obj, rights};
use vibe_rt::channel::Channel;
use vibe_rt::process::{
    startup_handle_count, startup_handle_rights, startup_handle_type, take_startup_handle,
};
use vibe_rt::time::{Duration, Instant};
use vibe_rt::{AsHandle, Error, Handle, Result};

pub use mbos_model as model;

/// The launcher's end of the control channel.
pub const CONTROL_RIGHTS: u32 = rights::BASIC | rights::READ | rights::WRITE;
/// An app's end of its client channel: it can be moved (into the app) but not copied.
pub const CLIENT_RIGHTS: u32 = rights::TRANSFER | rights::READ | rights::WRITE | rights::WAIT;
/// How long a request may wait for the service.
pub const TIMEOUT: Duration = Duration::from_secs(10);

fn take_channel(want: u32) -> Option<Handle> {
    let i = (0..startup_handle_count().min(32)).find(|&i| {
        startup_handle_type(i) == Some(obj::CHANNEL) && startup_handle_rights(i) == Some(want)
    })?;
    take_startup_handle(i)
}

pub struct Control(Channel);

impl Control {
    pub fn from_startup() -> Option<Control> {
        take_channel(CONTROL_RIGHTS).map(|h| Control(Channel::from_handle(h)))
    }

    /// A new client channel bound to `principal` (read, plus write if `write`); returns the
    /// end to hand to the app.
    pub fn bind(&self, principal: u32, write: bool) -> Result<Handle> {
        self.bind_with(principal, write, false, false)
    }

    /// As [`Control::bind`] with write access and the backup grant (whole-journal backup
    /// and restore).
    pub fn bind_backup(&self, principal: u32) -> Result<Handle> {
        self.bind_with(principal, true, true, false)
    }

    /// As [`Control::bind`] with write access and the right to decide other persons'
    /// proposals (ADR-0031): for the launcher's own Approvals only.
    pub fn bind_approver(&self, principal: u32) -> Result<Handle> {
        self.bind_with(principal, true, false, true)
    }

    fn bind_with(
        &self,
        principal: u32,
        write: bool,
        backup: bool,
        approve: bool,
    ) -> Result<Handle> {
        let (client, server) = Channel::create()?;
        let msg = Ctl::Bind {
            principal,
            write,
            backup,
            approve,
        }
        .encode();
        self.0.write(&msg, &mut alloc::vec![server.into_handle()])?;
        client.into_handle().duplicate(CLIENT_RIGHTS)
    }

    pub fn revoke(&self, principal: u32) -> Result<()> {
        self.0
            .write(&Ctl::Revoke { principal }.encode(), &mut Vec::new())
    }

    /// A login channel (ADR-0027) for a login screen ([`Login::from_handle`]), and the
    /// launcher's end of the notice channel: one [`model::proto::SessionNotice`] arrives on it
    /// per successful login.
    pub fn bind_login(&self) -> Result<(Handle, Channel)> {
        let (client, server) = Channel::create()?;
        let (tell, notices) = Channel::create()?;
        self.0.write(
            &Ctl::BindLogin.encode(),
            &mut alloc::vec![server.into_handle(), tell.into_handle()],
        )?;
        Ok((client.into_handle().duplicate(CLIENT_RIGHTS)?, notices))
    }

    /// The start of the service, if it has said since this was last asked that its journal is
    /// sealed and nobody has opened it (ADR-0034). A session of another start
    /// ([`model::proto::SessionNotice::start`]) is over.
    pub fn locked(&self) -> Option<u64> {
        let mut last = None;
        let (mut buf, mut hs) = (Vec::new(), Vec::new());
        while self.0.read(&mut buf, &mut hs).is_ok() {
            last = buf.as_slice().try_into().ok().map(u64::from_le_bytes);
            buf.clear();
            hs.clear();
        }
        last
    }

    /// The person's session ended: recorded by the service, then revoked.
    pub fn logout(&self, principal: u32) -> Result<()> {
        self.0
            .write(&Ctl::Logout { principal }.encode(), &mut Vec::new())
    }
}

/// A login channel's client end (the login screen's).
pub struct Login {
    ch: Channel,
    seq: u32,
}

impl Login {
    pub fn from_handle(h: Handle) -> Login {
        Login {
            ch: Channel::from_handle(h),
            seq: 0,
        }
    }

    pub fn from_startup() -> Option<Login> {
        take_channel(CLIENT_RIGHTS).map(Login::from_handle)
    }

    pub fn handle(&self) -> &Handle {
        self.ch.as_handle()
    }

    /// Sends `req` and waits for its reply (a password check can take a while).
    pub fn call(
        &mut self,
        req: &model::proto::LoginRequest,
    ) -> core::result::Result<model::proto::LoginReply, Failure> {
        self.seq = self.seq.wrapping_add(1).max(1);
        let seq = self.seq;
        self.ch
            .write(&req.encode(seq), &mut Vec::new())
            .map_err(Failure::Transport)?;
        let deadline = Some(Instant::now() + LOGIN_TIMEOUT);
        loop {
            let mut buf = Vec::new();
            let mut hs = Vec::new();
            self.ch
                .recv(&mut buf, &mut hs, deadline)
                .map_err(Failure::Transport)?;
            match model::proto::LoginReply::decode(&buf) {
                Ok((s, r)) if s == seq => return Ok(r),
                Ok(_) => {}
                Err(_) => return Err(Failure::Protocol),
            }
        }
    }
}

/// A password check under software emulation can take seconds.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(60);

/// A failed request: the transport, or the service's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Transport(Error),
    Service(model::Error),
    /// The service answered something that does not fit the request.
    Protocol,
    /// Nothing was committed: the document requires approval (ADR-0028) and the change
    /// waits as this proposal for another person.
    Proposed(u64),
}

/// A revision's whole text, read part by part ([`Client::read`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Doc {
    pub rev: u64,
    pub latest: u64,
    pub name: String,
    pub text: String,
}

pub struct Client {
    ch: Channel,
    seq: u32,
    /// `Changed { id, rev }` notices received and not yet taken ([`Client::take_changes`]).
    changes: Vec<(u64, u64)>,
}

/// What an agent asks for (ADR-0033).
#[derive(Clone, Debug)]
pub enum Asked {
    Change(model::governance::Draft),
    /// `message` sent to `to`, outside the system.
    Effect {
        to: String,
        message: String,
    },
}

impl Client {
    pub fn from_startup() -> Option<Client> {
        take_channel(CLIENT_RIGHTS).map(Client::from_handle)
    }

    pub fn from_handle(h: Handle) -> Client {
        Client {
            ch: Channel::from_handle(h),
            seq: 0,
            changes: Vec::new(),
        }
    }

    /// For wait sets: readable when a notice (or a late reply) is queued.
    pub fn handle(&self) -> &Handle {
        self.ch.as_handle()
    }

    /// Sends `req` and waits for its reply, keeping notices that arrive meanwhile.
    pub fn call(&mut self, req: &Request) -> core::result::Result<Reply, Failure> {
        self.exchange(req).map(|(r, _)| r)
    }

    /// Read a complete typed property snapshot, or fail if an endpoint is hidden.
    pub fn properties(
        &mut self,
        id: u64,
        rev: u64,
    ) -> core::result::Result<
        (
            u64,
            model::semantic::Properties,
            Option<model::semantic::Reference>,
        ),
        Failure,
    > {
        match self.call(&Request::ReadProperties { id, rev })? {
            Reply::Properties {
                rev,
                properties,
                binding,
            } => Ok((rev, properties, binding)),
            _ => Err(Failure::Protocol),
        }
    }
    pub fn write_properties(
        &mut self,
        id: u64,
        base: u64,
        properties: model::semantic::Properties,
    ) -> core::result::Result<u64, Failure> {
        // Prevent oversize requests before encoding; service checks all values again.
        if properties.len() > model::semantic::MAX_PROPERTIES || properties.iter().any(|(k, v)| {
            k.len() > model::semantic::MAX_KEY
                || matches!(v,model::semantic::Value::Text(s) if s.len()>model::semantic::MAX_VALUE)
        }) {
            return Err(Failure::Service(model::Error::Malformed));
        }
        match self.call(&Request::WriteProperties {
            id,
            base,
            properties,
        })? {
            Reply::Committed { id: actual, rev } if actual == id => Ok(rev),
            _ => Err(Failure::Protocol),
        }
    }

    /// Makes `id` a type with `schema`, or revises its definition. Returns the revision.
    pub fn define_schema(
        &mut self,
        id: u64,
        base: u64,
        schema: model::schema::Schema,
    ) -> core::result::Result<u64, Failure> {
        if schema.len() > model::semantic::MAX_PROPERTIES
            || schema.keys().any(|k| k.len() > model::semantic::MAX_KEY)
        {
            return Err(Failure::Service(model::Error::Malformed));
        }
        match self.call(&Request::DefineSchema { id, base, schema })? {
            Reply::Committed { id: actual, rev } if actual == id => Ok(rev),
            _ => Err(Failure::Protocol),
        }
    }

    /// Makes `id` an entity of type `binding` (a pinned revision) with `properties`.
    pub fn bind_schema(
        &mut self,
        id: u64,
        base: u64,
        binding: model::semantic::Reference,
        properties: model::semantic::Properties,
    ) -> core::result::Result<u64, Failure> {
        if properties.len() > model::semantic::MAX_PROPERTIES ||
            properties.iter().any(|(k, v)| k.len() > model::semantic::MAX_KEY ||
                matches!(v, model::semantic::Value::Text(s) if s.len() > model::semantic::MAX_VALUE)) {
            return Err(Failure::Service(model::Error::Malformed));
        }
        match self.call(&Request::BindSchema {
            id,
            base,
            binding,
            properties,
        })? {
            Reply::Committed { id: actual, rev } if actual == id => Ok(rev),
            _ => Err(Failure::Protocol),
        }
    }

    /// The type definition of revision `rev` (0: latest) of `id`, if it is a type.
    pub fn schema(
        &mut self,
        id: u64,
        rev: u64,
    ) -> core::result::Result<(u64, Option<model::schema::Schema>), Failure> {
        match self.call(&Request::ReadSchema { id, rev })? {
            Reply::Schema { rev, schema } => Ok((rev, schema)),
            _ => Err(Failure::Protocol),
        }
    }

    /// Provenance for the next commit on this channel (ADR-0022): the user's `reason`
    /// ("" for none) and, before importing a file with [`Client::create`], `source`
    /// "import:<file name>" ("" otherwise).
    pub fn note(&mut self, source: &str, reason: &str) -> core::result::Result<(), Failure> {
        // An oversize message would not decode, and its refusal could not name this request.
        if source.len() > model::MAX_NAME || reason.len() > model::MAX_NAME {
            return Err(Failure::Service(model::Error::Malformed));
        }
        match self.call(&Request::Note {
            source: source.into(),
            reason: reason.into(),
        })? {
            Reply::Noted => Ok(()),
            _ => Err(Failure::Protocol),
        }
    }

    /// Object `id` as it was at `time` (ns since the epoch, UTC): the revision current
    /// then (0: none), its name then, the earliest dated time, and its links then.
    pub fn as_of(
        &mut self,
        id: u64,
        time: u64,
    ) -> core::result::Result<(u64, String, u64, Vec<model::proto::AsOfLink>), Failure> {
        match self.call(&Request::AsOf { id, time })? {
            Reply::AsOf {
                rev,
                name,
                first,
                links,
            } => Ok((rev, name, first, links)),
            _ => Err(Failure::Protocol),
        }
    }

    /// Read-only trace at the current service snapshot.
    pub fn trace(
        &mut self,
        reference: model::semantic::Reference,
        incoming: bool,
    ) -> core::result::Result<Vec<model::trace::Edge>, Failure> {
        match self.call(&Request::Trace {
            reference,
            incoming,
        })? {
            Reply::Trace(v) => Ok(v),
            _ => Err(Failure::Protocol),
        }
    }
    pub fn impact(&mut self, id: u64) -> core::result::Result<Vec<model::graph::Impact>, Failure> {
        match self.call(&Request::Impact { id })? {
            Reply::Impact(v) => Ok(v),
            _ => Err(Failure::Protocol),
        }
    }
    /// Informational only: no permission, approval or commit.
    pub fn preview_text(
        &mut self,
        id: u64,
        base: u64,
        text: &str,
    ) -> core::result::Result<([u8; 32], Vec<model::graph::Impact>), Failure> {
        if text.len() > CHUNK {
            return Err(Failure::Service(model::Error::Malformed));
        }
        match self.call(&Request::PreviewText {
            id,
            base,
            text: text.into(),
        })? {
            Reply::Preview { head, impact } => Ok((head, impact)),
            _ => Err(Failure::Protocol),
        }
    }

    /// Revision `rev` (0: the current one) of `id`, its whole text.
    pub fn read(&mut self, id: u64, rev: u64) -> core::result::Result<Doc, Failure> {
        let mut doc: Option<Doc> = None;
        loop {
            let (rev, offset) = doc.as_ref().map_or((rev, 0), |d| (d.rev, d.text.len()));
            let Reply::Document {
                rev,
                latest,
                name,
                total,
                text,
                ..
            } = self.call(&Request::Read {
                id,
                rev,
                offset: offset as u32,
            })?
            else {
                return Err(Failure::Protocol);
            };
            let d = doc.get_or_insert_with(|| Doc {
                rev,
                latest,
                name,
                text: String::new(),
            });
            d.text.push_str(&text);
            if d.text.len() >= total as usize {
                return Ok(doc.unwrap());
            }
            if text.is_empty() {
                return Err(Failure::Protocol);
            }
        }
    }

    /// Creates a document with `text` of any length up to `MAX_TEXT`; returns its identity
    /// and revision.
    pub fn create(&mut self, name: &str, text: &str) -> core::result::Result<(u64, u64), Failure> {
        let text = String::from(self.stage(text)?);
        match self.call(&Request::Create {
            name: name.into(),
            text,
        })? {
            Reply::Committed { id, rev } => Ok((id, rev)),
            _ => Err(Failure::Protocol),
        }
    }

    /// Writes `text` (any length up to `MAX_TEXT`) as the revision after `base`.
    pub fn write(&mut self, id: u64, base: u64, text: &str) -> core::result::Result<u64, Failure> {
        let text = String::from(self.stage(text)?);
        match self.call(&Request::Write { id, base, text })? {
            Reply::Committed { rev, .. } => Ok(rev),
            _ => Err(Failure::Protocol),
        }
    }

    /// Stores `data` (file content of any kind, up to `MAX_TEXT` bytes) as a new object
    /// named `name` (`base` 0), or as the revision of `id` after `base`. Returns (id, rev).
    pub fn put_bytes(
        &mut self,
        id: u64,
        base: u64,
        name: &str,
        data: &[u8],
    ) -> core::result::Result<(u64, u64), Failure> {
        if data.len() > model::MAX_TEXT || name.len() > model::MAX_NAME {
            return Err(Failure::Service(model::Error::Malformed));
        }
        self.stage_bytes(data)?;
        match self.call(&Request::PutBytes {
            id,
            base,
            name: name.into(),
        })? {
            Reply::Committed { id, rev } => Ok((id, rev)),
            _ => Err(Failure::Protocol),
        }
    }

    /// The whole file content of revision `rev` (0: latest) of `id`; `Malformed` if that
    /// revision is text.
    pub fn read_bytes(
        &mut self,
        id: u64,
        rev: u64,
    ) -> core::result::Result<(u64, Vec<u8>), Failure> {
        let mut out = Vec::new();
        let mut rev = rev;
        loop {
            let Reply::Bytes {
                rev: r,
                total,
                data,
            } = self.call(&Request::ReadBytes {
                id,
                rev,
                offset: out.len() as u32,
            })?
            else {
                return Err(Failure::Protocol);
            };
            rev = r;
            out.extend_from_slice(&data);
            if out.len() >= total as usize || data.is_empty() {
                return Ok((rev, out));
            }
        }
    }

    /// The bundle of `chosen` documents and what they lead to, or (none) of everything this
    /// person may read (ADR-0032).
    pub fn export(&mut self, chosen: &[u64]) -> core::result::Result<Vec<u8>, Failure> {
        let chosen = chosen.into();
        let Reply::Exported { size, seal } = self.call(&Request::Export { chosen })? else {
            return Err(Failure::Protocol);
        };
        let mut out = Vec::with_capacity(size as usize);
        while out.len() < size as usize {
            let offset = out.len() as u32;
            match self.call(&Request::ExportPart { offset })? {
                Reply::Bytes { data, .. } if !data.is_empty() => out.extend(data),
                _ => return Err(Failure::Protocol),
            }
        }
        if model::bundle::seal(&out) != seal {
            return Err(Failure::Protocol);
        }
        Ok(out)
    }

    /// Hands a bundle to the service and gets what importing it would do; nothing changes
    /// until [`Client::import`] with the plan's token.
    pub fn plan_import(
        &mut self,
        bundle: &[u8],
    ) -> core::result::Result<model::proto::Reply, Failure> {
        let mut at = 0;
        loop {
            let end = bundle.len().min(at + CHUNK);
            match self.call(&Request::ImportPart {
                offset: at as u32,
                data: bundle[at..end].into(),
            })? {
                Reply::Staged { len } if len as usize == end => at = end,
                _ => return Err(Failure::Protocol),
            }
            if at == bundle.len() {
                break;
            }
        }
        let mut plan = self.call(&Request::PlanImport { after: 0 })?;
        loop {
            let Reply::Plan {
                items, next, token, ..
            } = &mut plan
            else {
                return Err(Failure::Protocol);
            };
            if *next == 0 {
                return Ok(plan);
            }
            match self.call(&Request::PlanImport { after: *next })? {
                Reply::Plan {
                    items: more,
                    next: n,
                    token: t,
                    ..
                } if t == *token => {
                    items.extend(more);
                    *next = n;
                }
                // Something changed between two parts of the plan.
                Reply::Plan { .. } => return Err(Failure::Service(model::Error::Conflict)),
                _ => return Err(Failure::Protocol),
            }
        }
    }

    pub fn import(&mut self, token: [u8; 32]) -> core::result::Result<(), Failure> {
        match self.call(&Request::Import { token })? {
            Reply::Done => Ok(()),
            _ => Err(Failure::Protocol),
        }
    }

    /// A new agent of this person, which may read `objects` and propose changes of those
    /// marked so (ADR-0033). Its number.
    pub fn grant_agent(
        &mut self,
        name: &str,
        objects: &[(u64, bool)],
    ) -> core::result::Result<u32, Failure> {
        let req = Request::GrantAgent {
            name: name.into(),
            objects: objects.into(),
        };
        match self.call(&req)? {
            Reply::Agent { agent } => Ok(agent),
            _ => Err(Failure::Protocol),
        }
    }

    pub fn end_agent(&mut self, agent: u32) -> core::result::Result<(), Failure> {
        match self.call(&Request::EndAgent { agent })? {
            Reply::Done => Ok(()),
            _ => Err(Failure::Protocol),
        }
    }

    pub fn agents(&mut self) -> core::result::Result<Vec<model::proto::AgentInfo>, Failure> {
        match self.call(&Request::Agents)? {
            Reply::Agents(v) => Ok(v),
            _ => Err(Failure::Protocol),
        }
    }

    /// The only channel to give the program that is to be `agent`.
    pub fn delegate_agent(&mut self, agent: u32) -> core::result::Result<Handle, Failure> {
        match self.exchange(&Request::DelegateAgent { agent })? {
            (Reply::Session, mut hs) if hs.len() == 1 => Ok(hs.pop().unwrap()),
            _ => Err(Failure::Protocol),
        }
    }

    /// As an agent: what `change` of `id` on revision `base` would affect, among what it
    /// may read, and the token to propose exactly that with [`Client::agent_propose`].
    pub fn agent_preview(
        &mut self,
        id: u64,
        base: u64,
        change: &Asked,
        reason: &str,
    ) -> core::result::Result<([u8; 32], Vec<model::graph::Impact>), Failure> {
        match self.agent_asks(id, base, change, reason, None)? {
            Reply::Preview { head, impact } => Ok((head, impact)),
            _ => Err(Failure::Protocol),
        }
    }

    /// As an agent: proposes what was previewed; the proposal's number on the object.
    pub fn agent_propose(
        &mut self,
        id: u64,
        base: u64,
        change: &Asked,
        reason: &str,
        preview: [u8; 32],
    ) -> core::result::Result<u64, Failure> {
        match self.agent_asks(id, base, change, reason, Some(preview)) {
            Err(Failure::Proposed(n)) => Ok(n),
            Ok(_) => Err(Failure::Protocol),
            Err(f) => Err(f),
        }
    }

    fn agent_asks(
        &mut self,
        id: u64,
        base: u64,
        change: &Asked,
        reason: &str,
        preview: Option<[u8; 32]>,
    ) -> core::result::Result<Reply, Failure> {
        use model::governance::Content;
        use model::proto::Staged;
        let (mut draft, effect) = match change {
            Asked::Change(d) => (d.clone(), None),
            Asked::Effect { to, message } => {
                (Default::default(), Some((to.clone(), message.clone())))
            }
        };
        let (content, bytes) = match draft.content.take() {
            None => (Staged::None, Vec::new()),
            Some(Content::Text(t)) => (Staged::Text, t.into_bytes()),
            Some(Content::Bytes(b)) => (Staged::File, b),
        };
        if content != Staged::None {
            self.stage_bytes(&bytes)?;
        }
        self.call(&Request::AgentPropose {
            id,
            base,
            draft,
            content,
            effect,
            reason: reason.into(),
            preview,
        })
    }

    /// The approved effects not known to have been carried out (Approvals only).
    pub fn effects(&mut self) -> core::result::Result<Vec<model::proto::EffectInfo>, Failure> {
        match self.call(&Request::Effects)? {
            Reply::Effects(v) => Ok(v),
            _ => Err(Failure::Protocol),
        }
    }

    /// Carries out the approved effect `number` of `id` with `send`, which is told the
    /// effect's key and must do nothing for a key it has had: this may be called again
    /// after any interruption. `Conflict`: the document changed, nothing is sent, ever.
    pub fn carry_out(
        &mut self,
        id: u64,
        number: u64,
        send: impl FnOnce(&model::proto::EffectInfo) -> bool,
    ) -> core::result::Result<(), Failure> {
        let Reply::Effects(v) = self.call(&Request::TakeEffect { id, number })? else {
            return Err(Failure::Protocol);
        };
        let e = v.first().ok_or(Failure::Protocol)?;
        if !send(e) {
            return Err(Failure::Service(model::Error::Unavailable));
        }
        match self.call(&Request::EffectDone { id, number })? {
            Reply::Done => Ok(()),
            _ => Err(Failure::Protocol),
        }
    }

    /// The newest steps of the proposals this person may see (one answer's worth), and
    /// whether there are more.
    pub fn audit(&mut self) -> core::result::Result<(Vec<model::proto::AuditLine>, bool), Failure> {
        match self.call(&Request::Audit { after: 0 })? {
            Reply::Audit { items, next } => Ok((items, next != 0)),
            _ => Err(Failure::Protocol),
        }
    }

    /// Appends `data` for the request that follows: always at least one part, so an empty
    /// file replaces what an earlier request left.
    fn stage_bytes(&mut self, data: &[u8]) -> core::result::Result<(), Failure> {
        if data.len() > model::MAX_TEXT {
            return Err(Failure::Service(model::Error::Malformed));
        }
        let mut at = 0;
        loop {
            let end = data.len().min(at + CHUNK);
            match self.call(&Request::AppendBytes {
                offset: at as u32,
                data: data[at..end].into(),
            })? {
                Reply::Staged { len } if len as usize == end => at = end,
                _ => return Err(Failure::Protocol),
            }
            if at == data.len() {
                return Ok(());
            }
        }
    }

    /// Appends all but the last part of `text`; returns that last part.
    fn stage<'a>(&mut self, text: &'a str) -> core::result::Result<&'a str, Failure> {
        let mut at = 0;
        while text.len() - at > CHUNK {
            let p = part(text, at);
            let req = Request::Append {
                offset: at as u32,
                text: p.into(),
            };
            match self.call(&req)? {
                Reply::Staged { len } if len as usize == at + p.len() => at += p.len(),
                _ => return Err(Failure::Protocol),
            }
        }
        Ok(&text[at..])
    }

    /// The whole journal as it is now (needs the backup grant), read part by part.
    pub fn backup(&mut self) -> core::result::Result<Vec<u8>, Failure> {
        let mut out = Vec::new();
        let mut total = None;
        loop {
            let Reply::Backup { total: t, bytes } = self.call(&Request::Backup {
                offset: out.len() as u64,
            })?
            else {
                return Err(Failure::Protocol);
            };
            // The journal only grows: later parts are cut at the first reply's length.
            let total = *total.get_or_insert(t);
            let want = (total as usize).saturating_sub(out.len()).min(bytes.len());
            out.extend_from_slice(&bytes[..want]);
            if out.len() as u64 >= total {
                return Ok(out);
            }
            if want == 0 {
                return Err(Failure::Protocol);
            }
        }
    }

    /// The chain head, records and documents of the backup at `path`, and whether it is
    /// sealed, read by the service.
    /// `Conflict`: it was sealed elsewhere and `recovery` is not its recovery key.
    pub fn check_backup(
        &mut self,
        path: &str,
        recovery: &str,
    ) -> core::result::Result<([u8; 32], u64, u64, bool), Failure> {
        match self.call(&Request::CheckBackup {
            path: path.into(),
            recovery: recovery.into(),
        })? {
            Reply::Checked {
                head,
                records,
                objects,
                sealed,
            } => Ok((head, records, objects, sealed)),
            _ => Err(Failure::Protocol),
        }
    }

    /// `(used, limit)` bytes of the journal.
    pub fn usage(&mut self) -> core::result::Result<(u64, u64), Failure> {
        match self.call(&Request::Usage)? {
            Reply::Usage { used, limit } => Ok((used, limit)),
            _ => Err(Failure::Protocol),
        }
    }

    /// A new client channel for this principal (to start a program with).
    pub fn delegate(&mut self) -> core::result::Result<Handle, Failure> {
        match self.exchange(&Request::Delegate)? {
            (Reply::Session, mut hs) if hs.len() == 1 => Ok(hs.pop().unwrap()),
            _ => Err(Failure::Protocol),
        }
    }

    /// Delegate a channel restricted to exactly one object and at most the parent's rights.
    pub fn delegate_object(
        &mut self,
        id: u64,
        write: bool,
    ) -> core::result::Result<Handle, Failure> {
        match self.exchange(&Request::DelegateObject { id, write })? {
            (Reply::Session, mut hs) if hs.len() == 1 => Ok(hs.pop().unwrap()),
            _ => Err(Failure::Protocol),
        }
    }

    /// Lets person `to` read `id` (`edit`: also change it). Owner only.
    pub fn share(&mut self, id: u64, to: u32, edit: bool) -> core::result::Result<(), Failure> {
        match self.call(&Request::Share { id, to, edit })? {
            Reply::Committed { .. } => Ok(()),
            _ => Err(Failure::Protocol),
        }
    }

    pub fn unshare(&mut self, id: u64, to: u32) -> core::result::Result<(), Failure> {
        match self.call(&Request::Unshare { id, to })? {
            Reply::Committed { .. } => Ok(()),
            _ => Err(Failure::Protocol),
        }
    }

    /// `(person, name, edit)` of each share of `id`. Owner only.
    pub fn shares(&mut self, id: u64) -> core::result::Result<Vec<(u32, String, bool)>, Failure> {
        match self.call(&Request::Shares { id })? {
            Reply::Shares(v) => Ok(v),
            _ => Err(Failure::Protocol),
        }
    }

    /// `(person, name, administrator)` of each enabled account (broad write channels only).
    pub fn accounts(&mut self) -> core::result::Result<Vec<(u32, String, bool)>, Failure> {
        match self.call(&Request::Accounts)? {
            Reply::Accounts(v) => Ok(v),
            _ => Err(Failure::Protocol),
        }
    }

    /// An administrator adds a person; returns its principal.
    pub fn add_account(
        &mut self,
        name: &str,
        password: &str,
    ) -> core::result::Result<u32, Failure> {
        match self.call(&Request::AddAccount {
            name: name.into(),
            password: password.into(),
        })? {
            Reply::Account { principal } => Ok(principal),
            _ => Err(Failure::Protocol),
        }
    }

    pub fn change_password(&mut self, old: &str, new: &str) -> core::result::Result<(), Failure> {
        match self.call(&Request::ChangePassword {
            old: old.into(),
            new: new.into(),
        })? {
            Reply::Done => Ok(()),
            _ => Err(Failure::Protocol),
        }
    }

    /// `(principal, name, administrator)`; principal 0 when the journal has no persons.
    /// The owner makes `id` require approval (`on`), or ends it. Ending it while another
    /// person could approve is a proposal: `Err(Failure::Proposed(n))`.
    pub fn govern(&mut self, id: u64, on: bool) -> core::result::Result<(), Failure> {
        match self.call(&Request::Govern { id, on })? {
            Reply::Committed { .. } => Ok(()),
            _ => Err(Failure::Protocol),
        }
    }

    /// Whether `id` requires approval, and its pending proposals.
    pub fn proposals(
        &mut self,
        id: u64,
    ) -> core::result::Result<(bool, Vec<model::proto::Pending>), Failure> {
        match self.call(&Request::Proposals { id })? {
            Reply::Proposals { governed, pending } => Ok((governed, pending)),
            _ => Err(Failure::Protocol),
        }
    }

    /// Every pending proposal on a document this person may change, their own included.
    pub fn waiting(&mut self) -> core::result::Result<Vec<model::proto::Pending>, Failure> {
        match self.call(&Request::Waiting)? {
            Reply::Waiting(v) => Ok(v),
            _ => Err(Failure::Protocol),
        }
    }

    /// Proposes one change of any parts of `id`, which requires approval, on revision `base`:
    /// always `Err(Failure::Proposed(number))` when it is recorded (ADR-0030).
    pub fn propose(
        &mut self,
        id: u64,
        base: u64,
        mut draft: model::governance::Draft,
    ) -> core::result::Result<core::convert::Infallible, Failure> {
        use model::governance::Content;
        use model::proto::Staged;
        let (content, bytes) = match draft.content.take() {
            None => (Staged::None, Vec::new()),
            Some(Content::Text(t)) => (Staged::Text, t.into_bytes()),
            Some(Content::Bytes(b)) => (Staged::File, b),
        };
        if content != Staged::None {
            self.stage_bytes(&bytes)?;
        }
        self.call(&Request::Propose {
            id,
            base,
            draft,
            content,
        })?;
        Err(Failure::Protocol)
    }

    /// Everything proposal `number` of `id` changes, for another approver, with the digest
    /// [`Client::approve`] needs.
    pub fn review(
        &mut self,
        id: u64,
        number: u64,
    ) -> core::result::Result<model::proto::Review, Failure> {
        match self.call(&Request::ReviewProposal { id, number })? {
            Reply::Review(r) => Ok(r),
            _ => Err(Failure::Protocol),
        }
    }

    /// The whole content the document would have: its text, or a file's bytes.
    pub fn proposed_content(
        &mut self,
        id: u64,
        number: u64,
    ) -> core::result::Result<Vec<u8>, Failure> {
        let mut out = Vec::new();
        loop {
            let offset = out.len() as u32;
            match self.call(&Request::ProposedContent { id, number, offset })? {
                Reply::Bytes { total, data, .. } => {
                    out.extend_from_slice(&data);
                    if out.len() >= total as usize {
                        return Ok(out);
                    }
                    if data.is_empty() {
                        return Err(Failure::Protocol);
                    }
                }
                _ => return Err(Failure::Protocol),
            }
        }
    }

    /// Approves proposal `number` of `id` exactly as reviewed (`digest`): `Conflict` after
    /// any other change. Only on the channel the launcher binds for Approvals (ADR-0031).
    pub fn approve(
        &mut self,
        id: u64,
        number: u64,
        digest: [u8; 32],
    ) -> core::result::Result<(), Failure> {
        match self.call(&Request::ApproveProposal { id, number, digest })? {
            Reply::Committed { .. } => Ok(()),
            _ => Err(Failure::Protocol),
        }
    }

    /// Refuses proposal `number` of `id` (an approver), or withdraws it (its proposer).
    pub fn refuse(&mut self, id: u64, number: u64) -> core::result::Result<(), Failure> {
        match self.call(&Request::RefuseProposal { id, number })? {
            Reply::Done => Ok(()),
            _ => Err(Failure::Protocol),
        }
    }

    /// Freezes everything this person may read as baseline `name` (ADR-0029); the reason is
    /// the last [`Client::note`]'s. Returns its identity.
    pub fn create_baseline(
        &mut self,
        name: &str,
        shared: bool,
    ) -> core::result::Result<u64, Failure> {
        if name.len() > model::MAX_NAME {
            return Err(Failure::Service(model::Error::Malformed));
        }
        match self.call(&Request::CreateBaseline {
            name: name.into(),
            shared,
        })? {
            Reply::Baseline { id } => Ok(id),
            _ => Err(Failure::Protocol),
        }
    }

    /// The baselines this person may see, the oldest first.
    pub fn baselines(&mut self) -> core::result::Result<Vec<model::proto::BaselineInfo>, Failure> {
        match self.call(&Request::Baselines)? {
            Reply::Baselines(v) => Ok(v),
            _ => Err(Failure::Protocol),
        }
    }

    /// Every object of a baseline that this person may read.
    pub fn open_baseline(
        &mut self,
        baseline: u64,
    ) -> core::result::Result<Vec<model::proto::BaselineObject>, Failure> {
        let (mut out, mut after) = (Vec::new(), 0);
        loop {
            match self.call(&Request::OpenBaseline { baseline, after })? {
                Reply::BaselineObjects { objects, next } => {
                    out.extend(objects);
                    if next <= after {
                        return Ok(out);
                    }
                    after = next;
                }
                _ => return Err(Failure::Protocol),
            }
        }
    }

    /// Object `id` inside a baseline: its revision, its name and where its links led there
    /// (revision 0: the target is not in it). `NotFound`: `id` is not in it.
    pub fn as_of_baseline(
        &mut self,
        baseline: u64,
        id: u64,
    ) -> core::result::Result<(u64, String, Vec<model::proto::AsOfLink>), Failure> {
        match self.call(&Request::AsOfBaseline { baseline, id })? {
            Reply::AsOf {
                rev, name, links, ..
            } => Ok((rev, name, links)),
            _ => Err(Failure::Protocol),
        }
    }

    /// Every difference from baseline `from` to baseline `to` (0: the present).
    pub fn compare_baselines(
        &mut self,
        from: u64,
        to: u64,
    ) -> core::result::Result<Vec<model::baseline::Difference>, Failure> {
        let (mut out, mut after) = (Vec::new(), 0);
        loop {
            match self.call(&Request::CompareBaselines { from, to, after })? {
                Reply::Differences { items, next } => {
                    out.extend(items);
                    if next <= after {
                        return Ok(out);
                    }
                    after = next;
                }
                _ => return Err(Failure::Protocol),
            }
        }
    }

    /// Gives each `(object, current revision)` a new revision repeating the one the baseline
    /// froze: all of them or none.
    pub fn restore_baseline(
        &mut self,
        baseline: u64,
        objects: &[(u64, u64)],
    ) -> core::result::Result<(), Failure> {
        if objects.len() > model::baseline::MAX_RESTORE {
            return Err(Failure::Service(model::Error::Malformed));
        }
        match self.call(&Request::RestoreBaseline {
            baseline,
            objects: objects.into(),
        })? {
            Reply::Done => Ok(()),
            _ => Err(Failure::Protocol),
        }
    }

    pub fn who_am_i(&mut self) -> core::result::Result<(u32, String, bool), Failure> {
        match self.call(&Request::WhoAmI)? {
            Reply::Me {
                principal,
                name,
                admin,
            } => Ok((principal, name, admin)),
            _ => Err(Failure::Protocol),
        }
    }

    /// Delegate an unscoped, read-only channel for this principal (ADR-0025): it reads what
    /// this client reads and writes nothing. Refused to an object-scoped client.
    pub fn delegate_read(&mut self) -> core::result::Result<Handle, Failure> {
        match self.exchange(&Request::DelegateRead)? {
            (Reply::Session, mut hs) if hs.len() == 1 => Ok(hs.pop().unwrap()),
            _ => Err(Failure::Protocol),
        }
    }

    fn exchange(&mut self, req: &Request) -> core::result::Result<(Reply, Vec<Handle>), Failure> {
        self.seq = self.seq.wrapping_add(1).max(1);
        let seq = self.seq;
        self.ch
            .write(&req.encode(seq), &mut Vec::new())
            .map_err(Failure::Transport)?;
        let deadline = Some(Instant::now() + TIMEOUT);
        loop {
            let mut buf = Vec::new();
            let mut hs = Vec::new();
            self.ch
                .recv(&mut buf, &mut hs, deadline)
                .map_err(Failure::Transport)?;
            match Reply::decode(&buf) {
                Ok((0, Reply::Changed { id, rev })) => self.changes.push((id, rev)),
                Ok((s, Reply::Failed(e))) if s == seq => return Err(Failure::Service(e)),
                // Whatever was asked, the answer can be that it waits for approval.
                Ok((s, Reply::Proposed { proposal })) if s == seq => {
                    return Err(Failure::Proposed(proposal));
                }
                Ok((s, r)) if s == seq => return Ok((r, hs)),
                Ok(_) => {} // a reply to an earlier request that timed out
                Err(_) => return Err(Failure::Protocol),
            }
        }
    }

    /// Notices queued now (never blocks).
    pub fn take_changes(&mut self) -> Vec<(u64, u64)> {
        loop {
            let mut buf = Vec::new();
            let mut hs = Vec::new();
            match self.ch.read(&mut buf, &mut hs) {
                Ok(()) => {
                    if let Ok((0, Reply::Changed { id, rev })) = Reply::decode(&buf) {
                        self.changes.push((id, rev));
                    }
                }
                Err(_) => break,
            }
        }
        core::mem::take(&mut self.changes)
    }
}

/// The principal the desktop launcher binds `model` apps to (one local user for now).
pub const DESKTOP_USER: u32 = 1000;
