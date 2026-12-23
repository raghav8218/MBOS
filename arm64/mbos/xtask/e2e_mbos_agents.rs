//! An agent on the desktop (ADR-0033), continuing `persons` on its disk with Tester logged
//! in: Tester gives the scripted agent one document; it proposes a summary; Tester reads in
//! Approvals what it changes and what follows from it, and approves; started again, it
//! proposes to send the summary, which happens once; the audit tells the whole story.
use std::path::Path;

use super::*;

/// "Primi passi con Documents": "Collegamenti" follows it through a live link.
const DOC: u64 = 2;

pub fn agents(s: &mut Session, r: &mut Report, out: &Path) -> Result<(), String> {
    let docs = windows(s)
        .into_iter()
        .find(|w| w.title == "Documents")
        .ok_or("no Documents window")?;
    // Whom to tell: a field of the document, set by its person.
    focus(s, &docs.id)?;
    s.chord(&["ctrl", "f"])?;
    s.chord(&["ctrl", "a"])?;
    s.type_text("New document name")?;
    wait(s, r, "objects: search \"New document name\": 1 matches");
    sleep(800);
    let c = find(s, &docs.id)?.content;
    retype(s, c.x + FIELD.0, c.y + FIELD.1, "avvisa")?;
    retype(s, c.x + VALUE.0, c.y + VALUE.1, "fornitore")?;
    click(s, c.x + SET.0, c.y + SET.1)?;
    // A document with followers asks first.
    wait(
        s,
        r,
        &format!("objects: confirm change to object {DOC}: affects 1"),
    );
    s.chord(&["ret"])?;
    wait(
        s,
        r,
        &format!("objects: details object {DOC} revision 4: 1 fields"),
    );

    launch(s, "grants")?;
    new_window(s, "Agent grants", &[])?;
    sleep(800);
    s.type_text("Scriba")?;
    s.chord(&["tab"])?;
    s.chord(&["down"])?; // the second document
    s.chord(&["tab"])?;
    sleep(300);
    let mark = s.position();
    s.chord(&["spc"])?; // Give and start
    wait_all(
        s,
        r,
        mark,
        &[
            &format!("agents: 1 \"Scriba\" may work on object {DOC}"),
            "scribe: may read 1 documents",
            &format!("scribe: object {DOC} revision "),
        ],
    );
    evidence(s, r, "mbos-49-agent-grant", out)?;

    launch(s, "appr")?;
    wait(s, r, "review: 1 waiting");
    new_window(s, "Approvals", &[])?;
    s.chord(&["down"])?;
    wait(s, r, &format!("of object {DOC} by Tester: 1 parts"));
    sleep(500);
    evidence(s, r, "mbos-50-agent-proposal", out)?;
    s.chord(&["ctrl", "ret"])?;
    wait(s, r, &format!("of object {DOC} approved"));
    wait(s, r, "review: 0 waiting");

    // Closed, Approvals leaves the agent's window on top.
    s.chord(&["alt", "f4"])?;
    sleep(1000);
    s.chord(&["ctrl", "r"])?;
    wait(s, r, "affects 0, proposal 2");
    launch(s, "appr")?;
    wait(s, r, "review: 1 waiting");
    new_window(s, "Approvals", &[])?;
    s.chord(&["down"])?;
    wait(
        s,
        r,
        &format!("review: proposal 2 of object {DOC} by Tester"),
    );
    sleep(500);
    evidence(s, r, "mbos-51-agent-effect", out)?;
    s.chord(&["ctrl", "ret"])?;
    wait(
        s,
        r,
        &format!("review: effect of proposal 2 of object {DOC}: Ok(()), first time true"),
    );
    sleep(600);
    evidence(s, r, "mbos-52-audit", out)?;

    s.chord(&["alt", "f4"])?;
    sleep(1000);
    s.chord(&["ctrl", "d"])?;
    wait(s, r, "agents: ended 1");
    Ok(())
}

/// The journal and the simulated receiver after it.
pub fn check_disk(
    fs: &mut vibe_fs::Fs<vibe_fs::host::FileDevice>,
    rp: &mbos_model::journal::Replay,
    r: &mut Report,
) {
    use mbos_model::agent::{State, What};
    let s = &rp.store;
    let steps: Vec<What> = s
        .audit
        .get(&DOC)
        .map_or(Vec::new(), |v| v.iter().map(|x| x.what).collect());
    r.check(
        steps
            == [
                What::Proposed,
                What::Approved,
                What::Proposed,
                What::Approved,
                What::Started,
                What::Done,
            ],
        || format!("journal: audit of the agent's work: {steps:?}"),
    );
    let done = s.effects.iter().next();
    r.check(
        s.agents.len() == 1
            && s.agents[&1].ended
            && s.effects.len() == 1
            && done.is_some_and(|(_, e)| e.state == State::Done && e.to == "fornitore"),
        || format!("journal: agents {:?}, effects {:?}", s.agents, s.effects),
    );
    let key = done.map(|(_, e)| e.key).unwrap_or_default();
    let name: String = key.iter().map(|b| format!("{b:02x}")).collect();
    let sent = fs.read_file(&format!("/home/Outbox/{name}.txt"));
    let sent = sent.ok().and_then(|b| String::from_utf8(b).ok());
    r.check(
        sent.as_deref()
            .is_some_and(|t| t.starts_with("To: fornitore\n\nPrimi passi con Documents: ")),
        || format!("the receiver got {sent:?}"),
    );
}
