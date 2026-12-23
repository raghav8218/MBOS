//! The authoritative journal: an append-only sequence of hash-chained frames.
//!
//! Frame: body length (u32 LE), header check (4 bytes), digest (32 bytes), body
//! ([`crate::store::Record`]). digest = SHA-256(previous digest ‖ length ‖ body); the header
//! check is the first 4 bytes of SHA-256(previous digest ‖ length), so a length can be
//! trusted before its body is read. The first frame chains from zeros.
//!
//! Recovery ([`replay`]) distinguishes an interrupted append from damage. Appends are
//! serialized and each is synced before it is acknowledged, so only the last frame can be
//! cut by a power loss, and a cut leaves a prefix of it, or zeros where pages never reached
//! the disk. Torn tail (dropped, reported in [`Replay::torn`], never acknowledged): fewer
//! bytes than a header, only zeros, a zero header, a verified length running past the end,
//! or a bad digest on a frame that ends exactly at the end. Anything else — a header that
//! fails its check, a bad digest with data after it, a verified record the store refuses —
//! is [`Corrupt`]: the service must fail closed, never repair silently.
use alloc::vec::Vec;

use vibe_crypto::hash::{Hash, Sha256};
use vibe_crypto::mac::HmacSha256;

use crate::store::{Record, Store};
use crate::{Error, MAX_TEXT};

pub type Digest = [u8; 32];
pub const HEADER: usize = 4 + 4 + 32;
/// Largest record body: the largest text, and room to spare for all that can come with it.
/// Nothing larger may be committed ([`fits`]), or the journal would not open again.
pub const MAX_BODY: usize = MAX_TEXT + 8 * 1024;

/// Whether a frame can be read back.
pub fn fits(frame: &[u8]) -> bool {
    frame.len() <= HEADER + MAX_BODY
}

fn header_check(prev: &Digest, len: u32) -> [u8; 4] {
    let mut h = Sha256::new();
    h.update(prev);
    h.update(&len.to_le_bytes());
    let d = h.finalize();
    [d[0], d[1], d[2], d[3]]
}

/// `bytes` at `head`, keyed with the service's `secret`: something a client may hold and
/// give back, but not compare with its own guesses at what is behind it.
pub fn token(secret: &[u8; 32], head: &Digest, bytes: &[u8]) -> Digest {
    let mut mac = HmacSha256::new(secret);
    mac.update(head);
    mac.update(bytes);
    mac.finalize().into_bytes()
}

pub fn digest(prev: &Digest, body: &[u8]) -> Digest {
    let mut h = Sha256::new();
    h.update(prev);
    h.update(&(body.len() as u32).to_le_bytes());
    h.update(body);
    h.finalize()
}

/// The bytes to append for `rec` after `prev`, and the new head digest.
pub fn frame(prev: &Digest, rec: &Record) -> (Vec<u8>, Digest) {
    let body = rec.encode();
    let d = digest(prev, &body);
    let mut out = Vec::with_capacity(HEADER + body.len());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&header_check(prev, body.len() as u32));
    out.extend_from_slice(&d);
    out.extend_from_slice(&body);
    (out, d)
}

