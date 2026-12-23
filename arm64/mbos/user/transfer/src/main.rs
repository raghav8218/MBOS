//! transfer: "Transfer" in the launcher (ADR-0032). Takes what this person may read out of
//! this installation as one file, and brings such a file in.
//!
//! Export writes a bundle to `/data/home/Exports`: every document this person may read, or
//! one and what it leads to, with history, links, types and baselines. Import first shows
//! what would happen, document by document (`mbos_model::review::import`): conflicts and
//! what stays out come first. It then does exactly that, all or nothing; when anything
//! else changed meanwhile the service refuses and the plan is shown again.
//!
//! The seal shown at both ends is the bundle's SHA-256: compared by the persons, it tells
//! that the file is the one that left. What the file says about its authors is its claim.
//!
//! Keyboard: arrows in the list, Ctrl+E export, Ctrl+Enter import.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use mbos_client::model::proto::{Entry, PlanItem, Reply, Request};
use mbos_client::model::{Error as ModelError, MAX_NAME, bundle, review};
use mbos_client::{Client, Failure};
use vibe_app::{Context, WindowOptions};
use vibe_rt::abi::signals;
use vibe_rt::time::DateTime;
use vibe_rt::{fs, println};
use vibe_ui::*;

vibe_rt::entry!(main);

const EXPORTS: &str = "/data/home/Exports";
const SUFFIX: &str = ".bundle";
const EVERYTHING: &str = "Everything I can read";

#[derive(Clone, Debug)]
enum Msg {
    Pick(usize),
    Export,
    Import,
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

struct Transfer {
    client: Option<Client>,
    list: WidgetId,
    what: WidgetId,
    title: WidgetId,
    meta: WidgetId,
    text: WidgetId,
    import: WidgetId,
    status: WidgetId,
    files: Vec<String>,
    names: Vec<Entry>,
    /// The file whose plan is shown, and the token that carries it out.
    planned: Option<(String, [u8; 32])>,
}

fn describe(f: Failure) -> String {
    match f {
        Failure::Service(ModelError::Denied) => "Not allowed".into(),
        Failure::Service(ModelError::Malformed) => {
            "Not a complete bundle, or one that was changed: nothing was imported".into()
        }
        Failure::Service(ModelError::Conflict) => {
            "Something changed after this was shown: read it again, then import".into()
        }
        Failure::Service(ModelError::Exhausted) => {
            "Too large: a bundle holds up to 8 MiB, and the document store has a limit".into()
        }
        Failure::Service(e) => format!("Not accepted ({e:?})"),
        Failure::Proposed(_) | Failure::Protocol => "Unexpected answer".into(),
        Failure::Transport(_) => {
            "The document store restarted: close this window and open it again".into()
        }
    }
}

/// The first 16 digits, in fours: enough to compare by eye.
fn short(seal: &[u8; 32]) -> String {
    let hex: Vec<String> = seal[..8]
        .chunks(2)
        .map(|b| format!("{:02x}{:02x}", b[0], b[1]))
        .collect();
    hex.join(" ")
}

fn time(ns: u64) -> String {
    if ns == 0 {
        return "at an unknown time".into();
    }
    let d = DateTime::from_unix_ns(ns);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02} UTC",
        d.year, d.month, d.day, d.hour, d.minute
    )
}

/// A new file in [`EXPORTS`], never an existing one.
fn new_path() -> String {
    let stamp = DateTime::now_utc()
        .map(|t| {
            format!(
                "-{:04}-{:02}-{:02}-{:02}{:02}{:02}",
                t.year, t.month, t.day, t.hour, t.minute, t.second
            )
        })
        .unwrap_or_default();
    let mut path = format!("{EXPORTS}/MBOS-export{stamp}{SUFFIX}");
    let mut n = 2;
    while fs::exists(&path) {
        path = format!("{EXPORTS}/MBOS-export{stamp}-{n}{SUFFIX}");
        n += 1;
    }
    path
}

