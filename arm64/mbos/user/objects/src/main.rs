//! objects: the MBOS document explorer ("Documents" in the launcher).
//!
//! Lists the model documents the app's principal may read, creates new ones, shows a
//! document's revision history with a read-only view of any revision, restores an earlier
//! revision as a new one (after a confirmation), and opens a document in the Editor with a
//! object-scoped delegated client channel (`Request::DelegateObject`): both apps then edit the same
//! authoritative object, never a copy. Changes committed elsewhere arrive as notices and
//! refresh the view. It holds no document state of its own besides what it shows.
//!
//! Organizing never changes a document's identity or history: rename, move to a collection
//! (a label; the place list offers every collection in use), move to the Trash and put back
//! are attribute changes the service journals (`Request::Set`). Search asks the service
//! (`Request::Search`: name or current text, any case). Import makes a new document from a
//! UTF-8 text file; Export writes the current text to a file.
//!
//! Back Up (with the launcher's `backup` grant) copies the whole journal, every document
//! with its history, to `/data/home/Backups/MBOS-backup-DATE.mbos` after checking that it
//! replays completely. Restore Backup checks the chosen file the same way, asks for a
//! confirmation, backs up the current state first, then asks the service to replace the
//! journal: the service starts again from it, so Documents closes and is opened again.
//! The status bar shows how much of the journal's room is used.
//!
//! Details, under the text, shows the revision on view: its type (schema binding), its
//! fields, its links to other documents (live: the target's current revision; pinned: a
//! fixed one) and, as things are now, the documents that link to it ("Used by"). Double-
//! clicking a link or a user selects that document. All of it comes from the service
//! (`ReadProperties`, `Trace`), which shows only what this app may read.
//!
//! Every change Documents commits carries the optional reason typed under History, and
//! the service stamps it with the time, the user and the source (ADR-0022); Details shows
//! them for the revision on view ("time not recorded" for revisions older than that).
//!
//! The field editor under Details sets or removes one field of the revision on view (text,
//! number, yes/no, or a live or pinned link to a document picked from the list): the whole
//! map read at that revision goes back with it as the base (`WriteProperties`), so other
//! fields are kept and a change made meanwhile is refused with an offer to reload.
//!
//! Details also lists what a change to the document can affect now (live links, followed
//! transitively, with their distance) and the documents that pin one of its revisions,
//! which are not affected; a field change that affects other documents asks first.
//!
//! "As of" (a UTC date and time) shows the selected document as it was then, read-only:
//! the revision current at that time (from the service's stamps, ADR-0022), its fields
//! and its links as they resolved then; a time before the first dated change is refused.
//!
//! Thread (Ctrl+G) opens the Thread view of the selected document: what it links to and
//! what links to it, drawn, over a read-only channel of this app's principal (ADR-0025).
//!
//! Baselines (Ctrl+H) opens the window that keeps, compares and restores named baselines of
//! everything this person may read (ADR-0029).
//!
//! Keyboard: Ctrl+N new document name, Enter or Ctrl+O open in the Editor, Ctrl+R restore
//! the revision shown, Ctrl+F search, Ctrl+L places, F2 rename, Ctrl+M collection, Ctrl+D
//! Trash / Put Back, Ctrl+J reason for the next change, Ctrl+K field editor, Ctrl+T as of
//! a date, Ctrl+G thread, Ctrl+I import, Ctrl+E export, Ctrl+B back up, Ctrl+Shift+B
//! restore a backup (Tab and the arrows move through lists).

#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use mbos_client::model::proto::{Entry, Reply, Request as Req, RevInfo};
use mbos_client::model::schema::{Kind, Rule, Schema};
use mbos_client::model::semantic::{Reference, Value};
use mbos_client::model::store::{Field, valid_name};
use mbos_client::model::trace::Relation;
use mbos_client::model::{Error as ModelError, MAX_JOURNAL, MAX_NAME, MAX_TEXT};
use mbos_client::{Client, Failure};
use vibe_app::dialogs::{DialogMsg, Dialogs, FileDialog, MessageBox};
use vibe_app::{Context, WindowOptions};
use vibe_rt::abi::signals;
use vibe_rt::process::Command;
use vibe_rt::time::DateTime;
use vibe_rt::{fs, println};
use vibe_ui::*;

vibe_rt::entry!(main);

#[derive(Clone, Debug)]
enum Msg {
    Pick(usize),
    Open(usize),
    OpenSelected,
    Thread,
    Baselines,
    NewName,
    Create,
    PickRev(usize),
    Restore,
    Answer(Option<usize>),
    Service(u32),
    Dialog(DialogMsg),
    FocusName,
    Search,
    FocusSearch,
    Place(usize),
    FocusPlaces,
    Rename,
    FocusRename,
    Move,
    FocusMove,
    Trash,
    Import,
    Imported(Option<String>),
    Export,
    Exported(Option<String>),
    Backup,
    PickBackup,
    BackupPicked(Option<String>),
    RestoreAnswer(Option<usize>),
    RestoreAnyway(Option<usize>),
    Restored,
    FollowLink(usize),
    FocusReason,
    PickDetail(usize),
    Kind(usize),
    SetField,
    RemoveField,
    FocusField,
    StaleAnswer(Option<usize>),
    ImpactAnswer(Option<usize>),
    AsOf,
    FocusAsOf,
    ApplyType,
    ImportRevision,
    ImportedRevision(Option<String>),
    Share,
    ShareWith(Option<usize>),
    ShareAccess(Option<usize>),
    Approval,
    Govern(Option<usize>),
    PickProposal(Option<usize>),
    Decision(Option<usize>),
}

/// Which documents the list shows.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Place {
    All,
    In(String),
    Trash,
}

impl Place {
    fn holds(&self, e: &Entry) -> bool {
        match self {
            Place::All => !e.trashed,
            Place::In(c) => !e.trashed && e.collection == *c,
            Place::Trash => e.trashed,
        }
    }
    fn label(&self) -> String {
        match self {
            Place::All => "All documents".into(),
            Place::In(c) => c.clone(),
            Place::Trash => "Trash".into(),
        }
    }
}

impl From<DialogMsg> for Msg {
    fn from(m: DialogMsg) -> Msg {
        Msg::Dialog(m)
    }
}

struct Docs(Vec<(Entry, String)>);

impl ListModel for Docs {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn row<'a>(&'a self, i: usize, row: &mut Row<'a>) {
        let (e, rev) = &self.0[i];
        let icon = if e.trashed {
            Icon::Trash
        } else {
            Icon::FileText
        };
        row.icon(icon, Tone::Accent).cell(&e.name).cell(rev);
    }
}

/// A Details row: the document it names (double-click selects it), the field it shows
/// (selecting it fills the field editor) and its text.
type DetailRow = (Option<u64>, Option<(String, Value)>, String);

/// Rows of the Details list.
struct Details(Vec<DetailRow>);

impl ListModel for Details {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn row<'a>(&'a self, i: usize, row: &mut Row<'a>) {
        row.cell(&self.0[i].2);
    }
}

/// Kinds of the field editor, in the order of its dropdown.
const KINDS: [&str; 5] = ["Text", "Number", "Yes/No", "Link (live)", "Link (pinned)"];

struct Revs(Vec<(RevInfo, String)>);

impl ListModel for Revs {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn row<'a>(&'a self, i: usize, row: &mut Row<'a>) {
        row.cell(&self.0[i].1);
    }
}

/// "YYYY-MM-DD HH:MM[:SS]" (UTC) as ns since the epoch, at the end of that second (or
/// minute) so that changes made during it are included.
fn parse_time(s: &str) -> Option<u64> {
    let (date, clock) = s.split_once(' ').unwrap_or((s, "23:59:59"));
    let num = |t: &str| t.trim().parse::<u64>().ok();
    let d: Vec<u64> = date.split('-').map(num).collect::<Option<_>>()?;
    let c: Vec<u64> = clock.trim().split(':').map(num).collect::<Option<_>>()?;
    let [y, m, day] = d[..] else { return None };
    if !(2..=3).contains(&c.len()) {
        return None;
    }
    let (h, mi, sec, end) = (
        c[0],
        c[1],
        c.get(2).copied().unwrap_or(59),
        1_000_000_000 - 1,
    );
    if !(1970..=2500).contains(&y)
        || !(1..=12).contains(&m)
        || !(1..=31).contains(&day)
        || h > 23
        || mi > 59
        || sec > 59
    {
        return None;
    }
    // Howard Hinnant's days_from_civil.
    let yy = if m <= 2 { y - 1 } else { y };
    let (era, yoe) = (yy / 400, yy % 400);
    let mp = (m + 9) % 12;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + (153 * mp + 2) / 5 + day - 1;
    let days = (era * 146_097 + doe).checked_sub(719_468)?;
    let ns = ((days * 86_400 + h * 3600 + mi * 60 + sec) * 1_000_000_000).checked_add(end)?;
    // 31 February and the like do not come back as typed.
    let back = DateTime::from_unix_ns(ns);
    (back.day as u64 == day && back.month as u64 == m).then_some(ns)
}

const MAKE_TYPE: &str = "Make this a type";

fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::Text => "text",
        Kind::Integer => "a number",
        Kind::Boolean => "yes/no",
        Kind::Reference => "a link",
    }
}

/// "direct" or "2 steps".
/// A change held while its impact is shown: committed on confirmation, dropped on Cancel.
enum Pending {
    /// Object, base, key, removal, the whole new field map.
    Field(
        u64,
        u64,
        String,
        bool,
        mbos_client::model::semantic::Properties,
    ),
    /// Object, base, the type revision, the fields it keeps.
    Bind(
        u64,
        u64,
        Reference,
        mbos_client::model::semantic::Properties,
    ),
    /// Object, base, the revision restored.
    Restore(u64, u64, u64),
    /// The file, the object it revises, base.
    Revision(String, u64, u64),
}

fn steps(distance: usize) -> String {
    if distance == 1 {
        String::from("direct")
    } else {
        format!("{distance} steps")
    }
}

/// "2026-12-09 14:03:22 UTC", or why there is no time.
fn long_time(ns: u64) -> String {
    if ns == 0 {
        return String::from("time not available (no clock)");
    }
    let d = DateTime::from_unix_ns(ns);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC",
        d.year, d.month, d.day, d.hour, d.minute, d.second
    )
}

/// "12-09 14:03" for the history list.
fn short_time(r: &RevInfo) -> String {
    match &r.stamp {
        None => String::from("no time"),
        Some(t) if t.time == 0 => String::from("no clock"),
        Some(t) => {
            let d = DateTime::from_unix_ns(t.time);
            format!(
                "{:02}-{:02} {:02}:{:02}{}",
                d.month,
                d.day,
                d.hour,
                d.minute,
                if t.anomaly { " !" } else { "" }
            )
        }
    }
}

/// A short first line is the document's title ("# " of Markdown dropped), else the file name
/// without its extension.
fn import_name(path: &str, text: &str) -> String {
    let first = text
        .lines()
        .map(|l| l.trim_start_matches('#').trim())
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if first.chars().count() <= 80 && valid_name(first) {
        return first.into();
    }
    let file = path.rsplit('/').next().unwrap_or(path);
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s).trim();
    String::from(if valid_name(stem) { stem } else { "Imported" })
}

fn describe(f: Failure) -> String {
    match f {
        Failure::Service(ModelError::Denied) => "Not allowed for this app".into(),
        Failure::Service(ModelError::Conflict) => {
            "Changed meanwhile by another app; try again".into()
        }
        Failure::Service(ModelError::Malformed) => "Not accepted (check the name)".into(),
        Failure::Service(ModelError::Unavailable) => "The document store is unavailable".into(),
        Failure::Service(ModelError::Exhausted) => {
            "The document store is full: no room for this change".into()
        }
        Failure::Service(e) => format!("{e:?}"),
        Failure::Transport(vibe_rt::Error::TIMED_OUT) => {
            "The document store did not answer in time".into()
        }
        // The service restarts by itself; this window's channel to it does not.
        Failure::Transport(_) => {
            "The document store restarted: close Documents and open it again".into()
        }
        Failure::Protocol => "Unexpected answer from the document store".into(),
        Failure::Proposed(_) => "Waiting for another person's approval".into(),
    }
}

/// Where backups go and where Restore Backup looks first.
const BACKUPS: &str = "/data/home/Backups";

/// `bytes` as "1.2 MB" (MiB, as the limits are).
fn megabytes(bytes: u64) -> String {
    let tenths = (bytes * 10).div_ceil(1024 * 1024);
    format!("{}.{} MB", tenths / 10, tenths % 10)
}

