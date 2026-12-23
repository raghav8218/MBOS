//! What a person reads before restoring or approving a change: every difference, whole.
//!
//! [`text`] is a complete line diff: the lines it marks `+` and ` ` are exactly the new
//! text, those it marks `-` and ` ` exactly the old one; only runs of unchanged lines are
//! folded, and each fold says how many. [`fields`] says each differing field, link, type
//! and attribute with both values. Characters that could make a text read other than it is
//! (controls, direction overrides, zero-width, blanks that are not the space) are written out ([`visible`]).
use alloc::{format, string::String, vec::Vec};

use vibe_text::diff::{Change, diff_lines};

use crate::agent::What;
use crate::baseline::Part;
use crate::bundle::{Verdict, Why};
use crate::proto::{AuditLine, Pending, PlanItem, Review};
use crate::schema::Schema;
use crate::semantic::{Properties, Reference, Value};
use vibe_crypto::hash::{Hash, Sha256};

/// Most work spent on the shortest diff; past it the changed middle is shown as all old
/// lines, then all new ones: longer, never less.
const MAX_WORK: u64 = 4 << 20;
/// Unchanged lines shown around a change.
const CONTEXT: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line<'a> {
    Same(&'a str),
    Old(&'a str),
    New(&'a str),
}

/// The lines of `old` and `new` (split at `\n`) in order, each marked. The comparison is
/// upstream's (`vibe_text::diff`); texts it cannot take whole are all old, then all new.
pub fn lines<'a>(old: &'a str, new: &'a str) -> Vec<Line<'a>> {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.split('\n').collect(), new.split('\n').collect());
    let bytes = |v: &[&'a str]| v.iter().map(|l| l.as_bytes()).collect::<Vec<_>>();
    let changes = match diff_lines(&bytes(&a), &bytes(&b), MAX_WORK) {
        Ok(d) => d.changes,
        Err(_) => alloc::vec![Change {
            a: 0..a.len(),
            b: 0..b.len(),
        }],
    };
    let (mut out, mut at) = (Vec::with_capacity(a.len()), 0);
    for c in changes {
        out.extend(a[at..c.a.start].iter().map(|l| Line::Same(l)));
        out.extend(a[c.a.clone()].iter().map(|l| Line::Old(l)));
        out.extend(b[c.b].iter().map(|l| Line::New(l)));
        at = c.a.end;
    }
    out.extend(a[at..].iter().map(|l| Line::Same(l)));
    out
}

/// `s` with every character that is not seen as itself written as `<U+XXXX>`.
pub fn visible(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let hidden = (c.is_control() && c != '\t')
            || matches!(c,
                '\u{a0}' | '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{1680}'
                | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}' | '\u{2000}'..='\u{200f}'
                | '\u{2028}'..='\u{202f}' | '\u{205f}'..='\u{206f}' | '\u{2800}' | '\u{3000}'
                | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}'
                | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}');
        if hidden {
            out.push_str(&format!("<U+{:04X}>", c as u32));
        } else {
            out.push(c);
        }
    }
    out
}

/// The whole difference between two texts, a line each: `- ` old, `+ ` new, two spaces
/// unchanged; longer unchanged runs are folded and counted.
pub fn text(old: &str, new: &str) -> String {
    let all = lines(old, new);
    let changed: Vec<usize> = (0..all.len())
        .filter(|&i| !matches!(all[i], Line::Same(_)))
        .collect();
    let mut out = String::new();
    let (mut next, mut folded) = (0, 0usize);
    for (i, line) in all.iter().enumerate() {
        while next < changed.len() && changed[next] < i {
            next += 1;
        }
        let near = changed.get(next).is_some_and(|&c| c - i <= CONTEXT)
            || next
                .checked_sub(1)
                .is_some_and(|p| i - changed[p] <= CONTEXT);
        if !near {
            folded += 1;
            continue;
        }
        unfold(&mut out, &mut folded);
        let (mark, l) = match line {
            Line::Same(l) => ("  ", l),
            Line::Old(l) => ("- ", l),
            Line::New(l) => ("+ ", l),
        };
        out.push_str(mark);
        out.push_str(&visible(l));
        out.push('\n');
    }
    unfold(&mut out, &mut folded);
    out
}

