#!/usr/bin/env bash
# Writes the licence notices that travel with every FoddiOS image: the
# FoddiOS licence, the third-party list and the licence texts of the
# third-party code and data inside the ISO and the update package (Limine,
# Geist, Lucide, DejaVu, the MinGW-w64 runtime in the Windows test
# programs, and the Broadcom BCM5709 firmware in the bnx2 driver). MIT, BSD, ISC and OFL require these notices in binary copies.
# Usage: tools/mknotices.sh <output file>
set -euo pipefail

OUT="$1"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
LIMINE_DOC="$ROOT/build/limine/share/doc/limine"

section() {
    printf '\n\n==============================================================================\n'
    printf '%s\n' "$1"
    printf '==============================================================================\n\n'
    cat "$2"
}

{
    printf 'FoddiOS licence notices\n'
    printf 'FoddiOS is an independent project, not affiliated with or endorsed by\n'
    printf 'Anthropic or Microsoft. Claude is a trademark of Anthropic, PBC. Windows is a\n'
    printf 'trademark of Microsoft.\n'
    section "FoddiOS (MIT licence)" "$ROOT/LICENSE"
    section "Third-party components" "$ROOT/docs/THIRD_PARTY.md"
    section "Limine bootloader (BSD-2-Clause)" "$LIMINE_DOC/COPYING"
    section "Code bundled in Limine" "$LIMINE_DOC/3RDPARTY.md"
    section "Geist and Geist Mono fonts (SIL Open Font License 1.1)" "$ROOT/assets/fonts/OFL.txt"
    section "DejaVu Sans Mono, source of the console font" "$ROOT/assets/fonts/DejaVu-LICENSE.txt"
    section "Lucide icons (ISC, parts MIT)" "$ROOT/assets/icons/LICENSE"
    section "MinGW-w64 runtime, linked into the Windows test programs" "$ROOT/assets/licenses/mingw-w64-runtime.txt"
    section "NVIDIA register definitions in the nvgpu driver (MIT)" "$ROOT/assets/licenses/nvidia-open-gpu-kernel-modules.txt"
    section "Broadcom BCM5709 firmware in the bnx2 driver" "$ROOT/userland/drivers/bnx2/firmware/NOTICE"
} > "$OUT"
