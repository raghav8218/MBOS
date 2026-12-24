# MBOS v0.5.0-research.1

First research release of MBOS, an ARM64 desktop in which documents, their links, their history
and the decisions about them are one model kept by one service. It runs in QEMU. It is for
people who want to try the idea and check the evidence, not for daily work.

The number says "before 0.5": the 0.5 milestone (governed agents) is begun, not complete. What
has evidence and what is missing is in [ROADMAP](https://github.com/timetravel0/MBOS/blob/master/docs/ROADMAP.md),
with the run of each commit.

## What MBOS is not

- **Not production software and not a security product.** A research prototype. Never put real
  secrets or personal data in it.
- **Not its own kernel.** Kernel, drivers, file system, compositor, widgets and most programs
  are [vibeOS](https://github.com/DimitriFourny/vibeOS), pinned to one revision, with the
  patches in `arm64/patches`. vibeOS calls itself a demonstration and says its cryptography
  was never audited.
- **Not a fully encrypted disk.** Documents, their history and the accounts are encrypted
  with a key that any person's password or the recovery key opens: with the disk, one person
  can read everyone's. Files in Home are not, exports and the
  Outbox included. The cryptography was not audited, and guessing a weak password is not
  made hard enough by anything here.
- **Not free of trust in the compositor.** It tells the model service which person is at the
  desk. If it is wrong or taken over, every check on persons is worth nothing.
- **Not tried on real hardware.** QEMU's `virt` machine only.
- **Not proof of who wrote what elsewhere.** A bundle carried to another installation names authors,
  and nothing proves them: MBOS shows them as claims.

## What it does

- **Documents with links.** A link follows the current revision or keeps one. Details shows
  what a change would affect, directly or through others, before it is made.
- **History that adds up.** Every change is a record in a chain of hashes with person, time and
  reason. Any past date can be looked at; an old revision comes back as a new one.
- **Persons.** Accounts with passwords, private documents, shares to read or to edit.
- **Documents encrypted on the disk**, from the first account on. Its creation shows a
  **recovery key once**: write it down. Without it and without any password the documents are
  lost.
- **Baselines.** The whole of what one can read, kept under a name: contents, trace, comparison
  and restore.
- **Approval.** A document can require it. Then text, fields, name, collection, type and trash
  change only through a proposal that another person reads whole and approves. A proposal made
  on something that has changed since is refused.
- **Export and import.** Documents go to another installation with history, links, types and
  baselines; the plan is shown first and then done exactly.
- **Agents that propose.** A program gets a grant to one document, proposes, and decides
  nothing. An approved effect is carried out once by a simulated receiver. The agent in this
  release is a short script: there is no AI model behind it. (**Agent** in the launcher is
  something else: vibeOS's own chat program. It needs a network and a key, has no access to
  documents, and must not be given a real key.)

## Known limits

- An agent's grant limits documents, not files in Home or the network: programs have no
  sandbox. Do not start a program you do not trust.
- `/data/home` is shared by every person, exported bundles included.
- An administrator can make a second account and approve with it. A window placed over
  Approvals can mislead. Programs started from the serial console or sshd survive log out.
- Wrong passwords for one account delay logins for everyone, for a while.
- 1 MiB for a document, 8 MiB for a bundle, 64 MiB for the journal, which only grows.
  Conflicts at import are reported, not merged.
- No scenario of the
  [ASOT Challenge Suite](https://github.com/timetravel0/MBOS/blob/master/docs/ASOT_CHALLENGE_SUITE.md)
  passes as a whole; single oracles do.
- The acceptance program `/bin/mbos-test` is in the image; it has no rights of its own.
- The interface is in English, the built-in guide in Italian.
- In this image HTTPS to any server fails: it carries no trust anchors, so that it neither
  depends on the machine that built it nor trusts that machine's roots.

The whole list, with exposure, is in the
[threat model](https://github.com/timetravel0/MBOS/blob/master/docs/THREAT_MODEL.md).

## Try it

Needs QEMU 8 or later (`qemu-system-aarch64`). Put the files in one directory, then:

```sh
sha256sum -c SHA256SUMS        # macOS: shasum -a 256 -c SHA256SUMS
bash boot.sh --demo            # the synthetic kitchen renovation of the README
bash boot.sh                   # or an empty start, with the built-in guide
```

The first start formats a blank data disk (`mbos-demo-data.img` or `mbos-data.img`) in the
current directory. Open **Documents** and create the first account: any name and password.

**Then write down the recovery key.** It is shown once. Without it and without any password the
documents are lost.

## Files

| File | What |
|---|---|
| `mbos-…-kernel.bin` | vibeOS kernel with MBOS patches |
| `mbos-…-system.img` | programs, fonts, guide |
| `mbos-…-demo.img` | the same programs, the kitchen renovation in place of the guide |
| `boot.sh` | the QEMU command |
| `mbos-….spdx.json` | what is inside, SPDX 2.3 |
| `LICENSES.txt` | MBOS Apache-2.0, vibeOS MIT, fonts OFL-1.1, Rust libraries |
| `SHA256SUMS` | digests of all of these |

`bash arm64/release/build.sh v0.5.0-research.1` at the tag gave the same bytes
twice on one machine; compare yours: see
[RELEASING](https://github.com/timetravel0/MBOS/blob/master/docs/RELEASING.md).
