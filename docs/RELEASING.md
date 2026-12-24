# Making a release

A release is a commit on `master` whose ARM64 run is green ([ROADMAP](ROADMAP.md)), built twice,
walked through, and signed by the owner. No script and no agent holds the key.

## 1. Build

```sh
git clone --recurse-submodules https://github.com/timetravel0/MBOS.git && cd MBOS
bash arm64/release/build.sh v0.5.0-research.1
```

Needs git, rustup (the toolchain is pinned and installed by it) and python3. Two copies of the
commit are staged in different directories and built from nothing; the script fails unless
kernel, system image and demo image are the same bytes. Expected: `two builds, same bytes: kernel.bin system.img demo.img`,
then the digests and the commands of step 3. The files are in `dist/VERSION`.

The system image depends on the commit, the pinned vibeOS and the pinned toolchain. By default the upstream
build copies the CA bundle of the machine into the image; here it gets none, so the image
does not trust the roots of a company or a proxy that happen to be on the build machine.
An image you build with `run.sh` has your machine's roots: look at
`target/vibeos/release/roots.txt` in the staged tree, and do not hand that image to others.

What this does not show: that another processor architecture or operating system gives the same bytes. Compare the
digests on your machine with those of the release before signing.

## 2. Walk through

| Step | Expected |
|---|---|
| `cd dist/VERSION && sha256sum -c SHA256SUMS` | `OK` for each file |
| `bash boot.sh` in an empty directory with the files | a new `mbos-data.img`; the desktop with its panel; no line with `panic` on the console |
| Open **Documents** in the launcher | the Log in window, asking for the first account |
| Name, password twice, Enter | "Write down the recovery key" |
| **I have written it down** | Documents with the guide, nine documents |
| New document, text, Ctrl+S in the Editor | revision 2 in Documents |
| Close QEMU, `bash boot.sh` again, Documents | "The documents are locked until someone logs in"; after the login the document and its history |
| `bash boot.sh --demo`, Documents, first account | a second data disk, `mbos-demo-data.img`; the kitchen thread, nine documents, **Decisioni cucina** selected |
| **Ctrl+G** | sources on the left; on the right **Budget cucina**, **Ordine lavori** and **Relazione lavori** live, **Verbale riunione** and **Contratto impresa** pinned at revision 2 |
| **Budget cucina**, field `importo` to 60000, **Set** | a question that names Ordine lavori and Relazione lavori; then revision 3; Contratto impresa still pinned at revision 2 |
| `MBOS_DATA=copy-of-an-older-disk.img bash boot.sh` | its documents and history |

## 3. Sign, tag and publish (the owner)

The commit in the list of contents must be the one to tag; if not, build again:

```sh
cd dist/v0.5.0-research.1
grep documentNamespace *.spdx.json        # ends with COMMIT
ssh-keygen -Y sign -f ~/.ssh/YOUR_KEY -n mbos-release SHA256SUMS      # SHA256SUMS.sig
echo "OWNER_EMAIL $(cat ~/.ssh/YOUR_KEY.pub)" > allowed_signers
ssh-keygen -Y verify -f allowed_signers -I OWNER_EMAIL -n mbos-release -s SHA256SUMS.sig < SHA256SUMS
git tag -s v0.5.0-research.1 COMMIT -m "MBOS v0.5.0-research.1, research release"
git push origin v0.5.0-research.1
gh release create v0.5.0-research.1 --prerelease --title "MBOS v0.5.0-research.1" --notes-file RELEASE_NOTES.md *
```

Expected from the verification: `Good "mbos-release" signature`. `git tag -s` uses the key in
`user.signingkey` (with `gpg.format ssh` for an SSH key). Publish the public key where people already know you, not only beside
the files it signs.

## Exception recorded: v0.5.0-research.1 ships unsigned

By the owner's explicit decision on 2026-12-24, the first research
prerelease, `v0.5.0-research.1`, is published **without a signature**: the
signing key is the owner's alone, no agent holds it, and the owner chose
not to delay the prerelease for it. What stands in its place is the
evidence above: the release files built twice from a clean clone of the
tagged commit with identical bytes, digests recorded in
[ROADMAP](ROADMAP.md), and `SHA256SUMS` beside the files — anyone can
rebuild and compare. That proves the files match the source; it does not
prove who published them. Signing, exactly as in step 3, starts with the
next release; this exception does not extend to it.