/// A new file name in [`BACKUPS`]: `PREFIX-YYYY-MM-DD-HHMMSS.mbos` (UTC), never an existing
/// file's.
fn backup_path(prefix: &str) -> String {
    let stamp = vibe_rt::time::DateTime::now_utc()
        .map(|t| {
            format!(
                "-{:04}-{:02}-{:02}-{:02}{:02}{:02}",
                t.year, t.month, t.day, t.hour, t.minute, t.second
            )
        })
        .unwrap_or_default();
    let mut path = format!("{BACKUPS}/{prefix}{stamp}.mbos");
    let mut n = 2;
    while fs::exists(&path) {
        path = format!("{BACKUPS}/{prefix}{stamp}-{n}.mbos");
        n += 1;
    }
    path
}

struct Explorer {
    client: Option<Client>,
    dialogs: Dialogs<Msg>,
    list: WidgetId,
    name_field: WidgetId,
    title: WidgetId,
    meta: WidgetId,
    revs: WidgetId,
    preview: WidgetId,
    details: WidgetId,
    /// The reason for the next change Documents commits (optional).
    reason: WidgetId,
    /// The field editor: name, kind (`KINDS`), value, link target, Set, Remove.
    fname: WidgetId,
    kind: WidgetId,
    fvalue: WidgetId,
    target: WidgetId,
    set_btn: WidgetId,
    remove_btn: WidgetId,
    /// The documents the link-target dropdown offers, in its order.
    targets: Vec<u64>,
    /// "As of" date field, and the time shown when viewing the past (read-only).
    as_of_field: WidgetId,
    as_of: Option<u64>,
    /// Types (ADR-0023): "Required" for a type's field, the type to apply, and the type
    /// objects the dropdown offers after its first item, in its order.
    required: WidgetId,
    type_pick: WidgetId,
    apply_btn: WidgetId,
    types: Vec<u64>,
    /// The revision on view defines a type: Set and Remove change its definition.
    is_type: bool,
    /// A change waiting for the user to confirm what it affects.
    pending: Option<Pending>,
    status: WidgetId,
    open_btn: WidgetId,
    thread_btn: WidgetId,
    restore_btn: WidgetId,
    search: WidgetId,
    places: WidgetId,
    rename: WidgetId,
    collection: WidgetId,
    trash_btn: WidgetId,
    export_btn: WidgetId,
    usage: WidgetId,
    /// The backup file the user picked to restore and the chain head it was checked to
    /// end at (what the service must find there too), until confirmed.
    restore_from: Option<(String, [u8; 32])>,
    /// Selected document and revision shown.
    id: Option<u64>,
    rev: u64,
    latest: u64,
    /// The places offered (All, every collection in use, Trash) and the one shown.
    place_list: Vec<Place>,
    place: Place,
    /// Whether the selected document is in the Trash.
    trashed: bool,
    /// Every readable document of the last listing (names for Details, places to follow).
    all: Vec<Entry>,
    /// History of the selected document as last read (provenance for Details).
    revs_info: Vec<RevInfo>,
    /// Persons (ADR-0027): every account `(principal, name, administrator)`, this window's
    /// person (0: none), the persons the Share dialog offers and the one picked.
    people: Vec<(u32, String, bool)>,
    me: u32,
    others: Vec<u32>,
    share_to: Option<u32>,
    share_btn: WidgetId,
    approval_btn: WidgetId,
    /// The selected document requires approval, and its pending proposals (ADR-0028).
    governed: bool,
    proposals: Vec<mbos_client::model::proto::Pending>,
    /// The proposal being decided: number, reviewed digest (none: refuse only), one's own.
    deciding: Option<(u64, Option<[u8; 32]>, bool)>,
}

impl Explorer {
    fn new(ui: &mut Ui<Msg>, cx: &Context<Msg>) -> Explorer {
        let mut client = Client::from_startup();
        let people = client
            .as_mut()
            .and_then(|c| c.accounts().ok())
            .unwrap_or_default();
        let me = client
            .as_mut()
            .and_then(|c| c.who_am_i().ok())
            .map_or(0, |m| m.0);
        let mut e = Explorer {
            client,
            dialogs: Dialogs::new(),
            list: WidgetId::NONE,
            name_field: WidgetId::NONE,
            title: WidgetId::NONE,
            meta: WidgetId::NONE,
            revs: WidgetId::NONE,
            preview: WidgetId::NONE,
            details: WidgetId::NONE,
            reason: WidgetId::NONE,
            fname: WidgetId::NONE,
            kind: WidgetId::NONE,
            fvalue: WidgetId::NONE,
            target: WidgetId::NONE,
            set_btn: WidgetId::NONE,
            remove_btn: WidgetId::NONE,
            targets: Vec::new(),
            pending: None,
            as_of_field: WidgetId::NONE,
            as_of: None,
            required: WidgetId::NONE,
            type_pick: WidgetId::NONE,
            apply_btn: WidgetId::NONE,
            types: Vec::new(),
            is_type: false,
            status: WidgetId::NONE,
            open_btn: WidgetId::NONE,
            thread_btn: WidgetId::NONE,
            restore_btn: WidgetId::NONE,
            search: WidgetId::NONE,
            places: WidgetId::NONE,
            rename: WidgetId::NONE,
            collection: WidgetId::NONE,
            trash_btn: WidgetId::NONE,
            export_btn: WidgetId::NONE,
            usage: WidgetId::NONE,
            restore_from: None,
            id: None,
            rev: 0,
            latest: 0,
            place_list: alloc::vec![Place::All, Place::Trash],
            place: Place::All,
            trashed: false,
            all: Vec::new(),
            revs_info: Vec::new(),
            others: Vec::new(),
            share_to: None,
            share_btn: WidgetId::NONE,
            approval_btn: WidgetId::NONE,
            governed: false,
            proposals: Vec::new(),
            deciding: None,
            people,
            me,
        };
        ui.build(|b| {
            b.column().fill().children(|b| {
                b.row().fill().align_items(Align::Stretch).children(|b| {
                    b.column()
                        .width(280)
                        .style(PanelStyle::Sidebar)
                        .children(|b| {
                            b.row()
                                .insets(Insets::new(16, 12, 10, 8))
                                .align_items(Align::Center)
                                .children(|b| {
                                    b.heading("Documents").fill();
                                    b.icon_button(Icon::Clock)
                                        .on_click(Msg::Baselines)
                                        .tooltip("Baselines: keep, compare and restore everything as it was (Ctrl+H)");
                                    b.icon_button(Icon::Upload)
                                        .on_click(Msg::Import)
                                        .tooltip("Import a file (Ctrl+I; as a new revision of this document: Ctrl+Shift+I)");
                                });
                            b.column()
                                .insets(Insets::new(12, 0, 12, 8))
                                .spacing(6)
                                .children(|b| {
                                    b.text_field("")
                                        .placeholder("Search names and text")
                                        .on_change(Msg::Search)
                                        .bind(&mut e.search);
                                    b.dropdown(&["All documents", "Trash"], 0)
                                        .on_select(Msg::Place)
                                        .bind(&mut e.places);
                                });
                            b.separator();
                            b.list(Docs(Vec::new()))
                                .fill()
                                .transparent()
                                .on_select(Msg::Pick)
                                .on_activate(Msg::Open)
                                .bind(&mut e.list);
                            b.separator();
                            b.row()
                                .insets(Insets::new(12, 8, 12, 10))
                                .spacing(6)
                                .children(|b| {
                                    b.text_field("")
                                        .placeholder("New document name")
                                        .fill()
                                        .on_change(Msg::NewName)
                                        .on_submit(Msg::Create)
                                        .bind(&mut e.name_field);
                                    b.icon_button(Icon::Plus)
                                        .on_click(Msg::Create)
                                        .tooltip("Create document");
                                });
                        });
                    b.column()
                        .fill()
                        .insets(Insets::new(20, 14, 20, 12))
                        .spacing(10)
                        .children(|b| {
                            b.row().spacing(8).children(|b| {
                                b.title("No document selected").fill().bind(&mut e.title);
                                // Left of the others: they keep their places (ADR-0027, 0028).
                                b.icon_button(Icon::Check)
                                    .on_click(Msg::Approval)
                                    .tooltip("Approval of changes by another person (Ctrl+P)")
                                    .bind(&mut e.approval_btn);
                                b.icon_button(Icon::User)
                                    .on_click(Msg::Share)
                                    .tooltip("Share with another person (Ctrl+U)")
                                    .bind(&mut e.share_btn);
                                b.icon_button(Icon::Download)
                                    .on_click(Msg::Export)
                                    .tooltip("Export to a text file (Ctrl+E)")
                                    .bind(&mut e.export_btn);
                                b.button("Move to Trash")
                                    .icon(Icon::Trash)
                                    .on_click(Msg::Trash)
                                    .bind(&mut e.trash_btn);
                                b.button("Thread")
                                    .icon(Icon::Network)
                                    .on_click(Msg::Thread)
                                    .tooltip("What this document links to and what links to it (Ctrl+G)")
                                    .bind(&mut e.thread_btn);
                                b.button("Open in Editor")
                                    .icon(Icon::Edit)
                                    .primary()
                                    .on_click(Msg::OpenSelected)
                                    .bind(&mut e.open_btn);
                            });
                            // Its own line: who shares it and what waits for approval must
                            // not be cut by the buttons.
                            b.caption("Create a document or pick one on the left.")
                                .bind(&mut e.meta);
                            b.row().spacing(8).align_items(Align::Center).children(|b| {
                                b.label("Name").small().dim();
                                b.text_field("")
                                    .fill()
                                    .on_change(Msg::NewName)
                                    .on_submit(Msg::Rename)
                                    .bind(&mut e.rename);
                                b.label("Collection").small().dim();
                                b.text_field("")
                                    .placeholder("None")
                                    .width(130)
                                    .on_change(Msg::NewName)
                                    .on_submit(Msg::Move)
                                    .bind(&mut e.collection);
                                b.label("As of").small().dim();
                                b.text_field("")
                                    .placeholder("YYYY-MM-DD HH:MM")
                                    .width(150)
                                    .on_change(Msg::NewName)
                                    .on_submit(Msg::AsOf)
                                    .bind(&mut e.as_of_field);
                            });

                            b.row()
                                .fill()
                                .spacing(12)
                                .align_items(Align::Stretch)
                                .children(|b| {
                                    b.column().width(220).spacing(6).children(|b| {
                                        b.label("History").small().dim();
                                        b.list(Revs(Vec::new()))
                                            .fill()
                                            .on_select(Msg::PickRev)
                                            .bind(&mut e.revs);
                                        b.text_field("")
                                            .placeholder("Reason (optional)")
                                            .on_change(Msg::NewName)
                                            .bind(&mut e.reason);
                                        b.button("Restore this revision")
                                            .icon(Icon::Refresh)
                                            .on_click(Msg::Restore)
                                            .bind(&mut e.restore_btn);
                                    });
                                    b.column().fill().spacing(6).children(|b| {
                                        b.label("Content").small().dim();
                                        b.text_area("").read_only(true).fill().bind(&mut e.preview);
                                        b.label("Details").small().dim();
                                        b.list(Details(Vec::new()))
                                            .height(170)
                                            .on_select(Msg::PickDetail)
                                            .on_activate(Msg::FollowLink)
                                            .bind(&mut e.details);
                                        b.row().spacing(6).align_items(Align::Center).children(|b| {
                                            b.text_field("")
                                                .placeholder("Field")
                                                .width(110)
                                                .on_change(Msg::NewName)
                                                .bind(&mut e.fname);
                                            b.dropdown(&KINDS, 0)
                                                .width(130)
                                                .on_select(Msg::Kind)
                                                .bind(&mut e.kind);
                                            b.text_field("")
                                                .placeholder("Value")
                                                .fill()
                                                .on_change(Msg::NewName)
                                                .on_submit(Msg::SetField)
                                                .bind(&mut e.fvalue);
                                        });
                                        b.row().spacing(6).align_items(Align::Center).children(|b| {
                                            b.dropdown(&["Link to\u{2026}"], 0)
                                                .fill()
                                                .bind(&mut e.target);
                                            b.button("Set")
                                                .on_click(Msg::SetField)
                                                .tooltip("Set this field (Enter in Value)")
                                                .bind(&mut e.set_btn);
                                            b.button("Remove")
                                                .on_click(Msg::RemoveField)
                                                .tooltip("Remove the field named on the left")
                                                .bind(&mut e.remove_btn);
                                        });
                                        b.row().spacing(6).align_items(Align::Center).children(|b| {
                                            b.checkbox("Required", false).bind(&mut e.required);
                                            b.dropdown(&[MAKE_TYPE], 0).fill().bind(&mut e.type_pick);
                                            b.button("Apply type")
                                                .on_click(Msg::ApplyType)
                                                .tooltip("Make this a type, or give it the chosen type at its latest revision")
                                                .bind(&mut e.apply_btn);
                                        });
                                    });
                                });
                        });
                });
                b.row()
                    .insets(Insets::new(16, 6, 16, 6))
                    .style(PanelStyle::StatusBar)
                    .children(|b| {
                        b.label("").small().dim().fill().bind(&mut e.status);
                        b.label("").small().dim().bind(&mut e.usage);
                        b.button("Back Up")
                            .on_click(Msg::Backup)
                            .tooltip("Copy every document with its history to Backups (Ctrl+B)");
                        b.button("Restore Backup…")
                            .on_click(Msg::PickBackup)
                            .tooltip("Replace all documents with a backup (Ctrl+Shift+B)");
                    });
            });
        });
        ui.on_key(|key, m, _| match key {
            Key::Char('n') if m.ctrl => Some(Msg::FocusName),
            Key::Char('u') if m.ctrl => Some(Msg::Share),
            Key::Char('p') if m.ctrl => Some(Msg::Approval),
            Key::Char('o') if m.ctrl => Some(Msg::OpenSelected),
            Key::Char('r') if m.ctrl => Some(Msg::Restore),
            Key::Char('f') if m.ctrl => Some(Msg::FocusSearch),
            Key::Char('l') if m.ctrl => Some(Msg::FocusPlaces),
            Key::Char('m') if m.ctrl => Some(Msg::FocusMove),
            Key::Char('d') if m.ctrl => Some(Msg::Trash),
            Key::Char('i' | 'I') if m.ctrl && m.shift => Some(Msg::ImportRevision),
            Key::Char('i') if m.ctrl => Some(Msg::Import),
            Key::Char('e') if m.ctrl => Some(Msg::Export),
            Key::Char('b' | 'B') if m.ctrl && m.shift => Some(Msg::PickBackup),
            Key::Char('b') if m.ctrl => Some(Msg::Backup),
            Key::Char('j') if m.ctrl => Some(Msg::FocusReason),
            Key::Char('k') if m.ctrl => Some(Msg::FocusField),
            Key::Char('t') if m.ctrl => Some(Msg::FocusAsOf),
            Key::Char('g') if m.ctrl => Some(Msg::Thread),
            Key::Char('h') if m.ctrl => Some(Msg::Baselines),
            Key::F(2) => Some(Msg::FocusRename),
            _ => None,
        });
        e.kind_changed(ui, 0);
        ui.focus(e.name_field);
        match &e.client {
            Some(c) => {
                // The closing is reported once: it stays asserted.
                let _ = cx.watch(c.handle(), signals::READABLE, Msg::Service);
                let _ = cx.watch_once(c.handle(), signals::PEER_CLOSED, Msg::Service);
            }
            None => e.say(
                ui,
                "This app was started without access to the document store.",
            ),
        }
        e.reload(ui, None);
        e
    }

