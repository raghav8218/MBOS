//! `cargo xtask e2e --only mbos` (MBOS patch): the first vertical slice of the model
//! service, through the real desktop with injected mouse and keyboard, two boots on one
//! scratch disk (`target/e2e/mbos.img`, recreated every run). Screenshots
//! `target/e2e/mbos-*.png`, serial logs `target/e2e/serial-mbos-*.log`.
//!
//! Boot 1: desktop → Documents (Object Explorer) from the launcher → create "Meeting
//! notes" → it opens in the Editor (A) → type, save (revision 2; the explorer follows the
//! change notice) → a second Editor (B) on the same object from the explorer, over a
//! delegated channel → both edit; B saves (revision 3); A had unsaved changes, so it is
//! told, and its save is refused as stale → an editor started from a terminal (no model
//! capability) cannot open the object.
//! The service adds the built-in guide ([`GUIDE`] documents) on the first start, so the
//! explorer opens on it and the new document is object [`ID`].
//! Boot 2: search finds the document at revision 3 with its history; revision 2 is shown
//! and restored (confirmation) as revision 4, which the Editor opens. Then it is renamed,
//! moved to a collection and exported to a file, the file is imported as a new document,
//! which goes to the Trash (shown in the Trash view) and is put back; a search for absent
//! words finds nothing.
//! Every revision shows who changed it, when and from where (ADR-0022); the restore is
//! given a reason, which Details shows and the journal keeps.
//! A number field and a pinned link to the guide's "Collegamenti" are set with the
//! mouse; a change made on an older revision is refused with an offer to reload.
//! Step 4: Details lists what a change can affect (two documents, one two steps away,
//! through a cycle) and pinned documents apart; a field change that affects others asks
//! first.
//! Step 5: the document as of the seconds of two earlier revisions, read-only, and a
//! refusal before the first dated change.
//! Step 6: a type made with the mouse, an entity refused then accepted, a link to it, a
//! search by field, the type evolved and one entity moved to it explicitly.
//! Step 7: a binary file imported, pinned, imported again as a new revision, exported byte
//! for byte.
//! Thread (end of boot 1): Ctrl+G on the guide's "Collegamenti" opens the read-only Thread
//! view (a live and a pinned link drawn); a click selects a box; the window is closed.
//! Baselines (`e2e_mbos_baselines.rs`) follow on the persons' disk.
//! Host: the journal on the image replays (the guest's own `mbos-model` code) to exactly
//! those revisions and attributes, each by the desktop principal, after the guide.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::e2e::{Image, Report, shot};
use crate::screenshot::{Session, SessionOpts};

#[path = "e2e_mbos_agents.rs"]
mod agents;
#[path = "e2e_mbos_baselines.rs"]
mod baselines;
#[path = "e2e_mbos_transfer.rs"]
mod transfer;

const T: Duration = Duration::from_secs(30);
const NAME: &str = "Meeting notes";
const A_TEXT: &str = "Agenda: review the model service";
const B_TEXT: &str = " and decide the next slice";
const A_LATE: &str = " (draft from A)";
/// Files of the built-in guide (`assets/share/mbos/guide`, checked at the start).
const GUIDE: u64 = 9;
/// Records of the guide: create and collection per file, one links record (file 09).
/// With the installation's identity, recorded after the guide (ADR-0032).
const GUIDE_RECORDS: u64 = 2 * GUIDE + 2;
/// The document the test creates: the first after the guide.
const ID: u64 = GUIDE + 1;
const RENAMED: &str = "Team meeting notes";
const COLLECTION: &str = "Work";
/// A file in Home, larger than one channel message, imported in the Documents phase.
const REPORT: &str = "Annual report";
/// Made after the backup, gone once it is restored.
const LATER: &str = "Draft after the backup";
const REPORT_FILE: &str = "/home/annual-report.txt";
/// Centre of the first Details row, below the window content's top.
const DETAILS_Y: i32 = 279;
/// The field editor under Details (centres, from the content's top-left): name, kind,
/// value on one row; link target, Set on the next; Required, the type and Apply type on
/// the last. The kind list opens above its box, one 30 px row per kind (`KINDS`), its
/// last row 40 px above the box.
const FIELD: (i32, i32) = (587, 456);
const KIND: (i32, i32) = (707, 456);
const VALUE: (i32, i32) = (851, 456);
const TARGET: (i32, i32) = (640, 494);
const SET: (i32, i32) = (793, 494);
const REQUIRED: (i32, i32) = (541, 532);
const TYPE: (i32, i32) = (720, 532);
const APPLY: (i32, i32) = (872, 532);
/// Step 6: the type, two entities of it.
const PERSON: &str = "Person";
/// Step 7: a quote as a binary file, its second version, and where it is exported.
const QUOTE_FILE: &str = "/home/offerta.pdf";
const QUOTE2_FILE: &str = "/home/revisione.pdf";
const EXPORTED_FILE: &str = "/home/esportato.pdf";
const MARIO: &str = "Mario Rossi";
const ANNA: &str = "Anna Bianchi";
/// The reason typed for the restore (ADR-0022).
const REASON: &str = "back to the agreed agenda";

/// About 200 KB of text with many-byte characters; its last line holds a unique word.
fn report_text() -> String {
    let mut s = format!("# {REPORT}\n");
    for i in 0..4000 {
        s.push_str(&format!(
            "{i:04}. Résumé of the quarter: costs, café, 東京 office ✓\n"
        ));
    }
    s.push_str("Appendix: zanzibar\n");
    s
}