fn unfold(out: &mut String, folded: &mut usize) {
    match core::mem::take(folded) {
        0 => {}
        1 => out.push_str("  (1 line unchanged)\n"),
        n => out.push_str(&format!("  ({n} lines unchanged)\n")),
    }
}

/// Object `id` as a decision needs it: names may repeat, numbers do not.
fn object(id: u64, name: &dyn Fn(u64) -> Option<String>) -> String {
    match name(id) {
        Some(n) => format!("{} (object {id})", visible(&n)),
        None => format!("object {id}"),
    }
}

/// A field's value as shown; `name` names the object a link leads to, if it is known.
pub fn value(v: &Value, name: &dyn Fn(u64) -> Option<String>) -> String {
    match v {
        Value::Text(t) => format!("\u{201c}{}\u{201d}", visible(t)),
        Value::Integer(n) => format!("{n}"),
        Value::Boolean(b) => if *b { "yes" } else { "no" }.into(),
        Value::Reference(r) if r.revision == 0 => format!("link to {}", object(r.id, name)),
        Value::Reference(r) => {
            format!("link to {}, revision {}", object(r.id, name), r.revision)
        }
    }
}

/// A line for each differing part other than the text and the attributes the caller shows
/// itself, with both values (`none` for an absent one).
pub fn fields(
    parts: &[Part],
    before: &Properties,
    after: &Properties,
    name: &dyn Fn(u64) -> Option<String>,
) -> Vec<String> {
    let both = |key: &str| {
        let one = |p: &Properties| p.get(key).map_or("none".into(), |v| value(v, name));
        (one(before), one(after))
    };
    let mut out = Vec::new();
    for p in parts {
        match p {
            Part::Link {
                key,
                before: Some(a),
                after: Some(b),
            } if (a.id, a.pinned) == (b.id, b.pinned) => {
                // The field is the same: it is its target that moved.
                let rev = |r: u64| match r {
                    0 => "not there".into(),
                    r => format!("revision {r}"),
                };
                out.push(format!(
                    "{key}: live link to {}, {} -> {}",
                    object(a.id, name),
                    rev(a.rev),
                    rev(b.rev)
                ));
            }
            // A link that becomes a plain value (or back) is both parts: said once.
            Part::Link { key, .. }
                if parts
                    .iter()
                    .any(|q| matches!(q, Part::Field(k) if k == key)) => {}
            Part::Field(key) | Part::Link { key, .. } => {
                let (a, b) = both(key);
                out.push(format!("{key}: {a} -> {b}"));
            }
            _ => {}
        }
    }
    out
}

