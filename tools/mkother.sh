#!/usr/bin/env bash
# Makes a disk that holds a stand-in for another system, for the test of an
# installation next to it (ADR-0098): partitions as a common system lays
# them out, a boot sector and an EFI program of our own that print on the
# serial port, and free space in the middle. No other system's code or
# files are used.
# Usage: tools/mkother.sh <image> [bios]
#   bios: no EFI system partition, as on a disk whose system starts from
#   the boot sector.
set -euo pipefail

IMG="$1"
SRC="$(cd "$(dirname "$0")" && pwd)/other-system"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

nasm -f bin -o "$WORK/boot.bin" "$SRC/boot.asm"
x86_64-w64-mingw32-gcc -O2 -Wall -Werror -ffreestanding -fno-stack-protector -fno-stack-check \
    -mno-stack-arg-probe -mno-red-zone -nostdlib -s -Wl,--subsystem,10 -Wl,-e,efi_main \
    "$SRC/start.c" -o "$WORK/start.efi"

rm -f "$IMG"
truncate -s 4G "$IMG"
# 1: EFI system partition, 2: Microsoft reserved, 3: a FAT32 data volume,
# 4: a recovery partition at the end. About 3.4 GiB stay free before it.
sgdisk -o \
    -n 1:2048:239615 -t 1:ef00 -c 1:"EFI system partition" \
    -n 2:239616:272383 -t 2:0c01 -c 2:"Microsoft reserved partition" \
    -n 3:272384:681983 -t 3:0700 -c 3:"Basic data partition" \
    -n 4:8183808:8386559 -t 4:2700 -c 4:"Recovery" "$IMG" >/dev/null

mformat -i "$IMG@@1M" -F -c 1 -T 237568 -v SYSTEM ::
mmd -i "$IMG@@1M" ::/EFI ::/EFI/BOOT ::/EFI/OTHER
mcopy -i "$IMG@@1M" "$WORK/start.efi" ::/EFI/BOOT/BOOTX64.EFI
mcopy -i "$IMG@@1M" "$WORK/start.efi" ::/EFI/OTHER/START.EFI
mformat -i "$IMG@@$((272384 * 512))" -F -T 409600 -v OTHERDATA ::
echo "a file of the other system" | mcopy -i "$IMG@@$((272384 * 512))" - ::/file.txt

# Noise in the partitions without a file system, and the text the boot
# sector looks for at the start of the reserved one.
put() { dd of="$IMG" bs=512 seek="$1" conv=notrunc status=none; }
head -c 16M /dev/urandom | put 239616
head -c 8M /dev/urandom | put 8183808
printf 'OTHER: ready\r\n\0' | put 239616
put 0 < "$WORK/boot.bin"
if [[ "${2:-}" == bios ]]; then
    sgdisk -t 1:8300 -c 1:"Linux boot" -t 2:8300 -c 2:"Linux" -t 3:8300 -c 3:"Linux data" \
        -t 4:8300 -c 4:"Linux recovery" "$IMG" >/dev/null
fi
echo "==> $IMG"
