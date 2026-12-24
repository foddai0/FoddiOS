#!/usr/bin/env bash
# Builds the container host of FoddiOS (V7, ADR-0056): a small Linux
# kernel (bzImage) and an initramfs whose only program is our guest agent,
# userland/ct-host/ct-agent, as /init.
# Usage: tools/mkct-host.sh <output directory>
#
# The kernel is the one of tools/mklinux-guest.sh: Linux 6.8 from the
# pinned Ubuntu 24.04 linux-source package (checked by SHA-256, cached in
# $FODDIOS_CACHE, default ~/.cache/foddios), configured with
# tools/ct-host/kernel.config and built in its own folder. Nothing of
# Linux is kept in this repository; the kernel is GPL-2.0 and its source
# is the downloaded package (docs/THIRD_PARTY.md, ADR-0056 on publishing
# it next to any image that ships the container host).
set -euo pipefail

OUT="$1"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CACHE="${FODDIOS_CACHE:-$HOME/.cache/foddios}/linux-guest"
MIRROR="${UBUNTU_MIRROR:-http://archive.ubuntu.com/ubuntu}"
KERNEL_DEB=linux-source-6.8.0_6.8.0-31.31_all.deb
KERNEL_SHA=7afd3713fbf68b7b9586dd16fd1e9c4edac1d87548f5ef931d67832573248fda
mkdir -p "$CACHE" "$OUT"

if [[ ! -f "$CACHE/$KERNEL_DEB" ]] || ! echo "$KERNEL_SHA  $CACHE/$KERNEL_DEB" | sha256sum -c --quiet - 2>/dev/null; then
    echo "mkct-host: downloading $KERNEL_DEB"
    curl -fsSL -o "$CACHE/$KERNEL_DEB.part" "$MIRROR/pool/main/l/linux/$KERNEL_DEB"
    echo "$KERNEL_SHA  $CACHE/$KERNEL_DEB.part" | sha256sum -c --quiet -
    mv "$CACHE/$KERNEL_DEB.part" "$CACHE/$KERNEL_DEB"
fi
SRC="$CACHE/linux-source-6.8.0"
if [[ ! -f "$SRC/Makefile" ]]; then
    echo "mkct-host: unpacking the kernel source"
    rm -rf "$SRC" "$CACHE/deb"
    dpkg-deb -x "$CACHE/$KERNEL_DEB" "$CACHE/deb"
    tar xjf "$CACHE/deb/usr/src/linux-source-6.8.0/linux-source-6.8.0.tar.bz2" -C "$CACHE"
    rm -rf "$CACHE/deb"
fi
BUILD="$CACHE/build-ct-host"
FRAGMENT="$ROOT/tools/ct-host/kernel.config"
if [[ ! -f "$BUILD/.config" ]] || ! cmp -s "$FRAGMENT" "$BUILD/fragment.config"; then
    mkdir -p "$BUILD"
    make -s -C "$SRC" O="$BUILD" tinyconfig >/dev/null
    "$SRC/scripts/kconfig/merge_config.sh" -m -O "$BUILD" "$BUILD/.config" "$FRAGMENT" >/dev/null
    make -s -C "$SRC" O="$BUILD" olddefconfig >/dev/null
    cp "$FRAGMENT" "$BUILD/fragment.config"
fi
echo "mkct-host: building the kernel (the first time takes a few minutes)"
make -s -C "$SRC" O="$BUILD" -j"$(nproc)" bzImage >/dev/null

echo "mkct-host: building the guest agent"
(cd "$ROOT/userland/ct-host" && cargo build --release --quiet)
AGENT="$ROOT/userland/ct-host/target/x86_64-unknown-none/release/ct-agent"

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
mkdir -p "$STAGE/root"
cp "$AGENT" "$STAGE/root/init"
chmod 755 "$STAGE/root/init"
# Into temporary files first, bzImage last: a failed step leaves no
# half-made host that make would take as up to date.
(cd "$STAGE/root" && find . | LC_ALL=C sort | cpio -o -H newc --owner 0:0 --quiet) | gzip -9n > "$OUT/initramfs.gz.tmp"
mv "$OUT/initramfs.gz.tmp" "$OUT/initramfs.gz"
# Only the serial console: the monitor logs its lines. ip=dhcp: the
# kernel asks netd's NAT gateway for the address (/proc/net/pnp).
echo "console=ttyS0 quiet mitigations=off tsc=reliable ip=dhcp" > "$OUT/cmdline"
cp "$BUILD/arch/x86/boot/bzImage" "$OUT/bzImage.tmp"
mv "$OUT/bzImage.tmp" "$OUT/bzImage"
echo "mkct-host: $OUT/bzImage ($(stat -c %s "$OUT/bzImage") bytes), $OUT/initramfs.gz ($(stat -c %s "$OUT/initramfs.gz") bytes)"
