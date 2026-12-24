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
   The launcher is told, and ends a session that was going on when a program that uses
   documents, or the Log in window, is next started: every window closes. The key then stays in memory until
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

- **It protects from who has no password, not persons from each other.** Any person with an
  account and the disk image can open the whole journal outside MBOS, others' private documents
  included, and write another that opens.
- Who has the disk image and no password reads no document and no name. They see how many
  persons there are, the size and number of records, and everything outside the journal.
- **All passwords and the recovery key lost: the documents are lost.** No one can help.
- A password is as strong as it is: PBKDF2 is not memory-hard, and who has the image can
  guess without limit. The library has no Argon2; none was written here.
- An old copy of the disk keeps opening with the password it had, and yields the data key, which
  does not change: with a later copy too, everything in it is readable. After a leak of both, move to a new installation
  with Transfer. The recovery key cannot be replaced either.
- On a disk from before, **backups made then stay in the clear** in `/data/home/Backups`, with
  every document and the password hashes: the window that shows the key says to delete them. What
  was written in the clear stays in freed blocks until they are used
  again; so may an image that a virtual machine copied. A new disk is clean.
- Wrong passwords before the first login are counted in memory: five are free after each
  start, whatever the journal had counted.
- Adding a person or changing a password writes the whole journal again (at most 64 MiB) and
  holds up everyone meanwhile. Without room for that second copy the password does not change and
  nothing else does. A disk from before that has no room to be encrypted is still opened, in the
  clear, and the Log in window says so.
- Whoever controls the running machine, its kernel, modeld or the compositor sees everything:
  this protects a disk, not a session. Age is not proven
  either. Who can write to the disk can, without a key and without a sign, drop the last records
  (cut the file, or damage the start of a record within the last MiB, which looks like an interrupted
  append and is dropped at the next login), put back an older copy or an older head, or
  a journal in the clear from before; only a head kept elsewhere would tell. What they cannot
  do is change, reorder, invent or read records. Files outside the journal, such as the
  SSH server's settings, are not protected at all.
- A damaged encrypted journal lets nobody log in, so Documents cannot restore over it: a
  backup is put in its place from the host (`cargo xtask disk`), as for one in the clear
  with accounts.
- The data key is wiped when modeld stops. Passwords and the recovery key are not wiped from
  the memory of the programs they pass through.
- A backup in the clear restored over an encrypted journal leaves it in the clear until the
  administrator's next login; Documents says so before.
- No request disables an account today. One that did would have to take its place in the head too.
- Reviewed independently at `aa87c69`: nothing Critical, no way to a document without a password or
  the recovery key, no flaw in the composition. Seven Important findings (a disk that could not be encrypted
  locked its administrator out; a rewrite without room filled the disk; the session was
  ended by starting any program, not only one that needs the documents; an emptied journal was
  accepted; three exposures not stated here) and eleven Minor ones: fixed or stated above.
- Earlier versions of MBOS refuse an encrypted journal as damaged and do not change it.
