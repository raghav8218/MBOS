# ADR-0031: Trusted approval path and session hardening on ARM64

Status: accepted (arm64-native). Closes residuals of ADR-0027, ADR-0028 and ADR-0030.

## Decision

1. **Approval takes a channel of its own.** `Control::Bind` gains an `approve` flag. The
   launcher sets it only for an app whose `apps.conf` line has the new `approve` capability:
   the system's own Approvals and no other. modeld decides another person's proposal
   (approve or refuse) only on such a channel; every delegation clears the flag, and it does
   not combine with `backup`. An app holding a person's ordinary write channel, however
   broad, can propose and withdraw that person's own proposals, and read a review; it cannot
   decide. `apps.conf` is in the read-only boot image, so an app cannot give itself the
   capability. This is mediation by program and session, not a check that a human pressed
   the key: the compositor delivers input only from devices, to the focused window.
2. **Disabling an approver does not end governance alone.** Governance may be ended directly
   when fewer than two approvers remain. An account now remembers who disabled it, and that
   administrator cannot use the exception on a document the disabled person could approve:
   they add another approver, who approves the end as a proposal. The rule is in the store,
   hence also on replay; no client request disables an account yet, so no journal written so
   far can contradict it.
3. **Log out ends the session's programs.** Besides closing windows, the compositor kills
   every process that descends from it, and every process whose parent is gone, using the
   process right of its root resource; it repeats while new ones appear, eight times. init,
   its services and what they started (console, sshd) stay.
4. **Password hashing is off modeld's loop.** One thread computes PBKDF2 and nothing else: it
   gets a password, a salt and a count, returns a hash, and sees neither store nor journal.
   A channel whose request waits for a hash is not read until it is answered; the grant is
   checked again when the hash is back. Logins are checked one at a time over all login
   windows, so parallel windows give no extra guesses before the delay applies; so are
   the requests of one person.
5. **A password change is rate-limited.** Five wrong current passwords in a row delay the
   next try of that person with the login's schedule (30 s, doubling to 15 minutes), in
   memory: a restart forgets it. Only that request waits.
6. **Account names are for those who share.** `Accounts` needs a broad write channel; viewers
   and one-document channels are refused.

Encryption at rest and trust in the compositor stay owner decisions:
[design note](../superpowers/specs/2026-12-23-encryption-and-session-binding-design.md).

## Consequences

- Residual, approval: the compositor and anyone holding modeld's control channel can bind an
  approval channel; another window placed over Approvals could mislead the person about what
  they click (windows of other apps stay visible and movable while deciding); a program with
  access to the approver's password can log in as them.
- Residual, governance: an administrator can still create an account, share the document with
  it and approve with it. Two accounts are two approvers; that they are two persons is
  outside what the system can know.
- Residual, log out: programs started from the serial console or sshd are not the session's
  and stay; a program that multiplies faster than eight passes can leave a survivor (the
  compositor says so on the serial log); files in `/data/home` stay shared by every person.
- Residual, passwords: one person's failed logins still delay everyone's; a queue of password
  checks delays other password checks; the count of failed password changes is lost on
  restart.