    fn say(&self, ui: &mut Ui<Msg>, s: &str) {
        ui.set_text(self.status, s);
    }

    /// A person's name (or "person N" for one without an account).
    fn person(&self, p: u32) -> String {
        match self.people.iter().find(|a| a.0 == p) {
            Some(a) => a.1.clone(),
            None if p == mbos_client::model::SYSTEM => "MBOS".into(),
            None => format!("person {p}"),
        }
    }

    /// " · owner NAME" and, for this person's own document, who it is shared with.
    fn sharing(&mut self, id: u64) -> String {
        // Alone on the computer, ownership says nothing.
        if self.people.len() < 2 {
            return String::new();
        }
        let Some(owner) = self
            .revs_info
            .first()
            .filter(|r| r.rev == 1)
            .map(|r| r.principal)
        else {
            return String::new();
        };
        if owner != self.me {
            return format!(" \u{b7} owner {}", self.person(owner));
        }
        let shares = self
            .client
            .as_mut()
            .and_then(|c| c.shares(id).ok())
            .unwrap_or_default();
        if shares.is_empty() {
            return " \u{b7} yours, not shared".into();
        }
        let list: Vec<String> = shares
            .iter()
            .map(|(_, n, edit)| format!("{n} ({})", if *edit { "edit" } else { "read" }))
            .collect();
        format!(" \u{b7} yours, shared with {}", list.join(", "))
    }

    /// Share: picks the person (when there are several), then asks what they may do.
    fn ask_share(&mut self, ui: &mut Ui<Msg>) {
        let Some(id) = self.id else { return };
        self.others = self
            .people
            .iter()
            .filter(|a| a.0 != self.me)
            .map(|a| a.0)
            .take(4)
            .collect();
        if self.others.is_empty() {
            return self.say(ui, "No other person has an account (People adds one)");
        }
        let name = self.all.iter().find(|e| e.id == id).map_or("", |e| &e.name);
        if self.others.len() == 1 {
            return self.ask_access(ui, Some(0));
        }
        let mut m = MessageBox::new("Share with whom?", &format!("\u{201c}{name}\u{201d}"))
            .icon(Icon::User);
        for p in self.others.clone() {
            m = m.button(&self.person(p));
        }
        self.dialogs.message(ui, m.cancel("Cancel"), Msg::ShareWith);
    }

    fn ask_access(&mut self, ui: &mut Ui<Msg>, pick: Option<usize>) {
        let Some(to) = pick.and_then(|i| self.others.get(i).copied()) else {
            return;
        };
        self.share_to = Some(to);
        self.dialogs.message(
            ui,
            MessageBox::new(
                &format!("Share with {}?", self.person(to)),
                "They see it in their Documents; with edit they can also change it. Only you change who shares it.",
            )
            .icon(Icon::User)
            .button("Can read")
            .button("Can edit")
            .button("Not shared")
            .cancel("Cancel"),
            Msg::ShareAccess,
        );
    }

    /// Applies the answer to the selected document.
    fn share(&mut self, ui: &mut Ui<Msg>, access: Option<usize>) {
        let (Some(id), Some(to), Some(access)) = (self.id, self.share_to.take(), access) else {
            return;
        };
        let Some(c) = self.client.as_mut() else {
            return;
        };
        let r = match access {
            0 | 1 => c.share(id, to, access == 1),
            _ => c.unshare(id, to),
        };
        match r {
            Ok(()) => {
                println!("objects: sharing of object {id} with {to}: {access}");
                self.say(ui, "Sharing changed");
                if let Some(i) = ui
                    .list_model::<Docs>(self.list)
                    .and_then(|l| l.0.iter().position(|(e, _)| e.id == id))
                {
                    self.show(ui, i, false);
                }
            }
            Err(Failure::Service(ModelError::Denied)) => {
                self.say(ui, "Only the owner shares a document")
            }
            Err(Failure::Service(ModelError::Malformed)) => self.say(ui, "It was not shared"),
            Err(f) => self.say(ui, &describe(f)),
        }
    }

    /// " · requires approval" and the proposals waiting, for the header (ADR-0028).
    fn approval(&mut self, id: u64) -> String {
        let (governed, pending) = self
            .client
            .as_mut()
            .and_then(|c| c.proposals(id).ok())
            .unwrap_or_default();
        (self.governed, self.proposals) = (governed, pending);
        match (governed, self.proposals.len()) {
            (false, _) => String::new(),
            (true, 0) => " \u{b7} requires approval".into(),
            (true, 1) => " \u{b7} requires approval \u{b7} 1 proposal waiting".into(),
            (true, n) => format!(" \u{b7} requires approval \u{b7} {n} proposals waiting"),
        }
    }

    fn owner(&self) -> Option<u32> {
        self.revs_info
            .first()
            .filter(|r| r.rev == 1)
            .map(|r| r.principal)
    }

    /// The check button: makes the document require approval, or lists its proposals.
    fn ask_approval(&mut self, ui: &mut Ui<Msg>) {
        let Some(id) = self.id else { return };
        let name = self.all.iter().find(|e| e.id == id).map_or("", |e| &e.name);
        if !self.governed {
            if self.owner() != Some(self.me) {
                return self.say(ui, "Only the owner makes a document require approval");
            }
            return self.dialogs.message(
                ui,
                MessageBox::new(
                    "Require approval?",
                    &format!("From now on every change of \u{201c}{name}\u{201d} is kept as a proposal until another person who can edit it approves it. Nobody saves it directly, you included."),
                )
                .icon(Icon::Check)
                .button("Require approval")
                .cancel("Cancel"),
                Msg::Govern,
            );
        }
        let mut m = MessageBox::new(
            "Waiting for approval",
            &if self.proposals.is_empty() {
                format!("\u{201c}{name}\u{201d} requires approval. No proposal is waiting.")
            } else {
                format!("\u{201c}{name}\u{201d} requires approval. Pick a proposal to review it.")
            },
        )
        .icon(Icon::Check);
        for p in self.proposals.iter().take(3) {
            let what = if p.base == 0 {
                "stop requiring approval".into()
            } else if p.reason.is_empty() {
                "new text".into()
            } else {
                p.reason.clone()
            };
            m = m.button(&format!("{}: {what}", p.name));
        }
        if self.owner() == Some(self.me) {
            m = m.button("Stop requiring approval");
        }
        self.dialogs
            .message(ui, m.cancel("Close"), Msg::PickProposal);
    }

    fn govern(&mut self, ui: &mut Ui<Msg>, on: bool) {
        let (Some(id), Some(c)) = (self.id, self.client.as_mut()) else {
            return;
        };
        match c.govern(id, on) {
            Ok(()) if on => self.say(ui, "Changes now need another person's approval"),
            Ok(()) => self.say(ui, "Approval is no longer required"),
            Err(Failure::Proposed(_)) => {
                self.say(ui, "Proposed: another person approves ending it")
            }
            Err(Failure::Service(ModelError::Denied)) => self.say(
                ui,
                "Someone else who can edit it must be able to approve: share it for editing first",
            ),
            Err(f) => self.say(ui, &describe(f)),
        }
        println!(
            "objects: approval of object {id} {}",
            if on { "on" } else { "off" }
        );
        self.reshow(ui, id);
    }

    /// A proposal picked: one's own may be withdrawn, another's is reviewed.
    fn pick_proposal(&mut self, ui: &mut Ui<Msg>, pick: Option<usize>) {
        let Some(i) = pick else { return };
        let Some(p) = self.proposals.iter().take(3).nth(i).cloned() else {
            // The button after the proposals.
            return self.govern(ui, false);
        };
        let Some(c) = self.client.as_mut() else {
            return;
        };
        if p.by == self.me {
            self.deciding = Some((p.proposal, None, true));
            return self.dialogs.message(
                ui,
                MessageBox::new(
                    "Your proposal",
                    "It waits for another person who can edit the document. Withdraw it?",
                )
                .icon(Icon::Check)
                .destructive("Withdraw")
                .cancel("Keep"),
                Msg::Decision,
            );
        }
        let r = match c.review(p.proposal) {
            Ok(r) => r,
            Err(Failure::Service(ModelError::Denied)) => {
                return self.say(ui, "Only another person who can edit it reviews a proposal");
            }
            Err(f) => return self.say(ui, &describe(f)),
        };
        println!("objects: reviewing proposal {} by {}", p.proposal, p.name);
        // The dialog shows where the text changes; a text longer than one reply cannot be
        // shown whole, so it can only be refused here (I3 of the review of ADR-0028).
        let whole = r.text.len() + 4 <= mbos_client::model::proto::CHUNK;
        let what = if r.base == 0 {
            "End the approval requirement: changes are saved directly again.".into()
        } else if !whole {
            "The proposed text is too long to review here (over 48 KiB): refuse it, or ask for a shorter change.".into()
        } else {
            let current = self.read(ui, r.id, r.base).unwrap_or_default();
            let (old, new) = (current.chars().count(), r.text.chars().count());
            match mbos_client::model::governance::first_difference(&current, &r.text) {
                None => "The same text as now.".into(),
                Some(at) => {
                    let start = at.saturating_sub(80);
                    let mut excerpt: String = r.text.chars().skip(start).take(400).collect();
                    if start > 0 {
                        excerpt.insert(0, '\u{2026}');
                    }
                    if start + 400 < new {
                        excerpt.push('\u{2026}');
                    }
                    let impact = match r.impact.len() {
                        0 => String::new(),
                        1 => "\n\nIt affects 1 document that uses it.".into(),
                        n => format!("\n\nIt affects {n} documents that use it."),
                    };
                    format!(
                        "Revision {}: {old} to {new} characters, changed from character {}:\n\n{excerpt}{impact}",
                        r.base + 1,
                        at + 1
                    )
                }
            }
        };
        let reason = if p.reason.is_empty() {
            String::new()
        } else {
            format!("\u{201c}{}\u{201d}\n\n", p.reason)
        };
        self.deciding = Some((p.proposal, whole.then_some(r.digest), false));
        self.dialogs.message(
            ui,
            if whole {
                MessageBox::new(
                    &format!("Proposal by {}", p.name),
                    &format!("{reason}{what}"),
                )
                .icon(Icon::Check)
                .button("Approve")
                .destructive("Refuse")
                .cancel("Cancel")
            } else {
                // Refuse is the only answer: no digest is kept, so it cannot approve.
                MessageBox::new(
                    &format!("Proposal by {}", p.name),
                    &format!("{reason}{what}"),
                )
                .icon(Icon::Warning)
                .destructive("Refuse")
                .cancel("Cancel")
            },
            Msg::Decision,
        );
    }