#[derive(Debug)]
pub struct Replay {
    pub store: Store,
    pub head: Digest,
    /// Length of the verified prefix; appends continue here.
    pub valid: u64,
    pub records: u64,
    /// Bytes of an interrupted append after `valid` (0 normally).
    pub torn: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Corrupt {
    pub offset: u64,
    pub error: Error,
}

pub fn replay(bytes: &[u8]) -> Result<Replay, Corrupt> {
    replay_until(bytes, None)
}

/// Reconstruct the exact verified prefix identified by its chain head.
/// A missing baseline is an error, never a fallback to the latest state.
pub fn replay_at(bytes: &[u8], head: &Digest) -> Result<Replay, Corrupt> {
    replay_until(bytes, Some(head))
}

fn replay_until(bytes: &[u8], baseline: Option<&Digest>) -> Result<Replay, Corrupt> {
    let mut r = Replay {
        store: Store::default(),
        head: [0; 32],
        valid: 0,
        records: 0,
        torn: 0,
    };
    let mut off = 0usize;
    // Where the records of an import that may never have happened begin.
    let mut whole = (0, [0; 32], 0);
    if baseline == Some(&r.head) {
        return Ok(r);
    }
    while off < bytes.len() {
        let rest = &bytes[off..];
        let torn = |r: &mut Replay| r.torn = rest.len() as u64;
        if rest.iter().all(|&b| b == 0) || rest.len() < HEADER {
            torn(&mut r);
            break;
        }
        let corrupt = |error| Corrupt {
            offset: off as u64,
            error,
        };
        // A zero header is an append whose header never reached the disk, but only if what
        // follows fits in that one append; zeroes in the middle of the journal are damage.
        if rest[..HEADER].iter().all(|&b| b == 0) {
            if rest.len() > HEADER + MAX_BODY {
                return Err(corrupt(Error::Malformed));
            }
            torn(&mut r);
            break;
        }
        let len = u32::from_le_bytes(rest[..4].try_into().unwrap());
        if rest[4..8] != header_check(&r.head, len) || len as usize > MAX_BODY {
            return Err(corrupt(Error::Malformed));
        }
        let end = HEADER + len as usize;
        if end > rest.len() {
            torn(&mut r);
            break;
        }
        let body = &rest[HEADER..end];
        if digest(&r.head, body) != rest[8..HEADER] {
            if end == rest.len() {
                torn(&mut r);
                break;
            }
            return Err(corrupt(Error::Malformed));
        }
        let rec = Record::decode(body).map_err(corrupt)?;
        // An approval names the head it was reviewed at (ADR-0020, ADR-0028).
        if let crate::store::Change::ApprovedText { baseline, .. }
        | crate::store::Change::Decide {
            approve: true,
            baseline,
            ..
        } = &rec.change
            && *baseline != r.head
        {
            return Err(corrupt(Error::Conflict));
        }
        r.store.apply(rec).map_err(corrupt)?;
        r.head = rest[8..HEADER].try_into().unwrap();
        off += end;
        r.valid = off as u64;
        r.records += 1;
        if r.store.staged.is_none() {
            whole = (r.valid, r.head, r.records);
        }
        if baseline == Some(&r.head) {
            return Ok(r);
        }
    }
    if r.store.staged.take().is_some() {
        // The pieces of a bundle without the record that imports it: an interrupted
        // import, dropped like an interrupted append.
        r.torn += r.valid - whole.0;
        (r.valid, r.head, r.records) = whole;
    }
    if baseline.is_some() {
        return Err(Corrupt {
            offset: r.valid,
            error: Error::NotFound,
        });
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Change;

    fn journal(n: usize) -> (Vec<u8>, Vec<usize>) {
        let mut out = Vec::new();
        let mut ends = Vec::new();
        let mut head = [0; 32];
        for i in 0..n {
            let change = if i == 0 {
                Change::Create {
                    id: 1,
                    name: "Note".into(),
                    text: "v1".into(),
                }
            } else {
                Change::Revise {
                    id: 1,
                    base: i as u64,
                    text: alloc::format!("v{}", i + 1),
                    restored_from: 0,
                }
            };
            let (f, d) = frame(
                &head,
                &Record {
                    stamp: None,
                    principal: 1,
                    change,
                },
            );
            head = d;
            out.extend(f);
            ends.push(out.len());
        }
        (out, ends)
    }

    #[test]
    fn a_token_is_nobodys_plain_digest() {
        let head = [7; 32];
        let t = token(&[1; 32], &head, b"candidate");
        assert_ne!(t, digest(&head, b"candidate"));
        assert_ne!(t, token(&[2; 32], &head, b"candidate"));
        assert_ne!(t, token(&[1; 32], &[8; 32], b"candidate"));
        assert_eq!(t, token(&[1; 32], &head, b"candidate"));
    }

    #[test]
    fn replays_every_record() {
        let (j, ends) = journal(4);
        let r = replay(&j).unwrap();
        assert_eq!(
            (r.records, r.valid, r.torn),
            (4, *ends.last().unwrap() as u64, 0)
        );
        assert_eq!(r.store.get(1).unwrap().latest().text.as_str(), "v4");
        assert_eq!(replay(&[]).unwrap().records, 0);
    }

    #[test]
    fn a_zeroed_header_before_more_than_one_append_is_damage() {
        let big = "x".repeat(crate::MAX_TEXT);
        let mut j = Vec::new();
        let mut head = [0; 32];
        let mut first = 0;
        for i in 0..3u64 {
            let change = if i == 0 {
                Change::Create {
                    id: 1,
                    name: "Big".into(),
                    text: big.clone(),
                }
            } else {
                Change::Revise {
                    id: 1,
                    base: i,
                    text: big.clone(),
                    restored_from: 0,
                }
            };
            let (f, d) = frame(
                &head,
                &Record {
                    stamp: None,
                    principal: 1,
                    change,
                },
            );
            head = d;
            j.extend(f);
            if i == 0 {
                first = j.len();
            }
        }
        j[first..first + HEADER].fill(0);
        assert_eq!(replay(&j).err().map(|c| c.offset), Some(first as u64));
    }

    #[test]
    fn every_cut_inside_the_last_append_is_a_torn_tail() {
        let (j, ends) = journal(3);
        for cut in ends[1] + 1..ends[2] {
            let r = replay(&j[..cut]).unwrap();
            assert_eq!(
                (r.records, r.valid, r.torn),
                (2, ends[1] as u64, (cut - ends[1]) as u64),
                "cut {cut}"
            );
        }
        // Allocated but unwritten space after a committed prefix.
        let mut z = j[..ends[1]].to_vec();
        z.extend([0; 300]);
        assert_eq!(replay(&z).unwrap().records, 2);
        // Pages of the last append that never reached the disk.
        let mut h = j.clone();
        h[ends[1]..ends[1] + HEADER].fill(0);
        assert_eq!(replay(&h).unwrap().records, 2);
        // The final frame complete in length but with damaged bytes: never acknowledged.
        let mut d = j.clone();
        d[ends[2] - 1] ^= 1;
        assert_eq!(replay(&d).unwrap().records, 2);
    }

    #[test]
    fn damage_before_the_end_fails_closed() {
        let (j, ends) = journal(3);
        for at in [0, 5, 9, HEADER + 2, ends[0] + 7, ends[1] - 1] {
            let mut d = j.clone();
            d[at] ^= 0x40;
            let e = replay(&d).unwrap_err();
            assert!(e.offset <= at as u64, "byte {at}: {e:?}");
        }
        // Removing a whole record breaks the chain.
        let mut gap = j[..ends[0]].to_vec();
        gap.extend_from_slice(&j[ends[1]..]);
        assert_eq!(replay(&gap).unwrap_err().offset, ends[0] as u64);
        // A verified record the store refuses (a revision on a stale base).
        let (mut k, _) = journal(2);
        let head = replay(&k).unwrap().head;
        let bad = Record {
            stamp: None,
            principal: 1,
            change: Change::Revise {
                id: 1,
                base: 1,
                text: "x".into(),
                restored_from: 0,
            },
        };
        let (f, _) = frame(&head, &bad);
        k.extend(f);
        k.extend(frame(&head, &bad).0);
        assert_eq!(replay(&k).unwrap_err().error, Error::Conflict);
    }

    #[test]
    fn an_approval_must_name_the_head_it_was_reviewed_at() {
        let account = |principal, admin| Change::Account {
            principal,
            name: if admin { "Anna" } else { "Bruno" }.into(),
            admin,
            salt: [1; 16],
            iterations: 1,
            hash: [2; 32],
        };
        let (anna, bruno) = (crate::acl::FIRST_PRINCIPAL, crate::acl::FIRST_PRINCIPAL + 1);
        let records = [
            (crate::SYSTEM, account(anna, true)),
            (anna, account(bruno, false)),
            (
                anna,
                Change::Create {
                    id: 1,
                    name: "Contratto".into(),
                    text: "v1".into(),
                },
            ),
            (
                anna,
                Change::Share {
                    id: 1,
                    to: bruno,
                    edit: true,
                },
            ),
            (anna, Change::Govern { id: 1, on: true }),
            (
                bruno,
                Change::Propose {
                    id: 1,
                    base: 1,
                    text: "v2".into(),
                    reason: "".into(),
                },
            ),
        ];
        let (mut j, mut head) = (Vec::new(), [0; 32]);
        for (principal, change) in records {
            let (f, d) = frame(
                &head,
                &Record {
                    stamp: None,
                    principal,
                    change,
                },
            );
            (head, _) = (d, j.extend(f));
        }
        let decide = |baseline| Record {
            stamp: None,
            principal: anna,
            change: Change::Decide {
                proposal: 1,
                approve: true,
                baseline,
            },
        };
        let mut stale = j.clone();
        stale.extend(frame(&head, &decide([9; 32])).0);
        assert_eq!(replay(&stale).unwrap_err().error, Error::Conflict);
        j.extend(frame(&head, &decide(head)).0);
        let r = replay(&j).unwrap();
        assert_eq!(r.store.get(1).unwrap().latest().text.as_str(), "v2");
    }
}
