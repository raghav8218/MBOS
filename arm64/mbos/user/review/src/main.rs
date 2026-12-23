//! review: "Approvals" in the launcher (ADR-0030). Every proposal waiting on a document this
//! person may change: one's own, to withdraw; another person's, to read whole and then
//! approve or refuse.
//!
//! What is shown is the complete difference between the document now and as it would be
//! (`mbos_model::review::proposal`): text, file identity, fields, links, type, definition,
//! name, collection and trash state, with what follows it through live links. An approval
//! carries the digest of exactly that candidate, for this person, at that point of the
//! journal: after any other change the service refuses it, and the proposal is shown again.
//! A proposal that touches something this person may not see cannot be approved by them.
//!
//! Keyboard: arrows in the list, Ctrl+Enter approve, Ctrl+D refuse or withdraw.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use mbos_client::model::proto::{Entry, Pending, Reply, Request, Review};
use mbos_client::model::{Error as ModelError, review};
use mbos_client::{Client, Failure};
use vibe_app::{Context, WindowOptions};
use vibe_rt::abi::signals;
use vibe_rt::println;
use vibe_ui::*;

vibe_rt::entry!(main);

#[derive(Clone, Debug)]
enum Msg {
    Pick(usize),
    Approve,
    Refuse,
    Service(u32),
}

struct Rows(Vec<String>);

impl ListModel for Rows {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn row<'a>(&'a self, i: usize, row: &mut Row<'a>) {
        row.cell(&self.0[i]);
    }
}

struct Approvals {
    client: Option<Client>,
    me: u32,
    list: WidgetId,
    title: WidgetId,
    meta: WidgetId,
    text: WidgetId,
    approve: WidgetId,
    refuse: WidgetId,
    status: WidgetId,
    waiting: Vec<Pending>,
    names: Vec<Entry>,
    /// The proposal shown, and the digest that approves it (none: one's own, or not
    /// approvable by this person).
    shown: Option<(Pending, Option<[u8; 32]>)>,
}

fn describe(f: Failure) -> String {
    match f {
        Failure::Service(ModelError::Denied) => {
            "Not allowed, or no longer waiting: the list is up to date now".into()
        }
        Failure::Service(ModelError::Conflict) => {
            "Something changed after it was shown: read it again, then decide".into()
        }
        Failure::Service(ModelError::Exhausted) => "The document store is full".into(),
        Failure::Service(e) => format!("Not accepted ({e:?})"),
        Failure::Proposed(_) | Failure::Protocol => "Unexpected answer".into(),
        Failure::Transport(_) => {
            "The document store restarted: close this window and open it again".into()
        }
    }
}