    fn decide(&mut self, ui: &mut Ui<Msg>, answer: Option<usize>) {
        let (Some((n, digest, own)), Some(answer), Some(id)) =
            (self.deciding.take(), answer, self.id)
        else {
            return;
        };
        let Some(c) = self.client.as_mut() else {
            return;
        };
        let r = match (digest, answer) {
            (Some(d), 0) => c.approve(n, d).map(|()| "Approved"),
            _ => c
                .refuse(n)
                .map(|()| if own { "Withdrawn" } else { "Refused" }),
        };
        match r {
            Ok(done) => {
                println!("objects: proposal {n} {}", done.to_lowercase());
                self.say(ui, done);
            }
            Err(Failure::Service(ModelError::Conflict)) => {
                self.say(ui, "Something changed meanwhile: review the proposal again")
            }
            Err(f) => self.say(ui, &describe(f)),
        }
        self.reload(ui, Some(id));
    }

    /// Shows `id` again (its header and revisions) if it is listed.
    fn reshow(&mut self, ui: &mut Ui<Msg>, id: u64) {
        if let Some(i) = ui
            .list_model::<Docs>(self.list)
            .and_then(|l| l.0.iter().position(|(e, _)| e.id == id))
        {
            self.show(ui, i, true);
        }
    }

    /// Whole-journal backups would hand every person's documents over (ADR-0027, C1).
    fn whole_journal_refused(&self, ui: &mut Ui<Msg>) -> bool {
        let refused = self.people.len() > 1;
        if refused {
            self.say(
                ui,
                "Backup and restore are off while more than one person has an account: they copy everyone's documents",
            );
        }
        refused
    }

    /// Shows how much of the journal's room is used; warns past 90 %.
    fn show_usage(&mut self, ui: &mut Ui<Msg>) {
        let Some(Ok((used, limit))) = self.client.as_mut().map(|c| c.usage()) else {
            return;
        };
        let text = format!("{} of {} used", megabytes(used), megabytes(limit));
        ui.set_text(self.usage, &text);
        if used * 10 > limit * 9 {
            self.say(ui, "The document store is almost full");
        }
    }

    /// Copies the whole journal, checked, to a new file in [`BACKUPS`]; returns its path.
    fn backup(&mut self, ui: &mut Ui<Msg>, prefix: &str) -> Option<String> {
        let bytes = match self.client.as_mut()?.backup() {
            Ok(b) => b,
            Err(f) => {
                self.say(ui, &format!("Back up failed: {}", describe(f)));
                return None;
            }
        };
        // What is written must be what Restore accepts: the same complete replay.
        let records = match mbos_client::model::journal::replay(&bytes) {
            Ok(r) if r.torn == 0 => r.records,
            _ => {
                self.say(ui, "Back up failed: the copy did not check out");
                return None;
            }
        };
        let path = backup_path(prefix);
        // Whole or not at all, and on the disk before it is reported.
        if let Err(e) = fs::write_atomic(&path, &bytes) {
            self.say(ui, &format!("Back up failed: cannot write {path} ({e:?})"));
            return None;
        }
        println!(
            "objects: backed up {} records ({} bytes) to {}",
            records,
            bytes.len(),
            path
        );
        self.say(ui, &format!("Backed up to {path}"));
        Some(path)
    }

    /// Checks the picked file, then asks before replacing everything with it.
    fn ask_restore_backup(&mut self, ui: &mut Ui<Msg>, path: String) {
        // Sized first: a file larger than any journal is never loaded.
        let check = fs::metadata(&path)
            .ok()
            .filter(|m| m.len() <= MAX_JOURNAL)
            .and_then(|_| fs::read(&path).ok())
            .and_then(|b| mbos_client::model::journal::replay(&b).ok())
            .filter(|r| r.torn == 0 && r.records > 0);
        let Some(r) = check else {
            println!("objects: {} is not a complete backup", path);
            self.restore_from = None;
            self.say(ui, "Not a complete MBOS backup: nothing was changed");
            return;
        };
        let text = format!(
            "All documents and their history are replaced by the backup's ({} documents). The current documents are backed up to {BACKUPS} first.",
            r.store.objects.len()
        );
        self.restore_from = Some((path, r.head));
        self.dialogs.message(
            ui,
            MessageBox::new("Restore this backup?", &text)
                .icon(Icon::Warning)
                .button("Restore")
                .cancel("Cancel"),
            Msg::RestoreAnswer,
        );
    }

    /// Backs up the current state, then restores; if that backup fails (a damaged journal,
    /// a full disk) asks again before restoring without it.
    fn restore_backup(&mut self, ui: &mut Ui<Msg>) {
        if self.backup(ui, "MBOS-before-restore").is_some() {
            return self.replace_with_backup(ui);
        }
        self.dialogs.message(
            ui,
            MessageBox::new(
                "Restore without a backup of the current documents?",
                "The current documents could not be backed up (see the status bar). If you restore now, they are replaced and cannot be got back.",
            )
            .icon(Icon::Warning)
            .button("Restore Anyway")
            .cancel("Cancel"),
            Msg::RestoreAnyway,
        );
    }

    fn replace_with_backup(&mut self, ui: &mut Ui<Msg>) {
        let Some((path, head)) = self.restore_from.take() else {
            return;
        };
        let req = Req::RestoreBackup {
            path: path.clone(),
            head,
        };
        let Some(Reply::Restored { records }) = self.call(ui, &req) else {
            return;
        };
        println!("objects: restored {} records from {}", records, path);
        self.dialogs.message(
            ui,
            MessageBox::new(
                "Backup restored",
                "The document store is starting again from the backup. Open Documents again from the launcher.",
            )
            .icon(Icon::Info)
            .button("Close Documents"),
            |_| Msg::Restored,
        );
    }

    /// Sends the reason typed (and an import's file name) for the commit that follows;
    /// false (said in the status bar) if the service refused it.
    fn note(&mut self, ui: &mut Ui<Msg>, source: &str) -> bool {
        let reason = String::from(ui.text(self.reason).trim());
        if reason.is_empty() && source.is_empty() {
            return true;
        }
        if !reason.is_empty() && !valid_name(&reason) {
            self.say(ui, "A reason is one line of at most 128 bytes.");
            return false;
        }
        match self.client.as_mut().map(|c| c.note(source, &reason)) {
            Some(Ok(())) => true,
            Some(Err(f)) => {
                self.say(ui, &describe(f));
                false
            }
            None => false,
        }
    }

    /// A commit was acknowledged: its reason is spent.
    fn noted(&mut self, ui: &mut Ui<Msg>) {
        ui.set_text(self.reason, "");
    }

    fn call(&mut self, ui: &mut Ui<Msg>, req: &Req) -> Option<Reply> {
        let r = self.client.as_mut()?.call(req);
        match r {
            Ok(r) => Some(r),
            Err(f) => {
                self.say(ui, &describe(f));
                None
            }
        }
    }

    /// The whole text of revision `rev` (0: current) of `id`.
    fn read(&mut self, ui: &mut Ui<Msg>, id: u64, rev: u64) -> Option<String> {
        match self.client.as_mut()?.read(id, rev) {
            Ok(d) => Some(d.text),
            Err(f) => {
                self.say(ui, &describe(f));
                None
            }
        }
    }

    /// Re-reads the list (the place shown, filtered by the search), keeping (or moving to)
    /// `select`.
    fn reload(&mut self, ui: &mut Ui<Msg>, select: Option<u64>) {
        let Some(Reply::Listing(all)) = self.call(ui, &Req::List) else {
            return;
        };
        self.update_places(ui, &all);
        self.all = all.clone();
        self.update_targets(ui);
        self.show_usage(ui);
        let query = String::from(ui.text(self.search).trim());
        let found = if query.is_empty() {
            all
        } else {
            let Some(Reply::Listing(v)) = self.call(
                ui,
                &Req::Search {
                    query: query.clone(),
                },
            ) else {
                return;
            };
            println!("objects: search \"{}\": {} matches", query, v.len());
            v
        };
        let want = select.or(self.id);
        let rows: Vec<(Entry, String)> = found
            .into_iter()
            .filter(|e| self.place.holds(e))
            .map(|e| {
                let r = format!("rev {}", e.rev);
                (e, r)
            })
            .collect();
        // The document asked for, else the first one (nothing selected only when empty).
        let pos = want
            .and_then(|id| rows.iter().position(|(e, _)| e.id == id))
            .or((!rows.is_empty()).then_some(0));
        let n = rows.len();
        let names: Vec<String> = rows
            .iter()
            .map(|(e, r)| format!("{} ({r})", e.name))
            .collect();
        println!("objects: {} documents: {}", n, names.join(", "));
        if let Some(l) = ui.list_model_mut::<Docs>(self.list) {
            l.0 = rows;
        }
        ui.list_rows_changed(self.list, 0..n);
        ui.set_selected(self.list, pos);
        match pos {
            Some(i) => self.show(ui, i, select.is_some()),
            None => self.clear(ui, n),
        }
    }

    /// Offers every collection in use; a place that no longer exists falls back to All.
    fn update_places(&mut self, ui: &mut Ui<Msg>, all: &[Entry]) {
        let mut names: Vec<&str> = all
            .iter()
            .filter(|e| !e.trashed && !e.collection.is_empty())
            .map(|e| e.collection.as_str())
            .collect();
        names.sort_unstable();
        names.dedup();
        let mut places = alloc::vec![Place::All];
        places.extend(names.iter().map(|c| Place::In(String::from(*c))));
        places.push(Place::Trash);
        if !places.contains(&self.place) {
            self.place = Place::All;
        }
        if places != self.place_list {
            let labels: Vec<String> = places.iter().map(Place::label).collect();
            let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
            ui.set_items(self.places, &refs);
            self.place_list = places;
        }
        let at = self.place_list.iter().position(|p| *p == self.place);
        ui.set_selected(self.places, at);
    }

    fn pick_place(&mut self, ui: &mut Ui<Msg>, i: usize) {
        let Some(p) = self.place_list.get(i).cloned() else {
            return;
        };
        println!("objects: showing {}", p.label());
        self.place = p;
        self.reload(ui, None);
    }

    /// Commits one attribute of the selected document.
    fn set(&mut self, ui: &mut Ui<Msg>, field: Field) -> bool {
        let Some(id) = self.id else { return false };
        if !self.note(ui, "") {
            return false;
        }
        let done = matches!(
            self.call(
                ui,
                &Req::Set {
                    id,
                    field: field.clone()
                }
            ),
            Some(Reply::Committed { .. })
        );
        if done {
            self.noted(ui);
            let (log, said) = match &field {
                Field::Name(n) => (
                    format!("renamed object {id} to \"{n}\""),
                    format!("Renamed to \u{201c}{n}\u{201d}"),
                ),
                Field::Collection(c) if c.is_empty() => (
                    format!("moved object {id} out of its collection"),
                    "Removed from its collection".into(),
                ),
                Field::Collection(c) => (
                    format!("moved object {id} to collection \"{c}\""),
                    format!("Moved to \u{201c}{c}\u{201d}"),
                ),
                Field::Trashed(true) => (
                    format!("object {id} moved to the trash"),
                    "Moved to the Trash: Put Back restores it".into(),
                ),
                Field::Trashed(false) => (format!("object {id} put back"), "Put back".into()),
            };
            println!("objects: {}", log);
            self.say(ui, &said);
            self.reload(ui, Some(id));
        }
        done
    }

