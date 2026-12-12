#!/usr/bin/env python3
"""Checks a mirrored volume (ADR-0025) on two disk images after a test.

Finds the partition of type "FoddiOS mirror member" on each image, checks
both member headers (same mirror, members 0 and 1, clean), checks that the
mirrored data of the two members is identical, and writes it to an image
file that fsck.fat and mtools can read.

Usage: mirror-check.py DISK_A DISK_B OUT_IMAGE
"""

import struct
import sys
import uuid
import zlib

SECTOR = 512
MEMBER = uuid.UUID("f0dd1a05-6d69-7272-6f72-6d656d626572").bytes_le
DATA_OFFSET = 8


def member(path):
    """(first, last) of the mirror member partition on a GPT disk image."""
    with open(path, "rb") as f:
        f.seek(SECTOR)
        header = f.read(SECTOR)
        if header[:8] != b"EFI PART":
            sys.exit(f"{path}: no GPT")
        entries_lba, count, size = struct.unpack_from("<QII", header, 72)
        f.seek(entries_lba * SECTOR)
        table = f.read(count * size)
    for i in range(count):
        e = table[i * size:(i + 1) * size]
        if e[:16] == MEMBER:
            return struct.unpack_from("<QQ", e, 32)
    sys.exit(f"{path}: no mirror member")


def header(path, first):
    with open(path, "rb") as f:
        f.seek(first * SECTOR)
        b = f.read(SECTOR)
    if b[:8] != b"FODDIMIR":
        sys.exit(f"{path}: no member header")
    if zlib.crc32(b[:508]) != struct.unpack_from("<I", b, 508)[0]:
        sys.exit(f"{path}: bad header checksum")
    member_index, = struct.unpack_from("<I", b, 12)
    guid = b[16:32]
    sectors, generation = struct.unpack_from("<QQ", b, 32)
    state, = struct.unpack_from("<I", b, 48)
    return member_index, guid, sectors, generation, state


def main():
    a, b, out = sys.argv[1:4]
    (fa, la), (fb, lb) = member(a), member(b)
    ha, hb = header(a, fa), header(b, fb)
    if {ha[0], hb[0]} != {0, 1} or ha[1] != hb[1]:
        sys.exit("members do not belong together")
    if ha[4] != 0 or hb[4] != 0:
        sys.exit(f"mirror not clean (states {ha[4]} and {hb[4]})")
    sectors = ha[2]
    if sectors != hb[2] or sectors > la - fa + 1 - DATA_OFFSET:
        sys.exit("member sizes disagree")
    with open(a, "rb") as fa_file, open(b, "rb") as fb_file, open(out, "wb") as o:
        fa_file.seek((fa + DATA_OFFSET) * SECTOR)
        fb_file.seek((fb + DATA_OFFSET) * SECTOR)
        left = sectors * SECTOR
        while left:
            n = min(left, 1 << 20)
            da, db = fa_file.read(n), fb_file.read(n)
            if da != db:
                sys.exit("the members' data differ")
            o.write(da)
            left -= n
    print(f"mirror-check: {sectors} sectors identical on both members")


if __name__ == "__main__":
    main()
