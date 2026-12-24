# MBOS — Model-Based Operating System

**One source of truth for your data, your documents and the system that runs them.**

MBOS is a research operating environment. Its question: what if the operating system itself
knew *what your information means and how it is connected*, instead of only storing files?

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
- **AI is a proposer, not an authority.** Agents can read what they are granted and propose
  changes; a person approves them.

```text
budget, revision 1 (50 000)  ◄── report    live link: leads to revision 1
                             ◄── contract  pinned to revision 1

budget, revision 2 (60 000)  ◄── report    the same link now leads to revision 2
        revision 1           ◄── contract  still revision 1, as approved
impact(budget)   =   [report]
```

## Try it

MBOS runs as an ARM64 desktop on a pinned [vibeOS](docs/ARM64_INTEGRATION.md) in QEMU. On macOS
(Apple Silicon or Intel, QEMU from Homebrew or MacPorts) or Linux, with
[Rust](https://rustup.rs):

```sh
git clone --recurse-submodules https://github.com/timetravel0/MBOS.git && cd MBOS
bash arm64/run.sh --thread-demo
```

Open **Documents** from the launcher and create the first account when asked (a throwaway name
and password): a synthetic kitchen-renovation thread is loaded. Press
**Ctrl+G** to see what the selected document rests on and what depends on it. Every feature is
covered step by step, with expected results, in the **[usage and test manual](docs/USAGE.md)**.

## What MBOS is not (yet)

- Not production software and not a security product: a research prototype.
- Not its own kernel: it runs on a pinned upstream ARM64 kernel and runtime (vibeOS).
- Not a fully encrypted disk: documents and their history are, files in Home are not. The
  compositor is trusted to say who is at the desk.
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
