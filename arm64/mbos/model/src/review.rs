//! What a person reads before restoring or approving a change: every difference, whole.
//!
//! [`text`] is a complete line diff: the lines it marks `+` and ` ` are exactly the new
//! text, those it marks `-` and ` ` exactly the old one; only runs of unchanged lines are
//! folded, and each fold says how many. [`fields`] says each differing field, link, type
//! and attribute with both values. Characters that could make a text read other than it is
//! (controls, direction overrides, zero-width) are written out ([`visible`]).
use alloc::{format, string::String, vec::Vec};

use crate::baseline::Part;
use crate::semantic::{Properties, Value};

/// Most line pairs compared for the shortest diff; past it the changed middle is shown as
/// all old lines, then all new ones: longer, never less.
const MAX_WORK: usize = 4 << 20;
/// Unchanged lines shown around a change.
const CONTEXT: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line<'a> {
    Same(&'a str),
    Old(&'a str),
    New(&'a str),
}

/// The lines of `old` and `new` (split at `\n`) in order, each marked.
pub fn lines<'a>(old: &'a str, new: &'a str) -> Vec<Line<'a>> {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.split('\n').collect(), new.split('\n').collect());
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let (ra, rb) = (&a[head..], &b[head..]);
    let tail = ra
        .iter()
        .rev()
        .zip(rb.iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (ma, mb) = (&ra[..ra.len() - tail], &rb[..rb.len() - tail]);
    let mut out: Vec<Line> = a[..head].iter().map(|l| Line::Same(l)).collect();
    middle(ma, mb, &mut out);
    out.extend(ra[ra.len() - tail..].iter().map(|l| Line::Same(l)));
    out
}

/// The longest common subsequence of two short runs, by the usual table.
fn middle<'a>(a: &[&'a str], b: &[&'a str], out: &mut Vec<Line<'a>>) {
    let width = b.len() + 1;
    if a.is_empty() || b.is_empty() || a.len().saturating_mul(width) > MAX_WORK {
        out.extend(a.iter().map(|l| Line::Old(l)));
        out.extend(b.iter().map(|l| Line::New(l)));
        return;
    }
    // common[i * width + j]: the longest common run of a[i..] and b[j..].
    let mut common = alloc::vec![0u16; (a.len() + 1) * width];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            common[i * width + j] = if a[i] == b[j] {
                common[(i + 1) * width + j + 1].saturating_add(1)
            } else {
                common[(i + 1) * width + j].max(common[i * width + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            out.push(Line::Same(a[i]));
            (i, j) = (i + 1, j + 1);
        } else if common[(i + 1) * width + j] >= common[i * width + j + 1] {
            out.push(Line::Old(a[i]));
            i += 1;
        } else {
            out.push(Line::New(b[j]));
            j += 1;
        }
    }
    out.extend(a[i..].iter().map(|l| Line::Old(l)));
    out.extend(b[j..].iter().map(|l| Line::New(l)));
}

/// `s` with every character that is not seen as itself written as `<U+XXXX>`.
pub fn visible(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let hidden = (c.is_control() && c != '\t')
            || matches!(c,
                '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}');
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

/// A field's value as shown; `name` names the object a link leads to.
pub fn value(v: &Value, name: &dyn Fn(u64) -> String) -> String {
    match v {
        Value::Text(t) => format!("\u{201c}{}\u{201d}", visible(t)),
        Value::Integer(n) => format!("{n}"),
        Value::Boolean(b) => if *b { "yes" } else { "no" }.into(),
        Value::Reference(r) if r.revision == 0 => format!("link to {}", visible(&name(r.id))),
        Value::Reference(r) => {
            format!("link to {}, revision {}", visible(&name(r.id)), r.revision)
        }
    }
}

/// A line for each differing part other than the text and the attributes the caller shows
/// itself, with both values (`none` for an absent one).
pub fn fields(
    parts: &[Part],
    before: &Properties,
    after: &Properties,
    name: &dyn Fn(u64) -> String,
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
                    visible(&name(a.id)),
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
            fields(&parts, &before, &after, &|_| "Quote".into()),
            [
                "cost: 3 -> none",
                "live: live link to Quote, revision 1 -> revision 2",
                "ok: none -> yes",
                "turn: link to Quote, revision 2 -> \u{201c}no\u{201d}",
            ]
        );
    }
}
