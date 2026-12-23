#!/usr/bin/env bash
# Builds the test disk: a 64 MiB FAT32 image (no partition table) with a
# few files for the filesystem checks. Needs mtools.
# Usage: tools/mkdisk.sh <out.img> [size, default 64M]
set -euo pipefail

OUT="$1"
SRC="$(dirname "$0")/disk"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

rm -f "$OUT"
mkdir -p "$(dirname "$OUT")"
truncate -s "${2:-64M}" "$OUT"
mformat -i "$OUT" -F -v FODDIOS ::
mcopy -i "$OUT" "$SRC/hello.txt" ::/hello.txt
# A longer text for the viewer (scrolling).
mcopy -i "$OUT" "$(dirname "$0")/../VISION.md" ::/Vision.txt
mmd -i "$OUT" ::/docs
mcopy -i "$OUT" "$SRC/long-name.txt" "::/docs/A long file name.txt"
# 200,000 bytes where byte i is i % 251: spans many clusters and checks offsets.
python3 -c 'import sys; sys.stdout.buffer.write(bytes(i % 251 for i in range(200000)))' > "$TMP/big.bin"
mcopy -i "$OUT" "$TMP/big.bin" ::/big.bin
echo "==> $OUT"