impl Transfer {
    fn new(ui: &mut Ui<Msg>, cx: &Context<Msg>) -> Transfer {
        let mut t = Transfer {
            client: Client::from_startup(),
            list: WidgetId::NONE,
            what: WidgetId::NONE,
            title: WidgetId::NONE,
            meta: WidgetId::NONE,
            text: WidgetId::NONE,
            import: WidgetId::NONE,
            status: WidgetId::NONE,
            files: Vec::new(),
            names: Vec::new(),
            planned: None,
        };
        ui.build(|b| {
            b.column().fill().children(|b| {
                b.row().fill().align_items(Align::Stretch).children(|b| {
                    b.column()
                        .width(300)
                        .style(PanelStyle::Sidebar)
                        .children(|b| {
                            b.row().insets(Insets::new(16, 12, 10, 8)).children(|b| {
                                b.heading("Bundles in Exports").fill();
                            });
                            b.list(Rows(Vec::new()))
                                .fill()
                                .transparent()
                                .on_select(Msg::Pick)
                                .bind(&mut t.list);
                            b.column()
                                .insets(Insets::new(12, 8, 12, 12))
                                .spacing(8)
                                .children(|b| {
                                    b.dropdown(&[EVERYTHING], 0).bind(&mut t.what);
                                    b.button("Export")
                                        .icon(Icon::Upload)
                                        .on_click(Msg::Export)
                                        .tooltip("Write it to a new file in Exports (Ctrl+E)");
                                });
                        });
                    b.column()
                        .fill()
                        .insets(Insets::new(20, 14, 20, 12))
                        .spacing(8)
                        .children(|b| {
                            b.title("Choose a bundle").bind(&mut t.title);
                            b.caption(
                                "What importing it would do is shown before anything changes.",
                            )
                            .bind(&mut t.meta);
                            b.text_area("").read_only(true).fill().bind(&mut t.text);
                            b.row().spacing(8).children(|b| {
                                b.spacer().fill();
                                b.button("Import")
                                    .icon(Icon::Download)
                                    .primary()
                                    .on_click(Msg::Import)
                                    .tooltip("Do exactly what is shown (Ctrl+Enter)")
                                    .bind(&mut t.import);
                            });
                        });
                });
                b.row()
                    .insets(Insets::new(16, 6, 16, 6))
                    .style(PanelStyle::StatusBar)
                    .children(|b| {
                        b.label("").small().dim().fill().bind(&mut t.status);
                    });
            });
        });
        ui.on_key(|key, m, _| match key {
            Key::Enter if m.ctrl => Some(Msg::Import),
            Key::Char('e') if m.ctrl => Some(Msg::Export),
            _ => None,
        });
        ui.set_enabled(t.import, false);
        match &t.client {
            Some(c) => {
                let _ = cx.watch(c.handle(), signals::READABLE, Msg::Service);
                let _ = cx.watch_once(c.handle(), signals::PEER_CLOSED, Msg::Service);
            }
            None => t.say(
                ui,
                "This app was started without access to the document store.",
            ),
        }
        t.reload(ui);
        ui.focus(t.list);
        t
    }

    fn say(&self, ui: &mut Ui<Msg>, s: &str) {
        ui.set_text(self.status, s);
    }

    /// Reads the files and the documents that can be exported; nothing is chosen.
    fn reload(&mut self, ui: &mut Ui<Msg>) {
        self.files = match fs::read_dir(EXPORTS) {
            Ok(d) => d
                .filter_map(|e| e.ok())
                .map(|e| e.name)
                .filter(|n| n.ends_with(SUFFIX))
                .collect(),
            Err(_) => Vec::new(),
        };
        self.files.sort_by(|a, b| b.cmp(a));
        let rows: Vec<String> = self.files.iter().map(|f| review::visible(f)).collect();
        let n = rows.len();
        if let Some(l) = ui.list_model_mut::<Rows>(self.list) {
            l.0 = rows;
        }
        ui.list_rows_changed(self.list, 0..n);
        ui.set_selected(self.list, None);
        if let Some(Ok(Reply::Listing(v))) = self.client.as_mut().map(|c| c.call(&Request::List)) {
            self.names = v;
        }
        let shown: Vec<String> = self
            .names
            .iter()
            .map(|e| {
                format!(
                    "{} (object {}) and what it uses",
                    review::visible(&e.name),
                    e.id
                )
            })
            .collect();
        let mut items = alloc::vec![EVERYTHING];
        items.extend(shown.iter().map(String::as_str));
        ui.set_items(self.what, &items);
    }

