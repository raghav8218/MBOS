//! agents: "Agent grants" in the launcher (ADR-0033). A person gives a program one document to
//! work on, starts it, and ends the grant.
//!
//! The program gets an agent's channel: it reads that document and may propose changes of
//! it, or something to send about it. It decides nothing: what it proposes waits in
//! Approvals. The only program so far is `/bin/scribe`, which is scripted.
//!
//! Keyboard: Ctrl+Enter gives and starts, Ctrl+R starts the chosen agent again, Ctrl+D ends
//! its grant.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use mbos_client::model::proto::{AgentInfo, Entry, Reply, Request};
use mbos_client::model::{Error as ModelError, review};
use mbos_client::{Client, Failure};
use vibe_app::{Context, WindowOptions};
use vibe_rt::abi::signals;
use vibe_rt::println;
use vibe_rt::process::Command;
use vibe_ui::*;

vibe_rt::entry!(main);

const PROGRAM: &str = "/bin/scribe";

#[derive(Clone, Debug)]
enum Msg {
    Pick(usize),
    Give,
    Again,
    End,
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

struct Agents {
    client: Option<Client>,
    list: WidgetId,
    name: WidgetId,
    what: WidgetId,
    title: WidgetId,
    text: WidgetId,
    again: WidgetId,
    end: WidgetId,
    status: WidgetId,
    agents: Vec<AgentInfo>,
    names: Vec<Entry>,
    shown: Option<u32>,
}

fn describe(f: Failure) -> String {
    match f {
        Failure::Service(ModelError::Denied) => {
            "Not allowed: an agent gets a document that you can change yourself".into()
        }
        Failure::Service(ModelError::Exhausted) => {
            "Too many agents at work: end one of them first".into()
        }
        Failure::Service(ModelError::Malformed) => "An agent needs a name of up to 64 bytes".into(),
        Failure::Service(e) => format!("Not accepted ({e:?})"),
        Failure::Proposed(_) | Failure::Protocol => "Unexpected answer".into(),
        Failure::Transport(_) => {
            "The document store restarted: close this window and open it again".into()
        }
    }
}

impl Agents {
    fn new(ui: &mut Ui<Msg>, cx: &Context<Msg>) -> Agents {
        let mut a = Agents {
            client: Client::from_startup(),
            list: WidgetId::NONE,
            name: WidgetId::NONE,
            what: WidgetId::NONE,
            title: WidgetId::NONE,
            text: WidgetId::NONE,
            again: WidgetId::NONE,
            end: WidgetId::NONE,
            status: WidgetId::NONE,
            agents: Vec::new(),
            names: Vec::new(),
            shown: None,
        };
        ui.build(|b| {
            b.column().fill().children(|b| {
                b.row().fill().align_items(Align::Stretch).children(|b| {
                    b.column()
                        .width(280)
                        .style(PanelStyle::Sidebar)
                        .children(|b| {
                            b.row().insets(Insets::new(16, 12, 10, 8)).children(|b| {
                                b.heading("Your agents").fill();
                            });
                            b.list(Rows(Vec::new()))
                                .fill()
                                .transparent()
                                .on_select(Msg::Pick)
                                .bind(&mut a.list);
                            b.column()
                                .insets(Insets::new(12, 8, 12, 12))
                                .spacing(8)
                                .children(|b| {
                                    b.label("New agent, for one document").small().dim();
                                    b.text_field("")
                                        .placeholder("Name")
                                        .on_submit(Msg::Give)
                                        .bind(&mut a.name);
                                    b.dropdown(&[""], 0).bind(&mut a.what);
                                    b.button("Give and start")
                                        .icon(Icon::Play)
                                        .primary()
                                        .on_click(Msg::Give)
                                        .tooltip("It may read this document and propose (Ctrl+Enter)");
                                });
                        });
                    b.column()
                        .fill()
                        .insets(Insets::new(20, 14, 20, 12))
                        .spacing(8)
                        .children(|b| {
                            b.title("Agent grants").bind(&mut a.title);
                            b.text_area("").read_only(true).fill().bind(&mut a.text);
                            b.row().spacing(8).children(|b| {
                                b.spacer().fill();
                                b.button("End its grant")
                                    .destructive()
                                    .on_click(Msg::End)
                                    .tooltip("It can do nothing more; what it proposed is withdrawn (Ctrl+D)")
                                    .bind(&mut a.end);
                                b.button("Start again")
                                    .icon(Icon::Play)
                                    .on_click(Msg::Again)
                                    .tooltip("Runs it once more with the same grant (Ctrl+R)")
                                    .bind(&mut a.again);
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
            Key::Enter if m.ctrl => Some(Msg::Give),
            Key::Char('r') if m.ctrl => Some(Msg::Again),
            Key::Char('d') if m.ctrl => Some(Msg::End),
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
        a.documents(ui);
        a.reload(ui);
        ui.focus(a.name);
        a
    }

    fn say(&self, ui: &mut Ui<Msg>, s: &str) {
        ui.set_text(self.status, s);
    }

    fn documents(&mut self, ui: &mut Ui<Msg>) {
        if let Some(Ok(Reply::Listing(v))) = self.client.as_mut().map(|c| c.call(&Request::List)) {
            self.names = v.into_iter().filter(|e| !e.trashed).collect();
        }
        let shown: Vec<String> = self
            .names
            .iter()
            .map(|e| format!("{} (object {})", review::visible(&e.name), e.id))
            .collect();
        let items: Vec<&str> = shown.iter().map(String::as_str).collect();
        ui.set_items(self.what, &items);
    }

    fn reload(&mut self, ui: &mut Ui<Msg>) {
        if let Some(Ok(v)) = self.client.as_mut().map(|c| c.agents()) {
            self.agents = v;
        }
        let rows: Vec<String> = self
            .agents
            .iter()
            .map(|a| {
                let state = if a.ended { " \u{b7} ended" } else { "" };
                format!("{}{state}", review::visible(&a.name))
            })
            .collect();
        let n = rows.len();
        if let Some(l) = ui.list_model_mut::<Rows>(self.list) {
            l.0 = rows;
        }
        ui.list_rows_changed(self.list, 0..n);
        let at = self.agents.iter().position(|a| Some(a.agent) == self.shown);
        ui.set_selected(self.list, at);
        self.show(ui, at);
    }

    fn show(&mut self, ui: &mut Ui<Msg>, at: Option<usize>) {
        let a = at.and_then(|i| self.agents.get(i));
        self.shown = a.map(|a| a.agent);
        let live = a.is_some_and(|a| !a.ended);
        let (title, text) = match a {
            None => (
                "Agent grants".into(),
                "An agent is a program that works on a document you give it. It reads that \
                 document and nothing else. What it wants to change, or to send, waits in \
                 Approvals until a person decides."
                    .into(),
            ),
            Some(a) => {
                let mut t = String::from(if a.ended {
                    "Its grant has ended.\n\nIt had:\n"
                } else {
                    "It may:\n"
                });
                for (id, propose) in &a.objects {
                    let name = self.names.iter().find(|e| e.id == *id);
                    let name = name.map_or_else(String::new, |e| review::visible(&e.name));
                    let may = if *propose {
                        "read and propose changes of"
                    } else {
                        "read"
                    };
                    t.push_str(&format!(
                        "\u{2022} {may} \u{201c}{name}\u{201d} (object {id})\n"
                    ));
                }
                (review::visible(&a.name), t)
            }
        };
        ui.set_text(self.title, &title);
        ui.set_text(self.text, &text);
        ui.set_enabled(self.end, live);
        ui.set_enabled(self.again, live);
    }

    fn give(&mut self, ui: &mut Ui<Msg>) {
        let name = String::from(ui.text(self.name).trim());
        let doc = ui.selected(self.what).and_then(|i| self.names.get(i));
        let (Some(id), Some(c)) = (doc.map(|e| e.id), self.client.as_mut()) else {
            return;
        };
        match c.grant_agent(&name, &[(id, true)]) {
            Ok(agent) => {
                println!("agents: {agent} \"{name}\" may work on object {id}");
                self.shown = Some(agent);
                ui.set_text(self.name, "");
                self.reload(ui);
                self.start(ui);
            }
            Err(f) => {
                println!("agents: grant refused: {f:?}");
                self.say(ui, &describe(f));
            }
        }
    }

    /// Starts the program with an agent's channel and nothing else of this app's.
    fn start(&mut self, ui: &mut Ui<Msg>) {
        let (Some(agent), Some(c)) = (self.shown, self.client.as_mut()) else {
            return;
        };
        let h = match c.delegate_agent(agent) {
            Ok(h) => h,
            Err(f) => return self.say(ui, &describe(f)),
        };
        match Command::new(PROGRAM).handle(h).spawn() {
            Ok(p) => {
                println!("agents: started {agent} (pid {})", p.pid());
                self.say(ui, "Started: what it proposes waits in Approvals");
            }
            Err(e) => self.say(ui, &format!("Cannot start {PROGRAM} ({e:?})")),
        }
    }

    fn end(&mut self, ui: &mut Ui<Msg>) {
        let (Some(agent), Some(c)) = (self.shown, self.client.as_mut()) else {
            return;
        };
        let said = match c.end_agent(agent) {
            Ok(()) => {
                println!("agents: ended {agent}");
                "Ended: what it had proposed is withdrawn".into()
            }
            Err(f) => describe(f),
        };
        self.reload(ui);
        self.say(ui, &said);
    }
}

impl App for Agents {
    type Msg = Msg;
    fn update(&mut self, ui: &mut Ui<Msg>, msg: Msg) {
        match msg {
            Msg::Pick(i) => self.show(ui, Some(i)),
            Msg::Give => self.give(ui),
            Msg::Again => self.start(ui),
            Msg::End => self.end(ui),
            Msg::Service(o) if o & signals::PEER_CLOSED != 0 => self.say(
                ui,
                "The document store went away: close this window and open it again",
            ),
            Msg::Service(_) => {
                if let Some(c) = self.client.as_mut() {
                    c.take_changes();
                }
            }
        }
    }
}

fn main() -> i32 {
    vibe_app::run(
        WindowOptions::new("Agent grants", 860, 540)
            .min_size(660, 420)
            .app("Agent grants", Icon::Eye),
        Agents::new,
    )
}
