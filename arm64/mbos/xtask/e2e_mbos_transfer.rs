//! Export and import on the desktop (ADR-0032), continuing `persons` on its disk with Bruno
//! logged in: Bruno writes a private note and exports what he may read; the bundle has
//! nothing for him to do; Tester sees that it would create one document, imports it, and
//! finds in Documents who made it elsewhere.
use std::path::Path;

use super::*;

const NOTE: &str = "Appunti di Bruno";

pub fn transfer(s: &mut Session, r: &mut Report, out: &Path) -> Result<(), String> {
    let docs = windows(s)
        .into_iter()
        .find(|w| w.title == "Documents")
        .ok_or("no Documents window")?;
    focus(s, &docs.id)?;
    s.chord(&["ctrl", "n"])?;
    s.type_text(NOTE)?;
    s.chord(&["ret"])?;
    wait(s, r, &format!("\"{NOTE}\" at revision 1"));
    sleep(1500);
    launch(s, "transf")?;
    new_window(s, "Transfer", &[])?;
    sleep(800);
    s.chord(&["ctrl", "e"])?;
    wait(s, r, "transfer: exported");
    s.chord(&["down"])?;
    wait(s, r, " lines, 0 to do");
    evidence(s, r, "mbos-45-exported", out)?;

    let mark = s.position();
    sign_in(s, false)?;
    s.rewind(mark);
    launch(s, "transf")?;
    new_window(s, "Transfer", &[])?;
    sleep(800);
    // Nothing is chosen: the key that imports does nothing yet.
    s.chord(&["ctrl", "ret"])?;
    s.chord(&["down"])?;
    wait(s, r, " lines, 1 to do");
    evidence(s, r, "mbos-46-import-plan", out)?;
    s.chord(&["ctrl", "ret"])?;
    wait(s, r, "transfer: imported MBOS-export");
    wait(s, r, " lines, 0 to do");
    evidence(s, r, "mbos-47-imported", out)?;
    s.chord(&["alt", "f4"])?;
    sleep(800);
    launch(s, "docu")?;
    wait(s, r, "objects: window shown");
    new_window(s, "Documents", &[])?;
    s.chord(&["ctrl", "f"])?;
    s.type_text("Appunti")?;
    wait(s, r, "objects: search \"Appunti\": 1 matches");
    wait(s, r, "revision 1: Bruno at");
    evidence(s, r, "mbos-48-made-elsewhere", out)?;
    Ok(())
}

/// The journal after it: Tester's copy, with Bruno's named as its origin.
pub fn check_journal(rp: &mbos_model::journal::Replay, r: &mut Report) {
    let all = &rp.store.objects;
    let his = all
        .iter()
        .find(|(_, o)| o.name == NOTE && o.origin.is_none());
    let copy = all.values().find(|o| o.name == NOTE && o.origin.is_some());
    let ok = his.zip(copy).is_some_and(|((&id, h), c)| {
        let rev = c.latest();
        c.origin
            .is_some_and(|x| x.id == id && Some(x.instance) == rp.store.instance)
            && (h.latest().principal, rev.principal) == (1001, 1000)
            && rev.text == h.latest().text
            && rev.past.as_ref().is_some_and(|p| p.author == "Bruno")
            && rev
                .stamp
                .as_ref()
                .is_some_and(|t| t.source.starts_with("import:MBOS-export"))
    });
    r.check(ok, || format!("journal: the imported note is {copy:?}"));
}