    fn export(&mut self, ui: &mut Ui<Msg>) {
        let chosen: Vec<u64> = ui
            .selected(self.what)
            .and_then(|i| self.names.get(i.checked_sub(1)?))
            .map(|e| e.id)
            .into_iter()
            .collect();
        let Some(c) = self.client.as_mut() else {
            return;
        };
        let said = match c.export(&chosen) {
            Ok(b) => {
                let path = new_path();
                // Whole or not at all, and on the disk before it is reported.
                match fs::write_atomic(&path, &b) {
                    Ok(()) => {
                        println!("transfer: exported {} bytes to {path}", b.len());
                        format!(
                            "Exported to {path} \u{b7} seal {}",
                            short(&bundle::seal(&b))
                        )
                    }
                    Err(e) => format!("Cannot write {path} ({e:?})"),
                }
            }
            Err(f) => {
                println!("transfer: export refused: {f:?}");
                describe(f)
            }
        };
        self.reload(ui);
        self.show(ui, None);
        self.say(ui, &said);
    }

    /// Shows what importing file `at` would do.
    fn show(&mut self, ui: &mut Ui<Msg>, at: Option<usize>) {
        self.planned = None;
        ui.set_enabled(self.import, false);
        ui.set_text(self.text, "");
        let Some(file) = at.and_then(|i| self.files.get(i)).cloned() else {
            ui.set_text(self.title, "Choose a bundle");
            ui.set_text(
                self.meta,
                "What importing it would do is shown before anything changes.",
            );
            return;
        };
        ui.set_text(self.title, &review::visible(&file));
        ui.set_text(self.meta, "");
        let path = format!("{EXPORTS}/{file}");
        // Sized first: a file larger than any bundle is never loaded.
        let bytes = fs::metadata(&path)
            .ok()
            .filter(|m| m.len() <= bundle::MAX_BUNDLE as u64 && m.len() > 0)
            .and_then(|_| fs::read(&path).ok());
        let plan = match (bytes, self.client.as_mut()) {
            (Some(b), Some(c)) => c.plan_import(&b),
            _ => Err(Failure::Service(ModelError::Malformed)),
        };
        match plan {
            Ok(Reply::Plan {
                token,
                by,
                time: at,
                seal,
                items,
                ..
            }) => {
                let acts = |i: &&PlanItem| i.verdict.acts();
                let n = items.iter().filter(acts).count();
                println!("transfer: plan of {file}: {} lines, {n} to do", items.len());
                ui.set_text(
                    self.meta,
                    &format!(
                        "Says it is from {}, {} \u{b7} seal {}",
                        review::visible(&by),
                        time(at),
                        short(&seal)
                    ),
                );
                ui.set_text(self.text, &review::import(&items));
                ui.set_enabled(self.import, n > 0);
                if n > 0 {
                    self.planned = Some((file, token));
                }
                self.say(ui, "");
            }
            Ok(_) => self.say(ui, "Unexpected answer"),
            Err(f) => {
                println!("transfer: {file} refused: {f:?}");
                self.say(ui, &describe(f));
            }
        }
    }

    fn import(&mut self, ui: &mut Ui<Msg>) {
        let Some((file, token)) = self.planned.clone() else {
            return;
        };
        let Some(c) = self.client.as_mut() else {
            return;
        };
        // Where it came from, as for any imported file.
        let mut source = format!("import:{file}");
        while source.len() > MAX_NAME {
            source.pop();
        }
        let done = c.note(&source, "").and_then(|()| c.import(token));
        let said = match done {
            Ok(()) => {
                println!("transfer: imported {file}");
                format!("Imported {file}")
            }
            Err(f) => {
                println!("transfer: import refused: {f:?}");
                describe(f)
            }
        };
        // As it stands now: after an import, nothing is left to do.
        let at = self.files.iter().position(|f| *f == file);
        self.show(ui, at);
        self.say(ui, &said);
    }
}

impl App for Transfer {
    type Msg = Msg;
    fn update(&mut self, ui: &mut Ui<Msg>, msg: Msg) {
        match msg {
            Msg::Pick(i) => self.show(ui, Some(i)),
            Msg::Export => self.export(ui),
            Msg::Import => self.import(ui),
            Msg::Service(o) if o & signals::PEER_CLOSED != 0 => self.say(
                ui,
                "The document store went away: close this window and open it again",
            ),
            Msg::Service(_) => {
                // The plan shown is refused by the service if this touched it.
                if let Some(c) = self.client.as_mut() {
                    c.take_changes();
                }
            }
        }
    }
}

fn main() -> i32 {
    vibe_app::run(
        WindowOptions::new("Transfer", 900, 560)
            .min_size(680, 420)
            .app("Transfer", Icon::Upload),
        Transfer::new,
    )
}
