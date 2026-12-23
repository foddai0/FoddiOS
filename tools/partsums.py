#!/usr/bin/env python3
"""Prints a checksum of each partition of a GPT disk image (and of its
table entry), except FoddiOS's own, to show that an installation next to
another system left the others alone (ADR-0098).

Usage: tools/partsums.py <image> [--all]
  --all adds the first sector and both copies of the partition table, for a
  disk that must be as it was.
"""
import hashlib
import struct
import sys

SECTOR = 512
OURS = ("FoddiOS boot", "FoddiOS data", "FoddiOS BIOS boot")


def main() -> None:
    with open(sys.argv[1], "rb") as disk:

        def read(lba: int, count: int) -> bytes:
            disk.seek(lba * SECTOR)
            return disk.read(count * SECTOR)

        def total(lba: int, count: int) -> str:
            digest = hashlib.sha256()
            while count > 0:
                n = min(count, 8192)
                digest.update(read(lba, n))
                lba, count = lba + n, count - n
            return digest.hexdigest()

        entries = read(2, 32)
        for i in range(128):
            entry = entries[i * 128 : i * 128 + 128]
            first, last = struct.unpack_from("<QQ", entry, 32)
            name = entry[56:].decode("utf-16-le").rstrip("\0")
            if entry[:16] == bytes(16) or name in OURS:
                continue
            print(i + 1, name, hashlib.sha256(entry).hexdigest(), total(first, last - first + 1))
        if "--all" in sys.argv:
            end = disk.seek(0, 2) // SECTOR
            print("start", total(0, 34))
            print("end", total(end - 33, 33))


main()
