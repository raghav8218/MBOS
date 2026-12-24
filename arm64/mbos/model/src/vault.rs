//! The journal at rest (ADR-0034): sealed with one random data key, which is itself wrapped
//! once for each person, by a key derived from their password, and once by a recovery key.
//!
//! A sealed journal is a [`Header`], then one sealed frame for each frame of
//! [`crate::journal`], unchanged inside: `nonce (12) | length (4) | check (8) | ciphertext |
//! tag (16)`. The check authenticates nonce and length on their own, so that an interrupted
//! last append is told from damage as in a journal in the clear. Order, removal and
//! repetition are found by the chain of digests inside.
//!
//! The header is only ever written with the whole file. This is a composition of
//! ChaCha20-Poly1305, HMAC-SHA256 and PBKDF2 from `vibe-crypto`, not a cipher of its own.
use alloc::string::String;
use alloc::vec::Vec;

use vibe_crypto::aead::ChaCha20Poly1305;
use vibe_crypto::hash::{Hash, Sha256};
use vibe_crypto::mac::HmacSha256;
use vibe_crypto::zeroize::Zeroizing;

use crate::Error;
use crate::codec::{Reader, Writer};
use crate::journal::{self, Corrupt, Replay};

const MAGIC: &[u8] = b"MBOS sealed journal 1\n";
/// PBKDF2 iterations of a new header: a guess costs ten times one at an account's hash.
pub const ITERATIONS: u32 = 600_000;
/// Places in a header: every account there can be, and the recovery key.
const MAX_SLOTS: usize = 1024;
/// Before the ciphertext of a frame, and after it.
pub const FRONT: usize = 12 + 4 + 8;
const TAG: usize = 16;
/// Principal of the place that the recovery key opens.
const RECOVERY: u32 = 0;

/// Fills a buffer with randomness, or fails.
pub type Random<'a> = &'a mut dyn FnMut(&mut [u8]) -> Result<(), Error>;

type Secret = Zeroizing<[u8; 32]>;

fn mac(key: &[u8; 32], parts: &[&[u8]]) -> [u8; 32] {
    let mut m = HmacSha256::new(key);
    for p in parts {
        m.update(p);
    }
    m.finalize().into_bytes()
}

/// The data key, and what is derived from it.
pub struct Key {
    data: Secret,
    frames: ChaCha20Poly1305,
    lengths: Secret,
}

impl Key {
    pub fn new(random: Random) -> Result<Key, Error> {
        let mut data = Zeroizing::new([0; 32]);
        random(&mut *data)?;
        Ok(Key::from(data))
    }

    /// The same key again.
    pub fn copy(&self) -> Key {
        Key::from(Zeroizing::new(*self.data))
    }

    fn from(data: Secret) -> Key {
        let frames = Zeroizing::new(mac(&data, &[b"MBOS frames"]));
        Key {
            frames: ChaCha20Poly1305::new(&frames),
            lengths: Zeroizing::new(mac(&data, &[b"MBOS lengths"])),
            data,
        }
    }

    fn check(&self, front: &[u8]) -> [u8; 8] {
        let m = mac(&self.lengths, &[front]);
        core::array::from_fn(|i| m[i])
    }

    /// One frame of the journal, sealed.
    pub fn seal(&self, frame: &[u8], random: Random) -> Result<Vec<u8>, Error> {
        let mut out = alloc::vec![0; FRONT + frame.len() + TAG];
        random(&mut out[..12])?;
        out[12..16].copy_from_slice(&(frame.len() as u32).to_le_bytes());
        let check = self.check(&out[..16]);
        out[16..FRONT].copy_from_slice(&check);
        let nonce: [u8; 12] = core::array::from_fn(|i| out[i]);
        self.frames
            .encrypt(&nonce, MAGIC, frame, &mut out[FRONT..])
            .map_err(|_| Error::Exhausted)?;
        Ok(out)
    }

