#!/usr/bin/env python3
"""FoddiOS's own packer for Windows installers (test fixtures).

  winpack.py cab OUT.cab NAME=FILE...      a cabinet with one MSZIP folder
  winpack.py setup STUB.exe CAB OUT.exe    a self-extracting installer

The cabinet follows Microsoft's published cabinet format ([MS-CAB]): a
header, one folder, the files, then data blocks of up to 32 KiB each, MSZIP
compressed ("CK" and a DEFLATE stream that may refer back to the blocks
before it, as the format allows). Checksums are left zero, which the
format permits. Dates are fixed so builds are reproducible.

The installer is the stub program with the cabinet appended and a 16-byte
trailer: the magic "FODSETUP", then the cabinet's offset and size in the
file (little-endian u32). The stub reads its own file to find it.
"""

import struct
import sys
import zlib

BLOCK = 32768
# 2026-01-01 12:00:00 in the MS-DOS date and time format.
DOS_DATE = ((2026 - 1980) << 9) | (1 << 5) | 1
DOS_TIME = 12 << 11
A_ARCH = 0x20
NAME_IS_UTF = 0x80


def mszip_blocks(data):
    blocks = []
    for at in range(0, max(len(data), 1), BLOCK):
        chunk = data[at:at + BLOCK]
        history = data[max(0, at - BLOCK):at]
        if history:
            c = zlib.compressobj(9, zlib.DEFLATED, -15, zdict=history)
        else:
            c = zlib.compressobj(9, zlib.DEFLATED, -15)
        packed = b"CK" + c.compress(chunk) + c.flush(zlib.Z_FINISH)
        blocks.append((packed, len(chunk)))
    return blocks


def cab(out, entries):
    files = []
    stream = b""
    for entry in entries:
        name, path = entry.split("=", 1)
        with open(path, "rb") as f:
            body = f.read()
        files.append((name, len(stream), len(body)))
        stream += body
    blocks = mszip_blocks(stream)
    header_size = 36
    folder_size = 8
    file_entries = b""
    for name, offset, size in files:
        raw = name.encode("utf-8")
        attribs = A_ARCH | (0 if raw.isascii() else NAME_IS_UTF)
        file_entries += struct.pack("<IIHHHH", size, offset, 0, DOS_DATE, DOS_TIME, attribs)
        file_entries += raw + b"\0"
    files_at = header_size + folder_size
    data_at = files_at + len(file_entries)
    data = b""
    for packed, size in blocks:
        data += struct.pack("<IHH", 0, len(packed), size) + packed
    total = data_at + len(data)
    header = b"MSCF" + struct.pack("<IIIII", 0, total, 0, files_at, 0)
    header += struct.pack("<BBHHHHH", 3, 1, 1, len(files), 0, 0x4644, 0)
    folder = struct.pack("<IHH", data_at, len(blocks), 1)
    with open(out, "wb") as f:
        f.write(header + folder + file_entries + data)


def setup(stub, cab_path, out):
    with open(stub, "rb") as f:
        body = f.read()
    with open(cab_path, "rb") as f:
        payload = f.read()
    trailer = b"FODSETUP" + struct.pack("<II", len(body), len(payload))
    with open(out, "wb") as f:
        f.write(body + payload + trailer)


def main(argv):
    if len(argv) >= 3 and argv[1] == "cab":
        cab(argv[2], argv[3:])
    elif len(argv) == 5 and argv[1] == "setup":
        setup(argv[2], argv[3], argv[4])
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main(sys.argv)
