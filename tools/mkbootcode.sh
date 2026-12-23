#!/usr/bin/env bash
# Extracts the Limine BIOS boot code the installer writes to a disk.
#
# `limine bios-install` writes boot code into the first 440 bytes of the
# MBR and its second stage into a BIOS boot partition, patching the
# stage 1 code with that partition's sector. The installer lays out every
# disk the same way (BIOS boot partition at LBA 2048), so the code
# installed on a template disk image works on any disk: this script runs
# the official tool on such a template and keeps the two pieces.
# Usage: tools/mkbootcode.sh <outdir>
set -euo pipefail

OUT="$1"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
LIMINE="$ROOT/build/limine"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

IMG="$WORK/template.img"
truncate -s 64M "$IMG"
sgdisk -o -n 1:2048:4095 -t 1:EF02 -n 2:4096:0 -t 2:EF00 "$IMG" >/dev/null
"$LIMINE/bin/limine" bios-install "$IMG" 1 >/dev/null 2>&1

STAGE2_SECTORS=128
mkdir -p "$OUT"
dd if="$IMG" of="$OUT/limine-mbr.bin" bs=440 count=1 status=none
dd if="$IMG" of="$OUT/limine-stage2.bin" bs=512 skip=2048 count=$STAGE2_SECTORS status=none
# The second stage must fit in what we keep: the rest of the partition is
# still zero.
if [[ -n "$(dd if="$IMG" bs=512 skip=$((2048 + STAGE2_SECTORS)) count=$((2048 - STAGE2_SECTORS)) status=none | tr -d '\0' | head -c 1)" ]]; then
    echo "mkbootcode: Limine's second stage is larger than $STAGE2_SECTORS sectors" >&2
    exit 1
fi

# An installation next to another system has its BIOS boot partition
# elsewhere (ADR-0098): the installer writes the second stage's byte
# position into the first stage itself, 8 bytes at 0x1a4. Make sure that
# this field, and nothing else, follows the partition's place.
IMG2="$WORK/template2.img"
truncate -s 64M "$IMG2"
sgdisk -o -n 1:34816:36863 -t 1:EF02 -n 2:36864:0 -t 2:EF00 "$IMG2" >/dev/null
"$LIMINE/bin/limine" bios-install "$IMG2" 1 >/dev/null 2>&1
python3 - "$IMG" "$IMG2" <<'EOF'
import sys

one, two = (open(p, "rb").read(440) for p in sys.argv[1:])
field = slice(0x1A4, 0x1AC)
places = [int.from_bytes(code[field], "little") for code in (one, two)]
rest = [code[: field.start] + code[field.stop :] for code in (one, two)]
if places != [2048 * 512, 34816 * 512] or rest[0] != rest[1]:
    sys.exit("mkbootcode: Limine's first stage keeps the second one's place elsewhere")
EOF
echo "==> $OUT/limine-mbr.bin, $OUT/limine-stage2.bin"
