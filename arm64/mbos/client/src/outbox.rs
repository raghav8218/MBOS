//! The simulated outside world (ADR-0033): a receiver of approved effects that is a
//! directory of files, one for each key. No network, no account, no credential. It behaves
//! as a real receiver has to for effects to happen once: a key it has had does nothing.
use alloc::format;

use mbos_model::proto::EffectInfo;
use vibe_rt::{Result, fs};

/// Where what was sent can be read.
pub const OUTBOX: &str = "/data/home/Outbox";

/// Receives `e`; whether it is the first time.
pub fn receive(dir: &str, e: &EffectInfo) -> Result<bool> {
    let key: alloc::string::String = e.key.iter().map(|b| format!("{b:02x}")).collect();
    let path = format!("{dir}/{key}.txt");
    if fs::exists(&path) {
        return Ok(false);
    }
    // Whole or not at all: an interrupted delivery is one that did not happen.
    fs::write_atomic(&path, format!("To: {}\n\n{}\n", e.to, e.message).as_bytes())?;
    Ok(true)
}
