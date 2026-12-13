//! thread: the read-only Thread view of one model object (`thread --object ID`), opened from
//! Documents (Ctrl+G) with a delegated read-only channel (ADR-0025): it can read what
//! Documents reads and change nothing.
//!
//! The object is the focus, in the centre column; the documents it links to (its sources)
//! are drawn to its left, up to three steps away, and the documents that link to it (its
//! consumers) to its right. Live links are solid arrows; pinned links are dotted and say
//! which revision they keep; type and restored-from links are thin and grey. The thread is
//! bounded (boxes, steps, requests: lib.rs) and the bottom strip says which bound was reached
//! and whether columns are out of view. Clicking a box selects it; the strip then shows its
//! name, type, revision and last change (who, when, from where, why).
//!
//! Every name, revision and link comes from the service (`List`, `Trace`, `History`), which
//! shows only what the caller may read. The pure parts (building, bounds, layout, hit tests)
//! are in lib.rs and host-tested.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use mbos_client::model::Error as ModelError;
use mbos_client::model::proto::{Entry, Reply, Request as Req};
use mbos_client::model::semantic::Reference;
use mbos_client::model::trace::Relation;
use mbos_client::{Client, Failure};
use thread::{Cut, Fetch, Kind, Layout, Link, Placed, Thread, build, fit, hit, layout};
use vibe_app::{Context, WindowOptions};
use vibe_gfx::{Path, PointF, Rasterizer, Transform, measure};
use vibe_rt::println;
use vibe_rt::time::{DateTime, Instant};
use vibe_ui::*;

vibe_rt::entry!(main);

#[derive(Clone, Debug)]
enum Msg {
    Canvas(CanvasEvent),
    /// Task 4 wires these; they are shown, disabled, so the bar does not move later.
    Impact,
    Back,
}

/// Logical sizes of a box (scaled with `CanvasDraw::px` when drawn).
const BOX_W: i32 = 170;
const MIN_BOX_W: i32 = 96;
const BOX_H: i32 = 62;
/// Room around the drawing, for arrows that leave the outer columns and labels.
const MARGIN: i32 = 16;

struct View {
    client: Option<Client>,
    /// The service's listing: names, latest revisions, file or text.
    entries: Vec<Entry>,
    thread: Option<Thread>,
    /// The last layout drawn, in canvas pixels (for clicks).
    placed: Option<Layout>,
    selected: Option<u64>,
    /// The selection's last change, read once when it was selected.
    last_change: String,
    canvas: WidgetId,
    heading: WidgetId,
    bounds: WidgetId,
    selection: WidgetId,
    raster: Rasterizer,
    path: Path,
}

fn describe(f: Failure) -> String {
    match f {
        Failure::Service(ModelError::Denied) => "Not allowed for this app".into(),
        Failure::Service(ModelError::Unavailable) | Failure::Transport(_) => {
            "The store is unavailable".into()
        }
        Failure::Service(e) => format!("{e:?}"),
        Failure::Protocol => "Unexpected answer from the document store".into(),
        // Thread writes nothing.
        Failure::Proposed(_) => "Waiting for approval".into(),
    }
}

/// The service's edge as the core's link: `from`'s field points at `to`.
fn link(e: mbos_client::model::trace::Edge) -> Link {
    let (kind, label) = match e.relation {
        Relation::Property(key) => (Kind::Field, key),
        Relation::Schema => (Kind::Schema, String::from("type")),
        Relation::RestoredFrom => (Kind::RestoredFrom, String::from("restored from")),
    };
    Link {
        from: e.source.id,
        to: e.target.id,
        label,
        pinned: e.target.revision,
        kind,
    }
}

fn when(ns: u64) -> String {
    if ns == 0 {
        return String::from("no clock");
    }
    let d = DateTime::from_unix_ns(ns);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02} UTC",
        d.year, d.month, d.day, d.hour, d.minute
    )
}