    /// Seals a whole journal in the clear, frame by frame.
    pub fn seal_all(&self, plain: &[u8], random: Random) -> Result<Vec<u8>, Error> {
        let mut out = Vec::with_capacity(plain.len());
        let mut rest = plain;
        while !rest.is_empty() {
            let len = rest.first_chunk::<4>().ok_or(Error::Malformed)?;
            let end = journal::HEADER + u32::from_le_bytes(*len) as usize;
            let (frame, after) = rest.split_at_checked(end).ok_or(Error::Malformed)?;
            out.extend(self.seal(frame, random)?);
            rest = after;
        }
        Ok(out)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Slot {
    principal: u32,
    nonce: [u8; 12],
    wrapped: [u8; 32 + TAG],
}

/// What a sealed journal begins with. It says how many persons there are and nothing else
/// about them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    salt: [u8; 16],
    pub iterations: u32,
    slots: Vec<Slot>,
}

/// Whether `file` is a sealed journal (whole or not) rather than one in the clear, whose
/// first bytes are a length far below what the magic would be.
pub fn is_sealed(file: &[u8]) -> bool {
    file.starts_with(MAGIC)
}

impl Header {
    pub fn new(random: Random) -> Result<Header, Error> {
        let mut salt = [0; 16];
        random(&mut salt)?;
        Ok(Header {
            salt,
            iterations: ITERATIONS,
            slots: Vec::new(),
        })
    }

    /// The salt for `name`'s password: names are compared as accounts are, without case.
    pub fn salt_for(&self, name: &str) -> [u8; 16] {
        let mut h = Sha256::new();
        h.update(&self.salt);
        h.update(name.to_lowercase().as_bytes());
        let d = h.finalize();
        core::array::from_fn(|i| d[i])
    }

    fn about(&self, principal: u32) -> [u8; 20] {
        let mut a = [0; 20];
        a[..16].copy_from_slice(&self.salt);
        a[16..].copy_from_slice(&principal.to_le_bytes());
        a
    }

    /// Whether `principal` can open the journal.
    pub fn has(&self, principal: u32) -> bool {
        self.slots.iter().any(|s| s.principal == principal)
    }

    /// Gives `principal`, whose password comes to `kek`, a place, instead of an earlier one.
    pub fn put(
        &mut self,
        principal: u32,
        kek: &[u8; 32],
        key: &Key,
        random: Random,
    ) -> Result<(), Error> {
        let mut s = Slot {
            principal,
            nonce: [0; 12],
            wrapped: [0; 48],
        };
        random(&mut s.nonce)?;
        ChaCha20Poly1305::new(kek)
            .encrypt(&s.nonce, &self.about(principal), &*key.data, &mut s.wrapped)
            .map_err(|_| Error::Malformed)?;
        self.slots.retain(|s| s.principal != principal);
        if self.slots.len() >= MAX_SLOTS {
            return Err(Error::Exhausted);
        }
        self.slots.push(s);
        Ok(())
    }

    /// The principal and data key that `kek` opens, if any.
    pub fn open(&self, kek: &[u8; 32]) -> Option<(u32, Key)> {
        let kek = ChaCha20Poly1305::new(kek);
        self.slots.iter().find_map(|s| {
            let mut data = Zeroizing::new([0; 32]);
            kek.decrypt(&s.nonce, &self.about(s.principal), &s.wrapped, &mut *data)
                .ok()?;
            Some((s.principal, Key::from(data)))
        })
    }

    /// Makes a new recovery key, gives it a place and returns it as it is written down.
    pub fn add_recovery(&mut self, key: &Key, random: Random) -> Result<String, Error> {
        let mut raw = Zeroizing::new([0; 20]);
        random(&mut *raw)?;
        let kek = Zeroizing::new(self.recovery_kek(&raw));
        self.put(RECOVERY, &kek, key, random)?;
        Ok(write_down(&raw))
    }

