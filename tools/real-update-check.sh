#!/usr/bin/env bash
# The update path end to end with the real published files (ADR-0077): an
# installed FoddiOS finds the latest release on GitHub, downloads it,
# installs it in its spare slot and starts it, with the user's files kept.
#
#   tools/real-update-check.sh [FROM-TAG]      (default v1.0.0)
#
# With SERVER=https://github.com/foddai0/foddios/releases/download/vX.Y.Z
# the installed system is pointed there (/system/foddios/server) instead of
# the latest release: this checks a release attached to a pre-release before
# it is published as the latest one.
#
# 1. Downloads FROM-TAG's ISO from GitHub Releases and checks its SHA-256.
# 2. Installs it on an empty virtual disk (the installer, driven by keys as
#    in `make test-install`, with that release's own key script).
# 3. Puts a file on the data partition.
# 4. Boots the disk with a network that reaches the internet and waits
#    until updated has installed the latest release into slot b.
# 5. Boots again (the user's restart) and waits until the new version runs
#    and confirms its trial boot; then checks the file.
#
# Needs a direct internet connection from QEMU's user network (a proxy is
# not supported) and the packages of docs/BUILDING.md; under Docker run it
# in the build image. It writes only under build/real-update/. It is not
# part of `make test`: it depends on GitHub and on the published releases.
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
FROM="${1:-v1.0.0}"
REPO="https://github.com/foddai0/foddios"
OUT=build/real-update
mkdir -p "$OUT"
NAME="foddios-${FROM#v}-x86_64.iso"
SERVER="${SERVER:-}"
LATEST="$(curl -fsSL "${SERVER:-$REPO/releases/latest/download}/manifest" | sed -n 's/^version //p' | cut -d' ' -f1)"
echo "real-update: from ${FROM#v} to ${SERVER:-the latest release}, $LATEST"

# 1. The published ISO.
if [[ ! -f "$OUT/$NAME" ]]; then
    curl -fL --retry 3 -o "$OUT/$NAME" "$REPO/releases/download/$FROM/$NAME"
fi
curl -fsSL "$REPO/releases/download/$FROM/$NAME.sha256" -o "$OUT/$NAME.sha256"
(cd "$OUT" && sha256sum -c "$NAME.sha256")

# 2. Install it. The key script is the one that release's own Makefile used.
KEYS="$(git show "$FROM:Makefile" | python3 -c '
import re, sys
text = sys.stdin.read().replace("\\\n", " ")
defs = dict(re.findall(r"^([A-Z0-9_]+) *[:?]?= *(.*)$", text, re.M))
def expand(v, depth=0):
    return re.sub(r"\$\(([A-Z0-9_]+)\)", lambda m: expand(defs.get(m.group(1), ""), depth + 1), v) if depth < 8 else v
print(" ".join(expand(defs["INSTALL_SCRIPT"]).split()))
')"
DISK="$OUT/disk.img"
rm -f "$DISK" && truncate -s 4G "$DISK"
cp "$OUT/$NAME" "$OUT/install.iso"
QEMU_IDLE_TIMEOUT=600 QEMU_SATA=1 QEMU_DISK="$DISK" QEMU_DISK_RW=1 QEMU_KEYS_AFTER="shell: ready" QEMU_KEYS="$KEYS" \
  tools/qemu-test.sh "$OUT/install.iso" bios timeout "installer: done, FoddiOS"

# 3. A file of the user's on the data partition (partition 3; 1 is BIOS boot, 2 the boot partition).
DATA_START="$(sgdisk -i 3 "$DISK" | sed -n 's/^First sector: \([0-9]*\).*/\1/p')"
DATA="$DISK@@$((DATA_START * 512))"
date -u +"kept across the update, written %FT%TZ" > "$OUT/marker.txt"
mcopy -o -i "$DATA" "$OUT/marker.txt" ::/real-update-marker.txt
ESP_START="$(sgdisk -i 2 "$DISK" | sed -n 's/^First sector: \([0-9]*\).*/\1/p')"
ESP="$DISK@@$((ESP_START * 512))"
if [[ -n "$SERVER" ]]; then
    printf '%s\n' "$SERVER" > "$OUT/server"
    mcopy -o -i "$ESP" "$OUT/server" ::/foddios/server
fi

# 4. The installed system finds and installs the latest release.
cp "$OUT/$NAME" "$OUT/boot1.iso"
QEMU_BOOT_DISK=1 QEMU_NET=1 QEMU_IDLE_TIMEOUT=1800 QEMU_SATA=1 QEMU_DISK="$DISK" QEMU_DISK_RW=1 \
  tools/qemu-test.sh "$OUT/boot1.iso" bios timeout 'Command line: "slot=a' "updated: running ${FROM#v}" \
    "updated: package verified" "updated: installed $LATEST" "into slot b"

# 5. The restart: the new version runs, confirms itself, and the file is there.
cp "$OUT/$NAME" "$OUT/boot2.iso"
QEMU_BOOT_DISK=1 QEMU_NET=1 QEMU_IDLE_TIMEOUT=900 QEMU_SATA=1 QEMU_DISK="$DISK" QEMU_DISK_RW=1 \
  tools/qemu-test.sh "$OUT/boot2.iso" bios timeout 'Command line: "slot=b' "updated: running $LATEST" \
    "updated: trial boot of slot b" "updated: slot b confirmed"
mtype -i "$DATA" ::/real-update-marker.txt | cmp - "$OUT/marker.txt"
mtype -i "$ESP" ::/foddios/state | grep -q "^current b"
echo "real-update: ${FROM#v} updated itself to $LATEST from ${SERVER:-GitHub}, the user's file is intact"
