//! baselines: named, exact configurations of a person's documents (ADR-0029), opened from
//! Documents (Ctrl+H) with a delegated channel of the same person.
//!
//! The left side lists the baselines this person may see and makes a new one from the
//! current state. The right side shows the selected one, **read-only**: either its contents
//! (each document as it was frozen: text, fields, and where its links led then) or what
//! differs from it to now or to another baseline. Restoring gives the chosen document, or
//! everything that changed, a new revision repeating the frozen one, after showing what the
//! change can affect; nothing in the history is removed, and either all chosen documents
//! are restored or none.
//!
//! Everything shown comes from the service, which leaves out what this person may not read.
//! A baseline that can no longer be read is said so; the present is never shown in its place.
//!
//! Keyboard: Ctrl+N new baseline name, Enter there creates it, Ctrl+L what to compare with,
//! Ctrl+R restore the document selected, Ctrl+Shift+R everything that changed.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use mbos_client::model::baseline::{Difference, Kind, MAX_RESTORE, Part};
use mbos_client::model::proto::{BaselineInfo, BaselineObject, Entry, Reply, Request};
use mbos_client::model::store::valid_name;
use mbos_client::model::{Error as ModelError, review};
use mbos_client::{Client, Failure};
use vibe_app::dialogs::{DialogMsg, Dialogs, MessageBox};
use vibe_app::{Context, WindowOptions};
use vibe_rt::abi::signals;
use vibe_rt::println;
use vibe_rt::time::DateTime;
use vibe_ui::*;

vibe_rt::entry!(main);

#[derive(Clone, Debug)]
enum Msg {
    Edited,
    Create,
    Pick(usize),
    Against(usize),
    Item(usize),
    Restore,
    RestoreAll,
    Answer(Option<usize>),
    FocusName,
    FocusAgainst,
    Service(u32),
    Dialog(DialogMsg),
}

impl From<DialogMsg> for Msg {
    fn from(m: DialogMsg) -> Msg {
        Msg::Dialog(m)
    }
}

/// Rows of text.
struct Rows(Vec<String>);

impl ListModel for Rows {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn row<'a>(&'a self, i: usize, row: &mut Row<'a>) {
        row.cell(&self.0[i]);
    }
}

struct Baselines {
    client: Option<Client>,
    dialogs: Dialogs<Msg>,
    list: WidgetId,
    name: WidgetId,
    reason: WidgetId,
    shared: WidgetId,
    title: WidgetId,
    meta: WidgetId,
    against: WidgetId,
    items: WidgetId,
    text: WidgetId,
    restore: WidgetId,
    restore_all: WidgetId,
    status: WidgetId,
    baselines: Vec<BaselineInfo>,
    /// The baseline shown.
    shown: Option<BaselineInfo>,
    /// What the dropdown offers after "Its contents": 0 (now) and the other baselines.
    sides: Vec<u64>,
    /// None: the contents; Some(0): compared with now; Some(id): with that baseline.
    to: Option<u64>,
    held: Vec<BaselineObject>,
    changes: Vec<Difference>,
    /// Current names, for links and impact.
    names: Vec<Entry>,
    /// What a confirmed restore changes: `(object, base)`.
    pending: Vec<(u64, u64)>,
}

fn when(ns: u64) -> String {
    if ns == 0 {
        return "at an unknown time".into();
    }
    let d = DateTime::from_unix_ns(ns);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        d.year, d.month, d.day, d.hour, d.minute, d.second
    )
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn describe(f: Failure) -> String {
    match f {
        Failure::Service(ModelError::Denied) => "Not allowed, or no longer there".into(),
        Failure::Service(ModelError::Conflict) => {
            "A document changed meanwhile, or your proposal on it waits in Approvals: look again and retry".into()
        }
        Failure::Service(ModelError::Exhausted) => "No room for this".into(),
        Failure::Service(ModelError::Unavailable) => "The document store is unavailable".into(),
        Failure::Service(e) => format!("Not accepted ({e:?})"),
        Failure::Proposed(_) => "Waiting for another person's approval".into(),
        Failure::Transport(_) | Failure::Protocol => {
            "The document store restarted: close this window and open it again".into()
        }
    }
}

