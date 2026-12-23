#!/usr/bin/env bash
# Checks FoddiOS's Wi-Fi client (libc/wifi, ADR-0097) against hostapd, a
# widely used access point program, in a small Linux virtual machine
# with simulated radios (mac80211_hwsim), so nothing goes on the air and
# this computer's own network is not touched. Run it by hand after a
# change to the sign-in code; it is not part of `make test`.
# Usage: tools/wifi-interop/run.sh   (takes about two minutes)
#
# Needs an Ubuntu 24.04 machine with qemu-system-x86, kmod, zstd, cpio and
# libnl-route-3-200. Nothing of Linux, hostapd, iw or BusyBox is kept in
# this repository: the packages come from the Ubuntu archive with apt,
# which checks their signatures (docs/THIRD_PARTY.md).
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
WORK="${FODDIOS_CACHE:-$HOME/.cache/foddios}/wifi-interop"
ROOT="$WORK/root"
mkdir -p "$WORK/debs"

IMAGE="$(apt-cache depends linux-image-generic | grep -o 'linux-image-[0-9][^ ]*' | head -1)"
V="${IMAGE#linux-image-}"
if [[ ! -d "$WORK/unpacked-$V" ]]; then
    (cd "$WORK/debs" && apt-get download -qq "linux-image-$V" "linux-modules-$V" \
        "linux-modules-extra-$V" hostapd iw busybox-static)
    for d in "$WORK"/debs/*.deb; do dpkg-deb -x "$d" "$WORK/unpacked-$V.part"; done
    mv "$WORK/unpacked-$V.part" "$WORK/unpacked-$V"
fi
DEBS="$WORK/unpacked-$V"
(cd "$HERE" && cargo build --release)

rm -rf "$ROOT"
mkdir -p "$ROOT/bin" "$ROOT/usr/sbin" "$ROOT/lib/modules/$V"
M="$(find "$DEBS" -type d -path "*modules/$V" | head -1)"
for p in crypto arch/x86/crypto lib/crypto net/mac80211 net/wireless net/rfkill drivers/net/wireless/virtual; do
    if [[ -d "$M/kernel/$p" ]]; then
        mkdir -p "$ROOT/lib/modules/$V/kernel/$p"
        cp -r "$M/kernel/$p/." "$ROOT/lib/modules/$V/kernel/$p/"
    fi
done
find "$ROOT" -name '*.zst' -exec zstd -q -d --rm {} +
cp "$M"/modules.builtin* "$M/modules.order" "$ROOT/lib/modules/$V/"
depmod -b "$ROOT" "$V"
cp "$DEBS/usr/bin/busybox" "$HERE/target/release/wifi-interop" "$ROOT/bin/"
cp "$DEBS/usr/sbin/hostapd" "$(find "$DEBS" -name iw -type f -perm -u+x | head -1)" "$ROOT/usr/sbin/"
for b in "$ROOT/usr/sbin/hostapd" "$ROOT/usr/sbin/iw" "$ROOT/bin/wifi-interop"; do ldd "$b"; done \
    | grep -o '/[^ ]*' | sort -u | grep -v ':$' | while read -r l; do
    mkdir -p "$ROOT$(dirname "$l")"
    cp -L "$l" "$ROOT$l"
done
install -m 755 "$HERE/init" "$ROOT/init"
(cd "$ROOT" && find . | cpio -o -H newc --quiet) | gzip -1 > "$WORK/initramfs.gz"

LOG="$WORK/run.log"
timeout 300 qemu-system-x86_64 -m 768 -smp 2 -cpu max -nographic -no-reboot -nic none \
    -kernel "$(find "$DEBS" -name "vmlinuz-$V")" -initrd "$WORK/initramfs.gz" \
    -append "console=ttyS0 quiet panic=-1" < /dev/null > "$LOG" 2>&1 || true
tr -d '\r' < "$LOG" | grep -a -E '^(=== |network:|Ok|Err|RESULT|ALL)' || true
RUNS="$(grep -c '^run ' "$HERE/init")"
PASSED="$(grep -a -c '^RESULT passed' "$LOG" || true)"
echo "wifi-interop: $PASSED of $RUNS passed (log: $LOG)"
[[ "$PASSED" == "$RUNS" ]]