/// `core` has no `sqrt` without `std`; a few Newton steps are plenty for pixel lengths.
fn sqrt(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    let mut r = if x > 1.0 { x / 2.0 } else { 1.0 };
    for _ in 0..12 {
        r = 0.5 * (r + x / r);
    }
    r
}

/// The longest `fit` of `text` that is at most `width` pixels wide in `role`.
fn fit_px(d: &CanvasDraw<'_>, role: TextRole, text: &str, width: i32) -> String {
    let st = role.style(d.theme, d.theme.colors.text);
    let mut n = text.chars().count();
    loop {
        let s = fit(text, n);
        if n == 0 || measure(&st, &s) as i32 <= width {
            return s;
        }
        n -= 1;
    }
}

impl View {
    fn new(
        ui: &mut Ui<Msg>,
        _cx: &Context<Msg>,
        client: Option<Client>,
        entries: Vec<Entry>,
        object: Option<u64>,
        problem: Option<String>,
    ) -> View {
        let mut v = View {
            client,
            entries,
            thread: None,
            placed: None,
            selected: None,
            last_change: String::new(),
            canvas: WidgetId::NONE,
            heading: WidgetId::NONE,
            bounds: WidgetId::NONE,
            selection: WidgetId::NONE,
            raster: Rasterizer::new(),
            path: Path::new(),
        };
        ui.build(|b| {
            b.column().fill().children(|b| {
                b.row()
                    .style(PanelStyle::Toolbar)
                    .insets(Insets::new(16, 10, 12, 10))
                    .spacing(8)
                    .align_items(Align::Center)
                    .children(|b| {
                        b.heading("Thread").fill().bind(&mut v.heading);
                        b.button("Impact").enabled(false).on_click(Msg::Impact);
                        b.button("Back")
                            .icon(Icon::ArrowLeft)
                            .enabled(false)
                            .on_click(Msg::Back);
                    });
                b.canvas(Color::TRANSPARENT)
                    .fill()
                    .on_event(Msg::Canvas)
                    .bind(&mut v.canvas);
                b.column()
                    .style(PanelStyle::StatusBar)
                    .insets(Insets::new(16, 6, 16, 8))
                    .spacing(2)
                    .children(|b| {
                        b.caption("").bind(&mut v.bounds);
                        b.label("").small().bind(&mut v.selection);
                    });
            });
        });
        match (object, problem) {
            (_, Some(p)) => ui.set_text(v.bounds, &p),
            (Some(id), None) => v.focus(ui, id),
            (None, None) => ui.set_text(v.bounds, "No document given (thread --object ID)"),
        }
        v
    }

    fn name(&self, id: u64) -> String {
        self.entries
            .iter()
            .find(|e| e.id == id)
            .map_or_else(|| format!("#{id}"), |e| e.name.clone())
    }

    /// The type of `id`: the name of the target of its type link, when drawn.
    fn type_name(&self, id: u64) -> Option<String> {
        let t = self.thread.as_ref()?;
        t.links
            .iter()
            .find(|l| l.kind == Kind::Schema && l.from == id && l.to != id)
            .map(|l| self.name(l.to))
    }

    /// Builds the thread around `id` and draws it.
    fn focus(&mut self, ui: &mut Ui<Msg>, id: u64) {
        let Some(client) = self.client.as_mut() else {
            return;
        };
        let mut failed = None;
        let mut fetch = |n: u64, incoming: bool| {
            if failed.is_some() {
                return Fetch::Links(Vec::new());
            }
            match client.trace(Reference { id: n, revision: 0 }, incoming) {
                Ok(edges) => Fetch::Links(edges.into_iter().map(link).collect()),
                Err(Failure::Service(ModelError::Exhausted)) => Fetch::TooMany,
                Err(f) => {
                    failed = Some(f);
                    Fetch::Links(Vec::new())
                }
            }
        };
        let names: Vec<(u64, String)> = self
            .entries
            .iter()
            .map(|e| (e.id, e.name.clone()))
            .collect();
        let name = |n: u64| {
            names
                .iter()
                .find(|(i, _)| *i == n)
                .map_or_else(|| format!("#{n}"), |(_, s)| s.clone())
        };
        let t = build(id, &name, &mut fetch);
        if let Some(f) = failed {
            println!("thread: object {} refused: {:?}", id, f);
            ui.set_text(self.bounds, &describe(f));
            return;
        }
        println!(
            "thread: focus {}: {} boxes, {} links, cuts {:?}",
            id,
            t.nodes.len(),
            t.links.len(),
            t.cuts
        );
        ui.set_text(self.heading, &format!("Thread: {}", self.name(id)));
        self.thread = Some(t);
        self.selected = None;
        self.last_change.clear();
        self.draw(ui);
    }

