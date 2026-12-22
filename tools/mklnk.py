#!/usr/bin/env python3
"""Writes a Windows shortcut (.lnk, MS-SHLLINK) for the boot tests, as an
installer would leave it in the Start menu folder.

Usage: tools/mklnk.py OUT.lnk 'C:\\folder\\program.exe'
"""
import struct
import sys

HAS_LINK_INFO = 0x2
IS_UNICODE = 0x80
LINK_CLSID = bytes.fromhex("0114020000000000c000000000000046")


def link(target):
    header = struct.pack("<I16sI", 0x4C, LINK_CLSID, HAS_LINK_INFO | IS_UNICODE).ljust(0x4C, b"\0")
    # A fixed disk without a label, then the target's path, then an empty
    # common path suffix.
    volume = struct.pack("<IIII", 17, 3, 0, 16) + b"\0"
    path = target.encode("ascii") + b"\0"
    volume_at = 0x1C
    path_at = volume_at + len(volume)
    suffix_at = path_at + len(path)
    info = struct.pack("<IIIIIII", suffix_at + 1, 0x1C, 1, volume_at, path_at, 0, suffix_at)
    return header + info + volume + path + b"\0" + struct.pack("<I", 0)


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    with open(sys.argv[1], "wb") as f:
        f.write(link(sys.argv[2]))


if __name__ == "__main__":
    main()