    // As hard to guess as the key itself: 160 random bits need no stretching.
    fn recovery_kek(&self, raw: &[u8; 20]) -> [u8; 32] {
        let mut m = HmacSha256::new(raw);
        m.update(b"MBOS recovery");
        m.update(&self.salt);
        m.finalize().into_bytes()
    }

    /// The data key, from a recovery key as someone typed it.
    pub fn recover(&self, typed: &str) -> Option<Key> {
        let kek = Zeroizing::new(self.recovery_kek(&read_back(typed)?));
        self.open(&kek)
            .and_then(|(p, key)| (p == RECOVERY).then_some(key))
    }

    /// The bytes of the header, authenticated with the data key.
    pub fn encode(&self, key: &Key) -> Vec<u8> {
        let mut w = Writer::default();
        w.0.extend(MAGIC);
        w.0.extend(self.salt);
        w.u32(self.iterations).u32(self.slots.len() as u32);
        for s in &self.slots {
            w.u32(s.principal);
            w.0.extend(s.nonce);
            w.0.extend(s.wrapped);
        }
        let tag = mac(&key.data, &[b"MBOS header", &w.0]);
        w.0.extend(tag);
        w.0
    }

    /// The header `file` begins with, and its length. Not authenticated yet: [`open`] does.
    pub fn decode(file: &[u8]) -> Result<(Header, usize), Error> {
        let mut r = Reader(file.strip_prefix(MAGIC).ok_or(Error::Malformed)?);
        fn take<const N: usize>(r: &mut Reader) -> Result<[u8; N], Error> {
            let (a, rest) = r.0.split_first_chunk::<N>().ok_or(Error::Malformed)?;
            r.0 = rest;
            Ok(*a)
        }
        let salt = take(&mut r)?;
        let (iterations, n) = (r.u32()?, r.u32()? as usize);
        if n > MAX_SLOTS || !(1..=crate::password::MAX_ITERATIONS).contains(&iterations) {
            return Err(Error::Malformed);
        }
        let mut slots = Vec::with_capacity(n);
        for _ in 0..n {
            slots.push(Slot {
                principal: r.u32()?,
                nonce: take(&mut r)?,
                wrapped: take(&mut r)?,
            });
        }
        take::<32>(&mut r)?;
        let header = Header {
            salt,
            iterations,
            slots,
        };
        Ok((header, file.len() - r.0.len()))
    }
}

/// A sealed journal, opened and replayed.
pub struct Opened {
    pub replay: Replay,
    /// Length of the verified prefix of the sealed file, and what an interrupted append
    /// left after it.
    pub valid: u64,
    pub torn: u64,
}

/// How long `plain`, a whole journal in the clear, is once sealed, a header with one person
/// and a recovery key included. `None` if it is not whole.
pub fn sealed_len(plain: &[u8]) -> Option<usize> {
    let (mut rest, mut n) = (plain, 1024 + plain.len());
    while !rest.is_empty() {
        let len = u32::from_le_bytes(*rest.first_chunk::<4>()?) as usize;
        rest = rest.get(journal::HEADER + len..)?;
        n += FRONT + TAG;
    }
    Some(n)
}

/// Opens and replays the sealed journal `file`. An interrupted last append is reported;
/// anything else that is not exactly what was written is `Corrupt`.
pub fn open(file: &[u8], key: &Key) -> Result<Opened, Corrupt> {
    let bad = |offset: usize| Corrupt {
        offset: offset as u64,
        error: Error::Malformed,
    };
    let (header, start) = Header::decode(file).map_err(|_| bad(0))?;
    if header.encode(key) != file[..start] {
        return Err(bad(0));
    }
    let mut plain = Vec::with_capacity(file.len());
    // Where each frame ends, in the clear and sealed.
    let mut ends = alloc::vec![(0u64, start as u64)];
    let mut at = start;
    while at < file.len() {
        let rest = &file[at..];
        if rest.len() < FRONT || rest.iter().all(|&b| b == 0) {
            break;
        }
        let most = FRONT + journal::HEADER + journal::MAX_BODY + TAG;
        if rest[..FRONT].iter().all(|&b| b == 0) {
            // An append whose beginning never reached the disk, if it can be one.
            if rest.len() > most {
                return Err(bad(at));
            }
            break;
        }
        let len = u32::from_le_bytes(rest[12..16].try_into().unwrap()) as usize;
        let end = FRONT + len + TAG;
        if key.check(&rest[..16]) != rest[16..FRONT] || end > most {
            return Err(bad(at));
        }
        if end > rest.len() {
            break;
        }
        let nonce: [u8; 12] = core::array::from_fn(|i| rest[i]);
        let was = plain.len();
        plain.resize(was + len, 0);
        let opened = key
            .frames
            .decrypt(&nonce, MAGIC, &rest[FRONT..end], &mut plain[was..]);
        if opened.is_err() {
            plain.truncate(was);
            if end == rest.len() {
                break;
            }
            return Err(bad(at));
        }
        at += end;
        ends.push((plain.len() as u64, at as u64));
    }
    let place = |offset: u64| {
        let i = ends.partition_point(|e| e.0 <= offset);
        ends[i.saturating_sub(1)].1
    };
    let replay = journal::replay(&plain).map_err(|c| Corrupt {
        offset: place(c.offset),
        ..c
    })?;
    let valid = place(replay.valid);
    // A sealed frame is whole or not there: inside one nothing is left half written. And no
    // journal was ever sealed without records.
    if replay.records == 0 || ends.iter().all(|e| e.0 != replay.valid) {
        return Err(bad(valid as usize));
    }
    Ok(Opened {
        replay,
        valid,
        torn: file.len() as u64 - valid,
    })
}

/// No I, L, O or U: what is written down by hand is read back.
const LETTERS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// 160 bits as eight groups of four characters.
fn write_down(raw: &[u8; 20]) -> String {
    let mut out = String::new();
    for i in 0..32 {
        if i > 0 && i % 4 == 0 {
            out.push('-');
        }
        let v = (0..5).fold(0, |v, b| {
            let bit = i * 5 + b;
            v << 1 | (raw[bit / 8] >> (7 - bit % 8) & 1) as usize
        });
        out.push(LETTERS[v] as char);
    }
    out
}

fn read_back(typed: &str) -> Option<[u8; 20]> {
    let mut raw = [0u8; 20];
    let mut n = 0;
    for c in typed.chars().filter(|c| !c.is_whitespace() && *c != '-') {
        let c = match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        };
        let v = LETTERS.iter().position(|l| *l as char == c)?;
        for b in 0..5 {
            let bit = n * 5 + b;
            *raw.get_mut(bit / 8)? |= ((v >> (4 - b) & 1) as u8) << (7 - bit % 8);
        }
        n += 1;
    }
    (n == 32).then_some(raw)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::password;
    use crate::store::{Change, Record};