    /// What the bottom strip says about the bounds and hidden columns.
    fn bounds_text(&self) -> String {
        let (Some(t), Some(l)) = (&self.thread, &self.placed) else {
            return String::new();
        };
        let mut parts: Vec<String> = Vec::new();
        for c in &t.cuts {
            parts.push(String::from(match c {
                Cut::Depth => "Only 3 steps each way are shown",
                Cut::Boxes => "Only the first 48 documents are shown",
                Cut::Requests => "Stopped after 96 requests",
            }));
        }
        if t.nodes.iter().any(|n| n.too_many) {
            parts.push(String::from("Some documents have too many links to show"));
        }
        if t.links.iter().all(|k| k.from == k.to) {
            parts.push(String::from("No links"));
        } else if parts.is_empty() {
            parts.push(String::from(
                "Sources on the left, documents that use them on the right",
            ));
        }
        let mut s = parts.join(" \u{b7} ");
        if l.hidden_left {
            s = format!("\u{2039} more   {s}");
        }
        if l.hidden_right {
            s.push_str("   more \u{203a}");
        }
        s
    }

    fn selection_text(&self) -> String {
        let Some(id) = self.selected else {
            return String::from("Click a document to see what it is and when it last changed.");
        };
        let rev = self
            .entries
            .iter()
            .find(|e| e.id == id)
            .map_or(0, |e| e.rev);
        let kind = self
            .type_name(id)
            .unwrap_or_else(|| String::from("no type"));
        format!(
            "Selected: {} \u{b7} {} \u{b7} r{} \u{b7} {}",
            self.name(id),
            kind,
            rev,
            self.last_change
        )
    }

    /// One `History` request for the selection: who, when, from where and why.
    fn read_last_change(&mut self, id: u64) -> String {
        let Some(c) = self.client.as_mut() else {
            return String::new();
        };
        match c.call(&Req::History { id }) {
            Ok(Reply::History { revisions, .. }) => {
                let Some(r) = revisions.last() else {
                    return String::from("no history");
                };
                let who = if r.principal == mbos_client::model::SYSTEM {
                    String::from("system")
                } else {
                    format!("user {}", r.principal)
                };
                match &r.stamp {
                    None => format!("changed by {who}, time not recorded"),
                    Some(s) if s.reason.is_empty() => {
                        format!("changed by {who}, {}, from {}", when(s.time), s.source)
                    }
                    Some(s) => format!(
                        "changed by {who}, {}, from {}: \"{}\"",
                        when(s.time),
                        s.source,
                        s.reason
                    ),
                }
            }
            Ok(_) => describe(Failure::Protocol),
            Err(f) => describe(f),
        }
    }

    fn select(&mut self, ui: &mut Ui<Msg>, id: Option<u64>) {
        if id == self.selected {
            return;
        }
        self.selected = id;
        self.last_change = match id {
            Some(i) => self.read_last_change(i),
            None => String::new(),
        };
        if let Some(i) = id {
            println!("thread: selected {}", i);
        }
        self.draw(ui);
    }