/// "text, name, 2 fields": what of an object differs.
fn summary(d: &Difference) -> String {
    let mut said: Vec<String> = Vec::new();
    let (mut fields, mut moved) = (0, 0);
    for p in &d.parts {
        match p {
            Part::Text => said.push("text".into()),
            Part::File => said.push("file".into()),
            Part::Type => said.push("type".into()),
            Part::Definition => said.push("definition".into()),
            Part::Name => said.push("name".into()),
            Part::Collection => said.push("collection".into()),
            Part::Link {
                before: Some(a),
                after: Some(b),
                ..
            } if (a.id, a.pinned) == (b.id, b.pinned) => moved += 1,
            Part::Field(_) | Part::Link { .. } => fields += 1,
        }
    }
    if fields > 0 {
        said.push(plural(fields, "field", "fields"));
    }
    if moved > 0 {
        said.push(plural(moved, "live link moved", "live links moved"));
    }
    if said.is_empty() {
        // A restore repeats the old content; what this person may not see is not told apart.
        return "nothing you can see differs".into();
    }
    said.join(", ")
}

impl Baselines {
    fn new(ui: &mut Ui<Msg>, cx: &Context<Msg>) -> Baselines {
        let mut a = Baselines {
            client: Client::from_startup(),
            dialogs: Dialogs::new(),
            list: WidgetId::NONE,
            name: WidgetId::NONE,
            reason: WidgetId::NONE,
            shared: WidgetId::NONE,
            title: WidgetId::NONE,
            meta: WidgetId::NONE,
            against: WidgetId::NONE,
            items: WidgetId::NONE,
            text: WidgetId::NONE,
            restore: WidgetId::NONE,
            restore_all: WidgetId::NONE,
            status: WidgetId::NONE,
            baselines: Vec::new(),
            shown: None,
            sides: Vec::new(),
            to: None,
            held: Vec::new(),
            changes: Vec::new(),
            names: Vec::new(),
            pending: Vec::new(),
        };
        ui.build(|b| {
            b.column().fill().children(|b| {
                b.row().fill().align_items(Align::Stretch).children(|b| {
                    b.column()
                        .width(260)
                        .style(PanelStyle::Sidebar)
                        .children(|b| {
                            b.row().insets(Insets::new(16, 12, 10, 8)).children(|b| {
                                b.heading("Baselines").fill();
                            });
                            b.list(Rows(Vec::new()))
                                .fill()
                                .transparent()
                                .on_select(Msg::Pick)
                                .bind(&mut a.list);
                            b.separator();
                            b.column()
                                .insets(Insets::new(12, 8, 12, 10))
                                .spacing(6)
                                .children(|b| {
                                    b.label("New baseline of what is current").small().dim();
                                    b.text_field("")
                                        .placeholder("Name")
                                        .on_change(Msg::Edited)
                                        .on_submit(Msg::Create)
                                        .bind(&mut a.name);
                                    b.text_field("")
                                        .placeholder("Reason (optional)")
                                        .on_change(Msg::Edited)
                                        .on_submit(Msg::Create)
                                        .bind(&mut a.reason);
                                    b.checkbox("Other persons may see it", false)
                                        .tooltip("Each sees only the documents they may read")
                                        .bind(&mut a.shared);
                                    b.button("Create baseline")
                                        .icon(Icon::Plus)
                                        .on_click(Msg::Create);
                                });
                        });
                    b.column()
                        .fill()
                        .insets(Insets::new(20, 14, 20, 12))
                        .spacing(8)
                        .children(|b| {
                            b.title("No baseline selected").bind(&mut a.title);
                            b.caption("A baseline keeps every document you can read as it is now.")
                                .bind(&mut a.meta);
                            b.row().spacing(8).align_items(Align::Center).children(|b| {
                                b.label("Show").small().dim();
                                b.dropdown(&["Its contents"], 0)
                                    .fill()
                                    .on_select(Msg::Against)
                                    .bind(&mut a.against);
                            });
                            b.list(Rows(Vec::new()))
                                .fill()
                                .on_select(Msg::Item)
                                .bind(&mut a.items);
                            b.text_area("")
                                .read_only(true)
                                .height(190)
                                .bind(&mut a.text);
                            b.row().spacing(8).children(|b| {
                                b.spacer().fill();
                                b.button("Restore this document\u{2026}")
                                    .icon(Icon::Refresh)
                                    .on_click(Msg::Restore)
                                    .tooltip("As a new revision (Ctrl+R)")
                                    .bind(&mut a.restore);
                                b.button("Restore everything changed\u{2026}")
                                    .on_click(Msg::RestoreAll)
                                    .tooltip("All of them or none (Ctrl+Shift+R)")
                                    .bind(&mut a.restore_all);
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
            Key::Char('n') if m.ctrl => Some(Msg::FocusName),
            Key::Char('l') if m.ctrl => Some(Msg::FocusAgainst),
            Key::Char('r' | 'R') if m.ctrl && m.shift => Some(Msg::RestoreAll),
            Key::Char('r') if m.ctrl => Some(Msg::Restore),
            _ => None,
        });
        match &a.client {
            Some(c) => {
                let _ = cx.watch(c.handle(), signals::READABLE, Msg::Service);
                let _ = cx.watch_once(c.handle(), signals::PEER_CLOSED, Msg::Service);
            }
            None => a.say(ui, "Open Baselines from Documents (Ctrl+H)."),
        }
        ui.focus(a.name);
        a.reload(ui, None);
        a
    }

    fn say(&self, ui: &mut Ui<Msg>, s: &str) {
        ui.set_text(self.status, s);
    }

    /// The result of a request, or its failure said in the status bar.
    fn ask<T>(
        &mut self,
        ui: &mut Ui<Msg>,
        f: impl FnOnce(&mut Client) -> Result<T, Failure>,
    ) -> Option<T> {
        match f(self.client.as_mut()?) {
            Ok(v) => Some(v),
            Err(e) => {
                println!("baselines: refused: {e:?}");
                self.say(ui, &describe(e));
                None
            }
        }
    }

    fn known(&self, id: u64) -> Option<String> {
        self.names
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.name.clone())
    }

    fn name_of(&self, id: u64) -> String {
        self.known(id).unwrap_or_else(|| format!("object {id}"))
    }

    fn set_rows(ui: &mut Ui<Msg>, list: WidgetId, rows: Vec<String>, at: Option<usize>) {
        let n = rows.len();
        if let Some(l) = ui.list_model_mut::<Rows>(list) {
            l.0 = rows;
        }
        ui.list_rows_changed(list, 0..n);
        ui.set_selected(list, at);
    }

    /// Reads the baselines and shows `select`, or the one shown, or the newest.
    fn reload(&mut self, ui: &mut Ui<Msg>, select: Option<u64>) {
        let Some(mut v) = self.ask(ui, |c| c.baselines()) else {
            return;
        };
        v.reverse();
        println!("baselines: {} listed", v.len());
        let want = select.or(self.shown.as_ref().map(|b| b.id));
        let at = want
            .and_then(|w| v.iter().position(|b| b.id == w))
            .or((!v.is_empty()).then_some(0));
        let rows = v.iter().map(|b| b.name.clone()).collect();
        self.baselines = v;
        Self::set_rows(ui, self.list, rows, at);
        match at {
            Some(i) => self.pick(ui, i),
            None => self.shown = None,
        }
        self.buttons(ui);
    }

    fn create(&mut self, ui: &mut Ui<Msg>) {
        let name = String::from(ui.text(self.name).trim());
        let reason = String::from(ui.text(self.reason).trim());
        if !valid_name(&name) || !(reason.is_empty() || valid_name(&reason)) {
            self.say(
                ui,
                "A baseline needs a name; name and reason are one line of at most 128 bytes.",
            );
            return ui.focus(self.name);
        }
        let shared = ui.checked(self.shared);
        let made = self.client.as_mut().map(|c| {
            if !reason.is_empty() {
                c.note("", &reason)?;
            }
            c.create_baseline(&name, shared)
        });
        match made {
            Some(Ok(id)) => {
                println!(
                    "baselines: created \"{name}\"{}",
                    if shared { ", shared" } else { "" }
                );
                ui.set_text(self.name, "");
                ui.set_text(self.reason, "");
                ui.set_checked(self.shared, false);
                self.to = None;
                self.reload(ui, Some(id));
                self.say(ui, &format!("Created \u{201c}{name}\u{201d}"));
            }
            Some(Err(Failure::Service(ModelError::Conflict))) => {
                self.say(ui, "You already have a baseline with this name.")
            }
            Some(Err(Failure::Service(ModelError::Exhausted))) => {
                self.say(ui, "No room for another baseline (64 per person).")
            }
            Some(Err(f)) => self.say(ui, &describe(f)),
            None => {}
        }
    }

    fn pick(&mut self, ui: &mut Ui<Msg>, i: usize) {
        let Some(b) = self.baselines.get(i).cloned() else {
            return;
        };
        ui.set_text(self.title, &b.name);
        let mut meta = format!(
            "Read-only \u{b7} as of {} \u{b7} {}",
            when(b.time),
            plural(b.objects as usize, "document", "documents")
        );
        if !b.maker.is_empty() {
            meta.push_str(&format!(" \u{b7} by {}", b.maker));
        }
        if b.shared {
            meta.push_str(" \u{b7} others may see it");
        }
        if let Some(p) = &b.past {
            meta.push_str(&format!(
                " \u{b7} imported, made by {}",
                review::visible(&p.author)
            ));
            if !p.reason.is_empty() {
                meta.push_str(&format!(": {}", review::visible(&p.reason)));
            }
        }
        if !b.reason.is_empty() {
            meta.push_str(&format!(" \u{b7} {}", b.reason));
        }
        ui.set_text(self.meta, &meta);
        // Compared with: now, and every other baseline.
        self.sides = core::iter::once(0)
            .chain(self.baselines.iter().map(|o| o.id).filter(|&o| o != b.id))
            .collect();
        let mut labels = alloc::vec![String::from("Its contents")];
        labels.extend(self.sides.iter().map(
            |&s| match self.baselines.iter().find(|o| o.id == s) {
                Some(o) => format!("What differs in \u{201c}{}\u{201d}", o.name),
                None => "What differs now".into(),
            },
        ));
        let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
        ui.set_items(self.against, &refs);
        self.shown = Some(b);
        let at = self
            .to
            .and_then(|t| self.sides.iter().position(|&s| s == t))
            .map_or(0, |i| i + 1);
        ui.set_selected(self.against, Some(at));
        self.show(ui, at);
    }

    /// Fills the list with the contents (`at` 0) or a comparison.
    fn show(&mut self, ui: &mut Ui<Msg>, at: usize) {
        let Some(b) = self.shown.clone() else { return };
        self.to = at.checked_sub(1).and_then(|i| self.sides.get(i).copied());
        (self.held, self.changes) = (Vec::new(), Vec::new());
        ui.set_text(self.text, "");
        if let Some(Reply::Listing(v)) = self.ask(ui, |c| c.call(&Request::List)) {
            self.names = v;
        }
        // Both views need it: the bases a restore starts from.
        let Some(held) = self.ask(ui, |c| c.open_baseline(b.id)) else {
            Self::set_rows(ui, self.items, Vec::new(), None);
            return self.buttons(ui);
        };
        self.held = held;
        let rows: Vec<String> = match self.to {
            None => {
                println!(
                    "baselines: contents of \"{}\": {} objects",
                    b.name,
                    self.held.len()
                );
                self.held
                    .iter()
                    .map(|o| {
                        let now = if o.trashed {
                            ", now in the Trash".into()
                        } else if o.latest != o.rev {
                            format!(", now {}", o.latest)
                        } else {
                            String::new()
                        };
                        format!("{} \u{b7} revision {}{now}", o.name, o.rev)
                    })
                    .collect()
            }
            Some(to) => {
                let Some(v) = self.ask(ui, |c| c.compare_baselines(b.id, to)) else {
                    Self::set_rows(ui, self.items, Vec::new(), None);
                    return self.buttons(ui);
                };
                self.changes = v;
                let count = |k: Kind| self.changes.iter().filter(|d| d.kind == k).count();
                println!(
                    "baselines: compared \"{}\": {} added, {} removed, {} changed, {} follow",
                    b.name,
                    count(Kind::Added),
                    count(Kind::Removed),
                    count(Kind::Changed),
                    count(Kind::Follows)
                );
                self.changes
                    .iter()
                    .map(|d| {
                        let what = match d.kind {
                            Kind::Added => "not in this baseline".into(),
                            Kind::Removed => "only in this baseline".into(),
                            Kind::Changed => {
                                format!("revision {} to {}: {}", d.before, d.after, summary(d))
                            }
                            Kind::Follows => format!("unchanged; {}", summary(d)),
                        };
                        format!("{} \u{b7} {what}", d.name)
                    })
                    .collect()
            }
        };
        let at = (!rows.is_empty()).then_some(0);
        if at.is_none() {
            ui.set_text(self.text, "Nothing differs.");
        }
        Self::set_rows(ui, self.items, rows, at);
        if at.is_some() {
            self.item(ui, 0);
        }
        self.buttons(ui);
    }

    /// The object of list row `i`.
    fn object(&self, i: usize) -> Option<u64> {
        match self.to {
            None => self.held.get(i).map(|o| o.id),
            Some(_) => self.changes.get(i).map(|d| d.id),
        }
    }

    /// What revision `rev` of `id` holds: its text, or what file it is.
    fn content(&mut self, ui: &mut Ui<Msg>, id: u64, rev: u64) -> Option<String> {
        if rev == 0 {
            return Some(String::new());
        }
        let text = self.ask(ui, |c| c.read(id, rev))?.text;
        if text.is_empty()
            && let Some(Ok((_, b))) = self.client.as_mut().map(|c| c.read_bytes(id, rev))
        {
            return Some(format!("(a file of {} bytes)", b.len()));
        }
        Some(text)
    }

    fn item(&mut self, ui: &mut Ui<Msg>, i: usize) {
        let text = match self.to {
            None => self.frozen(ui, i),
            Some(_) => self.changed(ui, i),
        };
        ui.set_text(self.text, &text.unwrap_or_default());
        self.buttons(ui);
    }

    /// Object `i` of the baseline as it was: text, fields, links where they led.
    fn frozen(&mut self, ui: &mut Ui<Msg>, i: usize) -> Option<String> {
        let o = self.held.get(i)?.clone();
        let b = self.shown.as_ref()?.id;
        let (rev, name, links) = self.ask(ui, |c| c.as_of_baseline(b, o.id))?;
        let mut out = self.content(ui, o.id, rev)?;
        let (_, properties, _) = self.ask(ui, |c| c.properties(o.id, rev))?;
        out.push_str("\n\n");
        for (k, v) in &properties {
            match links.iter().find(|l| l.key == *k) {
                Some(l) => {
                    let to = if l.name.is_empty() {
                        self.name_of(l.id)
                    } else {
                        l.name.clone()
                    };
                    let how = match (l.pinned, l.rev) {
                        (true, r) => format!("pinned at revision {r}"),
                        (false, 0) => "live; not in this baseline".into(),
                        (false, r) => format!("live; revision {r} then"),
                    };
                    out.push_str(&format!("{k} -> {to} ({how})\n"));
                }
                None => out.push_str(&format!(
                    "{k} = {}\n",
                    review::value(v, &|id| self.known(id))
                )),
            }
        }
        println!(
            "baselines: showing \"{name}\" revision {rev}: {} links",
            links.len()
        );
        Some(out)
    }

    /// Everything that differs in change `i`.
    fn changed(&mut self, ui: &mut Ui<Msg>, i: usize) -> Option<String> {
        let d = self.changes.get(i)?.clone();
        let mut out = String::new();
        match d.kind {
            Kind::Added => out.push_str("Not in this baseline.\n\n"),
            Kind::Removed => out.push_str("In this baseline, not there any more.\n\n"),
            Kind::Changed => {}
            Kind::Follows => {
                out.push_str("The document itself is the same; what it links to moved.\n\n")
            }
        }
        if d.kind == Kind::Changed || d.kind == Kind::Follows {
            let (_, before, _) = self.ask(ui, |c| c.properties(d.id, d.before))?;
            let (_, after, _) = self.ask(ui, |c| c.properties(d.id, d.after))?;
            for l in review::fields(&d.parts, &before, &after, &|id| self.known(id)) {
                out.push_str(&l);
                out.push('\n');
            }
            for (p, what) in [
                (Part::Type, "its type"),
                (Part::Definition, "what it defines"),
                (Part::Name, "its name"),
                (Part::Collection, "its collection"),
            ] {
                if d.parts.contains(&p) {
                    out.push_str(&format!("Also changed: {what}\n"));
                }
            }
        }
        if d.kind != Kind::Follows {
            let old = self.content(ui, d.id, d.before)?;
            let new = self.content(ui, d.id, d.after)?;
            if old != new {
                out.push('\n');
                out.push_str(&review::text(&old, &new));
            }
        }
        if out.is_empty() {
            out.push_str("Nothing you can see differs.");
        }
        println!("baselines: difference of \"{}\": {}", d.name, summary(&d));
        Some(out)
    }

    /// What a restore of the frozen object would change now.
    fn restorable(o: &BaselineObject) -> bool {
        o.trashed || !o.same
    }

    fn buttons(&mut self, ui: &mut Ui<Msg>) {
        let one = ui
            .selected(self.items)
            .and_then(|i| self.object(i))
            .and_then(|id| self.held.iter().find(|o| o.id == id))
            .is_some_and(Self::restorable);
        ui.set_enabled(self.restore, one);
        ui.set_enabled(self.restore_all, self.held.iter().any(Self::restorable));
    }

    /// Asks before restoring, naming what it changes and what that can affect.
    fn ask_restore(&mut self, ui: &mut Ui<Msg>, all: bool) {
        let one = ui.selected(self.items).and_then(|i| self.object(i));
        let chosen: Vec<BaselineObject> = self
            .held
            .iter()
            .filter(|o| Self::restorable(o) && (all || Some(o.id) == one))
            .cloned()
            .collect();
        if chosen.is_empty() {
            return self.say(ui, "Nothing to restore: it is as in the baseline.");
        }
        if chosen.len() > MAX_RESTORE {
            return self.say(
                ui,
                "More than 256 documents changed: restore them one by one.",
            );
        }
        let mut affected: Vec<(u64, usize)> = Vec::new();
        for o in &chosen {
            match self.client.as_mut().map(|c| c.impact(o.id)) {
                Some(Ok(v)) => affected.extend(v.iter().map(|i| (i.id, i.distance))),
                Some(Err(Failure::Service(ModelError::Exhausted))) => {
                    return self.say(
                        ui,
                        "It can affect more than 256 documents: restore fewer at a time.",
                    );
                }
                Some(Err(f)) => return self.say(ui, &describe(f)),
                None => return,
            }
        }
        affected.retain(|(id, _)| chosen.iter().all(|o| o.id != *id));
        affected.sort_unstable();
        affected.dedup_by_key(|a| a.0);
        let mut text = String::from(
            "A new revision repeats the one in the baseline; the revisions between stay in the history.\n",
        );
        for o in chosen.iter().take(6) {
            text.push_str(&format!(
                "\n\u{2022} {}: revision {} again",
                self.name_of(o.id),
                o.rev
            ));
        }
        if chosen.len() > 6 {
            text.push_str(&format!("\n\u{2022} and {} more", chosen.len() - 6));
        }
        if affected.is_empty() {
            text.push_str("\n\nNo other document follows them.");
        } else {
            text.push_str(&format!(
                "\n\nThis can affect {} through live links:",
                plural(affected.len(), "other document", "other documents")
            ));
            for (id, d) in affected.iter().take(6) {
                let steps = if *d == 1 {
                    "direct".into()
                } else {
                    format!("{d} steps")
                };
                text.push_str(&format!("\n\u{2022} {} ({steps})", self.name_of(*id)));
            }
            if affected.len() > 6 {
                text.push_str(&format!("\n\u{2022} and {} more", affected.len() - 6));
            }
        }
        println!(
            "baselines: confirm restore of {}: affects {}",
            chosen.len(),
            affected.len()
        );
        self.pending = chosen.iter().map(|o| (o.id, o.latest)).collect();
        let title = format!("Restore {}?", plural(chosen.len(), "document", "documents"));
        self.dialogs.message(
            ui,
            MessageBox::new(&title, &text)
                .icon(Icon::Refresh)
                .button("Restore")
                .cancel("Cancel"),
            Msg::Answer,
        );
    }

    fn run_restore(&mut self, ui: &mut Ui<Msg>) {
        let (Some(b), objects) = (self.shown.clone(), core::mem::take(&mut self.pending)) else {
            return;
        };
        let reason = String::from(ui.text(self.reason).trim());
        let done = self.client.as_mut().map(|c| {
            if valid_name(&reason) {
                c.note("", &reason)?;
            }
            c.restore_baseline(b.id, &objects)
        });
        let said = match done {
            Some(Ok(())) => {
                println!("baselines: restored {} from \"{}\"", objects.len(), b.name);
                ui.set_text(self.reason, "");
                format!(
                    "Restored {}",
                    plural(objects.len(), "document", "documents")
                )
            }
            Some(Err(f)) => {
                println!("baselines: restore refused: {f:?}");
                match f {
                    Failure::Service(ModelError::Denied) => "Nothing was restored: you may not change one of these documents, or it requires approval.".into(),
                    Failure::Service(ModelError::Malformed) => "Nothing was restored: one of these documents became, or stopped being, a type or an entity.".into(),
                    f => describe(f),
                }
            }
            None => return,
        };
        self.reload(ui, Some(b.id));
        self.say(ui, &said);
    }
}

impl App for Baselines {
    type Msg = Msg;
    fn update(&mut self, ui: &mut Ui<Msg>, msg: Msg) {
        match msg {
            Msg::Edited => {}
            Msg::Create => self.create(ui),
            Msg::Pick(i) => self.pick(ui, i),
            Msg::Against(i) => self.show(ui, i),
            Msg::Item(i) => self.item(ui, i),
            Msg::Restore => self.ask_restore(ui, false),
            Msg::RestoreAll => self.ask_restore(ui, true),
            Msg::Answer(Some(0)) => self.run_restore(ui),
            Msg::Answer(_) => self.pending.clear(),
            Msg::FocusName => ui.focus(self.name),
            Msg::FocusAgainst => ui.focus(self.against),
            Msg::Dialog(m) => self.dialogs.update(ui, m),
            Msg::Service(o) if o & signals::PEER_CLOSED != 0 => self.say(
                ui,
                "The document store went away: close this window and open it again",
            ),
            Msg::Service(_) => {
                let changed = self
                    .client
                    .as_mut()
                    .is_some_and(|c| !c.take_changes().is_empty());
                // Not under a question being answered: its bases are what was shown.
                if changed && self.pending.is_empty() {
                    self.reload(ui, None);
                }
            }
        }
    }
}

fn main() -> i32 {
    vibe_app::run(
        WindowOptions::new("Baselines", 860, 580)
            .min_size(640, 440)
            .app("Baselines", Icon::Clock),
        Baselines::new,
    )
}