    /// Not random: every call gives other bytes, which is what these tests need.
    fn counter() -> impl FnMut(&mut [u8]) -> Result<(), Error> {
        let mut n = 0u64;
        move |b| {
            for c in b.chunks_mut(32) {
                n += 1;
                let mut h = Sha256::new();
                h.update(&n.to_le_bytes());
                c.copy_from_slice(&h.finalize()[..c.len()]);
            }
            Ok(())
        }
    }

    fn plain(n: usize) -> Vec<u8> {
        let (mut out, mut head) = (Vec::new(), [0; 32]);
        for i in 0..n as u64 {
            let change = Change::Create {
                id: i + 1,
                name: "Diary".into(),
                text: alloc::format!("secret {i}"),
            };
            let r = Record {
                stamp: None,
                principal: 1,
                change,
            };
            let (f, h) = journal::frame(&head, &r);
            out.extend(f);
            head = h;
        }
        out
    }

    struct Sealed {
        file: Vec<u8>,
        header: Header,
        key: Key,
        recovery: String,
        start: usize,
    }

    fn kek(h: &Header, name: &str, password: &str) -> [u8; 32] {
        password::derive(password.as_bytes(), &h.salt_for(name), h.iterations)
    }

    fn sealed(n: usize) -> Sealed {
        let mut random = counter();
        let key = Key::new(&mut random).unwrap();
        let mut header = Header::new(&mut random).unwrap();
        header.iterations = 10;
        let k = kek(&header, "Anna", "anna-password");
        header.put(1000, &k, &key, &mut random).unwrap();
        let recovery = header.add_recovery(&key, &mut random).unwrap();
        let mut file = header.encode(&key);
        let start = file.len();
        file.extend(key.seal_all(&plain(n), &mut random).unwrap());
        Sealed {
            file,
            header,
            key,
            recovery,
            start,
        }
    }

