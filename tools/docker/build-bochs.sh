#!/usr/bin/env bash
# Builds the Bochs PC emulator, which the tests of the Intel VT-x backend
# run on (`make test-vmx`, ADR-0015): QEMU emulates AMD-V without hardware
# support, but not VT-x. Bochs (LGPL, https://bochs.sourceforge.io) is only
# a test tool: nothing of it goes into FoddiOS.
# Usage: tools/docker/build-bochs.sh <empty or missing directory>
# `make test-vmx` looks for it in $BOCHS_DIR, build/bochs and /opt/bochs.
set -euo pipefail

VERSION=3.0
SHA256=cb6f542b51f35a2cc9206b2a980db5602b7cd1b7cf2e4ed4f116acd5507781aa
OUT="$(realpath -m "$1")"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

curl -fsSL --retry 3 -o "$TMP/bochs.tar.gz" \
    "https://sourceforge.net/projects/bochs/files/bochs/$VERSION/bochs-$VERSION.tar.gz/download"
echo "$SHA256  $TMP/bochs.tar.gz" | sha256sum -c --quiet
tar -xzf "$TMP/bochs.tar.gz" -C "$TMP"
cd "$TMP/bochs-$VERSION"

# On a VM entry this version decides whether interrupts can end the guest's
# turn before it knows that it is in the guest, so a guest that runs with
# interrupts off keeps the host's out. Let it decide again.
ENTRY='  BX_CPU_THIS_PTR in_vmx_guest = true;'
[[ "$(grep -cxF "$ENTRY" cpu/vmx.cc)" == 1 ]]
sed -i "s/^$ENTRY\$/&\n  handleInterruptMaskChange();/" cpu/vmx.cc

./configure --with-nogui --enable-x86-64 --enable-vmx=2 --enable-avx --enable-evex \
    --enable-pci --enable-e1000 --enable-all-optimizations --disable-docbook > configure.log
make -j"$(nproc)" > make.log 2>&1 || { tail -30 make.log; exit 1; }

mkdir -p "$OUT"
cp bochs COPYING LICENSE bios/BIOS-bochs-latest bios/VGABIOS-lgpl-latest.bin "$OUT/"
echo "==> Bochs $VERSION in $OUT"