fn sleep(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

#[derive(Clone, Copy, Debug)]
struct R {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl R {
    fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.w && y < self.y + self.h
    }
}

#[derive(Debug)]
struct Win {
    id: String,
    title: String,
    frame: R,
    content: R,
}

fn rect(pos: &str, size: &str) -> Option<R> {
    let (x, y) = pos.split_once(',')?;
    let (w, h) = size.split_once('x')?;
    Some(R {
        x: x.parse().ok()?,
        y: y.parse().ok()?,
        w: w.parse().ok()?,
        h: h.parse().ok()?,
    })
}

/// The window list of the newest `wmlog` report, topmost last as the compositor prints it.
fn windows(s: &Session) -> Vec<Win> {
    let log = s.serial_lines();
    let Some(start) = log.iter().rposition(|l| l.contains("compositor: windows ")) else {
        return Vec::new();
    };
    let mut v = Vec::new();
    for l in &log[start + 1..] {
        let Some(rest) = l.split("compositor: window ").nth(1) else {
            continue;
        };
        let Some((id, rest)) = rest.split_once(' ') else {
            continue;
        };
        let Some((title, geo)) = rest.rsplit_once("\" frame ") else {
            continue;
        };
        let f: Vec<&str> = geo.split_whitespace().collect();
        let (Some(frame), Some(content)) = (
            f.first().zip(f.get(1)).and_then(|(p, s)| rect(p, s)),
            f.get(3).zip(f.get(4)).and_then(|(p, s)| rect(p, s)),
        ) else {
            continue;
        };
        v.push(Win {
            id: id.into(),
            title: title.trim_start_matches('"').into(),
            frame,
            content,
        });
    }
    v
}

/// A report's window lines may still be arriving after its header: looked up a few times.
fn find(s: &Session, id: &str) -> Result<Win, String> {
    for _ in 0..10 {
        if let Some(w) = windows(s).into_iter().find(|w| w.id == id) {
            return Ok(w);
        }
        sleep(200);
    }
    Err(format!("window {id} not in the list"))
}

/// Waits for a new window whose title contains `title` (not one of `known`).
fn new_window(s: &mut Session, title: &str, known: &[&str]) -> Result<Win, String> {
    for _ in 0..40 {
        sleep(500);
        if let Some(w) = windows(s)
            .into_iter()
            .find(|w| w.title.contains(title) && !known.contains(&w.id.as_str()))
        {
            sleep(400);
            return find(s, &w.id);
        }
    }
    Err(format!("no new \"{title}\" window"))
}

fn double_click(s: &mut Session, x: i32, y: i32) -> Result<(), String> {
    s.move_to(x.max(0) as u32, y.max(0) as u32)?;
    sleep(40);
    for _ in 0..2 {
        s.button("left", true)?;
        sleep(30);
        s.button("left", false)?;
        sleep(60);
    }
    sleep(300);
    Ok(())
}

fn click(s: &mut Session, x: i32, y: i32) -> Result<(), String> {
    s.move_to(x.max(0) as u32, y.max(0) as u32)?;
    sleep(40);
    s.button("left", true)?;
    sleep(30);
    s.button("left", false)?;
    sleep(300);
    Ok(())
}

/// Points of window `w` that no window above it covers (the compositor lists windows bottom
/// to top), away from the resize borders: its title bar first (a click there only focuses
/// and raises), then its content.
fn uncovered(all: &[Win], w: &Win) -> Vec<(i32, i32)> {
    let (f, c) = (w.frame, w.content);
    let above: Vec<&Win> = all.iter().skip_while(|o| o.id != w.id).skip(1).collect();
    let title = (f.y + 10..c.y - 8)
        .step_by(6)
        .flat_map(|y| (f.x + 60..f.x + f.w - 150).step_by(12).map(move |x| (x, y)));
    let body = (c.y + 40..c.y + c.h - 24)
        .step_by(8)
        .flat_map(|y| (c.x + 24..c.x + c.w - 24).step_by(8).map(move |x| (x, y)));
    title
        .chain(body)
        // Resize handles reach a few pixels outside a frame: keep clear of them too.
        .filter(|&(x, y)| {
            !above.iter().any(|o| {
                let f = o.frame;
                R {
                    x: f.x - 16,
                    y: f.y - 16,
                    w: f.w + 32,
                    h: f.h + 32,
                }
                .contains(x, y)
            })
        })
        .collect()
}

/// Drags window `id` (the topmost, just opened) by its title bar so its frame starts at
/// `(x, y)`, then waits for the new geometry.
fn drag_to(s: &mut Session, id: &str, x: i32, y: i32) -> Result<Win, String> {
    let w = find(s, id)?;
    let grab = (w.frame.x + 120, w.frame.y + (w.content.y - w.frame.y) / 2);
    let (dx, dy) = (x - w.frame.x, y - w.frame.y);
    s.move_to(grab.0 as u32, grab.1 as u32)?;
    sleep(60);
    s.button("left", true)?;
    for i in 1..=10 {
        sleep(30);
        s.move_to(
            (grab.0 + dx * i / 10).max(0) as u32,
            (grab.1 + dy * i / 10).max(0) as u32,
        )?;
    }
    sleep(60);
    s.button("left", false)?;
    for _ in 0..20 {
        sleep(300);
        let w = find(s, id)?;
        if (w.frame.x, w.frame.y) == (x, y) {
            return Ok(w);
        }
    }
    Err(format!("window {id} did not move to {x},{y}"))
}

/// Focuses window `id` with a click where nothing covers it; checks the compositor says so.
fn focus(s: &mut Session, id: &str) -> Result<(), String> {
    for _ in 0..3 {
        let all = windows(s);
        let w = all.iter().find(|w| w.id == id).ok_or("window gone")?;
        let &(x, y) = uncovered(&all, w)
            .first()
            .ok_or_else(|| format!("window {id} is covered"))?;
        click(s, x, y)?;
        for _ in 0..10 {
            sleep(300);
            if focused(s).as_deref() == Some(id) {
                return Ok(());
            }
        }
    }
    Err(format!("window {id} did not take the focus"))
}

/// The focused window of the newest `wmlog` report.
fn focused(s: &Session) -> Option<String> {
    let log = s.serial_lines();
    let start = log
        .iter()
        .rposition(|l| l.contains("compositor: windows "))?;
    log[start + 1..]
        .iter()
        .filter(|l| l.contains("compositor: window "))
        .find(|l| l.contains(" focused"))
        .and_then(|l| {
            l.split("compositor: window ")
                .nth(1)?
                .split(' ')
                .next()
                .map(String::from)
        })
}

fn launch(s: &mut Session, query: &str) -> Result<(), String> {
    s.chord(&["meta_l"])?;
    sleep(500);
    s.type_text(query)?;
    sleep(300);
    s.chord(&["ret"])
}

/// A screenshot that is not blank: many distinct colours (a desktop, not a flat fill).
fn evidence(s: &mut Session, r: &mut Report, name: &str, out: &Path) -> Result<Image, String> {
    sleep(600);
    let img = shot(s, name, out)?;
    let mut seen = std::collections::HashSet::new();
    for y in (0..img.h).step_by(7) {
        for x in (0..img.w).step_by(7) {
            seen.insert(img.at(x, y));
        }
    }
    r.check(seen.len() > 40, || {
        format!("{name}: screen looks blank ({} colours)", seen.len())
    });
    Ok(img)
}

fn wait(s: &mut Session, r: &mut Report, text: &str) -> bool {
    let ok = s.wait_serial(text, T);
    r.check(ok.is_ok(), || {
        format!(
            "expected \"{text}\": {}",
            ok.as_ref().err().map_or("", |e| e.as_str())
        )
    });
    ok.is_ok()
}

/// Waits for every line of `texts`, in any order, printed after `mark`.
fn wait_all(s: &mut Session, r: &mut Report, mark: usize, texts: &[&str]) {
    for t in texts {
        s.rewind(mark);
        wait(s, r, t);
    }
}

fn disk(out: &Path) -> PathBuf {
    out.join("mbos.img")
}

/// The person the desktop tests log in as (ADR-0027): the first account, the administrator.
const LOGIN_NAME: &str = "Tester";
const PASSWORD: &str = "tester-password";
/// Where a program left running by the first person keeps writing the time.
const ALIVE: &str = "/alive";
/// Records each boot's login adds; the first boot also creates the account.
const LOGIN_RECORDS: u64 = 1;
const ACCOUNT_RECORDS: u64 = 1;

/// The launcher's Log out with no one logged in opens the login window: creates the account
/// on a disk without one, or logs in; the session must start (model apps are bound to it).
fn sign_in(s: &mut Session, first: bool) -> Result<(), String> {
    sign_in_as(s, LOGIN_NAME, PASSWORD, first, 1000)
}

fn sign_in_as(
    s: &mut Session,
    name: &str,
    password: &str,
    first: bool,
    principal: u32,
) -> Result<(), String> {
    let mark = s.position();
    launch(s, "log out")?;
    s.wait_serial("compositor: launched /bin/login", T)?;
    sleep(1500);
    s.type_text(name)?;
    s.chord(&["tab"])?;
    s.type_text(password)?;
    if first {
        s.chord(&["tab"])?;
        s.type_text(password)?;
    }
    s.chord(&["ret"])?;
    if first {
        keep_key(s)?;
    }
    s.wait_serial(&format!("compositor: session of {principal} ({name})"), T)?;
    s.rewind(mark);
    sleep(800);
    Ok(())
}

/// The recovery key is shown (ADR-0034); the button says it is written down.
fn keep_key(s: &mut Session) -> Result<(), String> {
    s.wait_serial("login: recovery key shown", T)?;
    sleep(1000);
    s.chord(&["tab"])?;
    s.chord(&["spc"])
}

/// After modeld started again: the documents are locked, so Documents asks for a login
/// first and opens after it.
fn reopen(s: &mut Session, r: &mut Report, out: &Path, shot: &str) -> Result<(), String> {
    launch(s, "docu")?;
    wait(s, r, "compositor: the documents are locked, log in again");
    wait(s, r, "compositor: launched /bin/login");
    sleep(1500);
    evidence(s, r, shot, out)?;
    s.type_text(LOGIN_NAME)?;
    s.chord(&["tab"])?;
    s.type_text(PASSWORD)?;
    s.chord(&["ret"])?;
    wait(s, r, "modeld: ready, ");
    wait(s, r, "objects: window shown");
    sleep(800);
    Ok(())
}

/// Persons on their own disk (ADR-0027): the administrator adds Bruno in People and makes
/// a document; after Log out, Bruno logs in and does not find it.
fn persons(s: &mut Session, r: &mut Report, out: &Path) -> Result<(), String> {
    // Documents with no one logged in opens the login window; closed, the next try opens
    // another (the compositor notices it went away).
    for _ in 0..2 {
        let mark = s.position();
        launch(s, "docu")?;
        wait(s, r, "compositor: launched /bin/login");
        new_window(s, "Log in", &[])?;
        s.chord(&["alt", "f4"])?;
        sleep(1500);
        s.rewind(mark);
    }
    let mark = s.position();
    launch(s, "log out")?;
    s.wait_serial("compositor: launched /bin/login", T)?;
    sleep(1500);
    s.type_text(LOGIN_NAME)?;
    s.chord(&["tab"])?;
    s.type_text(PASSWORD)?;
    s.chord(&["tab"])?;
    s.type_text(PASSWORD)?;
    s.chord(&["ret"])?;
    s.wait_serial("login: recovery key shown", T)?;
    s.rewind(mark);
    sleep(1000);
    evidence(s, r, "mbos-29-recovery-key", out)?;
    keep_key(s)?;
    s.wait_serial("compositor: session of 1000 (Tester)", T)?;
    launch(s, "peop")?;
    wait(s, r, "login: people window for Tester");
    sleep(1200);
    s.type_text("Bruno")?;
    s.chord(&["tab"])?;
    s.type_text("bruno-password")?;
    s.chord(&["ret"])?;
    wait(s, r, "login: added Bruno");
    evidence(s, r, "mbos-30-people", out)?;
    launch(s, "docu")?;
    wait(s, r, "objects: window shown");
    new_window(s, "Documents", &[])?;
    s.chord(&["ctrl", "n"])?;
    s.type_text("Tester private")?;
    s.chord(&["ret"])?;
    wait(s, r, "\"Tester private\"");
    // A program without a window, started from a terminal: it must not outlive the session.
    launch(s, "term")?;
    wait(s, r, "compositor: launched /bin/terminal");
    sleep(2500);
    s.type_text(&format!(
        "sh -c 'while true; do date +%s > /data{ALIVE}; sleep 1; done' &"
    ))?;
    s.chord(&["ret"])?;
    sleep(3000);
    let mark = s.position();
    sign_in_as(s, "Bruno", "bruno-password", false, 1001)?;
    s.rewind(mark);
    wait(s, r, "compositor: session of 1000 ended");
    wait(s, r, "programs of the session, 0 left");
    launch(s, "docu")?;
    wait(s, r, "objects: window shown");
    new_window(s, "Documents", &[])?;
    s.chord(&["ctrl", "f"])?;
    s.type_text("private")?;
    wait(s, r, "objects: search \"private\": 0 matches");
    evidence(s, r, "mbos-31-bruno-documents", out)?;
    governed(s, r, out)
}

/// Mandatory governance (ADR-0028, ADR-0030), continuing `persons` (Bruno logged in):
/// Tester makes "Contratto", lets Bruno edit it and requires approval; Bruno's text, field
/// and new name become one proposal; Tester reads the whole of it in Approvals and approves.
fn governed(s: &mut Session, r: &mut Report, out: &Path) -> Result<(), String> {
    let mark = s.position();
    sign_in(s, false)?;
    s.rewind(mark);
    wait(s, r, "compositor: session of 1001 ended");
    launch(s, "docu")?;
    wait(s, r, "objects: window shown");
    let docs = new_window(s, "Documents", &[])?;
    s.chord(&["ctrl", "n"])?;
    s.type_text("Contratto")?;
    s.chord(&["ret"])?;
    wait(s, r, "\"Contratto\" at revision 1");
    new_window(s, "Editor", &[&docs.id])?;
    s.chord(&["alt", "f4"])?;
    sleep(1200);
    // Only Bruno to share with: straight to the access question. Tab goes left to right
    // from Cancel: the third is "Can edit".
    s.chord(&["ctrl", "u"])?;
    sleep(1200);
    for _ in 0..3 {
        s.chord(&["tab"])?;
    }
    s.chord(&["ret"])?;
    wait(s, r, "with 1001: 1");
    s.chord(&["ctrl", "p"])?;
    sleep(1200);
    s.chord(&["ret"])?;
    wait(s, r, "objects: approval of object");
    evidence(s, r, "mbos-32-requires-approval", out)?;
    // Bruno edits it: the save is a proposal.
    let mark = s.position();
    sign_in_as(s, "Bruno", "bruno-password", false, 1001)?;
    s.rewind(mark);
    launch(s, "docu")?;
    wait(s, r, "objects: window shown");
    let docs = new_window(s, "Documents", &[])?;
    s.chord(&["ctrl", "f"])?;
    s.type_text("Contratto")?;
    wait(s, r, "objects: search \"Contratto\": 1 matches");
    s.chord(&["ctrl", "o"])?;
    wait(s, r, "\"Contratto\" at revision 1");
    new_window(s, "Editor", &[&docs.id])?;
    s.chord(&["ctrl", "end"])?;
    s.type_text(" Bruno's clause.")?;
    s.chord(&["ctrl", "s"])?;
    wait(s, r, "as proposal 1");
    evidence(s, r, "mbos-33-proposed", out)?;
    // A field and the name too: they join the same proposal (ADR-0030).
    focus(s, &docs.id)?;
    let c = find(s, &docs.id)?.content;
    retype(s, c.x + FIELD.0, c.y + FIELD.1, "costo")?;
    retype(s, c.x + VALUE.0, c.y + VALUE.1, "12000 euro")?;
    click(s, c.x + SET.0, c.y + SET.1)?;
    wait(s, r, "objects: change of object 11 proposed as proposal 2");
    s.chord(&["f2"])?;
    s.chord(&["ctrl", "a"])?;
    s.type_text("Contratto firmato")?;
    s.chord(&["ret"])?;
    wait(s, r, "objects: change of object 11 proposed as proposal 3");
    evidence(s, r, "mbos-33b-proposed-fields", out)?;
    // Tester reads all of it in Approvals and approves it as one.
    let mark = s.position();
    sign_in(s, false)?;
    s.rewind(mark);
    launch(s, "appr")?;
    wait(s, r, "review: 1 waiting");
    new_window(s, "Approvals", &[])?;
    // Nothing is chosen for the person: the key that approves does nothing yet.
    s.chord(&["ctrl", "ret"])?;
    s.chord(&["down"])?;
    wait(s, r, "review: proposal 3 of object 11 by Bruno: 3 parts");
    sleep(500);
    evidence(s, r, "mbos-34-review", out)?;
    s.chord(&["ctrl", "ret"])?;
    wait(s, r, "review: proposal 3 of object 11 approved");
    wait(s, r, "review: 0 waiting");
    evidence(s, r, "mbos-35-approved", out)?;
    s.chord(&["alt", "f4"])?;
    sleep(800);
    launch(s, "docu")?;
    wait(s, r, "objects: window shown");
    new_window(s, "Documents", &[])?;
    s.chord(&["ctrl", "f"])?;
    s.type_text("costo:12000")?;
    wait(s, r, "objects: search \"costo:12000\": 1 matches");
    wait(s, r, "objects: 1 documents: Contratto firmato (rev 2)");
    evidence(s, r, "mbos-36-applied", out)?;
    baselines::baselines(s, r, out)?;
    transfer::transfer(s, r, out)?;
    agents::agents(s, r, out)
}

fn boot(rest: &[String], quiet: bool, img: &Path) -> Result<Session, String> {
    let mut common = crate::parse(rest)?;
    common.disk = Some(img.display().to_string());
    common.timeout.get_or_insert(600);
    let mut append = String::from("wmlog swcursor");
    if !common.append.is_empty() {
        append.push(' ');
        append.push_str(&std::mem::take(&mut common.append));
    }
    Session::start(&SessionOpts {
        common,
        ready: "compositor: ready".into(),
        quiet,
        append,
    })
}

fn finish(s: Session, out: &Path, name: &str, bad: &mut usize) {
    let log = s.serial_lines();
    let _ = std::fs::write(
        out.join(format!("serial-mbos-{name}.log")),
        log.join("\n") + "\n",
    );
    s.quit();
    *bad += crate::e2e::bad_log_lines(&log);
}

fn first_boot(s: &mut Session, r: &mut Report, out: &Path) -> Result<(), String> {
    // modeld starts before the desktop: search the whole log.
    let ready = s.position();
    s.rewind(0);
    wait(s, r, "modeld: ready, 0 records");
    wait(
        s,
        r,
        &format!("modeld: first start: added {GUIDE} guide documents, 1 with links"),
    );
    s.rewind(ready);
    evidence(s, r, "mbos-01-desktop", out)?;
    // 2. Object Explorer from the launcher: it opens on the guide's first document.
    launch(s, "docu")?;
    wait(s, r, "objects: showing object 1 revision 1 of 1");
    wait(s, r, "objects: window shown");
    let ex = new_window(s, "Documents", &[])?;
    evidence(s, r, "mbos-02-explorer-guide", out)?;
    details(s, r, out, &ex)?;
    // 3-4. Create a document by name: it opens in the Editor.
    s.chord(&["ctrl", "n"])?;
    s.type_text(NAME)?;
    s.chord(&["ret"])?;
    wait(s, r, &format!("objects: created object {ID} \"{NAME}\""));
    wait(
        s,
        r,
        &format!("editor: opened object {ID} \"{NAME}\" at revision 1"),
    );
    let a = new_window(s, "Editor", &[&ex.id])?;
    // Side by side with the second editor later: each keeps an uncovered part to click.
    let a = drag_to(s, &a.id, 10, 40)?;
    // 5-6. Edit and save through the service.
    s.type_text(A_TEXT)?;
    let mark = s.position();
    s.chord(&["ctrl", "s"])?;
    // 9. The explorer follows (a change notice, no copy), in either order.
    wait_all(
        s,
        r,
        mark,
        &[
            &format!("editor: saved object {ID} as revision 2"),
            &format!("objects: object {ID} now at revision 2"),
            &format!("objects: showing object {ID} revision 2 of 2"),
        ],
    );
    evidence(s, r, "mbos-03-saved-rev2", out)?;
    // 8. A second process on the same object: Editor B from the explorer.
    focus(s, &ex.id)?;
    s.chord(&["ctrl", "o"])?;
    wait(
        s,
        r,
        &format!("editor: opened object {ID} \"{NAME}\" at revision 2"),
    );
    let b = new_window(s, "Editor", &[&ex.id, &a.id])?;
    let b = drag_to(s, &b.id, 1280 - b.frame.w - 10, 60)?;
    s.chord(&["ctrl", "end"])?;
    s.type_text(B_TEXT)?;
    sleep(1000);
    // A starts its own change, then B saves first.
    focus(s, &a.id)?;
    s.chord(&["ctrl", "end"])?;
    s.type_text(A_LATE)?;
    // Keyboard and tablet are separate devices: let the last keys land before the click
    // that moves focus.
    sleep(1000);
    focus(s, &b.id)?;
    let mark = s.position();
    s.chord(&["ctrl", "s"])?;
    wait_all(
        s,
        r,
        mark,
        &[
            &format!("editor: saved object {ID} as revision 3"),
            &format!("objects: object {ID} now at revision 3"),
        ],
    );
    sleep(800);
    evidence(s, r, "mbos-04-two-editors", out)?;
    // 10. A's save is stale: refused, nothing overwritten.
    focus(s, &a.id)?;
    s.chord(&["ctrl", "s"])?;
    wait(
        s,
        r,
        &format!("editor: save of object {ID} refused: stale revision 2"),
    );
    evidence(s, r, "mbos-05-stale-refused", out)?;
    s.chord(&["esc"])?;
    sleep(400);
    // 11. A process without the model capability: a terminal's editor.
    launch(s, "term")?;
    wait(s, r, "terminal: window shown");
    sleep(1500);
    s.type_text(&format!("editor --object {ID}"))?;
    s.chord(&["ret"])?;
    wait(
        s,
        r,
        &format!("editor: object {ID} refused: no access to the document store"),
    );
    evidence(s, r, "mbos-06-unauthorized", out)?;
    let log = s.serial_lines();
    r.check(
        !log.iter()
            .any(|l| l.contains(&format!("saved object {ID} as revision 4"))),
        || "an extra revision was saved".into(),
    );
    s.chord(&["alt", "f4"])?;
    sleep(800);
    thread(s, r, out, &ex)
}

/// Thread on the guide's "Collegamenti" (object 9): Ctrl+G in Documents opens it over a
/// read-only channel; it draws the focus and its two sources (a live and a pinned link); a
/// click on the focus selects it. The window is closed again so it covers nothing later.
fn thread(s: &mut Session, r: &mut Report, out: &Path, ex: &Win) -> Result<(), String> {
    focus(s, &ex.id)?;
    let mark = s.position();
    search(s, "Collegamenti")?;
    wait_all(
        s,
        r,
        mark,
        &[
            "objects: search \"Collegamenti\": 1 matches",
            "objects: showing object 9 revision ",
        ],
    );
    let mark = s.position();
    s.chord(&["ctrl", "g"])?;
    wait_all(
        s,
        r,
        mark,
        &[
            "objects: opened the thread of object 9",
            "thread: focus 9: 3 boxes, 2 links, cuts []",
            "thread: drew 3 boxes in ",
            "thread: window shown",
        ],
    );
    let known = [ex.id.as_str()];
    let w = new_window(s, "Thread: Collegamenti", &known)?;
    // The focus is alone in the centre column: in the middle of the drawing.
    let c = w.content;
    click(s, c.x + c.w / 2, c.y + c.h / 2)?;
    wait(s, r, "thread: selected 9");
    evidence(s, r, "mbos-11a-thread", out)?;
    s.chord(&["alt", "f4"])?;
    for _ in 0..20 {
        sleep(300);
        if !windows(s).iter().any(|o| o.id == w.id) {
            return Ok(());
        }
    }
    r.check(false, || "the Thread window did not close".into());
    Ok(())
}

fn second_boot(s: &mut Session, r: &mut Report, out: &Path) -> Result<(), String> {
    // 12-13. After the reboot: the same document and history.
    let ready = s.position();
    s.rewind(0);
    wait(
        s,
        r,
        &format!(
            "modeld: ready, {} records, {ID} objects",
            GUIDE_RECORDS + 3 + ACCOUNT_RECORDS + LOGIN_RECORDS
        ),
    );
    s.rewind(ready);
    launch(s, "docu")?;
    wait(s, r, "objects: window shown");
    let ex = new_window(s, "Documents", &[])?;
    // Found by search among the guide's documents.
    s.chord(&["ctrl", "f"])?;
    s.type_text("meeting")?;
    wait(s, r, "objects: search \"meeting\": 1 matches");
    wait(s, r, &format!("objects: 1 documents: {NAME} (rev 3)"));
    wait(
        s,
        r,
        &format!("objects: showing object {ID} revision 3 of 3"),
    );
    // Revision 3 was saved by Editor B in the first boot: dated, from the editor.
    wait(
        s,
        r,
        &format!("objects: provenance object {ID} revision 3: time "),
    );
    let line = s.find_serial(&format!(
        "objects: provenance object {ID} revision 3: time "
    ));
    r.check(
        line.as_deref()
            .is_some_and(|l| l.contains("anomaly false source editor reason \"\"")),
        || format!("revision 3 provenance after the reboot: {line:?}"),
    );
    evidence(s, r, "mbos-07-after-reboot", out)?;
    // 14. Pick revision 2 in the history list (newest first: its second row) with the mouse,
    // then restore it from the keyboard (with a confirmation).
    let (cx, cy) = (ex.content.x, ex.content.y);
    click(s, cx + 400, cy + 135 + 48)?;
    wait(
        s,
        r,
        &format!(
            "objects: showing object {ID} revision 2 of 3 ({} bytes)",
            A_TEXT.len()
        ),
    );
    // A reason for the restore (Ctrl+J focuses the Reason field), stamped on revision 4.
    s.chord(&["ctrl", "j"])?;
    s.type_text(REASON)?;
    s.chord(&["ctrl", "r"])?;
    sleep(800);
    evidence(s, r, "mbos-08-restore-confirm", out)?;
    s.chord(&["ret"])?;
    wait(
        s,
        r,
        &format!("objects: restored object {ID} revision 2 as 4"),
    );
    wait(
        s,
        r,
        &format!("anomaly false source restore reason \"{REASON}\""),
    );
    sleep(800);
    evidence(s, r, "mbos-08b-provenance", out)?;
    s.chord(&["ctrl", "o"])?;
    wait(
        s,
        r,
        &format!("editor: opened object {ID} \"{NAME}\" at revision 4"),
    );
    sleep(1000);
    evidence(s, r, "mbos-09-restored", out)?;
    fields(s, r, out, &ex)?;
    impact(s, r, out, &ex)?;
    as_of(s, r, out)?;
    organize(s, r, out, &ex.id)?;
    types(s, r, out, &ex)?;
    files(s, r, out, &ex)?;
    recovery(s, r, out)
}

/// Back up; the service is killed (as System Monitor's End process would) and init starts
/// it again; Documents is opened again; a later change; the backup restored after a
/// confirmation: the change is gone and the journal is the backup's.
fn recovery(s: &mut Session, r: &mut Report, out: &Path) -> Result<(), String> {
    // Documents' preview, beside the two editors, takes the focus.
    click(s, 1040, 400)?;
    sleep(500);
    s.chord(&["ctrl", "b"])?;
    wait(s, r, "objects: backed up ");
    let pid = s
        .find_serial("init: started /bin/modeld, pid ")
        .and_then(|l| l.trim().rsplit(' ').next()?.parse::<u64>().ok())
        .ok_or("no pid for /bin/modeld")?;
    // Three processes report it, in no fixed order.
    let mark = s.position();
    s.serial_line(&format!("kill {pid}"))?;
    for line in [
        "init: /bin/modeld exited with",
        "init: started /bin/modeld, pid",
        "objects: the document store went away",
    ] {
        s.rewind(mark);
        wait(s, r, line);
    }
    evidence(s, r, "mbos-16-store-restarted", out)?;
    // Opened again, Documents works: a document made after the backup.
    s.chord(&["alt", "f4"])?;
    sleep(800);
    reopen(s, r, out, "mbos-16b-locked")?;
    s.type_text(LATER)?;
    s.chord(&["ret"])?;
    wait(
        s,
        r,
        &format!("objects: created object {} \"{LATER}\"", ID + 7),
    );
    wait(
        s,
        r,
        &format!("editor: opened object {} \"{LATER}\"", ID + 7),
    );
    sleep(800);
    s.chord(&["alt", "f4"])?;
    sleep(800);
    s.chord(&["ctrl", "shift", "b"])?;
    sleep(1500);
    s.type_text("MBOS-backup")?;
    sleep(300);
    s.chord(&["ret"])?;
    sleep(800);
    evidence(s, r, "mbos-17-restore-confirm", out)?;
    s.chord(&["ret"])?;
    wait(s, r, "objects: backed up ");
    wait(s, r, "modeld: restored ");
    wait(s, r, "objects: restored ");
    evidence(s, r, "mbos-18-restored", out)?;
    s.chord(&["ret"])?;
    wait(s, r, "init: started /bin/modeld, pid");
    wait(s, r, "modeld: the journal is sealed; waiting for a login");
    sleep(800);
    reopen(s, r, out, "mbos-18b-locked")?;
    s.chord(&["ctrl", "f"])?;
    s.type_text(LATER)?;
    wait(s, r, &format!("objects: search \"{LATER}\": 0 matches"));
    sleep(800);
    evidence(s, r, "mbos-19-after-restore", out)?;
    // What the backup held is there.
    s.chord(&["ctrl", "a"])?;
    s.type_text(RENAMED)?;
    wait(s, r, &format!("objects: search \"{RENAMED}\": 1 matches"));
    Ok(())
}

/// Rename, collection, export, import, Trash and back, search: identity and history kept.
fn organize(s: &mut Session, r: &mut Report, out: &Path, ex: &str) -> Result<(), String> {
    focus(s, ex)?;
    s.chord(&["f2"])?;
    s.chord(&["ctrl", "a"])?;
    s.type_text(RENAMED)?;
    s.chord(&["ret"])?;
    wait(
        s,
        r,
        &format!("objects: renamed object {ID} to \"{RENAMED}\""),
    );
    s.chord(&["ctrl", "m"])?;
    s.chord(&["ctrl", "a"])?;
    s.type_text(COLLECTION)?;
    s.chord(&["ret"])?;
    wait(
        s,
        r,
        &format!("objects: moved object {ID} to collection \"{COLLECTION}\""),
    );
    // The open Editor follows the rename (an attribute notice, same revision).
    sleep(1000);
    focus(s, ex)?;
    r.check(
        windows(s)
            .iter()
            .any(|w| w.title.starts_with(RENAMED) && w.title.contains("Editor")),
        || {
            let t: Vec<String> = windows(s).into_iter().map(|w| w.title).collect();
            format!("no Editor titled {RENAMED:?}: {t:?}")
        },
    );
    evidence(s, r, "mbos-10-renamed-moved", out)?;
    // Export the current text (revision 4, A_TEXT) to a file in Home.
    s.chord(&["ctrl", "e"])?;
    sleep(1500);
    evidence(s, r, "mbos-11-export-dialog", out)?;
    s.chord(&["ret"])?;
    wait(
        s,
        r,
        &format!(
            "objects: exported object {ID} to /data/home/{RENAMED}.txt ({} bytes)",
            A_TEXT.len()
        ),
    );
    // Import that file: a new document named after its first line (the import clears the
    // search, so it is listed and selected).
    s.chord(&["ctrl", "i"])?;
    sleep(1500);
    s.type_text("team")?;
    sleep(300);
    s.chord(&["ret"])?;
    wait(
        s,
        r,
        &format!(
            "objects: imported /data/home/{RENAMED}.txt as object {}",
            ID + 1
        ),
    );
    // To the Trash, seen in the Trash view, put back.
    s.chord(&["ctrl", "d"])?;
    wait(
        s,
        r,
        &format!("objects: object {} moved to the trash", ID + 1),
    );
    s.chord(&["ctrl", "l"])?;
    for _ in 0..3 {
        s.chord(&["down"])?;
        sleep(300);
    }
    wait(s, r, "objects: showing Trash");
    sleep(800);
    evidence(s, r, "mbos-12-trash", out)?;
    s.chord(&["ctrl", "d"])?;
    wait(s, r, &format!("objects: object {} put back", ID + 1));
    // Nothing matches absent words.
    s.chord(&["ctrl", "f"])?;
    s.chord(&["ctrl", "a"])?;
    s.type_text("zebra quartz")?;
    wait(s, r, "objects: search \"zebra quartz\": 0 matches");
    sleep(800);
    evidence(s, r, "mbos-13-no-match", out)?;
    // A document larger than one message: imported, found by its last word, opened whole.
    let report = report_text();
    s.chord(&["ctrl", "l"])?;
    for _ in 0..3 {
        s.chord(&["up"])?;
        sleep(300);
    }
    wait(s, r, "objects: showing All documents");
    s.chord(&["ctrl", "i"])?;
    sleep(1500);
    s.type_text("annual")?;
    sleep(300);
    s.chord(&["ret"])?;
    wait(
        s,
        r,
        &format!("objects: imported /data{REPORT_FILE} as object {}", ID + 2),
    );
    wait(
        s,
        r,
        &format!(
            "objects: showing object {} revision 1 of 1 ({} bytes)",
            ID + 2,
            report.len()
        ),
    );
    s.chord(&["ctrl", "f"])?;
    s.chord(&["ctrl", "a"])?;
    s.type_text("zanzibar")?;
    wait(s, r, "objects: search \"zanzibar\": 1 matches");
    sleep(800);
    evidence(s, r, "mbos-14-large-document", out)?;
    s.chord(&["ctrl", "o"])?;
    wait(
        s,
        r,
        &format!(
            "editor: opened object {} \"{REPORT}\" at revision 1",
            ID + 2
        ),
    );
    sleep(1500);
    evidence(s, r, "mbos-15-large-in-editor", out)?;
    Ok(())
}

/// 2b. Details of the guide's linked document (fields, a live and a pinned link), then a
/// link followed to its target, which lists the document among its users.
fn details(s: &mut Session, r: &mut Report, out: &Path, ex: &Win) -> Result<(), String> {
    s.chord(&["ctrl", "f"])?;
    s.type_text("Collegamenti")?;
    wait(
        s,
        r,
        &format!("objects: showing object {GUIDE} revision 2 of 2"),
    );
    wait(
        s,
        r,
        &format!("objects: details object {GUIDE} revision 2: 1 fields, 2 links, used by 0"),
    );
    sleep(800);
    evidence(s, r, "mbos-02b-details", out)?;
    // History, newest first: revision 1 (before the guide's links record) has none.
    let c = ex.content;
    click(s, c.x + 400, c.y + 135 + 48)?;
    wait(
        s,
        r,
        &format!("objects: details object {GUIDE} revision 1: 0 fields, 0 links, used by 0"),
    );
    evidence(s, r, "mbos-02c-older-revision", out)?;
    click(s, c.x + 400, c.y + 135 + 18)?;
    wait(
        s,
        r,
        &format!("objects: details object {GUIDE} revision 2: 1 fields, 2 links, used by 0"),
    );
    // Earlier identical lines (one per search keystroke) may satisfy that wait: let the
    // click land first.
    sleep(800);
    // Details rows (30 px, the first centred DETAILS_Y below the content's top): who
    // changed it, the field, then the first link, opened with a double-click.
    double_click(s, c.x + c.w * 3 / 4, DETAILS_Y + 60 + c.y)?;
    wait(s, r, "objects: followed link to object 2");
    wait(
        s,
        r,
        "objects: details object 2 revision 1: 0 fields, 0 links, used by 1",
    );
    sleep(800);
    evidence(s, r, "mbos-02d-used-by", out)?;
    Ok(())
}

/// Picks row `i` of `n` in a list that opened above the box centred at `y`.
fn pick_above(s: &mut Session, x: i32, y: i32, i: i32, n: i32) -> Result<(), String> {
    click(s, x, y)?;
    sleep(1000);
    click(s, x, y - 40 - 30 * (n - 1 - i))?;
    sleep(500);
    Ok(())
}

/// Picks the last entry of the dropdown centred at (x, y) with the keyboard: a long list
/// does not fit above or below the box and is placed over it, so no fixed offset finds
/// its last row. Down steps the closed dropdown and stops at the end.
fn pick_last(s: &mut Session, x: i32, y: i32) -> Result<(), String> {
    click(s, x, y)?;
    sleep(1000);
    s.chord(&["esc"])?;
    sleep(300);
    for _ in 0..24 {
        s.chord(&["down"])?;
    }
    sleep(500);
    Ok(())
}

/// Clears the text field centred at (x, y) and types `text` into it.
fn retype(s: &mut Session, x: i32, y: i32, text: &str) -> Result<(), String> {
    click(s, x, y)?;
    s.chord(&["ctrl", "a"])?;
    s.chord(&["backspace"])?;
    s.type_text(text)
}

/// Step 3: a number field and a pinned link set with the mouse (revisions 5 and 6), then a
/// change made on an older revision is refused and Documents offers to reload.
fn fields(s: &mut Session, r: &mut Report, out: &Path, ex: &Win) -> Result<(), String> {
    focus(s, &ex.id)?;
    let c = ex.content;
    let at = |(x, y): (i32, i32)| (c.x + x, c.y + y);
    let (fx, fy) = at(FIELD);
    let (kx, ky) = at(KIND);
    let (vx, vy) = at(VALUE);
    retype(s, fx, fy, "budget")?;
    pick_above(s, kx, ky, 1, 5)?; // Number
    retype(s, vx, vy, "12000")?;
    let (sx, sy) = at(SET);
    click(s, sx, sy)?;
    wait(
        s,
        r,
        &format!("objects: set field budget of object {ID} as revision 5"),
    );
    wait(
        s,
        r,
        &format!("objects: details object {ID} revision 5: 1 fields, 0 links, used by 0"),
    );
    retype(s, fx, fy, "decisione")?;
    pick_above(s, kx, ky, 4, 5)?; // Link (pinned)
    // The targets: every document outside the Trash by identity (the guide, then this one).
    let (tx, ty) = at(TARGET);
    click(s, tx, ty)?;
    sleep(1000);
    evidence(s, r, "mbos-10a-link-target", out)?;
    click(s, tx, ty - 40 - 30 * (ID as i32 - GUIDE as i32))?;
    sleep(500);
    click(s, sx, sy)?;
    wait(
        s,
        r,
        &format!("objects: set field decisione of object {ID} as revision 6"),
    );
    wait(
        s,
        r,
        &format!("objects: details object {ID} revision 6: 1 fields, 1 links, used by 0"),
    );
    sleep(800);
    evidence(s, r, "mbos-10b-fields", out)?;
    // Revision 5 on view (history, newest first): a change made on it is stale.
    click(s, c.x + 400, c.y + 135 + 48)?;
    wait(
        s,
        r,
        &format!("objects: details object {ID} revision 5: 1 fields, 0 links, used by 0"),
    );
    sleep(800);
    retype(s, fx, fy, "nota")?;
    pick_above(s, kx, ky, 0, 5)?; // Text
    retype(s, vx, vy, "late")?;
    click(s, sx, sy)?;
    wait(
        s,
        r,
        &format!("objects: field change on object {ID} refused: revision 5 is not the latest"),
    );
    sleep(800);
    evidence(s, r, "mbos-10c-stale", out)?;
    s.chord(&["ret"])?;
    wait(
        s,
        r,
        &format!("objects: showing object {ID} revision 6 of 6"),
    );
    Ok(())
}

/// Shows the documents matching `query` (the first is selected).
fn search(s: &mut Session, query: &str) -> Result<(), String> {
    s.chord(&["ctrl", "f"])?;
    s.chord(&["ctrl", "a"])?;
    s.chord(&["backspace"])?;
    s.type_text(query)
}

/// Sets field `key` of the document on view to a live link to the `i`th of `n` targets.
fn live_link(s: &mut Session, c: R, key: &str, i: i32, n: i32) -> Result<(), String> {
    let at = |(x, y): (i32, i32)| (c.x + x, c.y + y);
    let (fx, fy) = at(FIELD);
    let (kx, ky) = at(KIND);
    let (tx, ty) = at(TARGET);
    let (sx, sy) = at(SET);
    retype(s, fx, fy, key)?;
    pick_above(s, kx, ky, 3, 5)?; // Link (live)
    pick_above(s, tx, ty, i, n)?;
    click(s, sx, sy)
}

/// Step 4: a live link from this document to "Collegamenti" (revision 7) makes it depend,
/// two steps away, on "Primi passi", which Collegamenti links live: Details of Primi passi
/// lists both. A live link back from Primi passi (a cycle) asks first, naming both; the
/// impact stays two documents. "Storia e ripristino", only pinned by Collegamenti, affects
/// nothing and lists its pinning document apart.
fn impact(s: &mut Session, r: &mut Report, out: &Path, ex: &Win) -> Result<(), String> {
    let c = ex.content;
    // Targets: the guide (1..=9) and this document, by identity.
    let n = ID as i32;
    live_link(s, c, "fonte", GUIDE as i32 - 1, n)?;
    wait(
        s,
        r,
        &format!("objects: set field fonte of object {ID} as revision 7"),
    );
    // "Creare un documento" is only in "Primi passi con Documents".
    search(s, "Creare un documento")?;
    wait(
        s,
        r,
        "objects: impact object 2: 2 affected, 0 pinned not affected",
    );
    sleep(800);
    evidence(s, r, "mbos-10d-impact", out)?;
    live_link(s, c, "ritorno", n - 1, n)?;
    wait(s, r, "objects: confirm change to object 2: affects 2");
    sleep(800);
    evidence(s, r, "mbos-10e-confirm", out)?;
    s.chord(&["ret"])?;
    wait(s, r, "objects: set field ritorno of object 2 as revision 2");
    wait(
        s,
        r,
        "objects: impact object 2: 2 affected, 0 pinned not affected",
    );
    sleep(800);
    evidence(s, r, "mbos-10f-cycle", out)?;
    search(s, "Storia e ripristino")?;
    wait(
        s,
        r,
        "objects: impact object 4: 0 affected, 1 pinned not affected",
    );
    sleep(800);
    evidence(s, r, "mbos-10g-pinned", out)?;
    search(s, "meeting")?;
    wait(
        s,
        r,
        &format!("objects: showing object {ID} revision 7 of 7"),
    );
    Ok(())
}

/// The time the service stamped on revision `rev` of `id`, as Details logged it.
fn stamped_time(s: &Session, id: u64, rev: u64) -> Option<u64> {
    let key = format!("objects: provenance object {id} revision {rev}: time ");
    s.serial_lines().iter().rev().find_map(|l| {
        l.split(key.as_str())
            .nth(1)?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    })
}

/// "YYYY-MM-DD HH:MM:SS" (UTC) of `ns` since the epoch.
fn utc(ns: u64) -> String {
    let secs = ns / 1_000_000_000;
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Types `text` in "As of" (Ctrl+T) and shows it (Enter).
fn type_as_of(s: &mut Session, text: &str) -> Result<(), String> {
    s.chord(&["ctrl", "t"])?;
    s.chord(&["ctrl", "a"])?;
    s.chord(&["backspace"])?;
    s.type_text(text)?;
    s.chord(&["ret"])
}

/// Step 5: the document as it was at the second of revision 5 (the number field only),
/// then of revision 6 (with its pinned link), both read-only; a time before any dated
/// change is refused; clearing the date goes back to now (revision 7).
fn as_of(s: &mut Session, r: &mut Report, out: &Path) -> Result<(), String> {
    let (Some(t5), Some(t6)) = (stamped_time(s, ID, 5), stamped_time(s, ID, 6)) else {
        return Err("the times of revisions 5 and 6 were not logged".into());
    };
    if t6 / 1_000_000_000 == t5 / 1_000_000_000 {
        return Err("revisions 5 and 6 share a second".into());
    }
    type_as_of(s, &utc(t5))?;
    wait(
        s,
        r,
        &format!("objects: as of object {ID}: revision 5, 1 fields, 0 links"),
    );
    sleep(800);
    evidence(s, r, "mbos-10h-as-of", out)?;
    type_as_of(s, &utc(t6))?;
    wait(
        s,
        r,
        &format!("objects: as of object {ID}: revision 6, 1 fields, 1 links"),
    );
    sleep(800);
    evidence(s, r, "mbos-10i-as-of-pinned", out)?;
    type_as_of(s, "2000-01-01 00:00")?;
    wait(
        s,
        r,
        &format!("objects: as of: object {ID} refused: No dated history before"),
    );
    type_as_of(s, "")?;
    wait(s, r, &format!("objects: back to now on object {ID}"));
    wait(
        s,
        r,
        &format!("objects: showing object {ID} revision 7 of 7"),
    );
    Ok(())
}

/// Not UTF-8 anywhere near the start: version `v` of a binary file, a few thousand bytes.
fn quote(v: u8) -> Vec<u8> {
    let mut b = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec();
    b.extend((0..3000u32 + 500 * v as u32).map(|i| (i * 31 + v as u32 * 7) as u8 | 0x80));
    b
}

/// Step 7 (ADR-0024): a binary file imported as a document (no viewer), pinned from the
/// meeting notes, its second version imported as a new revision (the pin still names the
/// first), and the latest exported byte for byte.
fn files(s: &mut Session, r: &mut Report, out: &Path, ex: &Win) -> Result<(), String> {
    let c = ex.content;
    let at = |(x, y): (i32, i32)| (c.x + x, c.y + y);
    let (fx, fy) = at(FIELD);
    let (kx, ky) = at(KIND);
    let (tx, ty) = at(TARGET);
    let (sx, sy) = at(SET);
    let file = ID + 6;
    let (v1, v2) = (quote(1).len(), quote(2).len());
    focus(s, &ex.id)?;
    s.chord(&["ctrl", "i"])?;
    sleep(1500);
    s.type_text("offerta")?;
    sleep(300);
    s.chord(&["ret"])?;
    wait(
        s,
        r,
        &format!("objects: imported /data{QUOTE_FILE} as object {file} (file, {v1} bytes)"),
    );
    wait(
        s,
        r,
        &format!("objects: file object {file} revision 1: {v1} bytes"),
    );
    sleep(800);
    evidence(s, r, "mbos-21a-file", out)?;
    // The meeting notes pin its first revision ("Link (pinned)"; the file is the 16th
    // document outside the Trash); Primi passi and Collegamenti depend on them: confirmed.
    search(s, "budget:12000")?;
    wait(s, r, "objects: search \"budget:12000\": 1 matches");
    retype(s, fx, fy, "preventivo")?;
    pick_above(s, kx, ky, 4, 5)?;
    pick_last(s, tx, ty)?; // the file, the newest document
    click(s, sx, sy)?;
    wait(
        s,
        r,
        &format!("objects: confirm change to object {ID}: affects 2"),
    );
    s.chord(&["ret"])?;
    wait(
        s,
        r,
        &format!("objects: set field preventivo of object {ID} as revision 9"),
    );
    // The second version, imported into the same document.
    search(s, "offerta.pdf")?;
    wait(
        s,
        r,
        &format!("objects: file object {file} revision 1: {v1} bytes"),
    );
    s.chord(&["ctrl", "shift", "i"])?;
    sleep(1500);
    s.type_text("revisione")?;
    sleep(300);
    s.chord(&["ret"])?;
    wait(
        s,
        r,
        &format!(
            "objects: imported /data{QUOTE2_FILE} as revision 2 of object {file} (file, {v2} bytes)"
        ),
    );
    wait(
        s,
        r,
        &format!("objects: file object {file} revision 2: {v2} bytes"),
    );
    sleep(800);
    evidence(s, r, "mbos-21b-file-revision", out)?;
    s.chord(&["ctrl", "e"])?;
    sleep(1500);
    s.chord(&["ctrl", "a"])?;
    s.type_text("esportato.pdf")?;
    sleep(300);
    s.chord(&["ret"])?;
    wait(
        s,
        r,
        &format!("objects: exported object {file} to /data{EXPORTED_FILE} ({v2} bytes)"),
    );
    // The pin still names the first revision.
    search(s, "budget:12000")?;
    wait(s, r, &format!("objects: details object {ID} revision 9: "));
    sleep(800);
    evidence(s, r, "mbos-21c-pinned-file", out)?;
    Ok(())
}

/// Creates document `name` (object `id`) from Documents' name field, closes the Editor it
/// opens and comes back to Documents with it on view.
fn create(s: &mut Session, r: &mut Report, ex: &str, name: &str, id: u64) -> Result<(), String> {
    focus(s, ex)?;
    s.chord(&["ctrl", "n"])?;
    s.chord(&["ctrl", "a"])?;
    s.type_text(name)?;
    s.chord(&["ret"])?;
    wait(s, r, &format!("objects: created object {id} \"{name}\""));
    wait(s, r, &format!("editor: opened object {id} "));
    sleep(1500);
    s.chord(&["alt", "f4"])?;
    sleep(800);
    focus(s, ex)
}

/// Step 6 (ADR-0023): a type "Person" with a required email, made with the mouse; an entity
/// refused without it, then accepted; a document linked to one person; a search by field;
/// the type evolves with an optional phone; one person moved to it explicitly.
fn types(s: &mut Session, r: &mut Report, out: &Path, ex: &Win) -> Result<(), String> {
    let c = ex.content;
    let at = |(x, y): (i32, i32)| (c.x + x, c.y + y);
    let (fx, fy) = at(FIELD);
    let (kx, ky) = at(KIND);
    let (vx, vy) = at(VALUE);
    let (sx, sy) = at(SET);
    let (qx, qy) = at(REQUIRED);
    let (tx, ty) = at(TYPE);
    let (ax, ay) = at(APPLY);
    let (person, anna, mario) = (ID + 3, ID + 4, ID + 5);
    create(s, r, &ex.id, PERSON, person)?;
    retype(s, fx, fy, "email")?;
    pick_above(s, kx, ky, 0, 5)?; // Text
    click(s, qx, qy)?; // Required
    click(s, ax, ay)?; // "Make this a type"
    wait(
        s,
        r,
        &format!("objects: object {person} is a type at revision 2"),
    );
    wait(
        s,
        r,
        &format!("objects: type object {person} revision 2: 1 fields"),
    );
    sleep(800);
    evidence(s, r, "mbos-20a-type", out)?;
    let set_email = |s: &mut Session, value: &str| -> Result<(), String> {
        retype(s, fx, fy, "email")?;
        retype(s, vx, vy, value)?;
        click(s, sx, sy)
    };
    // An entity without the required field: named, nothing changed.
    create(s, r, &ex.id, ANNA, anna)?;
    pick_above(s, tx, ty, 1, 2)?; // Type: Person
    click(s, ax, ay)?;
    wait(
        s,
        r,
        &format!(
            "objects: type {person} revision 2 refused for object {anna}: email: required, missing"
        ),
    );
    sleep(800);
    evidence(s, r, "mbos-20b-refused", out)?;
    s.chord(&["ret"])?;
    set_email(s, "anna@example.org")?;
    wait(
        s,
        r,
        &format!("objects: set field email of object {anna} as revision 2"),
    );
    pick_above(s, tx, ty, 1, 2)?;
    click(s, ax, ay)?;
    wait(
        s,
        r,
        &format!("objects: object {anna} has type {person} revision 2 as revision 3"),
    );
    create(s, r, &ex.id, MARIO, mario)?;
    set_email(s, "m.rossi@example.org")?;
    wait(
        s,
        r,
        &format!("objects: set field email of object {mario} as revision 2"),
    );
    pick_above(s, tx, ty, 1, 2)?;
    click(s, ax, ay)?;
    wait(
        s,
        r,
        &format!("objects: object {mario} has type {person} revision 2 as revision 3"),
    );
    wait(
        s,
        r,
        &format!("objects: details object {mario} revision 3: 1 fields"),
    );
    sleep(800);
    evidence(s, r, "mbos-20c-entity", out)?;
    // The meeting notes (the only document with a budget) link to Mario, live: Primi passi
    // and Collegamenti depend on them, so Documents asks first.
    search(s, "budget:12000")?;
    wait(s, r, "objects: search \"budget:12000\": 1 matches");
    // Targets: every document outside the Trash, by identity; Mario is the last (15th).
    live_link(s, c, "contatto", mario as i32 - 1, mario as i32)?;
    wait(
        s,
        r,
        &format!("objects: confirm change to object {ID}: affects 2"),
    );
    s.chord(&["ret"])?;
    wait(
        s,
        r,
        &format!("objects: set field contatto of object {ID} as revision 8"),
    );
    search(s, "email:rossi")?;
    wait(s, r, "objects: search \"email:rossi\": 1 matches");
    wait(s, r, &format!("objects: 1 documents: {MARIO} (rev 3)"));
    sleep(800);
    evidence(s, r, "mbos-20d-find-by-field", out)?;
    // The type evolves: an optional phone (Required off). Its row in Mario's Details (the
    // second, after who changed it) opens it.
    double_click(s, c.x + c.w * 3 / 4, DETAILS_Y + 30 + c.y)?;
    wait(s, r, &format!("objects: followed link to object {person}"));
    retype(s, fx, fy, "phone")?;
    pick_above(s, kx, ky, 0, 5)?; // Text (the link above left "Link (live)")
    click(s, qx, qy)?;
    click(s, sx, sy)?;
    wait(
        s,
        r,
        &format!("objects: set type field phone of object {person} as revision 3"),
    );
    // Mario moves to revision 3 explicitly, then gets a phone.
    search(s, "email:rossi")?;
    wait(
        s,
        r,
        &format!("objects: details object {mario} revision 3: 1 fields"),
    );
    pick_above(s, tx, ty, 1, 2)?;
    click(s, ax, ay)?;
    // The migration changes Mario's fields, and documents link to him live: it asks first.
    wait(
        s,
        r,
        &format!("objects: confirm change to object {mario}: affects 3"),
    );
    s.chord(&["ret"])?;
    wait(
        s,
        r,
        &format!("objects: object {mario} has type {person} revision 3 as revision 4"),
    );
    retype(s, fx, fy, "phone")?;
    retype(s, vx, vy, "+39 06 123")?;
    click(s, sx, sy)?;
    // Other documents link to Mario (3 directly or through others): the change asks first.
    wait(
        s,
        r,
        &format!("objects: confirm change to object {mario}: affects 3"),
    );
    s.chord(&["ret"])?;
    wait(
        s,
        r,
        &format!("objects: set field phone of object {mario} as revision 5"),
    );
    sleep(800);
    evidence(s, r, "mbos-20e-migrated", out)?;
    Ok(())
}

/// The journal on the image, replayed by the model's own code.
fn replay_journal(
    fs: &mut vibe_fs::Fs<vibe_fs::host::FileDevice>,
) -> Result<mbos_model::journal::Replay, String> {
    let bytes = fs
        .read_file("/.model/journal")
        .map_err(|e| format!("host read of the journal: {e:?}"))?;
    use mbos_model::vault;
    // Sealed (ADR-0034): opened as the person does, with the password.
    if !vault::is_sealed(&bytes) || bytes.windows(6).any(|w| w == b"Tester") {
        return Err("the journal is not sealed".into());
    }
    let (header, _) = vault::Header::decode(&bytes).map_err(|e| format!("header: {e:?}"))?;
    let salt = header.salt_for(LOGIN_NAME);
    let kek = mbos_model::password::derive(PASSWORD.as_bytes(), &salt, header.iterations);
    let (_, key) = header.open(&kek).ok_or("the password does not open it")?;
    let o = vault::open(&bytes, &key).map_err(|c| format!("journal corrupt at {}", c.offset))?;
    let mut rp = o.replay;
    rp.torn = o.torn;
    Ok(rp)
}

fn check_journal(img: &Path, r: &mut Report) -> Result<(), String> {
    let mut fs = vibe_fs::host::open_image(img, true)?;
    let rp = replay_journal(&mut fs)?;
    // The guide, 4 revisions, 4 field changes (3 here, 1 on the guide's Primi passi),
    // rename, collection, two imports, Trash and back.
    // Step 6: three documents, the type and its revision, two emails, two bindings, the
    // link to Mario, his migration and phone.
    // step 7: the file, its pin, its revision; the account, two boots' logins and the one
    // after the restore.
    let want_records = GUIDE_RECORDS + 14 + 12 + 3 + ACCOUNT_RECORDS + 3 * LOGIN_RECORDS;
    r.check(rp.torn == 0 && rp.records == want_records, || {
        format!("journal: {} records, {} torn bytes", rp.records, rp.torn)
    });
    for g in 1..=GUIDE {
        r.check(
            rp.store.get(g).is_some_and(|o| {
                o.collection == "Guida" && o.revisions[0].principal == mbos_model::SYSTEM
            }),
            || format!("journal: guide document {g}"),
        );
    }
    {
        use mbos_model::semantic::{Reference, Value};
        let links = rp.store.get(GUIDE).map(|o| o.latest().properties.clone());
        r.check(
            links.as_ref().is_some_and(|p| {
                p.get("argomento") == Some(&Value::Text("Collegamenti".into()))
                    && p.get("vedi") == Some(&Value::Reference(Reference { id: 2, revision: 0 }))
                    && p.get("versione")
                        == Some(&Value::Reference(Reference { id: 4, revision: 1 }))
            }),
            || format!("journal: guide links {links:?}"),
        );
    }
    r.check(
        rp.store.get(ID + 1).is_some_and(|o| {
            o.name == A_TEXT
                && !o.trashed
                && o.revisions.len() == 1
                && o.latest().text.as_str() == A_TEXT
                && o.latest().principal == 1000
        }),
        || "journal: the imported copy".into(),
    );
    let report = report_text();
    r.check(
        rp.store.get(ID + 2).is_some_and(|o| {
            o.name == REPORT
                && o.revisions.len() == 1
                && o.latest().text.as_str() == report.as_str()
        }),
        || format!("journal: the {} byte report", report.len()),
    );
    let Some(o) = rp.store.get(ID) else {
        r.check(false, || format!("journal: no object {ID}"));
        return Ok(());
    };
    r.check(o.collection == COLLECTION && !o.trashed, || {
        format!(
            "journal: collection {:?}, trashed {}",
            o.collection, o.trashed
        )
    });
    let b = format!("{A_TEXT}{B_TEXT}");
    let want: [(&str, u64); 9] = [
        ("", 0),
        (A_TEXT, 0),
        (&b, 0),
        (A_TEXT, 2),
        (A_TEXT, 0),
        (A_TEXT, 0),
        (A_TEXT, 0),
        (A_TEXT, 0),
        (A_TEXT, 0),
    ];
    r.check(o.name == RENAMED && o.revisions.len() == want.len(), || {
        format!("journal: {:?} with {} revisions", o.name, o.revisions.len())
    });
    // ADR-0022: every revision is dated by the guest clock (QEMU's RTC: the host's), none
    // marked as an anomaly; sources and the restore's reason as committed.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let day = 86_400 * 1_000_000_000u64;
    let stamped: Vec<_> = o.revisions.iter().map(|v| v.stamp.clone()).collect();
    let sources = [
        "desktop", "editor", "editor", "restore", "desktop", "desktop", "desktop", "desktop",
        "desktop",
    ];
    let reasons = ["", "", "", REASON, "", "", "", "", ""];
    r.check(
        stamped
            .iter()
            .zip(sources.iter().zip(reasons))
            .all(|(t, (src, why))| {
                t.as_ref().is_some_and(|t| {
                    t.time.abs_diff(now) < day && !t.anomaly && t.source == *src && t.reason == why
                })
            }),
        || format!("journal: provenance {stamped:?}"),
    );
    r.check(
        rp.store
            .objects
            .values()
            .flat_map(|o| &o.revisions)
            .all(|v| v.stamp.is_some()),
        || "journal: an undated revision".into(),
    );
    {
        use mbos_model::semantic::{Reference, Value};
        let p = &o.latest().properties;
        r.check(
            p.len() == 5
                && p.get("preventivo")
                    == Some(&Value::Reference(Reference {
                        id: ID + 6,
                        revision: 1,
                    }))
                && p.get("contatto")
                    == Some(&Value::Reference(Reference {
                        id: ID + 5,
                        revision: 0,
                    }))
                && p.get("budget") == Some(&Value::Integer(12000))
                && p.get("decisione")
                    == Some(&Value::Reference(Reference {
                        id: GUIDE,
                        revision: 2,
                    }))
                && p.get("fonte")
                    == Some(&Value::Reference(Reference {
                        id: GUIDE,
                        revision: 0,
                    })),
            || format!("journal: fields of revision 7 {p:?}"),
        );
        let back = rp
            .store
            .get(2)
            .map(|o| (o.revision(), o.latest().properties.clone()));
        r.check(
            back.as_ref().is_some_and(|(rev, p)| {
                *rev == 2
                    && p.get("ritorno")
                        == Some(&Value::Reference(Reference {
                            id: ID,
                            revision: 0,
                        }))
            }),
            || format!("journal: the link back from Primi passi {back:?}"),
        );
        use mbos_model::schema::{Kind, Rule};
        let person = rp
            .store
            .get(ID + 3)
            .map(|o| (o.revision(), o.latest().schema.clone()));
        r.check(
            person.as_ref().is_some_and(|(rev, s)| {
                *rev == 3
                    && s.as_ref().is_some_and(|s| {
                        s.len() == 2
                            && s.get("email")
                                == Some(&Rule {
                                    kind: Kind::Text,
                                    required: true,
                                })
                            && s.get("phone")
                                == Some(&Rule {
                                    kind: Kind::Text,
                                    required: false,
                                })
                    })
            }),
            || format!("journal: the type Person {person:?}"),
        );
        let mario = rp.store.get(ID + 5).map(|o| {
            (
                o.revision(),
                o.latest().binding,
                o.latest().properties.len(),
                o.at(3).and_then(|r| r.binding),
            )
        });
        let anna = rp
            .store
            .get(ID + 4)
            .map(|o| (o.revision(), o.latest().binding));
        r.check(
            mario
                == Some((
                    5,
                    Some(Reference {
                        id: ID + 3,
                        revision: 3,
                    }),
                    2,
                    Some(Reference {
                        id: ID + 3,
                        revision: 2,
                    }),
                ))
                && anna
                    == Some((
                        3,
                        Some(Reference {
                            id: ID + 3,
                            revision: 2,
                        }),
                    )),
            || format!("journal: the people {mario:?} {anna:?}"),
        );
        let f = rp.store.get(ID + 6);
        let src = |rev: usize| {
            f.and_then(|o| o.revisions.get(rev))
                .and_then(|v| v.stamp.as_ref())
                .map(|t| t.source.clone())
        };
        r.check(
            f.is_some_and(|o| {
                o.revision() == 2
                    && o.at(1).and_then(|v| v.data.as_deref()) == Some(&quote(1))
                    && o.at(2).and_then(|v| v.data.as_deref()) == Some(&quote(2))
            }) && src(0).as_deref() == Some("import:offerta.pdf")
                && src(1).as_deref() == Some("import:revisione.pdf"),
            || {
                format!(
                    "journal: the file's revisions and sources {:?} {:?}",
                    src(0),
                    src(1)
                )
            },
        );
        let exported = fs.read_file(EXPORTED_FILE).ok();
        r.check(exported.as_deref() == Some(&quote(2)[..]), || {
            "the exported file differs from what was imported".into()
        });
        r.check(o.at(5).is_some_and(|v| v.properties.len() == 1), || {
            "journal: revision 5 fields".into()
        });
    }
    for (i, (rev, (text, from))) in o.revisions.iter().zip(want).enumerate() {
        r.check(
            rev.text.as_str() == text && rev.restored_from == from && rev.principal == 1000,
            || {
                format!(
                    "journal revision {}: {:?} from {} by {}",
                    i + 1,
                    rev.text,
                    rev.restored_from,
                    rev.principal
                )
            },
        );
    }
    Ok(())
}

pub fn run(rest: &[String], quiet: bool, out: &Path) -> Result<(Report, usize), String> {
    let files = std::fs::read_dir("assets/share/mbos/guide")
        .map_err(|e| format!("the built-in guide: {e}"))?
        .count() as u64;
    if files != GUIDE {
        return Err(format!(
            "the guide has {files} files; this test expects {GUIDE}"
        ));
    }
    let img = disk(out);
    let _ = std::fs::remove_file(&img);
    let mut fs = vibe_fs::host::create_image(&img, 32 << 20)?;
    fs.mkdir_all("/home").map_err(|e| e.to_string())?;
    fs.write_file(REPORT_FILE, report_text().as_bytes())
        .map_err(|e| e.to_string())?;
    fs.write_file(QUOTE_FILE, &quote(1))
        .map_err(|e| e.to_string())?;
    fs.write_file(QUOTE2_FILE, &quote(2))
        .map_err(|e| e.to_string())?;
    fs.unmount().map_err(|e| e.to_string())?;
    let mut r = Report::default();
    let mut bad = 0;
    let mut s = boot(rest, quiet, &img)?;
    let res = sign_in(&mut s, true).and_then(|()| first_boot(&mut s, &mut r, out));
    if res.is_err() {
        let _ = shot(&mut s, "mbos-failure-1", out);
    }
    finish(s, out, "1", &mut bad);
    res?;
    let mut s = boot(rest, quiet, &img)?;
    let res = sign_in(&mut s, false).and_then(|()| second_boot(&mut s, &mut r, out));
    if res.is_err() {
        let _ = shot(&mut s, "mbos-failure-2", out);
    }
    finish(s, out, "2", &mut bad);
    res?;
    check_journal(&img, &mut r)?;
    let img = out.join("mbos-persons.img");
    let fs = vibe_fs::host::create_image(&img, 32 << 20)?;
    fs.unmount().map_err(|e| e.to_string())?;
    let mut s = boot(rest, quiet, &img)?;
    let res = persons(&mut s, &mut r, out);
    if res.is_err() {
        let _ = shot(&mut s, "mbos-failure-persons", out);
    }
    finish(s, out, "persons", &mut bad);
    res?;
    let mut fs = vibe_fs::host::open_image(&img, true)?;
    let rp = replay_journal(&mut fs)?;
    baselines::check_journal(&rp, &mut r);
    transfer::check_journal(&rp, &mut r);
    agents::check_disk(&mut fs, &rp, &mut r);
    // It wrote while its person was logged in, and stopped with the session (ADR-0031):
    // Bruno's first revision is well after it.
    let last = fs
        .read_file(ALIVE)
        .ok()
        .and_then(|b| String::from_utf8(b).ok()?.trim().parse::<u64>().ok());
    let bruno = rp
        .store
        .get(GUIDE + 2)
        .and_then(|o| o.at(2)?.stamp.as_ref().map(|t| t.time / 1_000_000_000));
    r.check(last.zip(bruno).is_some_and(|(l, b)| l + 5 < b), || {
        format!("a program of the first session: last alive {last:?}, second revision {bruno:?}")
    });
    Ok((r, bad))
}

/// Open the seeded kitchen thread on a fresh disk, then reopen it after replay.
pub fn run_thread_demo(
    rest: &[String],
    quiet: bool,
    out: &Path,
) -> Result<(Report, usize), String> {
    let img = out.join("mbos-thread-demo.img");
    let fs = vibe_fs::host::create_image(&img, 32 << 20)?;
    fs.unmount().map_err(|e| e.to_string())?;
    let mut r = Report::default();
    let mut bad = 0;
    for (phase, expected) in [
        (
            "thread-demo",
            "modeld: first start: added 9 guide documents, 8 with links",
        ),
        ("thread-demo-reboot", "modeld: ready, 30 records"),
    ] {
        let mut s = boot(rest, quiet, &img)?;
        let res = sign_in(&mut s, phase == "thread-demo")
            .and_then(|()| show_thread_demo(&mut s, &mut r, out, phase, expected));
        let res = res.and_then(|()| match phase {
            "thread-demo" => change_budget(&mut s, &mut r, out),
            _ => Ok(()),
        });
        if res.is_err() {
            let _ = shot(&mut s, &format!("mbos-{phase}-failure"), out);
        }
        finish(s, out, phase, &mut bad);
        res?;
    }
    use mbos_model::semantic::{Reference, Value};
    let mut fs = vibe_fs::host::open_image(&img, true)?;
    let rp = replay_journal(&mut fs)?;
    let quote_pin = rp
        .store
        .get(1)
        .and_then(|o| o.latest().properties.get("preventivo"));
    let link = |id| {
        rp.store
            .get(id)
            .and_then(|o| o.latest().properties.get("budget"))
    };
    r.check(
        rp.torn == 0
            && rp.records == 31
            && rp.store.get(4).is_some_and(|o| o.revision() == 2)
            && quote_pin == Some(&Value::Reference(Reference { id: 4, revision: 1 }))
            && rp.store.get(5).is_some_and(|o| {
                o.revision() == 3
                    && o.latest().properties.get("importo") == Some(&Value::Text("60000".into()))
            })
            && link(8) == Some(&Value::Reference(Reference { id: 5, revision: 0 }))
            && link(9) == Some(&Value::Reference(Reference { id: 5, revision: 2 })),
        || {
            format!(
                "demo journal: {} records, {} torn bytes, quote pin {quote_pin:?}",
                rp.records, rp.torn
            )
        },
    );
    Ok((r, bad))
}

/// The budget goes from 50000 to 60000 (revision 2 to 3), after the question that names
/// what follows it; then the report leads to revision 3 and the contract to revision 2.
fn change_budget(s: &mut Session, r: &mut Report, out: &Path) -> Result<(), String> {
    s.chord(&["alt", "f4"])?; // Thread covers Documents
    sleep(1000);
    let docs = windows(s)
        .into_iter()
        .find(|w| w.title == "Documents")
        .ok_or("no Documents window")?;
    focus(s, &docs.id)?;
    search(s, "Budget cucina")?;
    wait(
        s,
        r,
        "objects: impact object 5: 2 affected, 1 pinned not affected",
    );
    sleep(800);
    let c = find(s, &docs.id)?.content;
    retype(s, c.x + FIELD.0, c.y + FIELD.1, "importo")?;
    retype(s, c.x + VALUE.0, c.y + VALUE.1, "60000")?;
    click(s, c.x + SET.0, c.y + SET.1)?;
    wait(s, r, "objects: confirm change to object 5: affects 2");
    evidence(s, r, "mbos-thread-demo-impact", out)?;
    s.chord(&["ret"])?;
    wait(s, r, "objects: set field importo of object 5 as revision 3");
    search(s, "Contratto impresa")?;
    wait(
        s,
        r,
        "objects: details object 9 revision 2: 0 fields, 1 links",
    );
    evidence(s, r, "mbos-thread-demo-contract", out)?;
    Ok(())
}

fn show_thread_demo(
    s: &mut Session,
    r: &mut Report,
    out: &Path,
    phase: &str,
    expected: &str,
) -> Result<(), String> {
    s.rewind(0);
    wait(s, r, expected);
    let mark = s.position();
    launch(s, "docu")?;
    wait_all(
        s,
        r,
        mark,
        &[
            "objects: showing object 1 revision 2 of 2",
            "objects: impact object 1: 3 affected, 1 pinned not affected",
            "objects: window shown",
        ],
    );
    let ex = new_window(s, "Documents", &[])?;
    let mark = s.position();
    s.chord(&["ctrl", "g"])?;
    wait_all(
        s,
        r,
        mark,
        &[
            "objects: opened the thread of object 1",
            "thread: focus 1: 9 boxes, 8 links, cuts []",
            "thread: drew 9 boxes in ",
            "thread: window shown",
        ],
    );
    let w = new_window(s, "Thread: Decisioni cucina", &[&ex.id])?;
    let c = w.content;
    click(s, c.x + c.w / 2, c.y + c.h / 2)?;
    wait(s, r, "thread: selected 1");
    let image = evidence(s, r, &format!("mbos-{phase}"), out)?;
    r.check((image.w, image.h) == (1920, 1080), || {
        format!("{phase}: expected 1920×1080, got {}×{}", image.w, image.h)
    });
    Ok(())
}
