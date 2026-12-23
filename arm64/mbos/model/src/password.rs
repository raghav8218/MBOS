//! Password hashes for desktop accounts: PBKDF2 (RFC 8018) with HMAC-SHA256 from
//! `vibe-crypto`, a 16-byte random salt and the iteration count stored with the hash so it
//! can be raised later. Not memory-hard: an attacker with the disk image could guess faster
//! than with Argon2, but such an attacker already reads every document (no encryption at
//! rest, THREAT_MODEL), so the hash only protects passwords reused elsewhere (ADR-0027).

use vibe_crypto::ct;
use vibe_crypto::mac::HmacSha256;

/// Iterations for new hashes; sized so a login stays well under a second on the guest.
pub const ITERATIONS: u32 = 60_000;
/// Most iterations a record may ask for (bounds a login's work).
pub const MAX_ITERATIONS: u32 = 2_000_000;
pub const MIN_PASSWORD: usize = 8;
pub const MAX_PASSWORD: usize = 128;

/// PBKDF2-HMAC-SHA256 filling `out` (any length; blocks of 32 bytes).
pub fn derive_into(password: &[u8], salt: &[u8], iterations: u32, out: &mut [u8]) {
    let key = HmacSha256::new(password);
    for (i, block) in out.chunks_mut(32).enumerate() {
        let mut mac = key.clone();
        mac.update(salt);
        mac.update(&(i as u32 + 1).to_be_bytes());
        let mut u = mac.finalize().into_bytes();
        let mut t = u;
        for _ in 1..iterations {
            let mut mac = key.clone();
            mac.update(&u);
            u = mac.finalize().into_bytes();
            for (a, b) in t.iter_mut().zip(u.iter()) {
                *a ^= b;
            }
        }
        block.copy_from_slice(&t[..block.len()]);
    }
}

/// The stored hash of `password`.
pub fn derive(password: &[u8], salt: &[u8; 16], iterations: u32) -> [u8; 32] {
    let mut out = [0; 32];
    derive_into(password, salt, iterations, &mut out);
    out
}

/// Whether a derived hash is the stored one, in constant time.
pub fn same(derived: &[u8; 32], stored: &[u8; 32]) -> bool {
    ct::eq_bytes(derived, stored).into_bool()
}

/// Whether `password` matches the stored hash.
pub fn verify(password: &[u8], salt: &[u8; 16], iterations: u32, hash: &[u8; 32]) -> bool {
    same(&derive(password, salt, iterations), hash)
}

/// Whether a new password is acceptable (length only; no composition rules).
pub fn acceptable(password: &str) -> bool {
    (MIN_PASSWORD..=MAX_PASSWORD).contains(&password.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> alloc::string::String {
        b.iter().map(|x| alloc::format!("{x:02x}")).collect()
    }

    #[test]
    fn pbkdf2_rfc7914_vectors() {
        let mut out = [0; 64];
        derive_into(b"passwd", b"salt", 1, &mut out);
        assert_eq!(
            hex(&out),
            "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc49ca9cccf179b645991664b39d77ef317c71b845b1e30bd509112041d3a19783"
        );
        derive_into(b"Password", b"NaCl", 80_000, &mut out);
        assert_eq!(
            hex(&out),
            "4ddcd8f60b98be21830cee5ef22701f9641a4418d04c0414aeff08876b34ab56a1d425a1225833549adb841b51c9b3176a272bdebba1d078478f62b397f33c8d"
        );
    }

    #[test]
    fn verify_accepts_only_the_password() {
        let salt = [7; 16];
        let h = derive(b"correct horse", &salt, 10);
        assert!(verify(b"correct horse", &salt, 10, &h));
        assert!(!verify(b"correct hors", &salt, 10, &h));
        assert!(!verify(b"correct horse", &[8; 16], 10, &h));
        assert!(!verify(b"correct horse", &salt, 11, &h));
    }

    #[test]
    fn length_bounds() {
        assert!(!acceptable("short"));
        assert!(acceptable("12345678"));
        assert!(!acceptable(&"x".repeat(129)));
    }
}