    fn draw(&mut self, ui: &mut Ui<Msg>) {
        let Some(t) = self.thread.take() else { return };
        let start = Instant::now();
        let names: Vec<(u64, String)> = self
            .entries
            .iter()
            .map(|e| (e.id, e.name.clone()))
            .collect();
        let name = |n: u64| {
            names
                .iter()
                .find(|(i, _)| *i == n)
                .map_or_else(|| format!("#{n}"), |(_, s)| s.clone())
        };
        let labels: Vec<(u64, String, String, bool)> = t
            .nodes
            .iter()
            .map(|n| {
                let e = self.entries.iter().find(|e| e.id == n.id);
                let rev = e.map_or(0, |e| e.rev);
                let is_file = e.is_some_and(|e| e.is_file);
                let kind = t
                    .links
                    .iter()
                    .find(|l| l.kind == Kind::Schema && l.from == n.id && l.to != n.id)
                    .map(|l| name(l.to));
                let second = match kind {
                    Some(k) => format!("r{rev} \u{b7} {k}"),
                    None => format!("r{rev}"),
                };
                let third = if n.too_many {
                    String::from("too many links to show")
                } else if n.more > 0 {
                    format!("+{} more", n.more)
                } else {
                    String::new()
                };
                (n.id, second, third, is_file)
            })
            .collect();
        let selected = self.selected;
        let (raster, path) = (&mut self.raster, &mut self.path);
        let mut placed = None;
        ui.draw_canvas(self.canvas, |d| {
            let size = d.size();
            let col = d.theme.colors;
            d.canvas.clear(col.surface);
            let m = d.px(MARGIN);
            let mut l = layout(
                &t,
                &name,
                size.w - 2 * m,
                size.h - 2 * m,
                d.px(BOX_W),
                d.px(MIN_BOX_W),
                d.px(BOX_H),
            );
            for p in &mut l.boxes {
                p.rect.x += m;
                p.rect.y += m;
            }
            let rect = |id: u64| l.boxes.iter().find(|p| p.id == id).map(|p| p.rect);
            // Links under the boxes; labels after, above the lines.
            let mut tags: Vec<(f32, f32, String, Color)> = Vec::new();
            for k in &t.links {
                let (Some(src), Some(dst)) = (rect(k.to), rect(k.from)) else {
                    continue;
                };
                if k.from == k.to {
                    continue; // restored from an earlier revision of itself: in History
                }
                let (a, b) = ends(src, dst);
                let grey = k.kind != Kind::Field;
                let (w, c) = if grey {
                    (d.pxf(1.0), col.border_strong)
                } else if k.pinned != 0 {
                    (d.pxf(1.5), col.text_dim)
                } else {
                    (d.pxf(2.0), col.accent)
                };
                let dash = (k.pinned != 0 && !grey).then(|| (d.pxf(2.0), d.pxf(4.0)));
                line(&mut d.canvas, a, b, w, c, dash);
                let head = d.pxf(9.0);
                arrow(raster, path, &mut d.canvas, a, b, head, c);
                let text = if grey {
                    k.label.clone()
                } else if k.pinned != 0 {
                    format!("pinned r{}", k.pinned)
                } else {
                    k.label.clone()
                };
                let c = if grey { col.text_dim } else { col.text };
                let y = (a.y + b.y) / 2.0;
                // Keep the line and arrowhead visible when the boxes share a row.
                let y = if (a.y - b.y).abs() <= d.pxf(2.0) {
                    y - d.pxf(13.0)
                } else {
                    y
                };
                tags.push(((a.x + b.x) / 2.0, y, text, c));
            }
            let small = TextRole::Small.style(d.theme, col.text);
            for (x, y, text, c) in tags {
                let w = measure(&small, &text) as i32;
                let (x, y) = (x as i32 - w / 2, y as i32);
                d.canvas.fill_rounded_rect(
                    Rect::new(x - d.px(4), y - d.px(9), w + d.px(8), d.px(16)),
                    d.pxf(4.0),
                    col.surface.fade(235),
                );
                d.text(TextRole::Small, Point::new(x, y + d.px(3)), &text, c);
            }
            for p in &l.boxes {
                draw_box(
                    d,
                    p,
                    &name(p.id),
                    &labels,
                    p.id == t.focus,
                    selected == Some(p.id),
                );
            }
            placed = Some(l);
        });
        let l = placed.unwrap_or(Layout {
            boxes: Vec::new(),
            hidden_left: false,
            hidden_right: false,
        });
        let n = l.boxes.len();
        self.placed = Some(l);
        self.thread = Some(t);
        let ms = start.elapsed().as_nanos() / 1_000_000;
        println!("thread: drew {} boxes in {} ms", n, ms);
        let b = self.bounds_text();
        ui.set_text(self.bounds, &b);
        let s = self.selection_text();
        ui.set_text(self.selection, &s);
    }
}