    #[test]
    fn what_is_sealed_opens_with_the_password_or_the_recovery_key_and_says_nothing() {
        let s = sealed(3);
        assert!(is_sealed(&s.file) && !is_sealed(&plain(3)) && !is_sealed(b""));
        for word in ["secret", "Diary", "Anna"] {
            let w = word.as_bytes();
            assert!(!s.file.windows(w.len()).any(|x| x == w), "{word}");
        }
        assert!((s.file.len()..s.file.len() + 1024).contains(&sealed_len(&plain(3)).unwrap()));
        let (h, start) = Header::decode(&s.file).unwrap();
        assert_eq!((&h, start), (&s.header, s.start));
        let (p, key) = h.open(&kek(&h, "aNNA", "anna-password")).unwrap();
        assert_eq!(p, 1000);
        let o = open(&s.file, &key).unwrap();
        let whole = journal::replay(&plain(3)).unwrap();
        assert_eq!((&o.replay.store, o.replay.head), (&whole.store, whole.head));
        assert_eq!((o.valid, o.torn), (s.file.len() as u64, 0));
        for (n, p) in [("Anna", "anna-passwore"), ("Bruno", "anna-password")] {
            assert!(h.open(&kek(&h, n, p)).is_none());
        }
        let typed = s
            .recovery
            .to_lowercase()
            .replace('-', " ")
            .replace('0', "o");
        assert!(open(&s.file, &h.recover(&typed).unwrap()).is_ok());
        let mut other = String::from(&s.recovery);
        other.replace_range(
            ..1,
            if s.recovery.starts_with('7') {
                "8"
            } else {
                "7"
            },
        );
        for no in [
            &other,
            "",
            "x",
            &s.recovery[1..],
            &alloc::format!("{}0", s.recovery),
        ] {
            assert!(h.recover(no).is_none(), "{no}");
        }
    }

    #[test]
    fn a_new_password_takes_the_place_of_the_old_one() {
        let mut s = sealed(1);
        let mut random = counter();
        let new = kek(&s.header, "Anna", "another-password");
        s.header.put(1000, &new, &s.key, &mut random).unwrap();
        assert!(
            s.header
                .open(&kek(&s.header, "Anna", "anna-password"))
                .is_none()
        );
        assert_eq!(s.header.open(&new).unwrap().0, 1000);
        assert_eq!(s.header.slots.len(), 2);
        assert!(s.header.recover(&s.recovery).is_some());
    }

