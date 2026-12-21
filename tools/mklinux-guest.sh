#!/usr/bin/env bash
# Builds the Linux test guest of the virtual machine monitor (V3, ADR-0015):
# a small Linux kernel (bzImage) and an initramfs with BusyBox.
# Usage: tools/mklinux-guest.sh <output directory>
#
# Nothing of Linux or BusyBox is kept in this repository: both come from
# the Ubuntu 24.04 archive (pinned files, checked by SHA-256) and are built
# or unpacked on this machine. Downloads and the kernel build are cached in
# $FODDIOS_CACHE (default ~/.cache/foddios), so only the first run is slow.
# Both are GPL-2.0 programs used only as a test guest; their sources are the
# files downloaded here (see docs/THIRD_PARTY.md).
set -euo pipefail

OUT="$1"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CACHE="${FODDIOS_CACHE:-$HOME/.cache/foddios}/linux-guest"
MIRROR="${UBUNTU_MIRROR:-http://archive.ubuntu.com/ubuntu}"
KERNEL_DEB=linux-source-6.8.0_6.8.0-31.31_all.deb
KERNEL_SHA=7afd3713fbf68b7b9586dd16fd1e9c4edac1d87548f5ef931d67832573248fda
BUSYBOX_DEB=busybox-static_1.36.1-6ubuntu3_amd64.deb
BUSYBOX_SHA=9936a597976a42088f977bfb204b84f02615feb42bb732ff1fdb8bef5b5c13f4
mkdir -p "$CACHE" "$OUT"

fetch() { # <pool path> <file> <sha256>
    if [[ ! -f "$CACHE/$2" ]] || ! echo "$3  $CACHE/$2" | sha256sum -c --quiet - 2>/dev/null; then
        echo "mklinux-guest: downloading $2"
        curl -fsSL -o "$CACHE/$2.part" "$MIRROR/pool/main/$1/$2"
        echo "$3  $CACHE/$2.part" | sha256sum -c --quiet -
        mv "$CACHE/$2.part" "$CACHE/$2"
    fi
}
fetch l/linux "$KERNEL_DEB" "$KERNEL_SHA"
fetch b/busybox "$BUSYBOX_DEB" "$BUSYBOX_SHA"

# The kernel: tinyconfig plus tools/linux-guest/kernel.config.
SRC="$CACHE/linux-source-6.8.0"
if [[ ! -f "$SRC/Makefile" ]]; then
    echo "mklinux-guest: unpacking the kernel source"
    rm -rf "$SRC" "$CACHE/deb"
    dpkg-deb -x "$CACHE/$KERNEL_DEB" "$CACHE/deb"
    tar xjf "$CACHE/deb/usr/src/linux-source-6.8.0/linux-source-6.8.0.tar.bz2" -C "$CACHE"
    rm -rf "$CACHE/deb"
fi
BUILD="$CACHE/build"
FRAGMENT="$ROOT/tools/linux-guest/kernel.config"
if [[ ! -f "$BUILD/.config" ]] || ! cmp -s "$FRAGMENT" "$BUILD/fragment.config"; then
    mkdir -p "$BUILD"
    make -s -C "$SRC" O="$BUILD" tinyconfig >/dev/null
    "$SRC/scripts/kconfig/merge_config.sh" -m -O "$BUILD" "$BUILD/.config" "$FRAGMENT" >/dev/null
    make -s -C "$SRC" O="$BUILD" olddefconfig >/dev/null
    cp "$FRAGMENT" "$BUILD/fragment.config"
fi
echo "mklinux-guest: building the kernel (the first time takes a few minutes)"
make -s -C "$SRC" O="$BUILD" -j"$(nproc)" bzImage >/dev/null

# The initramfs: BusyBox, /init and the DHCP client's script.
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
dpkg-deb -x "$CACHE/$BUSYBOX_DEB" "$STAGE/deb"
mkdir -p "$STAGE/root/bin" "$STAGE/root/etc" "$STAGE/root/usr/share/udhcpc" "$STAGE/root/dev"
cp "$STAGE/deb/usr/bin/busybox" "$STAGE/root/bin/busybox"
cp "$ROOT/tools/linux-guest/init" "$STAGE/root/init"
cp "$ROOT/tools/linux-guest/udhcpc.script" "$STAGE/root/usr/share/udhcpc/default.script"
# What acpid runs when the power button is pressed.
mkdir -p "$STAGE/root/etc/acpi/PWRF"
cp "$ROOT/tools/linux-guest/power-button" "$STAGE/root/etc/acpi/PWRF/00000080"
chmod 755 "$STAGE/root/etc/acpi/PWRF/00000080"
chmod 755 "$STAGE/root/init" "$STAGE/root/usr/share/udhcpc/default.script"
# Built into temporary files and moved into place only when complete,
# bzImage (make's target) last: a failed step leaves no half-made guest
# that make would take as up to date.
(cd "$STAGE/root" && find . | LC_ALL=C sort | cpio -o -H newc --owner 0:0 --quiet) | gzip -9n > "$OUT/initramfs.gz.tmp"
mv "$OUT/initramfs.gz.tmp" "$OUT/initramfs.gz"
cp "$BUILD/arch/x86/boot/bzImage" "$OUT/bzImage.tmp"
mv "$OUT/bzImage.tmp" "$OUT/bzImage"
echo "mklinux-guest: $OUT/bzImage ($(stat -c %s "$OUT/bzImage") bytes), $OUT/initramfs.gz ($(stat -c %s "$OUT/initramfs.gz") bytes)"
