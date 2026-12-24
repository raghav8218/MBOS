# Show HN, ready to paste

Posted by the owner, once the release page exists (the demo path answers 404 before). Every
claim was checked on 2026-12-24 against [RELEASE_NOTES](RELEASE_NOTES.md) and
[ROADMAP](ROADMAP.md).

## Title

`Show HN: MBOS – an OS where documents link to data instead of copying it`

Spares: `Show HN: A research OS with traceability, impact analysis and approval built in`;
`Show HN: I built an operating system around a single source of truth`.

URL field: `https://github.com/timetravel0/MBOS`

## Text

```text
Hi HN. MBOS is a research operating environment built around one question: what if the OS knew what your information means and how it is connected, instead of only storing files?

Limits first: it is a prototype, not production software and not a security product. It is not its own kernel: it is an ARM64 desktop on a pinned vibeOS, and it runs only in QEMU. The compositor is trusted to say who is at the desk. Documents and their history are encrypted on the disk, files in Home are not, and the cryptography was not audited. Programs have no sandbox. The full list, with exposure, is in the threat model.

Every piece of information is a model object with identity, owner and history, in one append-only hash-chained journal. Documents link to values instead of copying them: a report's link follows the current revision, a contract pins the agreed one. When you change something in Documents, it first names what the change affects, directly and through others. A document can require approval: then it changes only through a proposal that another person reads whole and approves. An agent gets a grant to one document, proposes, and decides nothing. Today that agent is a short script; there is no AI model behind it.

The numbers at this release: 153 host tests of the model, 223 acceptance checks and 718 desktop checks in QEMU. The code was written largely by AI agents under my direction, and so were the reviews; no outside person has reviewed the trust boundaries yet.

What I would love feedback on: the ASOT Challenge Suite, ten scenarios meant to break traceability, baselines and authority. None passes as a whole; nine single oracles do, and the others print what is missing. And whether seeing the impact before a change survives contact with a real project.

The release build gives the same bytes twice on one machine. Tell me if yours differ.
```

## First comment

Post it at once. Try the commands from the release page first.

```text
The two-minute path, on macOS or Linux with QEMU 8+ (about 35 MB, nothing to compile):

  mkdir mbos && cd mbos && v=v0.5.0-research.1
  curl -fL --remote-name-all "https://github.com/timetravel0/MBOS/releases/download/$v/"{SHA256SUMS,boot.sh,LICENSES.txt,RELEASE_NOTES.md,"mbos-$v-arm64.spdx.json","mbos-$v-arm64-"{kernel.bin,system.img,demo.img}} &&
    shasum -a 256 -c SHA256SUMS && bash boot.sh --demo

1. Open Documents, invent an account, and write down the recovery key: it is shown once.
2. Select "Budget cucina" (the demo texts are Italian: a kitchen renovation) and press Ctrl+G: what it rests on, and what depends on it.
3. Close that window, click the field "importo", write 60000, press Set. Before saving it names the two documents that follow.
4. "Relazione lavori" now leads to revision 3. "Contratto impresa" is still pinned to revision 2, with 50000.

Three limits you will probably raise, with the decisions behind them:
- Not its own kernel: https://github.com/timetravel0/MBOS/blob/master/docs/adr/0026-arm64-only.md
- The compositor is trusted: https://github.com/timetravel0/MBOS/blob/master/docs/adr/0034-arm64-journal-encryption.md
- No sandbox for programs, agents included: https://github.com/timetravel0/MBOS/blob/master/docs/adr/0033-arm64-governed-agents.md

Where does the copy problem hurt you most: documents, configuration, or approvals?
```

## Objections, two sentences each

**"It is not an operating system, it is an app on someone else's kernel."**
Correct on the kernel: kernel, drivers, file system and compositor are vibeOS, pinned, with our
patches in `arm64/patches`. What MBOS adds is one model service that every document goes through, and
a kernel guard that refuses any path to its journal
([ADR-0021](adr/0021-arm64-model-service.md), [release notes](RELEASE_NOTES.md#what-mbos-is-not)).

**"If the compositor is compromised, your approvals mean nothing."**
Yes: it tells the model service who is at the desk, and the release notes say it in those words. It was
accepted for this release with the alternatives and their cost written down
([threat model](THREAT_MODEL.md),
[design note](superpowers/specs/2026-12-23-encryption-and-session-binding-design.md)).

**"No sandbox? Then an agent can do anything."**
To documents, no: its channel reads what it was granted, proposes, and is refused everything else.
To files in Home and the network, yes, and that is an open gap, so do not start a program you do
not trust ([ADR-0033](adr/0033-arm64-governed-agents.md)).

**"Why not a database?"**
A database can hold the same graph, and our own comparison finds MBOS no better than one source file
with a build script for a single change of a single figure. The bet is on having persons, approval,
pinned revisions and history in the same place as the documents, below the applications
([ROADMAP, Challenge Suite](ROADMAP.md)).

**"Why not Notion, or any tool with linked blocks?"**
If linked pages are enough for you, use them: they are finished products and this is not. What is
tried here is a link that can pin a revision, the impact named before a change, approval bound to the
exact content, and a history whose chain can be checked, on your own disk
([usage](USAGE.md), [ADR-0030](adr/0030-arm64-whole-object-proposals.md)).

**"Why not a PLM or MBSE tool?"**
They do far more for engineering data, and MBOS claims neither SysML conformance nor new mechanisms.
The question is whether the same discipline is useful when the operating system offers it to every
document ([prior art](PRIOR_ART.md)).

**"Encrypted, but how well?"**
Records are sealed with ChaCha20-Poly1305; the key opens with any person's password (PBKDF2, 600 000
rounds) or the recovery key. Any person with an account and the disk can read everyone's documents, a
weak password can be guessed offline, and nobody audited it
([ADR-0034](adr/0034-arm64-journal-encryption.md)).

**"Was this written by an AI?"**
Largely, by agents under the owner's direction, with the work orders in the repository
([one of them](opus-prompt-evolution.md)). The reviews were made by separate agents too, which is why an
outside review is still an open risk in the [ROADMAP](ROADMAP.md).
