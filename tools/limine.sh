#!/usr/bin/env bash
# Downloads, verifies and builds the pinned Limine release into build/limine.
# Limine is the bootloader used until our own one lands (milestone M13b).
set -euo pipefail

LIMINE_VERSION="12.11.3"
LIMINE_SHA256="cd64a0987cb6ee91a9f66bc0d3ebd207d08e53e5cf1c6bf9e72bcfbb0033ab97"
LIMINE_URL="https://github.com/limine-bootloader/limine/releases/download/v${LIMINE_VERSION}/limine-${LIMINE_VERSION}.tar.gz"

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/build/limine"
STAMP="$OUT/.version"

if [[ -f "$STAMP" && "$(cat "$STAMP")" == "$LIMINE_VERSION" ]]; then
    exit 0
fi

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

echo "==> Fetching Limine $LIMINE_VERSION"
curl -fsSL -o "$WORK/limine.tar.gz" "$LIMINE_URL"
echo "$LIMINE_SHA256  $WORK/limine.tar.gz" | sha256sum -c --quiet -

tar -xzf "$WORK/limine.tar.gz" -C "$WORK"
cd "$WORK/limine-$LIMINE_VERSION"

echo "==> Building Limine $LIMINE_VERSION"
./configure --quiet --prefix="$OUT" \
    --enable-bios --enable-bios-cd --enable-uefi-x86-64 --enable-uefi-cd >/dev/null
make -j"$(nproc)" >/dev/null
rm -rf "$OUT"
make install >/dev/null
echo "$LIMINE_VERSION" > "$STAMP"
