//! scribe: a scripted agent (ADR-0033), without any model or network. It gets one channel,
//! an agent's, and knows only what that gives it.
//!
//! For each document it may read it looks at the text: without a field `riassunto` it
//! proposes one, the first line of the text; with one, and a field `avvisa` naming a
//! receiver, it proposes to send them the summary. It previews first, says what it saw, and
//! ends: whether anything happens is a person's decision.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;

use mbos_client::model::governance::Draft;
use mbos_client::model::proto::{Entry, Reply, Request};
use mbos_client::model::semantic::Value;
use mbos_client::{Asked, Client, Failure};
use vibe_rt::println;

vibe_rt::entry!(main);

const SUMMARY: &str = "riassunto";
const NOTIFY: &str = "avvisa";

/// What to propose for `e`, if anything, and why.
fn idea(c: &mut Client, e: &Entry) -> Result<Option<(Asked, &'static str)>, Failure> {
    let (_, mut fields, _) = c.properties(e.id, e.rev)?;
    if let Some(Value::Text(summary)) = fields.get(SUMMARY) {
        let Some(Value::Text(to)) = fields.get(NOTIFY) else {
            return Ok(None);
        };
        let message = alloc::format!("{}: {summary}", e.name);
        let to = to.clone();
        return Ok(Some((
            Asked::Effect { to, message },
            "the summary is ready to send",
        )));
    }
    let text = c.read(e.id, e.rev)?.text;
    let first = text.lines().map(str::trim).find(|l| !l.is_empty());
    let Some(line) = first else {
        return Ok(None);
    };
    let line: String = line.chars().take(120).collect();
    fields.insert(SUMMARY.into(), Value::Text(line));
    let draft = Draft {
        properties: Some(fields),
        ..Draft::default()
    };
    Ok(Some((Asked::Change(draft), "summary of the first line")))
}

fn propose(c: &mut Client, e: &Entry) -> Result<(), Failure> {
    let Some((asked, why)) = idea(c, e)? else {
        println!("scribe: nothing to propose for object {}", e.id);
        return Ok(());
    };
    let (token, affects) = c.agent_preview(e.id, e.rev, &asked, why)?;
    let n = c.agent_propose(e.id, e.rev, &asked, why, token)?;
    println!(
        "scribe: object {} revision {}: affects {}, proposal {n}",
        e.id,
        e.rev,
        affects.len()
    );
    Ok(())
}

fn main() -> i32 {
    let Some(mut c) = Client::from_startup() else {
        println!("scribe: started without a channel");
        return 1;
    };
    let all = match c.call(&Request::List) {
        Ok(Reply::Listing(v)) => v,
        r => {
            println!("scribe: cannot read what was granted: {:?}", r.err());
            return 1;
        }
    };
    println!("scribe: may read {} documents", all.len());
    for e in &all {
        if let Err(f) = propose(&mut c, e) {
            println!("scribe: object {}: {f:?}", e.id);
        }
    }
    0
}
