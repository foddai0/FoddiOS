#!/usr/bin/env bash
# Boots an ISO (legacy BIOS) on an emulated Intel PC with VT-x in Bochs and
# checks its serial output. Passes as soon as every expected text is there.
# Usage: tools/bochs-test.sh <iso> <seconds> <expected-text>...
# Environment: BOCHS_DIR, where tools/docker/build-bochs.sh put Bochs
#   (default build/bochs, then /opt/bochs); BOCHS_CPU, its CPU model.
# Without Bochs it says so and passes: the other tests do not need it.
set -uo pipefail

ISO="$(realpath "$1")"; TIMEOUT="$2"; shift 2
NAME="$(basename "$ISO" .iso)-intel"
LOG="$(dirname "$ISO")/$NAME.log"

for dir in "${BOCHS_DIR:-}" "$(dirname "$0")/../build/bochs" /opt/bochs; do
    [[ -n "$dir" && -x "$dir/bochs" ]] && BOCHS="$(realpath "$dir")" && break
done
if [[ -z "${BOCHS:-}" ]]; then
    echo "SKIP $NAME: no Bochs (make it with tools/docker/build-bochs.sh build/bochs)"
    exit 0
fi

TMP="$(mktemp -d)"
BOCHS_PID=""
trap '[[ -n "$BOCHS_PID" ]] && kill "$BOCHS_PID" 2>/dev/null; rm -rf "$TMP"' EXIT
rm -f "$LOG"
# "ips" only says how fast the emulated clock runs.
cat > "$TMP/bochsrc" <<EOF
display_library: nogui
romimage: file=$BOCHS/BIOS-bochs-latest
vgaromimage: file=$BOCHS/VGABIOS-lgpl-latest.bin
cpu: model=${BOCHS_CPU:-corei7_haswell_4770}, count=1, ips=200000000, reset_on_triple_fault=0
memory: guest=512, host=512
pci: enabled=1, chipset=i440fx, slot1=e1000
e1000: enabled=1, mac=52:54:00:12:34:56, ethmod=slirp
ata0: enabled=1, ioaddr1=0x1f0, ioaddr2=0x3f0, irq=14
ata0-master: type=cdrom, path="$ISO", status=inserted
boot: cdrom
com1: enabled=1, mode=file, dev=$LOG
log: $TMP/bochs.log
clock: sync=none
panic: action=fatal
error: action=ignore
info: action=ignore
EOF
(cd "$TMP" && exec "$BOCHS/bochs" -q -f bochsrc > bochs.out 2>&1 < /dev/null) &
BOCHS_PID=$!

OK=0
for ((i = 0; i < TIMEOUT * 2 && OK == 0; i++)); do
    sleep 0.5
    OK=1
    for text in "$@"; do
        grep -qF -- "$text" "$LOG" 2>/dev/null || { OK=0; break; }
    done
    kill -0 "$BOCHS_PID" 2>/dev/null || break
done
if [[ $OK -eq 1 ]]; then
    echo "PASS $NAME"
    exit 0
fi
for text in "$@"; do
    grep -qF -- "$text" "$LOG" 2>/dev/null || echo "missing: $text"
done
echo "FAIL $NAME after $((i / 2)) s. The end of Bochs's log, then the serial log:"
tail -n 5 "$TMP/bochs.log"
cat "$LOG"
exit 1
