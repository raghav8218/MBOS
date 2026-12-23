//! Baselines on the desktop (ADR-0029, OS15), continuing `persons` on its disk with Tester
//! logged in and Contratto shared with Bruno: Tester makes a shared baseline, changes two
//! documents, sees exactly what differs, restores both after seeing what that affects;
//! Bruno then opens the same baseline and finds only what he may read.
use std::path::Path;

use super::*;

const NAME: &str = "Prima della revisione";

/// Edits the only document a search finds, in the Editor, and saves it.
fn edit(
    s: &mut Session,
    r: &mut Report,
    docs: &str,
    query: &str,
    text: &str,
) -> Result<(), String> {
    focus(s, docs)?;
    s.chord(&["ctrl", "f"])?;
    s.chord(&["ctrl", "a"])?;
    s.type_text(query)?;
    wait(s, r, &format!("objects: search \"{query}\": 1 matches"));
    s.chord(&["ctrl", "o"])?;
    let ed = new_window(s, "Editor", &[docs])?;
    s.chord(&["ctrl", "end"])?;
    s.type_text(text)?;
    s.chord(&["ctrl", "s"])?;
    wait(s, r, "editor: saved object");
    focus(s, &ed.id)?;
    s.chord(&["alt", "f4"])?;
    sleep(1200);
    Ok(())
}

pub fn baselines(s: &mut Session, r: &mut Report, out: &Path) -> Result<(), String> {
    let docs = windows(s)
        .into_iter()
        .find(|w| w.title == "Documents")
        .ok_or("no Documents window")?;
    focus(s, &docs.id)?;
    s.chord(&["ctrl", "h"])?;
    wait(s, r, "objects: opened Baselines");
    let w = new_window(s, "Baselines", &[&docs.id])?;
    sleep(800);
    s.type_text(NAME)?;
    s.chord(&["tab"])?;
    s.type_text("prima di toccare la guida")?;
    s.chord(&["tab"])?;
    s.chord(&["spc"])?; // others may see it
    s.chord(&["tab"])?;
    s.chord(&["spc"])?; // Create baseline
    wait(s, r, &format!("baselines: created \"{NAME}\", shared"));
    // The guide, Tester private and Contratto.
    wait(
        s,
        r,
        &format!("baselines: contents of \"{NAME}\": {} objects", GUIDE + 2),
    );
    evidence(s, r, "mbos-40-baseline", out)?;

    edit(
        s,
        r,
        &docs.id,
        "Tester private",
        "\nAdded after the baseline.",
    )?;
    edit(
        s,
        r,
        &docs.id,
        "New document name",
        "\nA note by the administrator.",
    )?;
    focus(s, &w.id)?;
    let mark = s.position();
    s.chord(&["ctrl", "l"])?;
    s.chord(&["down"])?;
    s.rewind(mark);
    wait(
        s,
        r,
        &format!("baselines: compared \"{NAME}\": 0 added, 0 removed, 2 changed, 1 follow"),
    );
    evidence(s, r, "mbos-41-compared", out)?;
    s.chord(&["ctrl", "shift", "r"])?;
    // Collegamenti follows Primi passi through a live link.
    wait(s, r, "baselines: confirm restore of 2: affects 1");
    evidence(s, r, "mbos-42-restore-impact", out)?;
    s.chord(&["ret"])?;
    wait(s, r, &format!("baselines: restored 2 from \"{NAME}\""));
    // Nothing differs but the new revisions themselves.
    wait(
        s,
        r,
        &format!("baselines: compared \"{NAME}\": 0 added, 0 removed, 2 changed, 1 follow"),
    );
    evidence(s, r, "mbos-43-restored", out)?;

    let mark = s.position();
    sign_in_as(s, "Bruno", "bruno-password", false, 1001)?;
    s.rewind(mark);
    launch(s, "docu")?;
    wait(s, r, "objects: window shown");
    let docs = new_window(s, "Documents", &[])?;
    s.chord(&["ctrl", "h"])?;
    new_window(s, "Baselines", &[&docs.id])?;
    wait(
        s,
        r,
        &format!("baselines: contents of \"{NAME}\": {} objects", GUIDE + 1),
    );
    evidence(s, r, "mbos-44-bruno-baseline", out)?;
    Ok(())
}

/// The journal after it: one shared baseline, and the two documents restored from it.
pub fn check_journal(rp: &mbos_model::journal::Replay, r: &mut Report) {
    let found = rp.store.baselines.iter().next();
    r.check(
        rp.store.baselines.len() == 1
            && found.is_some_and(|(_, b)| {
                b.name == NAME && b.shared && b.by == 1000 && b.objects.len() as u64 == GUIDE + 2
            }),
        || format!("journal: baselines {:?}", rp.store.baselines),
    );
    let Some((&id, b)) = found else { return };
    let restored: Vec<_> = rp
        .store
        .objects
        .iter()
        .filter_map(|(n, o)| Some((n, o, o.revisions.iter().find(|x| x.baseline == id)?)))
        .collect();
    r.check(
        restored.len() == 2
            && restored.iter().all(|(o, v, l)| {
                l.restored_from == b.objects[o].rev
                    && v.at(l.restored_from).is_some_and(|x| x.text == l.text)
                    && l.stamp.as_ref().map(|t| t.source.as_str())
                        == Some(&format!("baseline:{id:016x}"))
            }),
        || {
            format!(
                "journal: {} documents restored from the baseline",
                restored.len()
            )
        },
    );
}