/// SHA-256 of a file's content, as told to a reviewer: which file it is.
pub fn fingerprint(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn quoted(s: &str) -> String {
    match s {
        "" => "none".into(),
        s => format!("\u{201c}{}\u{201d}", visible(s)),
    }
}

/// What an import does, in words, the important first; the last line says what stays out.
pub fn import(items: &[PlanItem]) -> String {
    let whose = |i: &PlanItem| match i.theirs {
        true => " of another person's document: they will read it",
        false => "",
    };
    let mut out = String::new();
    let mut section = |title: &str, line: &dyn Fn(&PlanItem) -> Option<String>| {
        let lines: Vec<String> = items
            .iter()
            .filter_map(|i| {
                let kind = if i.baseline { "Baseline " } else { "" };
                line(i).map(|l| format!("{kind}{}{l}", quoted(&i.name)))
            })
            .collect();
        if lines.is_empty() {
            return;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("{title} ({})\n", lines.len()));
        for l in lines {
            out.push_str(&format!("\u{2022} {l}\n"));
        }
    };
    section(
        "Conflicts: changed here and there, left as they are here",
        &|i| match i.verdict {
            Verdict::Conflict { after: 0 } => Some(": different from the start".into()),
            Verdict::Conflict { after } => Some(format!(": different after revision {after}")),
            _ => None,
        },
    );
    section("Not imported", &|i| match i.verdict {
        Verdict::Refused(why) => Some(format!(
            ": {}",
            match why {
                Why::ReadOnly => "you may only read it here",
                Why::Depends => "it needs a revision that does not come with it",
                Why::Type => "its fields do not fit its type here",
                Why::Limit => "too many proposals wait, or too many baselines exist",
                Why::Pending => "another proposal of yours waits on it: withdraw it first",
                Why::Name => "you have a baseline of that name",
            }
        )),
        _ => None,
    });
    section(
        "Proposed: they require approval here",
        &|i| match i.verdict {
            Verdict::Propose { from } => Some(format!(": on revision {from}{}", whose(i))),
            _ => None,
        },
    );
    section("Updated", &|i| match i.verdict {
        Verdict::Update { from, to } => Some(format!(": revision {from} -> {to}{}", whose(i))),
        _ => None,
    });
    section("Created, private to you", &|i| {
        (i.verdict == Verdict::Create).then(String::new)
    });
    section("Nothing to do", &|i| match i.verdict {
        Verdict::Same => Some(": the same is here".into()),
        Verdict::Newer => Some(": newer here".into()),
        Verdict::Waiting => Some(": already proposed".into()),
        _ => None,
    });
    out
}

/// The steps of proposals, one a line, for a person to read. `when` writes a time.
pub fn audit(lines: &[AuditLine], when: &dyn Fn(u64) -> String) -> String {
    let mut out = String::new();
    for l in lines {
        let did = match l.what {
            What::Proposed => "proposed by",
            What::Approved => "approved by",
            What::Refused => "refused by",
            What::Withdrawn => "withdrawn by",
            What::Stale => "out of date after a change by",
            What::Started => "begun by",
            What::Done => "carried out by",
        };
        let agent = match (l.what, l.agent.is_empty()) {
            (_, true) => String::new(),
            (What::Proposed, _) => format!(" through the agent {}", quoted(&l.agent)),
            _ => format!(" (agent {})", quoted(&l.agent)),
        };
        let reason = match l.reason.is_empty() {
            true => String::new(),
            false => format!(": {}", visible(&l.reason)),
        };
        out.push_str(&format!(
            "{} \u{b7} {} proposal {} {did} {}{agent}{reason}\n",
            when(l.time),
            quoted(&l.object),
            l.number,
            visible(&l.who),
        ));
    }
    out
}

/// Which of the proposals `waiting` is the one that was `shown` (object, number). When it is
/// gone, decided or replaced by its proposer, none is: the next one in its place would be
/// decided on, by a second click or key, without having been read.
pub fn still_waiting(waiting: &[Pending], shown: Option<(u64, u64)>) -> Option<usize> {
    let shown = shown?;
    waiting.iter().position(|p| (p.id, p.number) == shown)
}

/// An object as it is now, for [`proposal`]; its name, collection and trash state come with
/// the review itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Before {
    pub properties: Properties,
    pub binding: Option<Reference>,
    pub schema: Option<Schema>,
    /// Its text, or its file's bytes (`is_file`).
    pub content: Vec<u8>,
    pub is_file: bool,
}