    fn rename(&mut self, ui: &mut Ui<Msg>) {
        let name = String::from(ui.text(self.rename).trim());
        if name.is_empty() {
            self.say(ui, "A document needs a name.");
            return;
        }
        self.set(ui, Field::Name(name));
    }

    fn move_to(&mut self, ui: &mut Ui<Msg>) {
        let c = String::from(ui.text(self.collection).trim());
        self.set(ui, Field::Collection(c));
    }

    /// Imports the file at `path`: as a new document, or (`into`: object and its latest
    /// revision) as that document's next revision. UTF-8 text stays text; any other file
    /// is kept as it is (ADR-0024), shown by name and size, and exported byte for byte.
    fn import(&mut self, ui: &mut Ui<Msg>, path: &str, into: Option<(u64, u64)>) {
        // Checked before reading, so a huge file is never loaded.
        let size = fs::metadata(path).map_or(0, |m| m.len());
        let big = size > MAX_TEXT as u64;
        let bytes = match if big { Ok(Vec::new()) } else { fs::read(path) } {
            Ok(b) => b,
            Err(e) => return self.say(ui, &format!("Cannot read {path} ({e:?})")),
        };
        let refused = if big || bytes.len() > MAX_TEXT {
            Some("Too large to import: a document holds up to 1 MiB.")
        } else {
            None
        };
        if let Some(why) = refused {
            println!(
                "objects: import of {} refused ({} bytes): {}",
                path,
                size.max(bytes.len() as u64),
                why
            );
            return self.say(ui, why);
        }
        let file = path.rsplit('/').next().unwrap_or(path);
        let text = core::str::from_utf8(&bytes).ok().map(String::from);
        let mut name = match &text {
            Some(t) => import_name(path, t),
            None if valid_name(file) => file.into(),
            None => "Imported file".into(),
        };
        while name.len() > MAX_NAME {
            name.pop();
        }
        let mut source = format!("import:{}", path.rsplit('/').next().unwrap_or(path));
        while source.len() > MAX_NAME {
            source.pop();
        }
        if !valid_name(&source) {
            source = String::from("import:file");
        }
        if !self.note(ui, &source) {
            return;
        }
        let made = self.client.as_mut().map(|c| match (into, &text) {
            (None, Some(t)) => c.create(&name, t),
            (None, None) => c.put_bytes(0, 0, &name, &bytes),
            (Some((id, base)), Some(t)) => c.write(id, base, t).map(|rev| (id, rev)),
            (Some((id, base)), None) => c.put_bytes(id, base, "", &bytes),
        });
        let (id, rev) = match made {
            Some(Ok(v)) => v,
            Some(Err(f)) => return self.say(ui, &describe(f)),
            None => return,
        };
        self.noted(ui);
        let kind = if text.is_some() { "text" } else { "file" };
        if into.is_some() {
            println!(
                "objects: imported {} as revision {} of object {} ({}, {} bytes)",
                path,
                rev,
                id,
                kind,
                bytes.len()
            );
            self.say(ui, &format!("Imported {file} as revision {rev}"));
            self.rev = 0;
            return self.reload(ui, Some(id));
        }
        println!(
            "objects: imported {} as object {} ({}, {} bytes)",
            path,
            id,
            kind,
            bytes.len()
        );
        self.say(ui, &format!("Imported \u{201c}{name}\u{201d}"));
        self.show_new(ui, id);
    }

    /// Lists and selects a document just made: no search hides it, the Trash view gives
    /// way to all documents, and in a collection's view it joins that collection. Without
    /// this, the selection would stay on another document and act on it.
    fn show_new(&mut self, ui: &mut Ui<Msg>, id: u64) {
        ui.set_text(self.search, "");
        if self.place == Place::Trash {
            self.place = Place::All;
        }
        if let Place::In(c) = self.place.clone() {
            self.id = Some(id);
            self.set(ui, Field::Collection(c));
        }
        self.reload(ui, Some(id));
    }

    fn export(&mut self, ui: &mut Ui<Msg>, path: &str) {
        let Some(id) = self.id else { return };
        let bytes = if self.is_file(id) {
            match self.client.as_mut().map(|c| c.read_bytes(id, 0)) {
                Some(Ok((_, b))) => b,
                Some(Err(f)) => return self.say(ui, &describe(f)),
                None => return,
            }
        } else {
            let Some(text) = self.read(ui, id, 0) else {
                return;
            };
            text.into_bytes()
        };
        match fs::write(path, &bytes) {
            Ok(()) => {
                println!(
                    "objects: exported object {} to {} ({} bytes)",
                    id,
                    path,
                    bytes.len()
                );
                self.say(ui, &format!("Exported to {path}"));
            }
            Err(e) => self.say(ui, &format!("Cannot write {path} ({e:?})")),
        }
    }

    fn clear(&mut self, ui: &mut Ui<Msg>, n: usize) {
        self.id = None;
        ui.set_text(self.title, "No document selected");
        ui.set_text(
            self.meta,
            &if n > 0 {
                format!("{n} documents")
            } else if !ui.text(self.search).trim().is_empty() {
                "Nothing matches the search.".into()
            } else if self.place == Place::Trash {
                "The Trash is empty.".into()
            } else {
                "No documents here yet: type a name on the left and press Enter.".into()
            },
        );
        ui.set_text(self.trash_btn, "Move to Trash");
        ui.set_text(self.preview, "");
        if let Some(l) = ui.list_model_mut::<Revs>(self.revs) {
            l.0.clear();
        }
        ui.list_rows_changed(self.revs, 0..0);
        self.set_details(ui, Vec::new());
        ui.set_text(self.rename, "");
        ui.set_text(self.collection, "");
        for w in [
            self.open_btn,
            self.thread_btn,
            self.restore_btn,
            self.trash_btn,
            self.export_btn,
            self.share_btn,
            self.approval_btn,
            self.rename,
            self.collection,
            self.fname,
            self.kind,
            self.fvalue,
            self.target,
            self.set_btn,
            self.remove_btn,
        ] {
            ui.set_enabled(w, false);
        }
    }

    /// Shows document row `i`; `latest` jumps to its newest revision.
    fn show(&mut self, ui: &mut Ui<Msg>, i: usize, latest: bool) {
        let Some((id, name, collection, trashed)) = ui
            .list_model::<Docs>(self.list)
            .and_then(|l| l.0.get(i))
            .map(|(e, _)| (e.id, e.name.clone(), e.collection.clone(), e.trashed))
        else {
            return;
        };
        self.trashed = trashed;
        ui.set_text(self.rename, &name);
        ui.set_text(self.collection, &collection);
        ui.set_text(
            self.trash_btn,
            if trashed { "Put Back" } else { "Move to Trash" },
        );
        let same = self.id == Some(id);
        self.id = Some(id);
        let Some(Reply::History { revisions, .. }) = self.call(ui, &Req::History { id }) else {
            return;
        };
        self.latest = revisions.last().map_or(0, |r| r.rev);
        if !same || latest || self.rev == 0 || self.rev > self.latest {
            self.rev = self.latest;
        }
        self.revs_info = revisions.clone();
        let rows: Vec<(RevInfo, String)> = revisions
            .into_iter()
            .rev()
            .map(|r| {
                let mut s = format!("Revision {} \u{b7} {}", r.rev, short_time(&r));
                if r.restored_from != 0 {
                    s.push_str(&format!(" \u{b7} restored {}", r.restored_from));
                }
                (r, s)
            })
            .collect();
        let n = rows.len();
        let sel = rows.iter().position(|(r, _)| r.rev == self.rev);
        if let Some(l) = ui.list_model_mut::<Revs>(self.revs) {
            l.0 = rows;
        }
        ui.list_rows_changed(self.revs, 0..n);
        ui.set_selected(self.revs, sel);
        ui.set_text(self.title, &name);
        let mut meta = format!(
            "Object {id} \u{b7} {} revision{} \u{b7} current revision {}",
            self.latest,
            if self.latest == 1 { "" } else { "s" },
            self.latest
        );
        if !collection.is_empty() {
            meta.push_str(&format!(" \u{b7} in {collection}"));
        }
        if trashed {
            meta.push_str(" \u{b7} in the Trash");
        }
        meta.push_str(&self.sharing(id));
        meta.push_str(&self.approval(id));
        ui.set_text(self.meta, &meta);
        self.show_rev(ui);
        for w in [
            self.open_btn,
            self.thread_btn,
            self.trash_btn,
            self.export_btn,
            self.share_btn,
            self.approval_btn,
            self.rename,
            self.collection,
            self.fname,
            self.kind,
            self.set_btn,
            self.remove_btn,
        ] {
            ui.set_enabled(w, true);
        }
        let kind = ui.selected(self.kind).unwrap_or(0);
        self.kind_changed(ui, kind);
    }

    fn show_rev(&mut self, ui: &mut Ui<Msg>) {
        let Some(id) = self.id else { return };
        if self.as_of.take().is_some() {
            ui.set_text(self.as_of_field, "");
            self.editable(ui, true);
        }
        if let Some(mut text) = self.read(ui, id, self.rev) {
            // A file revision has no text: say what it is instead (no viewer, D3).
            if text.is_empty() {
                if let Some(Ok((_, b))) = self.client.as_mut().map(|c| c.read_bytes(id, self.rev)) {
                    text = format!(
                        "File, {} bytes. Documents keeps it as it is: export it (Ctrl+E) to open it in another program.",
                        b.len()
                    );
                    println!(
                        "objects: file object {} revision {}: {} bytes",
                        id,
                        self.rev,
                        b.len()
                    );
                }
            }
            ui.set_text(self.preview, &text);
            println!(
                "objects: showing object {} revision {} of {} ({} bytes)",
                id,
                self.rev,
                self.latest,
                text.len()
            );
        }
        ui.set_enabled(self.restore_btn, self.rev != self.latest);
        self.show_details(ui, id, self.rev);
    }

    /// The field editor (and Restore) work on the present only.
    fn editable(&mut self, ui: &mut Ui<Msg>, on: bool) {
        for w in [
            self.fname,
            self.kind,
            self.set_btn,
            self.remove_btn,
            self.required,
            self.type_pick,
            self.apply_btn,
        ] {
            ui.set_enabled(w, on);
        }
        if on {
            let kind = ui.selected(self.kind).unwrap_or(0);
            self.kind_changed(ui, kind);
        } else {
            ui.set_enabled(self.fvalue, false);
            ui.set_enabled(self.target, false);
            ui.set_enabled(self.restore_btn, false);
        }
    }

    /// Shows the selected document as it was at the time typed in "As of" (read-only):
    /// the revision current then, its fields, and its links as they resolved then. An
    /// empty field goes back to now.
    fn view_as_of(&mut self, ui: &mut Ui<Msg>) {
        let Some(id) = self.id else { return };
        let typed = String::from(ui.text(self.as_of_field).trim());
        if typed.is_empty() {
            println!("objects: back to now on object {}", id);
            self.rev = 0;
            self.reload(ui, Some(id));
            return;
        }
        let Some(time) = parse_time(&typed) else {
            return self.say(
                ui,
                "Type a date as YYYY-MM-DD HH:MM or YYYY-MM-DD HH:MM:SS (UTC).",
            );
        };
        let (rev, name, first, links) = match self.client.as_mut().map(|c| c.as_of(id, time)) {
            Some(Ok(v)) => v,
            Some(Err(f)) => return self.say(ui, &describe(f)),
            None => return,
        };
        if rev == 0 {
            let why = if first == 0 || time < first {
                format!(
                    "No dated history before {}: nothing to show.",
                    long_time(first)
                )
            } else {
                format!(
                    "\u{201c}{name}\u{201d} did not exist yet at {}.",
                    long_time(time)
                )
            };
            println!("objects: as of: object {} refused: {}", id, why);
            return self.say(ui, &why);
        }
        let Some(text) = self.read(ui, id, rev) else {
            return;
        };
        let properties = match self.client.as_mut().map(|c| c.properties(id, rev)) {
            Some(Ok((_, p, _))) => p,
            Some(Err(f)) => return self.say(ui, &describe(f)),
            None => return,
        };
        self.as_of = Some(time);
        self.rev = rev;
        ui.set_text(self.preview, &text);
        let mut rows: Vec<DetailRow> = alloc::vec![(
            None,
            None,
            format!(
                "As of {}, read-only: revision {rev} \u{b7} {name}",
                long_time(time)
            ),
        )];
        rows.extend(self.provenance(rev));
        let mut nfields = 0;
        for (k, v) in &properties {
            let shown = match v {
                Value::Text(t) => format!("Field  {k} = \"{t}\""),
                Value::Integer(n) => format!("Field  {k} = {n}"),
                Value::Boolean(b) => format!("Field  {k} = {}", if *b { "yes" } else { "no" }),
                Value::Reference(_) => continue,
            };
            nfields += 1;
            rows.push((None, None, shown));
        }
        for l in &links {
            let how = match (l.pinned, l.rev) {
                (true, r) => format!("pinned, rev. {r}"),
                (false, 0) => String::from("live, did not exist then"),
                (false, r) => format!("live, then rev. {r}"),
            };
            rows.push((
                Some(l.id),
                None,
                format!("Link  {} -> {} ({how})", l.key, l.name),
            ));
        }
        if nfields == 0 && links.is_empty() {
            rows.push((None, None, String::from("No fields or links")));
        }
        self.set_details(ui, rows);
        let sel = ui
            .list_model::<Revs>(self.revs)
            .and_then(|l| l.0.iter().position(|(r, _)| r.rev == rev));
        ui.set_selected(self.revs, sel);
        self.editable(ui, false);
        self.say(
            ui,
            &format!(
                "Viewing as of {} (read-only). Clear \u{201c}As of\u{201d} to go back.",
                long_time(time)
            ),
        );
        println!(
            "objects: as of object {}: revision {}, {} fields, {} links",
            id,
            rev,
            nfields,
            links.len()
        );
    }

