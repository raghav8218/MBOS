#!/usr/bin/env bash
# Builds the release files into dist/, twice, and stops before the signature.
#
#   bash arm64/release/build.sh VERSION       # for example v0.5.0-research.1
#
# The commit is built in two separate copies, in different directories and with separate
# targets; the script fails if any of the files differs. It never signs, tags or publishes:
# the owner does, with the commands it prints. Needs git, rustup, python3.
#
# The image has no TLS trust anchors. By default the upstream tool copies the build host's CA
# bundle into the image, private roots of a company or of a proxy included; a release must
# not depend on the machine it was built on, nor trust its roots. HTTPS from inside fails closed.
set -euo pipefail
version=${1:?usage: build.sh VERSION}
[[ "$version" =~ ^v[0-9][0-9A-Za-z.-]*$ ]] || { echo "VERSION is like v0.5.0-research.1" >&2; exit 1; }
root=$(cd "$(dirname "$0")/../.." && pwd)
if [ -n "$(git -C "$root" status --porcelain)" ]; then
  echo "uncommitted changes: a release is built from a commit" >&2
  exit 1
fi
commit=$(git -C "$root" rev-parse HEAD)
upstream=$(cat "$root/arm64/upstream.lock")
work=$(mktemp -d "${TMPDIR:-/tmp}/mbos-release-XXXXXX")
trap 'rm -rf "$work"; git -C "$root/arm64/vibeos" worktree prune' EXIT
: > "$work/no-roots.pem"
# The pinned toolchain, installed now if it is not there; then builds with nothing of the
# caller's environment or cargo configuration.
(cd "$root/arm64/vibeos" && rustc --version) >&2
rustup_home=$(rustup show home)
clean() { env -i PATH="$PATH" HOME="$work" RUSTUP_HOME="$rustup_home" CARGO_HOME="$work/cargo" "$@"; }

build() { # build DIR: the commit, staged and built there
  git clone -q --no-checkout "$root" "$1"
  git -C "$1" checkout -q "$commit"
  git clone -q "$root/arm64/vibeos" "$1/arm64/vibeos"
  git -C "$1/arm64/vibeos" checkout -q "$upstream"
  local stage
  stage=$(MBOS_STAGE="$1/stage" bash "$1/arm64/stage.sh")
  (cd "$stage" && clean cargo xtask build --release --ca-bundle "$work/no-roots.pem") >&2
  [ ! -e "$stage/target/vibeos/release/roots.txt" ] || { echo "trust anchors in the image" >&2; exit 1; }
}
build "$work/one"
build "$work/a second place"

out="$root/dist/$version"
rm -rf "$out" && mkdir -p "$out"
name="mbos-$version-arm64"
for f in kernel.bin system.img; do
  cmp "$work/one/stage/target/vibeos/release/$f" "$work/a second place/stage/target/vibeos/release/$f"
done
echo "two builds, same bytes: kernel.bin system.img" >&2
built="$work/one/stage/target/vibeos/release"
cp "$built/kernel.bin" "$out/$name-kernel.bin"
cp "$built/system.img" "$out/$name-system.img"
cp "$root/docs/RELEASE_NOTES.md" "$root/arm64/release/boot.sh" "$out/"
(cd "$work/one/stage" && clean cargo metadata --locked --offline --format-version 1) > "$work/metadata.json"
python3 "$root/arm64/release/sbom.py" "$version" "$commit" "$upstream" \
  "$(git -C "$root" log -1 --format=%ct "$commit")" "$work/metadata.json" "$work/one/stage" \
  "$out/$name-kernel.bin" "$out/$name-system.img" > "$out/$name.spdx.json"
{
  echo "MBOS $version. The files of this release contain:"
  echo
  echo "=== MBOS (Apache License 2.0) ==="; cat "$root/LICENSE"
  echo; echo "=== vibeOS $upstream (MIT) ==="; cat "$root/arm64/vibeos/LICENSE"
  for f in Lato SourceCodePro; do
    echo; echo "=== $f (SIL Open Font License 1.1) ==="; cat "$root/arm64/vibeos/assets/fonts/OFL-$f.txt"
  done
  echo; echo "=== Rust core libraries, $(cd "$work/one/stage" && clean rustc --version) ==="
  cat "$root/arm64/release/LICENSES-RUST.txt"
} > "$out/LICENSES.txt"
(cd "$out" && sha256sum -- *.bin *.img *.json boot.sh LICENSES.txt RELEASE_NOTES.md > SHA256SUMS)
echo "commit $commit" >&2
cat "$out/SHA256SUMS" >&2
cat >&2 <<TXT

Not signed, not tagged, not published. The owner's steps, with the owner's key:

  cd "$out"
  ssh-keygen -Y sign -f ~/.ssh/YOUR_KEY -n mbos-release SHA256SUMS     # writes SHA256SUMS.sig
  git -C "$root" tag -s $version $commit -m "MBOS $version, research release"
  git -C "$root" push origin $version
TXT
