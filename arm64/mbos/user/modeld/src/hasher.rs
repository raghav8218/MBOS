//! Password hashes on a thread of their own (ADR-0031): a check takes a large part of a
//! second, and the service's one loop must keep serving everyone else meanwhile.
//!
//! The thread only computes: it gets a password, a salt and an iteration count over a
//! channel and answers with the hash. It sees neither the store nor the journal, and every
//! decision stays in the loop. One check at a time, in the order asked.
use alloc::vec::Vec;

use mbos_model::password;
use vibe_rt::channel::Channel;
use vibe_rt::{Result, thread};

pub struct Hasher(pub Channel);

impl Hasher {
    pub fn start() -> Result<Hasher> {
        let (ours, theirs) = Channel::create()?;
        // Detached: it ends with the process, or when `ours` is dropped.
        drop(thread::spawn(move || work(&theirs))?);
        Ok(Hasher(ours))
    }

    /// Asks for the hash of `password`; [`Hasher::done`] answers with the same `token`.
    pub fn ask(&self, token: u64, password: &str, salt: &[u8; 16], iterations: u32) -> Result<()> {
        let mut m = Vec::with_capacity(28 + password.len());
        m.extend(token.to_le_bytes());
        m.extend(iterations.to_le_bytes());
        m.extend(salt);
        m.extend(password.as_bytes());
        self.0.write(&m, &mut Vec::new())
    }

    /// The next finished hash, if any.
    pub fn done(&self) -> Option<(u64, [u8; 32])> {
        let mut m = Vec::new();
        self.0.read(&mut m, &mut Vec::new()).ok()?;
        let (token, hash) = m.split_first_chunk::<8>()?;
        Some((u64::from_le_bytes(*token), hash.try_into().ok()?))
    }
}

fn work(ch: &Channel) {
    loop {
        let mut m = Vec::new();
        if ch.recv(&mut m, &mut Vec::new(), None).is_err() {
            return;
        }
        let Some((token, rest)) = m.split_first_chunk::<8>() else {
            continue;
        };
        let Some((iterations, rest)) = rest.split_first_chunk::<4>() else {
            continue;
        };
        let Some((salt, password)) = rest.split_first_chunk::<16>() else {
            continue;
        };
        let hash = password::derive(password, salt, u32::from_le_bytes(*iterations));
        let mut out = token.to_vec();
        out.extend(hash);
        if ch.write(&out, &mut Vec::new()).is_err() {
            return;
        }
    }
}
