# Licensing

MBOS is licensed under the [Apache License 2.0](../LICENSE), approved by the owner on 2026-12-04.

The ARM64 system is built on [vibeOS](../arm64/vibeos) (MIT License, pinned as a git submodule;
its license notice is kept intact in `arm64/vibeos/LICENSE`). MBOS's own code links only vibeOS
crates (for example `vibe-crypto`, `vibe-rt`); MIT is compatible with Apache-2.0.

The image also carries the Lato and Source Code Pro fonts (SIL Open Font License 1.1, texts beside them
in `/fonts`) and Rust's core libraries. It uses no other crate. A release has all licence texts
in `LICENSES.txt` and the list of its parts in an SPDX file (`arm64/release/`).

Dependencies of the removed Linux profile (ADR-0026) are listed in this file at tag
`linux-final`.
