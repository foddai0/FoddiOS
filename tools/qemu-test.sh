#!/usr/bin/env bash
# Boots an ISO headless in QEMU and checks its serial output.
# Usage: tools/qemu-test.sh <iso> <bios|uefi> <expected-status> <expected-text>...
#   expected-status: "pass" (kernel reported success), "fail" (kernel reported
#   failure, e.g. an expected panic) or "timeout" (kernel kept running).
# Environment: QEMU_DISK attaches a raw disk image as virtio-blk; QEMU_KEYS
#   types keys after QEMU_KEYS_AFTER appears on the serial port.
set -uo pipefail

ISO="$1"; FIRMWARE="$2"; EXPECT="$3"; shift 3
NAME="$(basename "$ISO" .iso)-$FIRMWARE"
LOG="$(dirname "$ISO")/$NAME.log"
TIMEOUT="${QEMU_TIMEOUT:-60}"
[[ "$EXPECT" == "timeout" ]] && TIMEOUT="${QEMU_IDLE_TIMEOUT:-15}"

QEMU_ARGS=(-M q35 -m 256M -cdrom "$ISO" -boot d
    -serial "file:$LOG" -display none -no-reboot
    -device isa-debug-exit,iobase=0xf4,iosize=0x04)
if [[ -n "${QEMU_DISK:-}" ]]; then
    # A disk on a transitional virtio-blk device (legacy I/O interface on).
    QEMU_ARGS+=(-drive "file=$QEMU_DISK,if=none,format=raw,id=disk0"
        -device virtio-blk-pci,drive=disk0,disable-legacy=off)
fi
if [[ "$FIRMWARE" == "uefi" ]]; then
    QEMU_ARGS+=(-bios "${OVMF:-/usr/share/ovmf/OVMF.fd}")
fi

KEYS_PID=""
if [[ -n "${QEMU_KEYS:-}" ]]; then
    # Type keys once the marker shows up on the serial port.
    MON="$(dirname "$ISO")/$NAME.monitor"
    rm -f "$MON" "$LOG"
    QEMU_ARGS+=(-monitor "unix:$MON,server,nowait")
    # shellcheck disable=SC2086
    python3 "$(dirname "$0")/qemu-keys.py" "$MON" "$LOG" "${QEMU_KEYS_AFTER:-kbd: ready}" $QEMU_KEYS &
    KEYS_PID=$!
fi

timeout "$TIMEOUT" qemu-system-x86_64 "${QEMU_ARGS[@]}"
STATUS=$?
[[ -n "$KEYS_PID" ]] && wait "$KEYS_PID" 2>/dev/null

case "$EXPECT" in
    pass) WANT=33 ;;     # (0x10 << 1) | 1
    fail) WANT=35 ;;     # (0x11 << 1) | 1
    timeout) WANT=124 ;; # killed by `timeout`
    *) echo "unknown expectation $EXPECT"; exit 2 ;;
esac

OK=1
[[ $STATUS -eq $WANT ]] || OK=0
for text in "$@"; do
    grep -qF -- "$text" "$LOG" || { echo "missing: $text"; OK=0; }
done

if [[ $OK -eq 1 ]]; then
    echo "PASS $NAME"
    exit 0
fi
echo "FAIL $NAME: QEMU status $STATUS (wanted $WANT). Serial log:"
cat "$LOG"
exit 1
