#!/usr/bin/env bash
# Puts a Linux virtual machine for vmmd (V5, ADR-0015) on a FAT32 disk
# image: FoddiOS/vms/<name> with its settings, the kernel and initramfs
# made by tools/mklinux-guest.sh and an empty 1 MiB disk.
# Usage: tools/mkvm-machine.sh <disk.img> <guest directory> <name> [processors]
set -euo pipefail

IMG="$1"
GUEST="$2"
DIR="::/FoddiOS/vms/$3"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

mmd -i "$IMG" ::/FoddiOS 2>/dev/null || true
mmd -i "$IMG" ::/FoddiOS/vms 2>/dev/null || true
mmd -i "$IMG" "$DIR"
printf 'guest=linux\nswitch=nat\nmemory=128\ncpus=%d\nautostart=0\n' "${4:-1}" > "$TMP/vm.cfg"
truncate -s 1M "$TMP/disk.img"
mcopy -i "$IMG" "$TMP/vm.cfg" "$TMP/disk.img" "$GUEST/bzImage" "$GUEST/initramfs.gz" "$DIR/"
echo "==> $IMG: $3"
