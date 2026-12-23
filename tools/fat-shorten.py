#!/usr/bin/env python3
"""Changes the size of a file in its FAT directory entry, contents untouched.

Usage: fat-shorten.py <image> <name as in the entry, 11 characters> <old> <new>

The accounts test uses it on an encrypted file, which cannot be edited from
outside. The image must hold exactly one such entry that is in use.
"""
import mmap
import struct
import sys

image, name, old, new = sys.argv[1], sys.argv[2].encode(), int(sys.argv[3]), int(sys.argv[4])
assert len(name) == 11
with open(image, "r+b") as f, mmap.mmap(f.fileno(), 0) as m:
    found = []
    at = m.find(name)
    while at >= 0:
        # Entries are 32 bytes and the size is the last field.
        if at % 32 == 0 and m[at + 28 : at + 32] == struct.pack("<I", old):
            found.append(at)
        at = m.find(name, at + 1)
    if len(found) != 1:
        sys.exit(f"fat-shorten: {len(found)} entries '{sys.argv[2]}' of {old} bytes")
    m[found[0] + 28 : found[0] + 32] = struct.pack("<I", new)
