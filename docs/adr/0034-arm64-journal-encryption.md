# ADR-0034 — The journal is encrypted on the disk

Status: accepted (2026-12-24). The owner chose encryption at rest and left the key management
to this decision; the owner also accepted trust in the compositor as it is. Options and costs:
[design note](../superpowers/specs/2026-12-23-encryption-and-session-binding-design.md).

## Decision

1. **What is encrypted: the journal**, which is every document, field, link, name, account,
   proposal and their history. Not the rest of the disk: files in `/data/home`, among them
   what is exported and the Outbox, are as before. The model service is the one program that
   reads the journal, so it alone holds the key, and nothing in the kernel changes.
2. **One data key, many ways to it.** A random 256-bit key encrypts the journal and never
   leaves modeld in the clear. The head of the file holds it wrapped once for each person,
   with a key from their password, and once with a recovery key. Whoever opens it opens the
   whole journal; who reads what is then decided by the access rules, as before. A key for each
   person or document was rejected (design note, option B).
3. **Algorithms, all from `vibe-crypto`:** ChaCha20-Poly1305 with a random 96-bit nonce for
   each record and each wrapped key; HMAC-SHA256 for derived keys and for the head; for passwords
   PBKDF2-HMAC-SHA256 with 600 000 iterations, ten times the account's hash, salted with
   the installation and the name. It takes about 2 s on the emulated machine of the tests, once after
   a start. The number is in the head, so it can be raised.
4. **Records keep their form.** Each frame of the journal is sealed as it is, chain of digests
   included, so replay, heads and approvals are unchanged. A separate check on the length
   tells an interrupted last append from damage, as before.
5. **Locked until someone logs in.** After every start of modeld, its restart after a crash or
   a restored backup included, nothing is served, backed up or replaced. The first login opens it.
   The launcher is told, and ends a session that was going on. The key then stays in memory until
   modeld stops: logging out does not lock again.
6. **The recovery key** is 160 random bits, shown once as 32 letters and digits when the
   journal is first encrypted. Nothing is encrypted, and no first account made, until the
   person says it is written down: a window closed before that leaves everything as it was. With
   it, **Password lost…** sets a new password for the administrator and logs them in.
7. **When.** With the first account; on a disk from before, at the administrator's next login. Others
   get their place at their next login while it is open. Until then their password does not
   open a locked journal.
8. **A password and its place change together.** The head changes only with the whole file,
   written aside, synced and renamed (the way of a restored backup), with the account's
   record inside. A power cut leaves one of the two states.
9. **Backups are copies of the encrypted file.** The service, not the application, reads them back.
   One made elsewhere needs its own recovery key; restored, its names, passwords and recovery
   key are the ones that count.

## Consequences

- Who has the disk image and no password reads no document and no name. They see how many
  persons there are, the size and number of records, and everything outside the journal.
- **All passwords and the recovery key lost: the documents are lost.** No one can help.
- A password is as strong as it is: PBKDF2 is not memory-hard, and who has the image can
  guess without limit. The library has no Argon2; none was written here.
- An old copy of the disk keeps opening with the password it had, and yields the data key, which
  does not change: with a later copy too, everything in it is readable. After a leak of both, move to a new installation
  with Transfer. The recovery key cannot be replaced either.
- On a disk from before, what was written in the clear stays in freed blocks until they are used
  again; so may an image that a virtual machine copied. A new disk is clean.
- Wrong passwords before the first login are counted in memory: five are free after each
  start, whatever the journal had counted.
- Adding a person or changing a password writes the whole journal again (at most 64 MiB) and
  holds up everyone meanwhile.
- Whoever controls the running machine, its kernel, modeld or the compositor sees everything:
  this protects a disk, not a session. Order and age are not proven either: an older encrypted
  copy put in place of the file opens (a head kept elsewhere would tell, as before).
- A damaged encrypted journal lets nobody log in, so Documents cannot restore over it: a
  backup is put in its place from the host (`cargo xtask disk`), as for one in the clear
  with accounts.
- Earlier versions of MBOS refuse an encrypted journal as damaged and do not change it.
