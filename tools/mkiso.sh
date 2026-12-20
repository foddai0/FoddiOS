#!/usr/bin/env bash
# Builds a hybrid BIOS/UEFI ISO around the kernel.
# Usage: tools/mkiso.sh <kernel-elf> <initrd.tar> <output.iso> [kernel command line]
set -euo pipefail

KERNEL="$1"
INITRD="$2"
OUT="$3"
CMDLINE="${4:-}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
LIMINE="$ROOT/build/limine"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

mkdir -p "$STAGE/boot/limine" "$STAGE/EFI/BOOT"
cp "$KERNEL" "$STAGE/boot/kernel"
cp "$INITRD" "$STAGE/boot/initrd.tar"
cp "$ROOT/boot/limine.conf" "$STAGE/boot/limine/limine.conf"
if [[ -n "$CMDLINE" ]]; then
    # Test images boot immediately with the given command line.
    sed -i -e 's/^timeout:.*/timeout: 0/' "$STAGE/boot/limine/limine.conf"
    printf '    cmdline: %s\n' "$CMDLINE" >> "$STAGE/boot/limine/limine.conf"
else
    # A server entry (the server console instead of the desktop), then
    # an entry with no desktop where the log stays on screen as a
    # hardware report (for machines where the desktop cannot be used yet),
    # and goes to COM2 too (a server's remote serial console, such as the
    # iDRAC's serial over LAN). Last, the hardware test session, where
    # devmgr refuses every write to the disks (ADR-0049).
    cat >> "$STAGE/boot/limine/limine.conf" <<'EOF2'

/FoddiOS Server (no desktop: the screen shows how to reach the web panel)
    protocol: limine
    path: boot():/boot/kernel
    module_path: boot():/boot/initrd.tar
    cmdline: server

/FoddiOS: hardware report (text mode, no desktop)
    protocol: limine
    path: boot():/boot/kernel
    module_path: boot():/boot/initrd.tar
    cmdline: textmode com2

/FoddiOS: hardware test (internal disks are read only)
    protocol: limine
    path: boot():/boot/kernel
    module_path: boot():/boot/initrd.tar
    cmdline: readonlydisks
EOF2
fi
cp "$LIMINE/share/limine/limine-bios.sys" \
   "$LIMINE/share/limine/limine-bios-cd.bin" \
   "$LIMINE/share/limine/limine-uefi-cd.bin" "$STAGE/boot/limine/"
cp "$LIMINE/share/limine/BOOTX64.EFI" "$STAGE/EFI/BOOT/"
# Licence notices of FoddiOS and of the third-party code in the image.
"$ROOT/tools/mknotices.sh" "$STAGE/NOTICES.txt"

mkdir -p "$(dirname "$OUT")"
xorriso -as mkisofs -R -r -J -V FODDIOS \
    -b boot/limine/limine-bios-cd.bin -no-emul-boot -boot-load-size 4 -boot-info-table \
    -hfsplus -apm-block-size 2048 \
    --efi-boot boot/limine/limine-uefi-cd.bin -efi-boot-part --efi-boot-image \
    --protective-msdos-label "$STAGE" -o "$OUT" 2>/dev/null
"$LIMINE/bin/limine" bios-install "$OUT" 2>/dev/null
echo "==> $OUT${CMDLINE:+ (cmdline: $CMDLINE)}"