    fn name_of(&self, id: u64) -> String {
        self.all
            .iter()
            .find(|e| e.id == id)
            .map_or_else(|| format!("Object {id}"), |e| e.name.clone())
    }

    /// Type, fields and links of revision `rev` of `id`, and what links to `id` now.
    fn show_details(&mut self, ui: &mut Ui<Msg>, id: u64, rev: u64) {
        let rows = match self.detail_rows(id, rev) {
            Ok(rows) => rows,
            Err(Failure::Service(ModelError::Exhausted)) => {
                alloc::vec![(None, None, String::from("Too many links to show"))]
            }
            Err(f) => {
                self.say(ui, &describe(f));
                alloc::vec![(None, None, String::from("Details unavailable"))]
            }
        };
        self.set_details(ui, rows);
    }

    fn detail_rows(&mut self, id: u64, rev: u64) -> Result<Vec<DetailRow>, Failure> {
        let c = self.client.as_mut().ok_or(Failure::Protocol)?;
        let (rev, properties, binding) = c.properties(id, rev)?;
        let out = c.trace(Reference { id, revision: rev }, false)?;
        let used = c.trace(Reference { id, revision: 0 }, true)?;
        let impact = c.impact(id);
        let schema = c.schema(id, rev)?.1;
        let mut rows = self.provenance(rev);
        if let Some(b) = binding {
            let latest = self.all.iter().find(|e| e.id == b.id).map_or(0, |e| e.rev);
            let newer = if latest > b.revision {
                format!(", latest {latest}: Apply type to move")
            } else {
                String::new()
            };
            rows.push((
                Some(b.id),
                None,
                format!(
                    "Type: {} (revision {}{newer})",
                    self.name_of(b.id),
                    b.revision
                ),
            ));
        }
        self.is_type = schema.is_some();
        if let Some(schema) = &schema {
            rows.push((
                None,
                None,
                String::from("This is a type: Set and Remove change its fields"),
            ));
            for (k, r) in schema {
                rows.push((
                    None,
                    None,
                    format!(
                        "Type field  {k} \u{b7} {}{}",
                        kind_name(r.kind),
                        if r.required { " \u{b7} required" } else { "" }
                    ),
                ));
            }
            println!(
                "objects: type object {} revision {}: {} fields",
                id,
                rev,
                schema.len()
            );
        }
        let fields: Vec<DetailRow> = properties
            .iter()
            .filter_map(|(k, v)| {
                let text = match v {
                    Value::Text(t) => format!("Field  {k} = \"{t}\""),
                    Value::Integer(n) => format!("Field  {k} = {n}"),
                    Value::Boolean(b) => format!("Field  {k} = {}", if *b { "yes" } else { "no" }),
                    Value::Reference(_) => return None,
                };
                Some((None, Some((k.clone(), v.clone())), text))
            })
            .collect();
        let nfields = fields.len();
        if fields.is_empty() {
            rows.push((None, None, String::from("No fields")));
        }
        rows.extend(fields);
        let links: Vec<DetailRow> = out
            .iter()
            .filter_map(|e| match &e.relation {
                Relation::Property(k) => Some((
                    Some(e.target.id),
                    Some((k.clone(), Value::Reference(e.target))),
                    if e.target.revision == 0 {
                        format!(
                            "Link  {k} -> {} (live, now rev. {})",
                            self.name_of(e.target.id),
                            e.resolved_revision
                        )
                    } else {
                        format!(
                            "Link  {k} -> {} (pinned, rev. {})",
                            self.name_of(e.target.id),
                            e.target.revision
                        )
                    },
                )),
                _ => None,
            })
            .collect();
        let nlinks = links.len();
        if links.is_empty() {
            rows.push((None, None, String::from("No links")));
        }
        rows.extend(links);
        let users: Vec<DetailRow> = used
            .iter()
            .filter(|e| e.source.id != id)
            .filter_map(|e| match &e.relation {
                Relation::Property(k) if e.target.revision == 0 => Some((
                    Some(e.source.id),
                    None,
                    format!("Used by  {} \u{b7} {k} (live)", self.name_of(e.source.id)),
                )),
                Relation::Property(_) => None,
                Relation::Schema => Some((
                    Some(e.source.id),
                    None,
                    format!("Used by  {} \u{b7} type", self.name_of(e.source.id)),
                )),
                Relation::RestoredFrom => None,
            })
            .collect();
        let pinned: Vec<DetailRow> = used
            .iter()
            .filter(|e| e.source.id != id && e.target.revision != 0)
            .filter_map(|e| match &e.relation {
                Relation::Property(k) => Some((
                    Some(e.source.id),
                    None,
                    format!(
                        "Pinned (not affected)  {} \u{b7} {k} \u{b7} rev. {}",
                        self.name_of(e.source.id),
                        e.target.revision
                    ),
                )),
                _ => None,
            })
            .collect();
        let nusers = users.len();
        if users.is_empty() && pinned.is_empty() {
            rows.push((None, None, String::from("Not used by other documents")));
        }
        rows.extend(users);
        // What a change to it now can affect: live links only, followed transitively.
        let (affects, naffects) = match impact {
            Ok(v) if v.is_empty() => (
                alloc::vec![(None, None, String::from("Affects no other documents"))],
                0,
            ),
            Ok(v) => {
                let n = v.len();
                (
                    v.iter()
                        .map(|i| {
                            (
                                Some(i.id),
                                None,
                                format!("Affects  {} ({})", self.name_of(i.id), steps(i.distance)),
                            )
                        })
                        .collect(),
                    n,
                )
            }
            Err(Failure::Service(ModelError::Exhausted)) => (
                alloc::vec![(None, None, String::from("Affects more than 256 documents"))],
                usize::MAX,
            ),
            Err(f) => return Err(f),
        };
        rows.extend(affects);
        let npinned = pinned.len();
        rows.extend(pinned);
        println!(
            "objects: impact object {}: {} affected, {} pinned not affected",
            id,
            if naffects == usize::MAX {
                String::from("more than 256")
            } else {
                format!("{naffects}")
            },
            npinned
        );
        println!(
            "objects: details object {} revision {}: {} fields, {} links, used by {}",
            id, rev, nfields, nlinks, nusers
        );
        Ok(rows)
    }

    /// Who changed revision `rev` of the shown document, when, from where and why.
    fn provenance(&self, rev: u64) -> Vec<DetailRow> {
        let Some(r) = self.revs_info.iter().find(|r| r.rev == rev) else {
            return Vec::new();
        };
        let who = if r.principal == mbos_client::model::SYSTEM {
            String::from("system")
        } else {
            format!("user {}", r.principal)
        };
        let mut rows = Vec::new();
        match &r.stamp {
            None => rows.push((
                None,
                None,
                format!("Changed  time not recorded \u{b7} {who}"),
            )),
            Some(t) => {
                rows.push((
                    None,
                    None,
                    format!(
                        "Changed  {} \u{b7} {who} \u{b7} {}",
                        long_time(t.time),
                        t.source
                    ),
                ));
                if t.anomaly {
                    rows.push((
                        None,
                        None,
                        String::from("Clock anomaly: earlier than the change before it"),
                    ));
                }
                if !t.reason.is_empty() {
                    rows.push((None, None, format!("Reason  {}", t.reason)));
                }
                println!(
                    "objects: provenance object {} revision {}: time {} anomaly {} source {} reason \"{}\"",
                    self.id.unwrap_or(0),
                    rev,
                    t.time,
                    t.anomaly,
                    t.source,
                    t.reason
                );
            }
        }
        rows
    }

    fn set_details(&mut self, ui: &mut Ui<Msg>, rows: Vec<DetailRow>) {
        let n = rows.len();
        if let Some(l) = ui.list_model_mut::<Details>(self.details) {
            l.0 = rows;
        }
        ui.list_rows_changed(self.details, 0..n);
        ui.set_selected(self.details, None);
    }

    /// Selects the document a Details row names, switching to a place that shows it.
    fn follow(&mut self, ui: &mut Ui<Msg>, i: usize) {
        let Some(id) = ui
            .list_model::<Details>(self.details)
            .and_then(|l| l.0.get(i))
            .and_then(|(id, ..)| *id)
        else {
            return;
        };
        let Some(e) = self.all.iter().find(|e| e.id == id) else {
            return;
        };
        if !self.place.holds(e) {
            self.place = if e.trashed { Place::Trash } else { Place::All };
        }
        ui.set_text(self.search, "");
        println!("objects: followed link to object {}", id);
        self.reload(ui, Some(id));
    }

    /// A field or link row selected in Details: its name, kind and value go to the editor.
    fn pick_detail(&mut self, ui: &mut Ui<Msg>, i: usize) {
        let Some((key, value)) = ui
            .list_model::<Details>(self.details)
            .and_then(|l| l.0.get(i))
            .and_then(|(_, f, _)| f.clone())
        else {
            return;
        };
        ui.set_text(self.fname, &key);
        let (kind, text) = match &value {
            Value::Text(t) => (0, t.clone()),
            Value::Integer(n) => (1, format!("{n}")),
            Value::Boolean(b) => (2, String::from(if *b { "yes" } else { "no" })),
            Value::Reference(r) => {
                if let Some(at) = self.targets.iter().position(|t| *t == r.id) {
                    ui.set_selected(self.target, Some(at));
                }
                (if r.revision == 0 { 3 } else { 4 }, String::new())
            }
        };
        ui.set_text(self.fvalue, &text);
        ui.set_selected(self.kind, Some(kind));
        self.kind_changed(ui, kind);
    }

    /// Links take a target, other kinds a value.
    fn kind_changed(&mut self, ui: &mut Ui<Msg>, kind: usize) {
        ui.set_enabled(self.fvalue, kind < 3);
        ui.set_enabled(self.target, kind >= 3);
    }

    /// The link-target dropdown offers every readable document outside the Trash.
    fn update_targets(&mut self, ui: &mut Ui<Msg>) {
        let targets: Vec<u64> = self
            .all
            .iter()
            .filter(|e| !e.trashed)
            .map(|e| e.id)
            .collect();
        if targets != self.targets {
            let names: Vec<String> = targets.iter().map(|&t| self.name_of(t)).collect();
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            ui.set_items(self.target, &refs);
            ui.set_selected(self.target, if targets.is_empty() { None } else { Some(0) });
            self.targets = targets;
        }
        let types: Vec<u64> = self
            .all
            .iter()
            .filter(|e| e.is_type && !e.trashed)
            .map(|e| e.id)
            .collect();
        if types != self.types {
            let mut names = alloc::vec![String::from(MAKE_TYPE)];
            names.extend(types.iter().map(|&t| format!("Type: {}", self.name_of(t))));
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            ui.set_items(self.type_pick, &refs);
            ui.set_selected(self.type_pick, Some(0));
            self.types = types;
        }
    }

    /// The kind the editor's dropdown names, as a type rule's kind.
    fn rule_kind(&self, ui: &Ui<Msg>) -> Kind {
        match ui.selected(self.kind).unwrap_or(0) {
            0 => Kind::Text,
            1 => Kind::Integer,
            2 => Kind::Boolean,
            _ => Kind::Reference,
        }
    }

