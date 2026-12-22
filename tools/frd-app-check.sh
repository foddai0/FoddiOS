#!/usr/bin/env bash
# One FoddiOS machine controls another (ADR-0063, day 16): boots a second
# machine beside the one under test, opens its Remote app, connects to the
# first through the host's port forward, accepts the fingerprint, and
# works the first machine's Start menu and Calculator with its own mouse
# and keyboard.
# Usage: tools/frd-app-check.sh <iso> <bios|uefi> <disk image> <switch file> <server log> <host port>
#   <disk image>: a FAT disk for the second machine (copied), where the
#   Remote app remembers the fingerprint; <switch file>: the first
#   machine's FoddiOS/remote-desktop, `test <password>`; <server log>: the
#   first machine's serial log; <host port>: forwarded to its port 5791.
# tools/frd-check.py runs it (FRD_APP_CHECK) while the test account is free.
set -euo pipefail
iso=$1 fw=$2 disk=$3 switch=$4 server_log=$5 port=$6
cd "$(dirname "$0")/.."

# tools/qemu-test.sh names its files after the ISO: a copy under another
# name keeps the two machines apart.
cp "$iso" build/remote-app.iso
cp "$disk" "build/disk-remote-app-$fw.img"
log=build/remote-app-$fw.log
spaced() { printf '%s' "$1" | sed 's/./& /g'; }
# The file has no line end, which `read` reports as a failure.
read -r _ password < "$switch" || [[ -n "$password" ]]

# First start (Italian, a name), the Remote app, its form (the keyboard
# is the US one: the colon is Shift+semicolon), the fingerprint page's
# "Trust and connect" (content at 16,80), then the other machine's Start
# button (at 259,604 of its 1024x640 screen), "calc" in its search, 20+3
# in its Calculator, and the window's X.
keys="wait:1 move:-2000,-2000 move:620,410 press release until:shell:_language_it shift-a d a ret \
  until:shell:_desktop_ready wait:2 app:remote until:remote:_ready wait:1 \
  1 0 dot 0 dot 2 dot 2 shift-semicolon $(spaced "$port") tab t e s t tab $(spaced "$password") wait:1 ret \
  until:is_not_known_yet wait:1 dump:build/screen-remote-trust-$fw.ppm \
  move:-2000,-2000 move:741,478 press release until:remote:_first_frame wait:3 log:$server_log \
  move:-2000,-2000 move:275,684 press release until:shell:_start_menu_open wait:1 c a l c wait:1 ret \
  until:start_menu_search_'calc'_opens_calculator wait:4 2 0 shift-equal 3 ret until:calculator:_result_23 wait:2 \
  dump:build/screen-remote-app-$fw.ppm log:$log \
  move:-2000,-2000 move:1017,61 press release until:remote:_closed"

# The first machine's test settings are not this one's.
for v in $(compgen -v QEMU_); do unset "$v"; done
QEMU_IDLE_TIMEOUT=240 QEMU_SETTLE=2 QEMU_NET=1 QEMU_SATA=1 QEMU_DISK="build/disk-remote-app-$fw.img" QEMU_DISK_RW=1 \
QEMU_KEYS_AFTER="shell: ready" QEMU_KEYS="$keys" \
  tools/qemu-test.sh build/remote-app.iso "$fw" timeout \
    "remote: ready" "is not known yet" "remote: fingerprint trusted (saved: true)" \
    "remote: signed in, asked for a screen of 1024x640" "remote: screen of 1024x640" "remote: first frame" \
    "remote: closed" > "build/remote-app-$fw.out" 2>&1 || { tail -40 "build/remote-app-$fw.out"; exit 1; }

# What the first machine saw, and what the second remembers.
for line in "remoted: 10.0.2.2: 'FoddiOS (test)' connected" "calculator: result 23"; do
    grep -aqF -- "$line" "$server_log" || { echo "frd-app-check: the server's log has no '$line'"; exit 1; }
done
fingerprint=$(grep -a -m1 -o "remoted: fingerprint [0-9a-f]*" "$server_log" | cut -d' ' -f3)
mtype -i "build/disk-remote-app-$fw.img" ::/FoddiOS/remote-known | grep -qx "10.0.2.2:$port $fingerprint" \
    || { echo "frd-app-check: the fingerprint was not remembered"; exit 1; }
echo "frd-app-check: the Remote app of a second machine worked this one's Start menu and Calculator"
