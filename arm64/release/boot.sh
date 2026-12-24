#!/usr/bin/env bash
# Boots a downloaded MBOS release in QEMU. Needs only qemu-system-aarch64 (8 or later).
#
#   bash boot.sh             # kernel and system beside this script; documents in ./mbos-data.img
#   bash boot.sh --demo      # the synthetic kitchen renovation; its own disk, ./mbos-demo-data.img
#
# On the data disk the documents are encrypted, files in Home are NOT. The machine has no
# network. Research prototype: never put real secrets or personal data in it.
# More QEMU options go last, for example: bash boot.sh --demo -display none
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
kernel=$(echo "$here"/mbos-*-arm64-kernel.bin)
image=system disk=mbos-data.img
if [ "${1:-}" = --demo ]; then image=demo disk=mbos-demo-data.img; shift; fi
system=$(echo "$here"/mbos-*-arm64-"$image".img)
data=${MBOS_DATA:-$PWD/$disk}
[ -f "$kernel" ] && [ -f "$system" ] || { echo "one kernel.bin and one $image.img are needed beside boot.sh" >&2; exit 1; }
[ -e "$data" ] || dd if=/dev/zero of="$data" bs=1 count=0 seek=268435456 2>/dev/null   # blank: formatted at first boot
accel=(-accel tcg,thread=multi -cpu cortex-a72)
if [ "$(uname -sm)" = "Darwin arm64" ]; then accel=(-accel hvf -cpu host); fi
cat >&2 <<TXT
Open Documents (launcher, bottom left). At the first start it asks for an account (invent a
name and a password) and shows a recovery key ONCE: write it down. Without a password and
without that key the documents cannot be opened again.
TXT
data=${data//,/,,}   # QEMU separates options with commas
exec qemu-system-aarch64 -machine virt,gic-version=3 "${accel[@]}" -smp 1 -m 512M \
  -nodefaults -no-reboot -serial stdio -monitor none -global virtio-mmio.force-legacy=false \
  -kernel "$kernel" -initrd "$system" \
  -device virtio-gpu-device,xres=1280,yres=800 -device virtio-keyboard-device \
  -device virtio-tablet-device -device virtio-rng-device \
  -drive "if=none,id=hd0,format=raw,file=$data" -device virtio-blk-device,drive=hd0 "$@"
