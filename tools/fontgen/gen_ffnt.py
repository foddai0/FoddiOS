#!/usr/bin/env python3
"""Rasterizes a TrueType font into FoddiOS's FFNT format (anti-aliased
8-bit alpha glyphs), using Pillow/FreeType at build time.

Usage: gen_ffnt.py <font.ttf> <size_px> <out.ffnt> [digits]
("digits" keeps only 0-9, ':' and space: large clock faces stay small.)

FFNT v1 (little endian):
  header (16 bytes): b"FFNT", u16 version=1, u16 size_px, i16 ascent,
                     i16 descent (positive), u16 line_height, u16 glyph_count
  glyphs (glyph_count x 16 bytes), sorted by code point:
                     u32 code point, i32 advance in 1/64 px, i16 left,
                     i16 top (pixels above the baseline), u16 width,
                     u16 height, (data offset is implicit: glyphs' alpha
                     bytes follow in the same order)
  alpha data:        width * height bytes per glyph, row by row
"""
import struct
import sys

from PIL import Image, ImageDraw, ImageFont

# ASCII, Latin-1 and a few typographic signs used in the UI.
CHARS = [c for c in range(0x20, 0x7F)] + [c for c in range(0xA0, 0x100)] + [
    0x2013, 0x2014, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2026,
    0x20AC, 0x2190, 0x2192, 0x2713,
    # Calculator signs: pi, minus, square root, infinity, almost equal.
    0x03C0, 0x2212, 0x221A, 0x221E, 0x2248,
]


def main():
    path, size, out = sys.argv[1], int(sys.argv[2]), sys.argv[3]
    chars = sorted(CHARS)
    if len(sys.argv) > 4 and sys.argv[4] == "digits":
        chars = [0x20, 0x3A] + list(range(0x30, 0x3A))
        chars.sort()
    font = ImageFont.truetype(path, size)
    ascent, descent = font.getmetrics()
    glyphs = []
    data = bytearray()
    for cp in chars:
        ch = chr(cp)
        advance = round(font.getlength(ch) * 64)
        left, top, right, bottom = font.getbbox(ch, anchor="ls")
        w, h = max(0, right - left), max(0, bottom - top)
        alpha = b""
        if w and h:
            im = Image.new("L", (w, h), 0)
            ImageDraw.Draw(im).text((-left, -top), ch, font=font, fill=255, anchor="ls")
            alpha = im.tobytes()
        glyphs.append((cp, advance, left, -top, w, h))
        data += alpha
    line_height = round((ascent + descent) * 1.25)
    with open(out, "wb") as f:
        f.write(b"FFNT" + struct.pack("<HHhhHH", 1, size, ascent, descent, line_height, len(glyphs)))
        for g in glyphs:
            f.write(struct.pack("<IihhHH", *g))
        f.write(data)


if __name__ == "__main__":
    main()