    /// "Apply type": with the first item, makes the document a type whose one field is the
    /// one named in the editor (kind, Required); with a type, binds the document to that
    /// type's latest revision with all its current fields (also how an entity moves to a
    /// newer revision of its type). Fields that do not fit are named; nothing changes.
    fn apply_type(&mut self, ui: &mut Ui<Msg>) {
        let Some(id) = self.id else { return };
        let base = self.rev;
        let pick = ui.selected(self.type_pick).unwrap_or(0);
        if pick == 0 {
            let key = String::from(ui.text(self.fname).trim());
            if !mbos_client::model::semantic::valid_key(&key) {
                self.say(
                    ui,
                    "Name its first field on the left: a type has at least one field.",
                );
                ui.focus(self.fname);
                return;
            }
            let rule = Rule {
                kind: self.rule_kind(ui),
                required: ui.checked(self.required),
            };
            if !self.note(ui, "") {
                return;
            }
            let schema = Schema::from([(key, rule)]);
            return match self
                .client
                .as_mut()
                .map(|c| c.define_schema(id, base, schema))
            {
                Some(Ok(rev)) => {
                    println!("objects: object {} is a type at revision {}", id, rev);
                    self.rev = 0;
                    self.reload(ui, Some(id));
                }
                Some(Err(Failure::Service(ModelError::Malformed))) => self.say(
                    ui,
                    "Only a document without fields or type can become a type.",
                ),
                Some(Err(f)) => self.say(ui, &describe(f)),
                None => {}
            };
        }
        let Some(&tid) = self.types.get(pick - 1) else {
            return;
        };
        let (Some((trev, Some(schema))), Some((_, properties, _))) = (
            self.client.as_mut().and_then(|c| c.schema(tid, 0).ok()),
            self.client
                .as_mut()
                .and_then(|c| c.properties(id, base).ok()),
        ) else {
            return self.say(ui, "The type or the document could not be read.");
        };
        let tname = self.name_of(tid);
        let mut wrong: Vec<String> = Vec::new();
        for (k, v) in &properties {
            let kind = match v {
                Value::Text(_) => Kind::Text,
                Value::Integer(_) => Kind::Integer,
                Value::Boolean(_) => Kind::Boolean,
                Value::Reference(_) => Kind::Reference,
            };
            match schema.get(k) {
                None => wrong.push(format!("{k}: not a field of {tname}")),
                Some(r) if r.kind != kind => {
                    wrong.push(format!("{k}: should be {}", kind_name(r.kind)))
                }
                Some(_) => {}
            }
        }
        for (k, r) in &schema {
            if r.required && !properties.contains_key(k) {
                wrong.push(format!("{k}: required, missing"));
            }
        }
        if !wrong.is_empty() {
            println!(
                "objects: type {} revision {} refused for object {}: {}",
                tid,
                trev,
                id,
                wrong.join("; ")
            );
            let mut text = format!(
                "\u{201c}{}\u{201d} does not fit {tname} (revision {trev}). Nothing was changed.",
                self.name_of(id)
            );
            for w in &wrong {
                text.push_str(&format!("\n\u{2022} {w}"));
            }
            self.dialogs.message(
                ui,
                MessageBox::new("Fields do not fit the type", &text)
                    .icon(Icon::Warning)
                    .button("OK"),
                Msg::StaleAnswer,
            );
            return;
        }
        let title = format!("Apply type \u{201c}{tname}\u{201d}?");
        self.confirm(
            ui,
            id,
            &title,
            "Apply",
            Pending::Bind(
                id,
                base,
                Reference {
                    id: tid,
                    revision: trev,
                },
                properties,
            ),
        );
    }

    /// Commits a type binding (confirmed, or affecting nothing).
    fn bind(
        &mut self,
        ui: &mut Ui<Msg>,
        id: u64,
        base: u64,
        ty: Reference,
        properties: mbos_client::model::semantic::Properties,
    ) {
        let (tid, trev, tname) = (ty.id, ty.revision, self.name_of(ty.id));
        if !self.note(ui, "") {
            return;
        }
        match self.client.as_mut().map(|c| c.bind_schema(id, base, ty, properties)) {
            Some(Ok(rev)) => {
                println!("objects: object {} has type {} revision {} as revision {}", id, tid, trev, rev);
                self.rev = 0;
                self.reload(ui, Some(id));
            }
            Some(Err(Failure::Service(ModelError::Malformed))) => self.say(ui, &format!(
                "\u{201c}{}\u{201d} cannot take type {tname}: a type, or an entity of another type, keeps its own.",
                self.name_of(id)
            )),
            Some(Err(Failure::Service(ModelError::Conflict))) => self.say(ui, "The document changed meanwhile: look again and retry."),
            Some(Err(f)) => self.say(ui, &describe(f)),
            None => {}
        }
    }

    /// Set or Remove on a type: a new revision of its definition with the field named in the
    /// editor (kind, Required) added, replaced or removed. Entities keep the revision they
    /// pinned until "Apply type" moves them.
    fn edit_type(&mut self, ui: &mut Ui<Msg>, id: u64, key: String, remove: bool) {
        let base = self.rev;
        let Some(Ok((_, Some(mut schema)))) = self.client.as_mut().map(|c| c.schema(id, base))
        else {
            return self.say(ui, "The type could not be read.");
        };
        if remove {
            if schema.remove(&key).is_none() {
                return self.say(
                    ui,
                    &format!("{} has no field \u{201c}{key}\u{201d}.", self.name_of(id)),
                );
            }
            if schema.is_empty() {
                return self.say(ui, "A type keeps at least one field.");
            }
        } else {
            schema.insert(
                key.clone(),
                Rule {
                    kind: self.rule_kind(ui),
                    required: ui.checked(self.required),
                },
            );
        }
        if !self.note(ui, "") {
            return;
        }
        match self
            .client
            .as_mut()
            .map(|c| c.define_schema(id, base, schema))
        {
            Some(Ok(rev)) => {
                println!(
                    "objects: {} type field {} of object {} as revision {}",
                    if remove { "removed" } else { "set" },
                    key,
                    id,
                    rev
                );
                self.rev = 0;
                self.reload(ui, Some(id));
            }
            Some(Err(f)) => self.say(ui, &describe(f)),
            None => {}
        }
    }

    /// The value the editor describes, or what is wrong with it.
    fn field_value(&self, ui: &Ui<Msg>) -> Result<Value, String> {
        let text = ui.text(self.fvalue).trim();
        match ui.selected(self.kind).unwrap_or(0) {
            0 if text.len() > mbos_client::model::semantic::MAX_VALUE => {
                Err("A text value holds up to 1024 bytes.".into())
            }
            0 => Ok(Value::Text(text.into())),
            1 => text
                .parse::<i64>()
                .map(Value::Integer)
                .map_err(|_| format!("\u{201c}{text}\u{201d} is not a whole number.")),
            2 => match text.to_lowercase().as_str() {
                "yes" | "true" | "y" | "1" => Ok(Value::Boolean(true)),
                "no" | "false" | "n" | "0" => Ok(Value::Boolean(false)),
                _ => Err("Yes/No takes yes or no.".into()),
            },
            kind => {
                let id = ui
                    .selected(self.target)
                    .and_then(|i| self.targets.get(i).copied())
                    .ok_or_else(|| String::from("Pick the document to link to."))?;
                // Pinned: the target's revision as listed now.
                let revision = if kind == 4 {
                    self.all.iter().find(|e| e.id == id).map_or(0, |e| e.rev)
                } else {
                    0
                };
                Ok(Value::Reference(Reference { id, revision }))
            }
        }
    }

    /// Sets (or removes) the field named in the editor, as a new revision on the one shown.
    /// The whole map is read at that revision and written back with it as the base, so the
    /// other fields are kept and a change made meanwhile is refused (a conflict).
    fn edit_field(&mut self, ui: &mut Ui<Msg>, remove: bool) {
        let Some(id) = self.id else { return };
        let key = String::from(ui.text(self.fname).trim());
        if !mbos_client::model::semantic::valid_key(&key) {
            self.say(ui, "A field name is 1 to 64 letters, digits, - or _.");
            ui.focus(self.fname);
            return;
        }
        if self.is_type {
            return self.edit_type(ui, id, key, remove);
        }
        let value = if remove {
            None
        } else {
            match self.field_value(ui) {
                Ok(v) => Some(v),
                Err(e) => return self.say(ui, &e),
            }
        };
        let base = self.rev;
        let read = match self.client.as_mut().map(|c| c.properties(id, base)) {
            Some(Ok(r)) => r,
            Some(Err(f)) => return self.say(ui, &describe(f)),
            None => return,
        };
        let mut properties = read.1;
        match &value {
            Some(v) => {
                properties.insert(key.clone(), v.clone());
            }
            None if properties.remove(&key).is_none() => {
                return self.say(ui, &format!("There is no field \u{201c}{key}\u{201d}."));
            }
            None => {}
        }
        let action = if remove { "Remove" } else { "Set" };
        let title = format!("{action} field \u{201c}{key}\u{201d}?");
        self.confirm(
            ui,
            id,
            &title,
            action,
            Pending::Field(id, base, key, remove, properties),
        );
    }

    /// Before a change to `id` commits: what it can affect through live links, transitively.
    /// Nothing affected, it commits at once; else the user confirms or cancels it.
    fn confirm(&mut self, ui: &mut Ui<Msg>, id: u64, title: &str, action: &str, change: Pending) {
        let affected = match self.client.as_mut().map(|c| c.impact(id)) {
            Some(Ok(v)) => Some(v),
            Some(Err(Failure::Service(ModelError::Exhausted))) => None,
            Some(Err(f)) => return self.say(ui, &describe(f)),
            None => return,
        };
        self.pending = Some(change);
        let text = match &affected {
            Some(v) if v.is_empty() => return self.run_pending(ui),
            Some(v) => {
                let mut t = format!(
                    "This change to \u{201c}{}\u{201d} can affect {} other document{} through live links:",
                    self.name_of(id),
                    v.len(),
                    if v.len() == 1 { "" } else { "s" }
                );
                for i in v.iter().take(8) {
                    t.push_str(&format!(
                        "\n\u{2022} {} ({})",
                        self.name_of(i.id),
                        steps(i.distance)
                    ));
                }
                if v.len() > 8 {
                    t.push_str(&format!("\n\u{2022} and {} more", v.len() - 8));
                }
                t.push_str("\nDocuments that pin a revision are not affected.");
                t
            }
            None => String::from(
                "This change can affect more than 256 other documents through live links.",
            ),
        };
        println!(
            "objects: confirm change to object {}: affects {}",
            id,
            affected
                .as_ref()
                .map_or(String::from("more than 256"), |v| format!("{}", v.len()))
        );
        self.dialogs.message(
            ui,
            MessageBox::new(title, &text)
                .icon(Icon::Info)
                .button(action)
                .cancel("Cancel"),
            Msg::ImpactAnswer,
        );
    }

    /// Commits the change held in `pending` (confirmed, or affecting nothing).
    fn run_pending(&mut self, ui: &mut Ui<Msg>) {
        match self.pending.take() {
            Some(Pending::Field(id, base, key, remove, properties)) => {
                self.save_field(ui, id, base, key, remove, properties)
            }
            Some(Pending::Bind(id, base, ty, properties)) => {
                self.bind(ui, id, base, ty, properties)
            }
            Some(Pending::Restore(id, base, rev)) => self.commit_restore(ui, id, base, rev),
            Some(Pending::Revision(path, id, base)) => self.import(ui, &path, Some((id, base))),
            None => {}
        }
    }

