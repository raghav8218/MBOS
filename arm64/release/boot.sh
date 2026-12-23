#!/usr/bin/env bash
# Boots a downloaded MBOS release in QEMU. Needs only qemu-system-aarch64 (8 or later).
#
#   bash boot.sh             # kernel and system beside this script; documents in ./mbos-data.img
#
# The data disk is NOT encrypted: whoever has the file reads the documents. The machine has no
# network. Research prototype: never put real secrets or personal data in it.
# More QEMU options go after the name, for example: bash boot.sh -display none
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
kernel=$(echo "$here"/mbos-*-arm64-kernel.bin)
system=$(echo "$here"/mbos-*-arm64-system.img)
data=${MBOS_DATA:-$PWD/mbos-data.img}
[ -f "$kernel" ] && [ -f "$system" ] || { echo "one kernel.bin and one system.img are needed beside boot.sh" >&2; exit 1; }
[ -e "$data" ] || dd if=/dev/zero of="$data" bs=1 count=0 seek=268435456 2>/dev/null   # blank: formatted at first boot
accel=(-accel tcg,thread=multi -cpu cortex-a72)
if [ "$(uname -sm)" = "Darwin arm64" ]; then accel=(-accel hvf -cpu host); fi
data=${data//,/,,}   # QEMU separates options with commas
exec qemu-system-aarch64 -machine virt,gic-version=3 "${accel[@]}" -smp 1 -m 512M \
  -nodefaults -no-reboot -serial stdio -monitor none -global virtio-mmio.force-legacy=false \
  -kernel "$kernel" -initrd "$system" \
  -device virtio-gpu-device,xres=1280,yres=800 -device virtio-keyboard-device \
  -device virtio-tablet-device -device virtio-rng-device \
  -drive "if=none,id=hd0,format=raw,file=$data" -device virtio-blk-device,drive=hd0 "$@"