    #[test]
    fn every_byte_changed_is_refused_or_is_the_interrupted_last_append() {
        let s = sealed(3);
        let last = {
            let mut random = counter();
            let one = s.key.seal_all(&plain(3), &mut random).unwrap();
            let two = s.key.seal_all(&plain(2), &mut random).unwrap();
            s.file.len() - (one.len() - two.len())
        };
        for i in 0..s.file.len() {
            let mut f = s.file.clone();
            f[i] ^= 1;
            match open(&f, &s.key) {
                Err(_) => assert!(i < last + FRONT, "byte {i}"),
                Ok(o) => {
                    assert!(i >= last + FRONT, "byte {i}");
                    assert_eq!((o.valid, o.replay.records), (last as u64, 2));
                }
            }
        }
        // Cut anywhere, what is left is a prefix of what was acknowledged.
        for n in s.start..s.file.len() {
            let first = s.start + (s.file.len() - s.start) / 3;
            let Ok(o) = open(&s.file[..n], &s.key) else {
                assert!(n < first, "cut at {n}");
                continue;
            };
            assert_eq!(o.valid + o.torn, n as u64);
            assert!(n >= first && (1..3).contains(&o.replay.records));
        }
        for n in 0..s.start {
            assert!(open(&s.file[..n], &s.key).is_err());
        }
        // Zeroes after the end are an append that never reached the disk; in the middle, damage.
        let mut f = s.file.clone();
        f.extend([0; 100]);
        assert_eq!(open(&f, &s.key).unwrap().torn, 100);
        f.extend(&s.file[last..]);
        assert!(open(&f, &s.key).is_ok_and(|o| o.replay.records == 3 && o.torn > 100));
        f.extend(alloc::vec![1; journal::MAX_BODY + 1024]);
        assert!(open(&f, &s.key).is_err());
    }

    #[test]
    fn frames_moved_repeated_or_from_another_journal_are_refused() {
        let s = sealed(3);
        let len = (s.file.len() - s.start) / 3;
        let f = |i: usize| &s.file[s.start + i * len..s.start + (i + 1) * len];
        let head = &s.file[..s.start];
        for order in [[1, 0, 2], [0, 0, 1], [0, 2, 2]] {
            let made = [head, f(order[0]), f(order[1]), f(order[2])].concat();
            assert!(open(&made, &s.key).is_err(), "{order:?}");
        }
        let mut random = counter();
        let other = Key::new(&mut |b: &mut [u8]| {
            b.fill(9);
            Ok(())
        })
        .unwrap();
        assert!(open(&s.file, &other).is_err());
        let foreign = other.seal_all(&plain(1), &mut random).unwrap();
        assert!(open(&[head, &foreign, f(1)].concat(), &s.key).is_err());
        // A header that asks for less work, or gives someone else's place another number.
        let mut cheap = s.header.clone();
        cheap.iterations = 1;
        let mut file = cheap.encode(&other);
        file.extend(&s.file[s.start..]);
        assert!(open(&file, &s.key).is_err());
        let mut moved = s.header.clone();
        moved.slots[0].principal = 1001;
        assert!(moved.open(&kek(&moved, "Anna", "anna-password")).is_none());
    }

    #[test]
    fn no_randomness_seals_nothing() {
        let s = sealed(1);
        let mut none = |_: &mut [u8]| Err(Error::Unavailable);
        assert!(Key::new(&mut none).is_err() && Header::new(&mut none).is_err());
        assert!(s.key.seal(b"x", &mut none).is_err());
        assert!(s.header.clone().add_recovery(&s.key, &mut none).is_err());
        // The same frame twice is not the same bytes.
        let mut random = counter();
        let twice = [0, 1].map(|_| s.key.seal(b"x", &mut random).unwrap());
        assert_ne!(twice[0], twice[1]);
    }

    #[test]
    fn hostile_headers_are_bounded() {
        let mut w = Writer::default();
        w.0.extend(MAGIC);
        w.0.extend([0; 16]);
        w.u32(u32::MAX).u32(0);
        w.0.extend([0; 32]);
        assert!(Header::decode(&w.0).is_err());
        let at = MAGIC.len() + 16;
        w.0[at..at + 4].copy_from_slice(&1u32.to_le_bytes());
        assert!(Header::decode(&w.0).is_ok());
        w.0[at + 4..at + 8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Header::decode(&w.0).is_err());
    }
}