/// Where an arrow from box `src` to box `dst` starts and ends: the facing sides, or the
/// right sides (bowing out) when both are in one column.
fn ends(src: thread::Rect, dst: thread::Rect) -> (PointF, PointF) {
    let my = |r: thread::Rect| (r.y + r.h / 2) as f32;
    if src.x + src.w <= dst.x {
        (
            PointF::new((src.x + src.w) as f32, my(src)),
            PointF::new(dst.x as f32, my(dst)),
        )
    } else if dst.x + dst.w <= src.x {
        (
            PointF::new(src.x as f32, my(src)),
            PointF::new((dst.x + dst.w) as f32, my(dst)),
        )
    } else if src.y < dst.y {
        let x = (src.x + src.w / 2) as f32;
        (
            PointF::new(x, (src.y + src.h) as f32),
            PointF::new(x, dst.y as f32),
        )
    } else {
        let x = (src.x + src.w / 2) as f32;
        (
            PointF::new(x, src.y as f32),
            PointF::new(x, (dst.y + dst.h) as f32),
        )
    }
}

/// A straight line, solid or with `(dash, gap)` pieces.
fn line(c: &mut Canvas<'_>, a: PointF, b: PointF, w: f32, color: Color, dash: Option<(f32, f32)>) {
    let Some((on, off)) = dash else {
        c.draw_line(a, b, w, color);
        return;
    };
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = sqrt(dx * dx + dy * dy);
    if len < 1.0 {
        return;
    }
    let (ux, uy) = (dx / len, dy / len);
    let mut s = 0.0;
    while s < len {
        let e = (s + on).min(len);
        c.draw_line(
            PointF::new(a.x + ux * s, a.y + uy * s),
            PointF::new(a.x + ux * e, a.y + uy * e),
            w,
            color,
        );
        s += on + off;
    }
}

/// A filled arrowhead at `b`, pointing from `a`.
fn arrow(
    r: &mut Rasterizer,
    p: &mut Path,
    c: &mut Canvas<'_>,
    a: PointF,
    b: PointF,
    size: f32,
    color: Color,
) {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = sqrt(dx * dx + dy * dy);
    if len < 1.0 {
        return;
    }
    let (ux, uy) = (dx / len, dy / len);
    let (bx, by) = (b.x - ux * size, b.y - uy * size);
    let (nx, ny) = (-uy * size * 0.45, ux * size * 0.45);
    p.clear();
    p.move_to(b.x, b.y)
        .line_to(bx + nx, by + ny)
        .line_to(bx - nx, by - ny)
        .close();
    r.fill_path(c, p, &Transform::IDENTITY, color);
}

