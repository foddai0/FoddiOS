#!/usr/bin/env python3
"""Makes the stand-in GSP firmware set for the boot tests (ADR-0049).

No emulator models an NVIDIA card, and FoddiOS may not ship NVIDIA's
firmware, so the network boot test checks the driver's licence and
download steps against these files instead: random bytes of small sizes
under the same paths as the real files, a short stand-in licence text
written for the tests, and a manifest (`role path size sha256` lines,
read by `foddi_nvgpu::firmware::Manifest::parse`) that the driver builds
in. tools/nethelper.py serves the files on port 8450.

Usage: tools/nvgen/mktestfw.py OUT_DIR
"""
import hashlib
import os
import sys

out = sys.argv[1]
LICENCE = (
    "Stand-in licence for the FoddiOS boot tests.\n\n"
    "This text takes the place of the firmware licence in the network boot\n"
    "test. The files next to it are random bytes, not firmware.\n"
) + "".join(
    f"\n{n}. A numbered paragraph, so that the text is longer than the box that shows it\n"
    for n in range(1, 41)
)
files = [
    ("licence", "LICENSES/LICENCE.nvidia", LICENCE.encode()),
    ("gsp", "nvidia/ga102/gsp/gsp-570.144.bin", os.urandom(300_000)),
    ("bootloader", "nvidia/ga102/gsp/bootloader-570.144.bin", os.urandom(4_096)),
    ("booter_load", "nvidia/ga102/gsp/booter_load-570.144.bin", os.urandom(6_000)),
    ("booter_unload", "nvidia/ga102/gsp/booter_unload-570.144.bin", os.urandom(5_000)),
]
lines = []
for role, path, data in files:
    full = os.path.join(out, "files", path)
    os.makedirs(os.path.dirname(full), exist_ok=True)
    with open(full, "wb") as f:
        f.write(data)
    lines.append(f"{role} {path} {len(data)} {hashlib.sha256(data).hexdigest()}\n")
with open(os.path.join(out, "manifest"), "w") as f:
    f.writelines(lines)