impl Approvals {
    fn new(ui: &mut Ui<Msg>, cx: &Context<Msg>) -> Approvals {
        let mut client = Client::from_startup();
        let me = client
            .as_mut()
            .and_then(|c| c.who_am_i().ok())
            .map_or(0, |m| m.0);
        let mut a = Approvals {
            client,
            me,
            list: WidgetId::NONE,
            title: WidgetId::NONE,
            meta: WidgetId::NONE,
            text: WidgetId::NONE,
            approve: WidgetId::NONE,
            refuse: WidgetId::NONE,
            status: WidgetId::NONE,
            waiting: Vec::new(),
            names: Vec::new(),
            shown: None,
        };
        ui.build(|b| {
            b.column().fill().children(|b| {
                b.row().fill().align_items(Align::Stretch).children(|b| {
                    b.column()
                        .width(260)
                        .style(PanelStyle::Sidebar)
                        .children(|b| {
                            b.row().insets(Insets::new(16, 12, 10, 8)).children(|b| {
                                b.heading("Waiting for approval").fill();
                            });
                            b.list(Rows(Vec::new()))
                                .fill()
                                .transparent()
                                .on_select(Msg::Pick)
                                .bind(&mut a.list);
                        });
                    b.column()
                        .fill()
                        .insets(Insets::new(20, 14, 20, 12))
                        .spacing(8)
                        .children(|b| {
                            b.title("Nothing is waiting").bind(&mut a.title);
                            b.caption("Changes of documents that require approval appear here.")
                                .bind(&mut a.meta);
                            b.text_area("").read_only(true).fill().bind(&mut a.text);
                            b.row().spacing(8).children(|b| {
                                b.spacer().fill();
                                b.button("Refuse")
                                    .destructive()
                                    .on_click(Msg::Refuse)
                                    .tooltip(
                                        "Drop the proposal; the document stays as it is (Ctrl+D)",
                                    )
                                    .bind(&mut a.refuse);
                                b.button("Approve")
                                    .icon(Icon::Check)
                                    .primary()
                                    .on_click(Msg::Approve)
                                    .tooltip("Apply exactly what is shown (Ctrl+Enter)")
                                    .bind(&mut a.approve);
                            });
                        });
                });
                b.row()
                    .insets(Insets::new(16, 6, 16, 6))
                    .style(PanelStyle::StatusBar)
                    .children(|b| {
                        b.label("").small().dim().fill().bind(&mut a.status);
                    });
            });
        });
        ui.on_key(|key, m, _| match key {
            Key::Enter if m.ctrl => Some(Msg::Approve),
            Key::Char('d') if m.ctrl => Some(Msg::Refuse),
            _ => None,
        });
        match &a.client {
            Some(c) => {
                let _ = cx.watch(c.handle(), signals::READABLE, Msg::Service);
                let _ = cx.watch_once(c.handle(), signals::PEER_CLOSED, Msg::Service);
            }
            None => a.say(
                ui,
                "This app was started without access to the document store.",
            ),
        }
        a.reload(ui);
        ui.focus(a.list);
        a
    }

    fn say(&self, ui: &mut Ui<Msg>, s: &str) {
        ui.set_text(self.status, s);
    }

    fn name_of(&self, id: u64) -> String {
        self.names
            .iter()
            .find(|e| e.id == id)
            .map_or_else(|| format!("object {id}"), |e| e.name.clone())
    }

    /// Reads what waits and shows the same proposal again, or the first.
    fn reload(&mut self, ui: &mut Ui<Msg>) {
        let Some(c) = self.client.as_mut() else {
            return self.show(ui, None);
        };
        if let Ok(Reply::Listing(v)) = c.call(&Request::List) {
            self.names = v;
        }
        self.waiting = match c.waiting() {
            Ok(v) => v,
            Err(f) => return self.say(ui, &describe(f)),
        };
        println!("review: {} waiting", self.waiting.len());
        let same = |p: &Pending| {
            self.shown
                .as_ref()
                .is_some_and(|(s, _)| (s.id, s.number) == (p.id, p.number))
        };
        let at = self
            .waiting
            .iter()
            .position(same)
            .or((!self.waiting.is_empty()).then_some(0));
        let rows: Vec<String> = self
            .waiting
            .iter()
            .map(|p| {
                let who = if p.by == self.me {
                    "you"
                } else {
                    p.name.as_str()
                };
                format!("{} \u{b7} {who}", p.object)
            })
            .collect();
        let n = rows.len();
        if let Some(l) = ui.list_model_mut::<Rows>(self.list) {
            l.0 = rows;
        }
        ui.list_rows_changed(self.list, 0..n);
        ui.set_selected(self.list, at);
        self.show(ui, at);
    }

