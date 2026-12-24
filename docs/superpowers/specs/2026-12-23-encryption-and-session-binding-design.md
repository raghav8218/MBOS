# Encryption at rest and trust in the compositor: options for the owner

**Decided on 2026-12-24 by the owner:** encryption, with the key management left to the
implementer: option A, with a recovery key, in
[ADR-0034](../../adr/0034-arm64-journal-encryption.md). Trust in the compositor is accepted
as it is (section 2): no change. The text below is the note as it was written before.

## 1. Encryption at rest

Exposure today: whoever holds the disk image reads every document of every person, the
password hashes and the files in `/data/home`, without any password; and can change them, as
long as the digests are recomputed.

What is at hand: vibeOS's crypto library has AES-GCM and ChaCha20-Poly1305, HMAC, HKDF and
PBKDF2 (no Argon2id). The journal is append-only, in frames, each already chained by SHA-256.
modeld is its only reader. The volume below it (vibefs) has no encryption layer.

| Option | Protects | Costs |
| --- | --- | --- |
| A. Journal frames sealed (AEAD) with one data key, wrapped by a key from each person's password | documents, names, history; not `/data/home`, not sizes and times of records | medium: a frame format with a migration; modeld must start locked and replay after the first login; the first boot screen changes; a forgotten password with no other account loses everything, so a recovery key must be shown once and kept by the owner |
| B. One key per person or object | also one person's documents from another who holds the image | high: shares and governance need key wrapping for every share, and unsharing cannot take back what was readable; search and impact work only on what is unlocked |
| C. Block encryption under vibefs | everything on `/data`, sizes included | high: a new layer in the pinned upstream kernel, kept as a patch for good; no integrity unless each block also has a tag |
| D. The host encrypts the image | everything, while the machine is off | none here; nothing to verify here either |

Cost of a guess: PBKDF2 at 60 000 iterations is cheap to attack with GPUs. A wrapped key
makes the password the only barrier, so option A should come with more iterations (measured
on the target) or a reviewed memory-hard function.

**Recommendation:** D now, stated in USAGE as the way to protect an image; A when MBOS runs
where the host cannot do it. A covers the authoritative data in the one program that reads
it. B and C are not worth their cost at this stage. The owner decides on: a recovery key or
none, whether documents may stay readable after log out until shutdown (the replayed model
is in memory), and the iteration count.

## 2. Trust in the compositor

Exposure today: modeld believes whoever holds its control channel. The compositor holds it,
and says which person each app's channel is for. A compromised compositor can act as any
person who has logged in since the start, bind an approval channel for them, and see every
key, passwords included.

| Option | Gains | Costs |
| --- | --- | --- |
| A. Bind only persons with a live login: modeld refuses `Bind` for a person whose login it has not just checked | a compositor bug cannot name someone who is not logged in | small: modeld already sends the login notice itself; it would keep the session and end it on `Logout` |
| B. A small session broker holds the control channel; the compositor asks it to start apps | the large program that parses client messages no longer holds the authority | medium: launching moves out of the compositor (upstream patch grows); the broker still trusts it on which app was clicked |
| C. A password or key press checked by modeld for each approval, on a secure input path | an approval cannot come from a compromised compositor | high: needs an input path that the compositor does not see, which vibeOS does not have |

**Recommendation:** A next, as it is small and removes the widest case; B when more than one
program has to start apps for a person (agents, ADR for OS13); C only with hardware or a
kernel input path that make it true. None is done here because each changes who is trusted
to say who someone is, which is the owner's decision.
