#!/usr/bin/env python3
"""Makes the pictures of the icons.exe test program for winrun.

Writes into the directory given as the only argument:
  app.ico    an icon in three sizes: 16x16 8-bit (red), 32x32 32-bit with
             alpha (blue, a half-transparent left column) and 48x48 PNG
             (green); each picture has a transparent top-left corner
  point.cur  a 32x32 monochrome cursor with its hot spot at (5, 7)
  pic.bmp    a 24-bit 8x4 bitmap: left half black, right half yellow

The pictures are simple shapes made here, so they carry no third-party
content. Formats from Microsoft's public description of .ico, .cur and
.bmp files and from the PNG specification.
"""

import os
import struct
import sys
import zlib


def dib(w, h, bpp, pixels, mask):
    """A BITMAPINFOHEADER picture of an icon: colours (bottom-up) then the
    AND mask. pixels[y][x] is (r, g, b, a); mask[y][x] 1 = transparent."""
    out = bytearray(struct.pack("<IiiHHIIiiII", 40, w, h * 2, 1, bpp, 0, 0, 0, 0, 0, 0))
    palette = []
    if bpp == 8:
        for row in pixels:
            for p in row:
                if p[:3] not in palette:
                    palette.append(p[:3])
        for i in range(256):
            r, g, b = palette[i] if i < len(palette) else (0, 0, 0)
            out += bytes((b, g, r, 0))
    stride = (w * bpp + 31) // 32 * 4
    for y in reversed(range(h)):
        line = bytearray()
        for x in range(w):
            r, g, b, a = pixels[y][x]
            if bpp == 8:
                line.append(palette.index((r, g, b)))
            else:
                line += bytes((b, g, r, a))
        out += line + bytes(stride - len(line))
    mstride = (w + 31) // 32 * 4
    for y in reversed(range(h)):
        line = bytearray(mstride)
        for x in range(w):
            if mask[y][x]:
                line[x // 8] |= 0x80 >> (x % 8)
        out += line
    return bytes(out)


def png(w, h, pixels):
    def chunk(kind, data):
        c = kind + data
        return struct.pack(">I", len(data)) + c + struct.pack(">I", zlib.crc32(c) & 0xFFFFFFFF)

    raw = bytearray()
    for row in pixels:
        raw.append(0)
        for r, g, b, a in row:
            raw += bytes((r, g, b, a))
    ihdr = struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(bytes(raw)))
            + chunk(b"IEND", b""))


def square(n, colour, corner=4, half_left=False):
    """n x n of colour with a transparent corner^2 top-left block; with
    half_left the first column has alpha 128."""
    pixels, mask = [], []
    for y in range(n):
        prow, mrow = [], []
        for x in range(n):
            clear = x < corner and y < corner
            a = 0 if clear else (128 if half_left and x == 0 else 255)
            prow.append((0, 0, 0, 0) if clear else colour + (a,))
            mrow.append(1 if clear else 0)
        pixels.append(prow)
        mask.append(mrow)
    return pixels, mask


def ico(entries, kind):
    """entries: (w, h, colours, bpp, hot_x, hot_y, data)."""
    out = bytearray(struct.pack("<HHH", 0, kind, len(entries)))
    offset = 6 + 16 * len(entries)
    blobs = b""
    for w, h, colours, bpp, hx, hy, data in entries:
        p, q = (hx, hy) if kind == 2 else (1, bpp)
        out += struct.pack("<BBBBHHII", w % 256, h % 256, colours, 0, p, q, len(data), offset)
        offset += len(data)
        blobs += data
    return bytes(out) + blobs


def main():
    d = sys.argv[1]
    os.makedirs(d, exist_ok=True)
    p16, m16 = square(16, (255, 0, 0))
    p32, m32 = square(32, (0, 0, 255), half_left=True)
    p48, _ = square(48, (0, 160, 0))
    icon = ico([
        (16, 16, 0, 8, 0, 0, dib(16, 16, 8, p16, m16)),
        (32, 32, 0, 32, 0, 0, dib(32, 32, 32, p32, m32)),
        (48, 48, 0, 32, 0, 0, png(48, 48, p48)),
    ], 1)
    with open(os.path.join(d, "app.ico"), "wb") as f:
        f.write(icon)

    # The cursor: monochrome, black (XOR 0, AND 0) on a transparent rest
    # (XOR 0, AND 1), a 10x10 block at (5, 7).
    mc = []
    for y in range(32):
        mc.append([0 if 5 <= x < 15 and 7 <= y < 17 else 1 for x in range(32)])
    header = bytearray(struct.pack("<IiiHHIIiiII", 40, 32, 64, 1, 1, 0, 0, 0, 0, 2, 0))
    header += bytes((0, 0, 0, 0, 255, 255, 255, 0))
    body = bytes(4 * 32)  # XOR rows: all 0 (black)
    mask = bytearray()
    for y in reversed(range(32)):
        line = bytearray(4)
        for x in range(32):
            if mc[y][x]:
                line[x // 8] |= 0x80 >> (x % 8)
        mask += line
    cur = ico([(32, 32, 2, 1, 5, 7, bytes(header) + body + bytes(mask))], 2)
    with open(os.path.join(d, "point.cur"), "wb") as f:
        f.write(cur)

    # pic.bmp: 8x4, 24-bit, bottom-up rows padded to 4 bytes.
    rows = b""
    for _ in range(4):
        line = b"".join(bytes((0, 0, 0)) if x < 4 else bytes((0, 255, 255)) for x in range(8))
        rows += line
    info = struct.pack("<IiiHHIIiiII", 40, 8, 4, 1, 24, 0, len(rows), 0, 0, 0, 0)
    head = struct.pack("<2sIHHI", b"BM", 14 + len(info) + len(rows), 0, 0, 14 + len(info))
    with open(os.path.join(d, "pic.bmp"), "wb") as f:
        f.write(head + info + rows)


if __name__ == "__main__":
    main()