/// Everything proposal `r` changes in an object that is `now`, both values of each part,
/// and what follows it. `content` is what the object would hold.
pub fn proposal(
    now: &Before,
    r: &Review,
    content: &[u8],
    name: &dyn Fn(u64) -> Option<String>,
) -> String {
    let mut out = String::new();
    let mut say = |s: String| {
        out.push_str(&s);
        out.push('\n');
    };
    if !r.agent.is_empty() {
        let mut by = format!("Proposed by the agent {}.", quoted(&r.agent));
        if r.effect.is_none() {
            by.push_str(&match r.affects {
                0 => " Of what follows from it, the agent could see nothing.".into(),
                1 => " Of what follows from it, the agent could see 1 document.".into(),
                n => format!(" Of what follows from it, the agent could see {n} documents."),
            });
        }
        say(by);
    }
    if let Some((to, message)) = &r.effect {
        say(format!("Send to {}, outside this system:", quoted(to)));
        say(String::new());
        message
            .lines()
            .for_each(|l| say(format!("  {}", visible(l))));
        say(String::new());
        say("The document itself does not change. If it changes first, nothing is sent.".into());
        return out;
    }
    if r.base == 0 {
        say("Stop requiring approval: changes are saved directly again.".into());
        return out;
    }
    if r.restores != 0 {
        say(format!("Repeats revision {}.", r.restores));
    }
    if r.blind {
        say("Part of this change concerns something that is not shared with you: you cannot approve it. Ask the proposer to share it, or refuse.".into());
    }
    let (name_now, collection_now, trashed_now) = &r.was;
    if *name_now != r.name {
        say(format!("Name: {} -> {}", quoted(name_now), quoted(&r.name)));
    }
    if *collection_now != r.collection {
        let (a, b) = (quoted(collection_now), quoted(&r.collection));
        say(format!("Collection: {a} -> {b}"));
    }
    if *trashed_now != r.trashed {
        say(if r.trashed {
            "Moves to the Trash".into()
        } else {
            "Leaves the Trash".into()
        });
    }
    if now.binding != r.binding {
        let of = |b: &Option<Reference>| {
            b.map_or("none".into(), |b| {
                format!("{}, revision {}", object(b.id, name), b.revision)
            })
        };
        say(format!("Type: {} -> {}", of(&now.binding), of(&r.binding)));
    }
    if now.schema != r.schema {
        let (none, kind) = (Schema::new(), |r: Option<&crate::schema::Rule>| {
            r.map_or("none".into(), |r| {
                format!("{:?}{}", r.kind, if r.required { ", required" } else { "" })
            })
        });
        let (a, b) = (
            now.schema.as_ref().unwrap_or(&none),
            r.schema.as_ref().unwrap_or(&none),
        );
        let keys: alloc::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
        for k in keys {
            if a.get(k) != b.get(k) {
                say(format!(
                    "Type field {k}: {} -> {}",
                    kind(a.get(k)),
                    kind(b.get(k))
                ));
            }
        }
    }
    for line in fields(&r.parts, &now.properties, &r.properties, name) {
        say(line);
    }
    let file = r.parts.contains(&Part::File);
    if file || r.parts.contains(&Part::Text) {
        if file {
            let of = |is_file: bool, b: &[u8]| {
                if is_file {
                    format!("file of {} bytes, SHA-256 {}", b.len(), fingerprint(b))
                } else {
                    format!("text of {} bytes", b.len())
                }
            };
            say(format!("Before: {}", of(now.is_file, &now.content)));
            say(format!("After:  {}", of(r.is_file, content)));
        }
        let lines = |is_file: bool, b: &[u8]| {
            if is_file {
                String::new()
            } else {
                String::from_utf8_lossy(b).into_owned()
            }
        };
        let (old, new) = (lines(now.is_file, &now.content), lines(r.is_file, content));
        if old != new {
            say(String::new());
            say("Text (- before, + after):".into());
            say(text(&old, &new));
        }
    }
    if r.impact.is_empty() && !r.more {
        say("No other document you can see follows it.".into());
    } else {
        say("Documents that follow it through live links:".into());
        for i in &r.impact {
            let steps = match i.distance {
                1 => "direct".into(),
                n => format!("{n} steps"),
            };
            say(format!("\u{2022} {} ({steps})", object(i.id, name)));
        }
        if r.more {
            say("... and more: only the nearest are listed.".into());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::baseline::End;
    use crate::semantic::Reference;

    /// The diff is whole: read back, it gives both texts.
    fn check(old: &str, new: &str) -> usize {
        let l = lines(old, new);
        let side = |keep: fn(&Line) -> bool| {
            l.iter()
                .filter(|x| keep(x))
                .map(|x| match x {
                    Line::Same(s) | Line::Old(s) | Line::New(s) => *s,
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(side(|x| !matches!(x, Line::New(_))), old);
        assert_eq!(side(|x| !matches!(x, Line::Old(_))), new);
        l.iter().filter(|x| !matches!(x, Line::Same(_))).count()
    }

    #[test]
    fn a_line_diff_holds_both_texts_whole_and_is_short() {
        assert_eq!(check("a\nb\nc", "a\nb\nc"), 0);
        assert_eq!(check("a\nb\nc", "a\nX\nc"), 2);
        assert_eq!(check("a\nb\nc\nd", "a\nc\nd\ne"), 2);
        assert_eq!(check("", "x"), 2, "one empty line becomes one line");
        assert_eq!(check("x\n", "x"), 1, "a final line break is a change");
        assert_eq!(check("\n\n", ""), 2);
        // Every pair of short texts over a small alphabet.
        let words: Vec<String> = (0..81u32)
            .map(|n| {
                let l: Vec<&str> = (0..4)
                    .map(|i| ["a", "b", ""][(n / 3u32.pow(i) % 3) as usize])
                    .collect();
                l.join("\n")
            })
            .collect();
        for a in &words {
            for b in &words {
                check(a, b);
            }
        }
        // Too large for the table: longer, still whole.
        let long = |c: &str| {
            (0..3000)
                .map(|i| format!("{c}{i}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(check(&long("a"), &long("b")), 6000);
    }

    #[test]
    fn a_shown_diff_folds_only_unchanged_lines_and_counts_them() {
        let old: String = (1..=20).map(|i| format!("line {i}\n")).collect();
        let new = old
            .replace("line 10\n", "line ten\n")
            .replace("line 20\n", "");
        assert_eq!(
            text(&old, &new),
            "  (7 lines unchanged)\n  line 8\n  line 9\n- line 10\n+ line ten\n  line 11\n  \
             line 12\n  (5 lines unchanged)\n  line 18\n  line 19\n- line 20\n  \n"
        );
        assert_eq!(text("same", "same"), "  (1 line unchanged)\n");
        for i in 1..=20 {
            if i != 10 && i != 20 {
                assert!(!text(&old, &new).contains(&format!("- line {i}\n")));
            }
        }
    }

    #[test]
    fn what_would_not_be_seen_is_written_out() {
        assert_eq!(visible("caffè\t東京 ✓"), "caffè\t東京 ✓");
        assert_eq!(visible("pay 10\u{202e}001"), "pay 10<U+202E>001");
        assert_eq!(visible("a\u{200b}b\r\u{7f}"), "a<U+200B>b<U+000D><U+007F>");
        assert_eq!(
            text("ok", "ok\u{2066}"),
            "- ok\n+ ok<U+2066>\n",
            "an invisible change is a change one can see"
        );
    }

    #[test]
    fn fields_say_both_values_and_a_moved_live_link() {
        let link = |id, revision| Value::Reference(Reference { id, revision });
        let before = Properties::from([
            ("cost".into(), Value::Integer(3)),
            ("live".into(), link(4, 0)),
            ("turn".into(), link(4, 2)),
        ]);
        let after = Properties::from([
            ("live".into(), link(4, 0)),
            ("ok".into(), Value::Boolean(true)),
            ("turn".into(), Value::Text("no".into())),
        ]);
        let end = |rev| {
            Some(End {
                id: 4,
                pinned: false,
                rev,
            })
        };
        let parts = [
            Part::Text,
            Part::Field("cost".into()),
            Part::Link {
                key: "live".into(),
                before: end(1),
                after: end(2),
            },
            Part::Field("ok".into()),
            Part::Link {
                key: "turn".into(),
                before: end(2),
                after: None,
            },
            Part::Field("turn".into()),
        ];
        assert_eq!(
            fields(&parts, &before, &after, &|_| Some("Quote".into())),
            [
                "cost: 3 -> none",
                "live: live link to Quote (object 4), revision 1 -> revision 2",
                "ok: none -> yes",
                "turn: link to Quote (object 4), revision 2 -> \u{201c}no\u{201d}",
            ]
        );
    }

    #[test]
    fn the_audit_names_person_and_agent_and_hides_nothing_unseen() {
        let line = |what, agent: &str, reason: &str| AuditLine {
            at: 1,
            time: 5,
            id: 2,
            object: "Do\u{202e}c".into(),
            number: 3,
            what,
            who: "Anna".into(),
            agent: agent.into(),
            reason: reason.into(),
        };
        let lines = [
            line(What::Approved, "", ""),
            line(What::Proposed, "Scribe", "why"),
            line(What::Refused, "Scribe", ""),
        ];
        let doc = "T5 \u{b7} \u{201c}Do<U+202E>c\u{201d} proposal 3";
        assert_eq!(
            audit(&lines, &|t| format!("T{t}")),
            format!(
                "{doc} approved by Anna\n\
                 {doc} proposed by Anna through the agent \u{201c}Scribe\u{201d}: why\n\
                 {doc} refused by Anna (agent \u{201c}Scribe\u{201d})\n"
            )
        );
    }

    #[test]
    fn an_effect_is_shown_as_what_is_sent() {
        let r = Review {
            base: 1,
            by: 7,
            reason: String::new(),
            restores: 0,
            parts: Vec::new(),
            blind: false,
            is_file: false,
            was: ("Doc".into(), "".into(), false),
            more: false,
            name: "Doc".into(),
            collection: "".into(),
            trashed: false,
            properties: Properties::new(),
            binding: None,
            schema: None,
            digest: [0; 32],
            impact: Vec::new(),
            agent: "Scribe".into(),
            affects: 0,
            effect: Some(("supplier".into(), "one\ntwo\u{200b}".into())),
        };
        let text = proposal(&Before::default(), &r, &[], &|_| None);
        for want in [
            "agent \u{201c}Scribe\u{201d}",
            "Send to \u{201c}supplier\u{201d}",
            "  one\n  two<U+200B>\n",
            "nothing is sent",
        ] {
            assert!(text.contains(want), "{want}: {text}");
        }
    }

    #[test]
    fn an_import_says_what_stays_out_first() {
        let item = |name: &str, verdict| PlanItem {
            at: 1,
            baseline: name == "B",
            theirs: name == "U",
            name: name.into(),
            verdict,
        };
        let text = import(&[
            item("New", Verdict::Create),
            item("Same", Verdict::Same),
            item("X", Verdict::Conflict { after: 2 }),
            item("B", Verdict::Refused(Why::Depends)),
            item("G", Verdict::Propose { from: 4 }),
            item("U", Verdict::Update { from: 1, to: 3 }),
        ]);
        let at = |s: &str| text.find(s).unwrap_or_else(|| panic!("{s}: {text}"));
        assert!(
            at("\u{201c}X\u{201d}: different after revision 2") < at("Not imported (1)")
                && at("Baseline \u{201c}B\u{201d}: it needs")
                    < at("\u{201c}G\u{201d}: on revision 4")
                && at("revision 1 -> 3 of another person's document")
                    < at("Created, private to you (1)")
                && at("\u{201c}New\u{201d}") < at("the same is here")
        );
    }

    #[test]
    fn only_the_proposal_that_was_shown_stays_chosen() {
        let p = |id, number| Pending {
            id,
            number,
            ..Pending::default()
        };
        let waiting = [p(4, 1), p(9, 3)];
        assert_eq!(still_waiting(&waiting, Some((9, 3))), Some(1));
        assert_eq!(still_waiting(&waiting, Some((9, 2))), None, "replaced");
        assert_eq!(still_waiting(&waiting[..1], Some((9, 3))), None, "decided");
        assert_eq!(still_waiting(&waiting, None), None, "just opened");
    }

    #[test]
    fn what_cannot_be_seen_is_written_out() {
        for c in [
            '\u{3164}',
            '\u{34f}',
            '\u{fe0f}',
            '\u{a0}',
            '\u{200b}',
            '\u{202e}',
            '\u{e0101}',
        ] {
            assert_eq!(visible(&format!("a{c}")), format!("a<U+{:04X}>", c as u32));
        }
        assert_eq!(visible("perché 中 é"), "perché 中 é");
    }

    #[test]
    fn a_proposal_is_shown_with_every_part_and_both_values() {
        let rule = |required| crate::schema::Rule {
            kind: crate::schema::Kind::Text,
            required,
        };
        let now = Before {
            properties: Properties::from([("costo".into(), Value::Integer(3))]),
            content: b"uno\ndue".to_vec(),
            schema: Some(Schema::from([("a".into(), rule(false))])),
            ..Before::default()
        };
        let mut r = Review {
            base: 2,
            by: 1001,
            reason: "".into(),
            restores: 0,
            parts: alloc::vec![Part::Text, Part::Field("costo".into()), Part::Name],
            blind: false,
            is_file: false,
            was: ("Contratto".into(), "Legale".into(), false),
            more: false,
            name: "Contratto\u{202e}".into(),
            collection: "Casa".into(),
            trashed: true,
            properties: Properties::from([("costo".into(), Value::Integer(9))]),
            binding: Some(Reference { id: 5, revision: 2 }),
            schema: Some(Schema::from([
                ("a".into(), rule(true)),
                ("b".into(), rule(false)),
            ])),
            digest: [0; 32],
            impact: alloc::vec![crate::graph::Impact { id: 7, distance: 2 }],
            agent: String::new(),
            affects: 0,
            effect: None,
        };
        let name = |id| (id != 7).then(|| format!("n{id}"));
        assert_eq!(
            proposal(&now, &r, b"uno\ntre", &name),
            "Name: \u{201c}Contratto\u{201d} -> \u{201c}Contratto<U+202E>\u{201d}\n\
             Collection: \u{201c}Legale\u{201d} -> \u{201c}Casa\u{201d}\nMoves to the Trash\n\
             Type: none -> n5 (object 5), revision 2\nType field a: Text -> Text, required\n\
             Type field b: none -> Text\ncosto: 3 -> 9\n\nText (- before, + after):\n\
             \u{20} uno\n- due\n+ tre\n\n\
             Documents that follow it through live links:\n\u{2022} object 7 (2 steps)\n"
        );
        r = Review {
            parts: alloc::vec![Part::Text, Part::File],
            is_file: true,
            blind: true,
            restores: 1,
            impact: Vec::new(),
            more: true,
            ..r
        };
        let shown = proposal(&now, &r, &[0, 1], &name);
        for want in [
            "Repeats revision 1.",
            "you cannot approve it",
            "Before: text of 7 bytes",
            "After:  file of 2 bytes, SHA-256 b413f47d13ee2fe6c845b2ee141af81de858df4ec549a58b7970bb96645bc8d2",
            "- uno\n- due",
            "only the nearest are listed",
        ] {
            assert!(shown.contains(want), "{want}: {shown}");
        }
        let end = Review { base: 0, ..r };
        assert!(proposal(&now, &end, &[], &name).starts_with("Stop requiring approval"));
    }
}