    /// Commits a field change (confirmed, or affecting nothing).
    fn save_field(
        &mut self,
        ui: &mut Ui<Msg>,
        id: u64,
        base: u64,
        key: String,
        remove: bool,
        properties: mbos_client::model::semantic::Properties,
    ) {
        if !self.note(ui, "") {
            return;
        }
        match self
            .client
            .as_mut()
            .map(|c| c.write_properties(id, base, properties))
        {
            Some(Ok(rev)) => {
                self.noted(ui);
                println!(
                    "objects: {} field {} of object {} as revision {}",
                    if remove { "removed" } else { "set" },
                    key,
                    id,
                    rev
                );
                self.say(
                    ui,
                    &format!(
                        "{} \u{201c}{key}\u{201d}",
                        if remove { "Removed" } else { "Set" }
                    ),
                );
                ui.set_text(self.fvalue, "");
                self.rev = 0;
                self.reload(ui, Some(id));
            }
            Some(Err(Failure::Service(ModelError::Conflict))) => {
                println!(
                    "objects: field change on object {} refused: revision {} is not the latest",
                    id, base
                );
                let text = format!(
                    "This change was made on revision {base}, but the document is now at revision {}. Nothing was saved. Reload shows the latest revision; then make the change again.",
                    self.latest.max(base + 1)
                );
                self.dialogs.message(
                    ui,
                    MessageBox::new("The document changed", &text)
                        .icon(Icon::Info)
                        .button("Reload")
                        .cancel("Cancel"),
                    Msg::StaleAnswer,
                );
            }
            Some(Err(Failure::Service(ModelError::NotFound))) => self.say(
                ui,
                "The linked document does not exist (any more): nothing saved.",
            ),
            Some(Err(Failure::Service(ModelError::Malformed))) => self.say(
                ui,
                "Not accepted: too many fields, or not what this document's type allows.",
            ),
            Some(Err(f)) => self.say(ui, &describe(f)),
            None => {}
        }
    }

    fn create(&mut self, ui: &mut Ui<Msg>) {
        let name = String::from(ui.text(self.name_field).trim());
        if name.is_empty() {
            self.say(ui, "Type a name for the new document first.");
            ui.focus(self.name_field);
            return;
        }
        if !self.note(ui, "") {
            return;
        }
        if let Some(Reply::Committed { id, .. }) = self.call(
            ui,
            &Req::Create {
                name: name.clone(),
                text: String::new(),
            },
        ) {
            self.noted(ui);
            println!("objects: created object {} \"{}\"", id, name);
            ui.set_text(self.name_field, "");
            self.say(ui, &format!("Created \u{201c}{name}\u{201d}"));
            self.show_new(ui, id);
            self.open(ui);
        }
    }

    /// Whether the latest revision of `id` is file content (not text).
    fn is_file(&self, id: u64) -> bool {
        self.all.iter().any(|e| e.id == id && e.is_file)
    }

    fn open(&mut self, ui: &mut Ui<Msg>) {
        let Some(id) = self.id else { return };
        // D3: files are kept and exported, not opened.
        if self.is_file(id) {
            return self.say(
                ui,
                "A file is kept as it is: export it (Ctrl+E) to use it in another program.",
            );
        }
        let h = match self.client.as_mut().map(|c| c.delegate_object(id, true)) {
            Some(Ok(h)) => h,
            Some(Err(f)) => return self.say(ui, &describe(f)),
            None => return,
        };
        match Command::new("/bin/editor")
            .arg("--object")
            .arg(&format!("{id}"))
            .handle(h)
            .spawn()
        {
            Ok(p) => {
                println!(
                    "objects: opened object {} in the editor (pid {})",
                    id,
                    p.pid()
                );
                self.say(ui, "Opened in the Editor");
            }
            Err(e) => self.say(ui, &format!("Cannot start the Editor ({e:?})")),
        }
    }

    /// The Thread view of the selected document, over a read-only channel of this app's
    /// principal (ADR-0025): it reads what Documents reads and writes nothing.
    fn thread(&mut self, ui: &mut Ui<Msg>) {
        let Some(id) = self.id else { return };
        let h = match self.client.as_mut().map(|c| c.delegate_read()) {
            Some(Ok(h)) => h,
            Some(Err(f)) => return self.say(ui, &describe(f)),
            None => return,
        };
        match Command::new("/bin/thread")
            .arg("--object")
            .arg(&format!("{id}"))
            .handle(h)
            .spawn()
        {
            Ok(p) => {
                println!(
                    "objects: opened the thread of object {} (pid {})",
                    id,
                    p.pid()
                );
                self.say(ui, "Opened the Thread view");
            }
            Err(e) => self.say(ui, &format!("Cannot start Thread ({e:?})")),
        }
    }

    /// The person's baselines, over a channel of this app's principal without the backup
    /// grant (ADR-0029).
    fn baselines(&mut self, ui: &mut Ui<Msg>) {
        let h = match self.client.as_mut().map(|c| c.delegate()) {
            Some(Ok(h)) => h,
            Some(Err(f)) => return self.say(ui, &describe(f)),
            None => return,
        };
        match Command::new("/bin/baselines").handle(h).spawn() {
            Ok(p) => {
                println!("objects: opened Baselines (pid {})", p.pid());
                self.say(ui, "Opened Baselines");
            }
            Err(e) => self.say(ui, &format!("Cannot start Baselines ({e:?})")),
        }
    }

    fn ask_restore(&mut self, ui: &mut Ui<Msg>) {
        if self.id.is_none() || self.rev == self.latest {
            return;
        }
        let text = format!(
            "Revision {} becomes the current text as a new revision {}. Nothing is deleted: every revision stays in the history.",
            self.rev,
            self.latest + 1
        );
        self.dialogs.message(
            ui,
            MessageBox::new("Restore this revision?", &text)
                .icon(Icon::Refresh)
                .button("Restore")
                .cancel("Cancel"),
            Msg::Answer,
        );
    }

    fn restore(&mut self, ui: &mut Ui<Msg>) {
        let Some(id) = self.id else { return };
        let (base, rev) = (self.latest, self.rev);
        let title = format!("Restore revision {rev}?");
        self.confirm(ui, id, &title, "Restore", Pending::Restore(id, base, rev));
    }

    /// Commits a restore (confirmed, or affecting nothing).
    fn commit_restore(&mut self, ui: &mut Ui<Msg>, id: u64, base: u64, rev: u64) {
        if !self.note(ui, "") {
            return;
        }
        if let Some(Reply::Committed { rev: new, .. }) =
            self.call(ui, &Req::Restore { id, base, rev })
        {
            self.noted(ui);
            println!(
                "objects: restored object {} revision {} as {}",
                id, rev, new
            );
            self.say(ui, &format!("Restored revision {rev} as revision {new}"));
            self.reload(ui, Some(id));
        }
    }

    fn service(&mut self, ui: &mut Ui<Msg>, observed: u32) {
        if observed & signals::PEER_CLOSED != 0 {
            // The service restarts by itself (init); this window's channel to it does not.
            println!("objects: the document store went away");
            self.say(
                ui,
                "The document store restarted: close Documents and open it again",
            );
            return;
        }
        let changes = self
            .client
            .as_mut()
            .map(|c| c.take_changes())
            .unwrap_or_default();
        if let Some((id, rev)) = changes.last() {
            println!("objects: object {} now at revision {}", id, rev);
            // Showing the newest revision: follow to the new one; else keep the one shown.
            let follow = self.id.filter(|_| self.rev == self.latest);
            self.reload(ui, follow);
        }
    }
}

impl App for Explorer {
    type Msg = Msg;
    fn update(&mut self, ui: &mut Ui<Msg>, msg: Msg) {
        match msg {
            Msg::Dialog(m) => self.dialogs.update(ui, m),
            Msg::Pick(i) => self.show(ui, i, true),
            Msg::Open(i) => {
                self.show(ui, i, true);
                self.open(ui);
            }
            Msg::OpenSelected => self.open(ui),
            Msg::Thread => self.thread(ui),
            Msg::Baselines => self.baselines(ui),
            Msg::NewName => {}
            Msg::Create => self.create(ui),
            Msg::PickRev(i) => {
                if let Some(r) = ui
                    .list_model::<Revs>(self.revs)
                    .and_then(|l| l.0.get(i))
                    .map(|(r, _)| r.rev)
                {
                    self.rev = r;
                    self.show_rev(ui);
                }
            }
            Msg::Restore => self.ask_restore(ui),
            Msg::Answer(Some(0)) => self.restore(ui),
            Msg::Answer(_) => {}
            Msg::Service(o) => self.service(ui, o),
            Msg::FocusName => ui.focus(self.name_field),
            Msg::Search => self.reload(ui, None),
            Msg::FocusSearch => ui.focus(self.search),
            Msg::Place(i) => self.pick_place(ui, i),
            Msg::FocusPlaces => ui.focus(self.places),
            Msg::Rename => self.rename(ui),
            Msg::FocusRename if self.id.is_some() => ui.focus(self.rename),
            Msg::Move => self.move_to(ui),
            Msg::FocusMove if self.id.is_some() => ui.focus(self.collection),
            Msg::FocusRename | Msg::FocusMove => {}
            Msg::Trash => {
                if self.id.is_some() {
                    self.set(ui, Field::Trashed(!self.trashed));
                }
            }
            Msg::Import => {
                self.dialogs
                    .file(ui, FileDialog::open().title("Import a File"), Msg::Imported)
            }
            Msg::Imported(Some(p)) => self.import(ui, &p, None),
            Msg::ImportRevision => {
                if let Some(id) = self.id {
                    self.dialogs.file(
                        ui,
                        FileDialog::open().title(&format!(
                            "Import as a New Revision of \u{201c}{}\u{201d}",
                            self.name_of(id)
                        )),
                        Msg::ImportedRevision,
                    );
                }
            }
            Msg::ImportedRevision(Some(p)) => {
                if let Some(id) = self.id {
                    let latest = self.all.iter().find(|e| e.id == id).map_or(0, |e| e.rev);
                    let title = String::from("Import a new revision?");
                    self.confirm(ui, id, &title, "Import", Pending::Revision(p, id, latest));
                }
            }
            Msg::ImportedRevision(None) => {}
            Msg::Export => {
                if self.id.is_some() {
                    let name = String::from(ui.text(self.rename).trim());
                    let dialog = if self.id.is_some_and(|id| self.is_file(id)) {
                        FileDialog::save(&name).title("Export File")
                    } else {
                        FileDialog::save(&format!("{name}.txt"))
                            .title("Export Document")
                            .filter("Text", &["txt"])
                    };
                    self.dialogs.file(ui, dialog, Msg::Exported);
                }
            }
            Msg::Exported(Some(p)) => self.export(ui, &p),
            Msg::Imported(None) | Msg::Exported(None) => {}
            Msg::Backup | Msg::PickBackup if self.whole_journal_refused(ui) => {}
            Msg::Backup => {
                self.backup(ui, "MBOS-backup");
            }
            Msg::Share => self.ask_share(ui),
            Msg::ShareWith(pick) => self.ask_access(ui, pick),
            Msg::ShareAccess(access) => self.share(ui, access),
            Msg::Approval => self.ask_approval(ui),
            Msg::Govern(Some(0)) => self.govern(ui, true),
            Msg::Govern(_) => {}
            Msg::PickProposal(pick) => self.pick_proposal(ui, pick),
            Msg::Decision(answer) => self.decide(ui, answer),
            Msg::PickBackup => self.dialogs.file(
                ui,
                FileDialog::open()
                    .title("Restore a Backup")
                    .dir(BACKUPS)
                    .filter("MBOS backup", &["mbos"]),
                Msg::BackupPicked,
            ),
            Msg::BackupPicked(Some(p)) => self.ask_restore_backup(ui, p),
            Msg::RestoreAnswer(Some(0)) => self.restore_backup(ui),
            Msg::RestoreAnyway(Some(0)) => self.replace_with_backup(ui),
            Msg::Restored => ui.close(),
            Msg::FollowLink(i) => self.follow(ui, i),
            Msg::FocusReason => ui.focus(self.reason),
            Msg::PickDetail(i) => self.pick_detail(ui, i),
            Msg::Kind(k) => self.kind_changed(ui, k),
            Msg::SetField => self.edit_field(ui, false),
            Msg::RemoveField => self.edit_field(ui, true),
            Msg::FocusField if self.id.is_some() => ui.focus(self.fname),
            Msg::FocusField => {}
            Msg::StaleAnswer(Some(0)) => {
                self.rev = 0;
                self.reload(ui, self.id);
            }
            Msg::StaleAnswer(_) => {}
            Msg::ImpactAnswer(Some(0)) => self.run_pending(ui),
            Msg::ImpactAnswer(_) => self.pending = None,
            Msg::AsOf => self.view_as_of(ui),
            Msg::ApplyType => self.apply_type(ui),
            Msg::FocusAsOf if self.id.is_some() => ui.focus(self.as_of_field),
            Msg::FocusAsOf => {}
            Msg::BackupPicked(None) | Msg::RestoreAnswer(_) | Msg::RestoreAnyway(_) => {
                self.restore_from = None
            }
        }
    }
}

fn main() -> i32 {
    vibe_app::run(
        WindowOptions::new("Documents", 940, 600)
            .min_size(640, 420)
            .app("Documents", Icon::FileText),
        Explorer::new,
    )
}