/// One box: name, revision and type, a "file" tag, and the node's bound notes. The focus
/// has a thick border; the selection is outlined outside the box.
fn draw_box(
    d: &mut CanvasDraw<'_>,
    p: &Placed,
    name: &str,
    labels: &[(u64, String, String, bool)],
    focus: bool,
    selected: bool,
) {
    let col = d.theme.colors;
    let r = Rect::new(p.rect.x, p.rect.y, p.rect.w, p.rect.h);
    let radius = d.pxf(6.0);
    if selected {
        let o = d.px(4);
        d.canvas.stroke_rounded_rect(
            Rect::new(r.x - o, r.y - o, r.w + 2 * o, r.h + 2 * o),
            d.pxf(8.0),
            d.pxf(2.0),
            col.accent,
        );
    }
    d.canvas
        .fill_rounded_rect(r, radius, if focus { col.accent_soft } else { col.control });
    let (bw, bc) = if focus {
        (d.pxf(3.0), col.text)
    } else {
        (d.pxf(1.0), col.border_strong)
    };
    d.canvas.stroke_rounded_rect(r, radius, bw, bc);
    let Some((_, second, third, is_file)) = labels.iter().find(|l| l.0 == p.id) else {
        return;
    };
    let pad = d.px(10);
    let inner = r.w - 2 * pad;
    let shown = fit_px(d, TextRole::Body, name, inner);
    d.text(
        TextRole::Body,
        Point::new(r.x + pad, r.y + d.px(20)),
        &shown,
        col.text,
    );
    let small = TextRole::Small.style(d.theme, col.text_dim);
    let mut room = inner;
    if *is_file {
        let w = measure(&small, "file") as i32 + d.px(10);
        let tag = Rect::new(r.x + r.w - pad - w, r.y + d.px(26), w, d.px(16));
        d.canvas
            .stroke_rounded_rect(tag, d.pxf(4.0), d.pxf(1.0), col.text_dim);
        d.text(
            TextRole::Small,
            Point::new(tag.x + d.px(5), tag.y + d.px(12)),
            "file",
            col.text_dim,
        );
        room -= w + d.px(6);
    }
    let s = fit_px(d, TextRole::Small, second, room);
    d.text(
        TextRole::Small,
        Point::new(r.x + pad, r.y + d.px(38)),
        &s,
        col.text_dim,
    );
    if !third.is_empty() {
        let s = fit_px(d, TextRole::Small, third, inner);
        d.text(
            TextRole::Small,
            Point::new(r.x + pad, r.y + d.px(54)),
            &s,
            col.warning,
        );
    }
}

impl App for View {
    type Msg = Msg;
    fn update(&mut self, ui: &mut Ui<Msg>, msg: Msg) {
        match msg {
            Msg::Canvas(CanvasEvent::Resized(_)) => self.draw(ui),
            Msg::Canvas(CanvasEvent::PointerDown {
                pos,
                button: MouseButton::Left,
                ..
            }) => {
                let id = self.placed.as_ref().and_then(|l| hit(l, pos.x, pos.y));
                self.select(ui, id);
            }
            Msg::Canvas(_) | Msg::Impact | Msg::Back => {}
        }
    }
}

fn main() -> i32 {
    let mut args = vibe_rt::process::args().skip(1);
    let mut object = None;
    while let Some(a) = args.next() {
        if a == "--object" {
            object = args.next().and_then(|v| v.parse::<u64>().ok());
        }
    }
    let mut client = Client::from_startup();
    let (entries, problem) = match client.as_mut().map(|c| c.call(&Req::List)) {
        Some(Ok(Reply::Listing(v))) => (v, None),
        Some(Ok(_)) => (Vec::new(), Some(describe(Failure::Protocol))),
        Some(Err(f)) => (Vec::new(), Some(describe(f))),
        None => {
            println!("thread: no access to the document store");
            (
                Vec::new(),
                Some(String::from(
                    "This app was started without access to the document store.",
                )),
            )
        }
    };
    let title = match object.and_then(|id| entries.iter().find(|e| e.id == id)) {
        Some(e) => format!("Thread: {}", e.name),
        None => String::from("Thread"),
    };
    vibe_app::run(
        WindowOptions::new(&title, 1200, 560)
            .min_size(480, 320)
            .app("Thread", Icon::Network),
        move |ui, cx| View::new(ui, cx, client, entries, object, problem),
    )
}
