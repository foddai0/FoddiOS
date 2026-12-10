#!/usr/bin/env bash
# Boots the ISO headless in QEMU and checks the serial output.
# Usage: tools/qemu-test.sh <iso> <expected-text> [bios|uefi]
set -uo pipefail

ISO="$1"
EXPECTED="$2"
FIRMWARE="${3:-bios}"
LOG="$(dirname "$ISO")/serial-$FIRMWARE.log"

QEMU_ARGS=(-M q35 -m 256M -cdrom "$ISO" -boot d
    -serial "file:$LOG" -display none -no-reboot
    -device isa-debug-exit,iobase=0xf4,iosize=0x04)

if [[ "$FIRMWARE" == "uefi" ]]; then
    OVMF="${OVMF:-/usr/share/ovmf/OVMF.fd}"
    QEMU_ARGS+=(-bios "$OVMF")
fi

timeout 60 qemu-system-x86_64 "${QEMU_ARGS[@]}"
STATUS=$?

# The kernel writes 0x10 to isa-debug-exit, so QEMU exits with (0x10 << 1) | 1.
if [[ $STATUS -eq 33 ]] && grep -q "$EXPECTED" "$LOG"; then
    echo "PASS ($FIRMWARE): found '$EXPECTED'"
    exit 0
fi

echo "FAIL ($FIRMWARE): QEMU exit status $STATUS, serial log follows"
cat "$LOG"
exit 1
