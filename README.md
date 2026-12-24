# MBOS — Model-Based Operating System

**Your operating system stores files. MBOS knows what your information
means, what it depends on, and who approved it.**

![MBOS desktop, recorded in QEMU. The amount of a budget is changed from 50000 to 60000; before
saving, a question names the two documents that follow it; the budget is saved as revision 3; the
report's live link now leads to revision 3, the contract stays pinned to revision 2; the Thread
view shows what the budget rests on and what depends on it.](docs/assets/mbos-hero.gif)

<sub>Real capture of the desktop in QEMU, cut and enlarged; the captions are added below the
picture.</sub>

MBOS is a research operating environment for people tired of copies. Every
piece of information is a **model object** with an identity, an owner and a
history, kept in one append-only, hash-chained, encrypted journal — the
authoritative source of truth (ASOT).

- **Documents link to information instead of copying it.** A report follows
  the current revision; a contract pins the revision that was agreed.
- **Impact before change.** Ask "what depends on this?" and see the answer,
  direct and transitive, before committing a change in Documents.
- **Approval is built in.** A governed document changes only through a
  proposal another person reads whole and approves. Agents propose;
  persons decide.
- **History that adds up.** Who changed what, when, with what authority —
  and any past state can be rebuilt, compared and restored.

**What it is not:** production software, a security product, or its own kernel. It runs only in QEMU,
on a pinned [vibeOS](docs/ARM64_INTEGRATION.md); the compositor is trusted, files in Home are not
encrypted, programs have no sandbox. [All the limits](docs/RELEASE_NOTES.md#known-limits).

[Try it](#try-it) · [Usage](docs/USAGE.md) · [Threat model](docs/THREAT_MODEL.md) ·
[Evidence](docs/ROADMAP.md)

## The problem

The same fact lives in many places. A budget figure sits in a spreadsheet, is copied into a
report, a contract and a configuration file, and a service runs with it. When it changes:

- copies drift apart, and nobody knows which one is right;
- nobody can tell what else depends on it before changing it;
- history and approvals live in different tools, if anywhere;
- permissions are defined again in every place the value appears.

## The idea

In MBOS every piece of information is a **model object** with an identity, an owner and a
history, stored in one **append-only journal**: the authoritative source of truth (ASOT).

- **Documents link to information instead of copying it.** A report links to the budget and
  follows its current revision. A contract can instead *pin* the revision that was approved.
- **Every change is traceable.** Who changed what, when, and with what authority. The journal is
  hash-chained, so tampering is detectable, and any past state can be rebuilt.
- **Impact before change.** Ask "what depends on this?" and get a preview before committing.
- **Applications share objects, not copies.** Documents, the Editor and Thread open the same
  object through one model service that checks every request.
- **An agent is a proposer, not an authority.** Agents can read what they are granted and propose
  changes; a person approves them. The agent of today is a script, without an AI model.

```text
budget, revision 1 (50 000)  ◄── report    live link: leads to revision 1
                             ◄── contract  pinned to revision 1

budget, revision 2 (60 000)  ◄── report    the same link now leads to revision 2
        revision 1           ◄── contract  still revision 1, as approved
impact(budget)   =   [report]
```

## Try it

MBOS runs as an ARM64 desktop in [QEMU](https://www.qemu.org/download/) 8 or later, on macOS or
Linux. Nothing to compile: install QEMU (`brew install qemu`, or
`apt install qemu-system-arm qemu-system-gui`), then paste this in a terminal. It downloads
about 35 MB, checks every file and boots:

```sh
mkdir mbos && cd mbos && v=v0.5.0-research.1
curl -fL --remote-name-all "https://github.com/timetravel0/MBOS/releases/download/$v/"{SHA256SUMS,boot.sh,LICENSES.txt,RELEASE_NOTES.md,"mbos-$v-arm64.spdx.json","mbos-$v-arm64-"{kernel.bin,system.img,demo.img}} &&
  shasum -a 256 -c SHA256SUMS && bash boot.sh --demo
```

If this answers 404, that release is not on the
[Releases page](https://github.com/timetravel0/MBOS/releases) yet: build from source, below.

1. Open **Documents** from the launcher (bottom left).
2. **Create the first account** when asked: any name, any password of 8 characters or more.
3. **Write down the recovery key. It is shown once.** Without it and without the password the
   documents cannot be opened again.
4. A synthetic kitchen renovation is loaded, with texts in Italian. Press **Ctrl+G** to see what
   the selected document rests on and what depends on it.
5. Close that window, select **Budget cucina**, click its field `importo` in Details, write
   60000 and press **Set**: before saving, MBOS names the documents that follow the budget.

Each step, and every other feature, is in the **[usage and test manual](docs/USAGE.md)** with its
expected result.

**From source** (git and [Rust](https://rustup.rs) too; about 2 GB of toolchain, then a build of a
few minutes the first time):

```sh
git clone --recurse-submodules https://github.com/timetravel0/MBOS.git && cd MBOS
bash arm64/run.sh --thread-demo
```

## What MBOS is not (yet)

- Not production software and not a security product: a research prototype.
- Not its own kernel: it runs on a pinned upstream ARM64 kernel and runtime (vibeOS).
- Not a fully encrypted disk: documents and their history are, files in Home are not. The
  compositor is trusted to say who is at the desk. Programs have no sandbox.
- Not tried on real hardware: QEMU only.
- Not a claim that its individual mechanisms are new. The hypothesis is that integrating them
  into one operating environment gives measurable benefits.

An earlier Linux profile (host CLI, boot appliance, web gateway) and an x86-64 kernel
experiment were removed ([ADR-0026](docs/adr/0026-arm64-only.md)); they remain at git tag
`linux-final`.

## Project status

Plan, milestones and current status: **[ROADMAP](docs/ROADMAP.md)**, the only place where status
is stated, with CI evidence for each claim.

## Learn more

| To understand | Read |
|---|---|
| Principles | [Manifesto](docs/MANIFESTO.md) |
| How it is built | [Architecture](docs/ARCHITECTURE.md), [Metamodel](docs/METAMODEL.md), [decisions (ADRs)](docs/adr/) |
| How it is secured | [Security](docs/SECURITY.md), [Threat model](docs/THREAT_MODEL.md) |
| How it is judged | [ASOT Challenge Suite](docs/ASOT_CHALLENGE_SUITE.md), [Requirements](docs/REQUIREMENTS.md), [Use cases](docs/USE_CASES.md) |
| Related work | [Prior art](docs/PRIOR_ART.md) |
| Every command | [Usage and test manual](docs/USAGE.md) |
| Releases | [Release notes](docs/RELEASE_NOTES.md), [how one is made](docs/RELEASING.md) |
| Contributing | [CONTRIBUTING](CONTRIBUTING.md), [CHANGELOG](CHANGELOG.md) |

## License

[Apache License 2.0](LICENSE). Details: [Licensing](docs/LICENSING.md).
