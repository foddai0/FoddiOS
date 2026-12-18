#!/usr/bin/env bash
# Builds the disk of the Linux virtual machine test (V3, ADR-0015): a
# 64 MiB FAT32 image with the guest in vms/linux: the kernel and the
# initramfs made by tools/mklinux-guest.sh, the lines typed on its
# console, and an 8 MiB disk image for its virtio disk.
# Usage: tools/mklinux-disk.sh <out.img> <guest directory>
set -euo pipefail

OUT="$1"
GUEST="$2"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

rm -f "$OUT"
mkdir -p "$(dirname "$OUT")"
truncate -s 64M "$OUT"
mformat -i "$OUT" -F -v FODDIOS ::
mmd -i "$OUT" ::/vms ::/vms/linux
mcopy -i "$OUT" "$GUEST/bzImage" ::/vms/linux/bzImage
mcopy -i "$OUT" "$GUEST/initramfs.gz" ::/vms/linux/initramfs.gz
mcopy -i "$OUT" "$(dirname "$0")/linux-guest/console.txt" ::/vms/linux/console.txt
# The guest's disk: a text in its first sector, zeros after it.
truncate -s 8M "$TMP/disk.img"
printf 'FoddiOS virtual disk.\n' | dd of="$TMP/disk.img" conv=notrunc status=none
mcopy -i "$OUT" "$TMP/disk.img" ::/vms/linux/disk.img
echo "==> $OUT"