    /// Shows proposal `at` of the list: read again from the service every time.
    fn show(&mut self, ui: &mut Ui<Msg>, at: Option<usize>) {
        self.shown = None;
        let Some(p) = at.and_then(|i| self.waiting.get(i)).cloned() else {
            ui.set_text(self.title, "Nothing is waiting");
            ui.set_text(
                self.meta,
                "Changes of documents that require approval appear here.",
            );
            ui.set_text(self.text, "");
            ui.set_enabled(self.approve, false);
            ui.set_enabled(self.refuse, false);
            return;
        };
        ui.set_text(self.title, &p.object);
        let mine = p.by == self.me;
        let mut meta = format!(
            "Proposal {} by {}",
            p.number,
            if mine { "you" } else { p.name.as_str() }
        );
        if !p.reason.is_empty() {
            meta.push_str(&format!(" \u{b7} {}", review::visible(&p.reason)));
        }
        ui.set_text(self.meta, &meta);
        ui.set_text(self.refuse, if mine { "Withdraw" } else { "Refuse" });
        ui.set_enabled(self.refuse, true);
        let mut digest = None;
        if mine {
            ui.set_text(
                self.text,
                "Your proposal waits for another person who can edit the document. You can withdraw it.",
            );
        } else {
            match self.whole(&p) {
                Ok((r, text)) => {
                    println!(
                        "review: proposal {} of object {} by {}: {} parts, {} bytes shown, affects {}{}",
                        p.number,
                        p.id,
                        p.name,
                        r.parts.len(),
                        text.len(),
                        r.impact.len(),
                        if r.blind { ", not approvable" } else { "" }
                    );
                    ui.set_text(self.text, &text);
                    digest = (!r.blind).then_some(r.digest);
                }
                Err(f) => {
                    ui.set_text(self.text, "");
                    self.say(ui, &describe(f));
                }
            }
        }
        ui.set_enabled(self.approve, digest.is_some());
        self.shown = Some((p, digest));
    }

    /// The review of `p` and everything it changes, in words.
    fn whole(&mut self, p: &Pending) -> Result<(Review, String), Failure> {
        let entry = self.names.iter().find(|e| e.id == p.id).cloned();
        let c = self.client.as_mut().ok_or(Failure::Protocol)?;
        let r = c.review(p.id, p.number)?;
        let (mut now, mut content) = (review::Before::default(), Vec::new());
        if r.base != 0 {
            let (_, properties, binding) = c.properties(p.id, r.base)?;
            let (_, schema) = c.schema(p.id, r.base)?;
            let file = c.read_bytes(p.id, r.base).ok();
            now = review::Before {
                properties,
                binding,
                schema,
                is_file: file.is_some(),
                content: match file {
                    Some((_, b)) => b,
                    None => c.read(p.id, r.base)?.text.into_bytes(),
                },
                ..entry.map_or_else(Default::default, |e| review::Before {
                    name: e.name,
                    collection: e.collection,
                    trashed: e.trashed,
                    ..Default::default()
                })
            };
            content = c.proposed_content(p.id, p.number)?;
        }
        let text = review::proposal(&now, &r, &content, &|id| self.name_of(id));
        Ok((r, text))
    }

    fn decide(&mut self, ui: &mut Ui<Msg>, approve: bool) {
        let Some((p, digest)) = self.shown.clone() else {
            return;
        };
        let Some(c) = self.client.as_mut() else {
            return;
        };
        let (r, done) = match (approve, digest) {
            (true, Some(d)) => (c.approve(p.id, p.number, d), "approved"),
            (true, None) => return,
            (false, _) if p.by == self.me => (c.refuse(p.id, p.number), "withdrawn"),
            (false, _) => (c.refuse(p.id, p.number), "refused"),
        };
        let said = match r {
            Ok(()) => {
                println!("review: proposal {} of object {} {done}", p.number, p.id);
                format!(
                    "Proposal {} of \u{201c}{}\u{201d} {done}",
                    p.number, p.object
                )
            }
            Err(f) => {
                println!("review: decision refused: {f:?}");
                describe(f)
            }
        };
        self.reload(ui);
        self.say(ui, &said);
    }
}

impl App for Approvals {
    type Msg = Msg;
    fn update(&mut self, ui: &mut Ui<Msg>, msg: Msg) {
        match msg {
            Msg::Pick(i) => self.show(ui, Some(i)),
            Msg::Approve => self.decide(ui, true),
            Msg::Refuse => self.decide(ui, false),
            Msg::Service(o) if o & signals::PEER_CLOSED != 0 => self.say(
                ui,
                "The document store went away: close this window and open it again",
            ),
            Msg::Service(_) => {
                if self
                    .client
                    .as_mut()
                    .is_some_and(|c| !c.take_changes().is_empty())
                {
                    self.reload(ui);
                }
            }
        }
    }
}

fn main() -> i32 {
    vibe_app::run(
        WindowOptions::new("Approvals", 860, 560)
            .min_size(640, 420)
            .app("Approvals", Icon::Check),
        Approvals::new,
    )
}
