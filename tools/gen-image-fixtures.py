#!/usr/bin/env python3
"""Regenerates the test data of libc/image (tests/data).

The compressed streams come from Python's zlib and gzip modules; the PNG
files are written here chunk by chunk so that every colour type, bit
depth, filter and the Adam7 interlacing are covered. Next to each PNG
goes the expected picture as raw RGBA bytes. When Pillow is installed
the 8-bit pictures are also checked against its decoder, as a second
opinion on the expected bytes. The GIF files are made with Pillow
(needed to regenerate them), with Pillow's reading of their first frame
as the expected picture.

The output is deterministic: running this again changes nothing.
"""
import gzip
import io
import os
import struct
import sys
import zlib

OUT = os.path.join(os.path.dirname(__file__), "..", "libc", "image", "tests", "data")


class Rng:
    """A small xorshift generator, so the data does not depend on Python's."""

    def __init__(self, seed):
        self.s = seed

    def next(self):
        s = self.s
        s ^= (s << 13) & 0xFFFFFFFF
        s ^= s >> 17
        s ^= (s << 5) & 0xFFFFFFFF
        self.s = s
        return s


def write(name, data):
    with open(os.path.join(OUT, name), "wb") as f:
        f.write(data)


def text():
    rng = Rng(0x1234567)
    words = [b"kernel", b"capability", b"endpoint", b"window", b"page", b"FoddiOS", b"browser", b"the", b"a", b"of"]
    out = bytearray()
    while len(out) < 12000:
        out += words[rng.next() % len(words)]
        out += b" " if rng.next() % 9 else b".\n"
    # Some bytes that do not compress, to exercise long literal runs.
    out += bytes(rng.next() & 0xFF for _ in range(600))
    return bytes(out)


def deflate_fixtures():
    plain = text()
    write("text.bin", plain)
    write("text-stored.zlib", zlib.compress(plain, 0))
    c = zlib.compressobj(9, zlib.DEFLATED, 15, 9, zlib.Z_FIXED)
    write("text-fixed.zlib", c.compress(plain) + c.flush())
    write("text-dynamic.zlib", zlib.compress(plain, 9))
    # Several blocks of different kinds in one stream.
    c = zlib.compressobj(6)
    mixed = c.compress(plain[:4000]) + c.flush(zlib.Z_FULL_FLUSH) + c.compress(plain[4000:]) + c.flush()
    write("text-blocks.zlib", mixed)
    buf = io.BytesIO()
    with gzip.GzipFile(filename="text.bin", mode="wb", fileobj=buf, mtime=0) as g:
        g.write(plain)
    write("text.gz", buf.getvalue())


def chunk(kind, body):
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))


def paeth(a, b, c):
    p = a + b - c
    pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
    if pa <= pb and pa <= pc:
        return a
    return b if pb <= pc else c


def filter_row(kind, row, prev, bpp):
    out = bytearray([kind])
    for i, v in enumerate(row):
        a = row[i - bpp] if i >= bpp else 0
        b = prev[i]
        c = prev[i - bpp] if i >= bpp else 0
        pred = [0, a, b, (a + b) // 2, paeth(a, b, c)][kind]
        out.append((v - pred) & 0xFF)
    return out


def pack_row(samples, depth):
    """Packs one row of samples (a flat list) into bytes."""
    if depth == 16:
        return b"".join(struct.pack(">H", s) for s in samples)
    if depth == 8:
        return bytes(samples)
    out = bytearray((len(samples) * depth + 7) // 8)
    for i, s in enumerate(samples):
        bit = i * depth
        out[bit // 8] |= s << (8 - depth - bit % 8)
    return bytes(out)


ADAM7 = [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)]
CHANNELS = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}


def png(name, color, depth, w, h, interlace=False, trns=None, seed=1):
    rng = Rng(seed * 2654435761 % 0xFFFFFFFF or 1)
    ch = CHANNELS[color]
    top = (1 << depth) - 1
    palette = [(rng.next() & 0xFF, rng.next() & 0xFF, rng.next() & 0xFF) for _ in range(min(1 << depth, 200))]
    alphas = [rng.next() & 0xFF for _ in range(len(palette) // 2)] if trns == "palette" else []
    # pix[y][x] is a tuple of samples.
    pix = []
    for y in range(h):
        row = []
        for x in range(w):
            if color == 3:
                row.append((rng.next() % len(palette),))
            elif rng.next() % 4 == 0 and x > 0:
                row.append(row[-1])
            else:
                row.append(tuple(rng.next() & top for _ in range(ch)))
        pix.append(row)
    key = pix[h // 2][w // 2] if trns == "key" else None

    def to8(v):
        return v >> 8 if depth == 16 else v if depth == 8 else v * 255 // top

    rgba = bytearray()
    for row in pix:
        for p in row:
            if color == 0:
                g = to8(p[0])
                rgba += bytes([g, g, g, 0 if p == key else 255])
            elif color == 2:
                rgba += bytes([to8(p[0]), to8(p[1]), to8(p[2]), 0 if p == key else 255])
            elif color == 3:
                r, g, b = palette[p[0]]
                rgba += bytes([r, g, b, alphas[p[0]] if p[0] < len(alphas) else 255])
            elif color == 4:
                g = to8(p[0])
                rgba += bytes([g, g, g, to8(p[1])])
            else:
                rgba += bytes(to8(v) for v in p)

    bpp = max(1, ch * depth // 8)
    raw = bytearray()
    kind = 0
    for x0, y0, dx, dy in ADAM7 if interlace else [(0, 0, 1, 1)]:
        prev = None
        for y in range(y0, h, dy):
            samples = [s for x in range(x0, w, dx) for s in pix[y][x]]
            if not samples:
                break
            row = pack_row(samples, depth)
            if prev is None:
                prev = bytes(len(row))
            raw += filter_row(kind % 5, row, prev, bpp)
            kind += 1
            prev = row

    data = zlib.compress(bytes(raw), 9)
    cut = len(data) // 3
    out = b"\x89PNG\r\n\x1a\n"
    out += chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, depth, color, 0, 0, 1 if interlace else 0))
    out += chunk(b"tEXt", b"Comment\0FoddiOS test image")
    if color == 3:
        out += chunk(b"PLTE", b"".join(bytes(c) for c in palette))
        if alphas:
            out += chunk(b"tRNS", bytes(alphas))
    elif key is not None:
        out += chunk(b"tRNS", b"".join(struct.pack(">H", v) for v in key))
    out += chunk(b"IDAT", data[:cut]) + chunk(b"IDAT", b"") + chunk(b"IDAT", data[cut:])
    out += chunk(b"IEND", b"")
    write(name + ".png", out)
    write(name + ".rgba", bytes(rgba))

    if depth == 8:
        try:
            from PIL import Image
        except ImportError:
            return
        seen = Image.open(io.BytesIO(out)).convert("RGBA").tobytes()
        if seen != bytes(rgba):
            sys.exit(f"{name}: Pillow decodes this picture differently")


def png_fixtures():
    n = 0
    for color, depths in [(0, [1, 2, 4, 8, 16]), (2, [8, 16]), (3, [1, 2, 4, 8]), (4, [8, 16]), (6, [8, 16])]:
        for depth in depths:
            for interlace in [False, True]:
                n += 1
                name = f"c{color}-d{depth}" + ("-adam7" if interlace else "")
                png(name, color, depth, 19, 13, interlace, seed=n)
    png("c0-d8-key", 0, 8, 9, 7, trns="key", seed=101)
    png("c0-d2-key", 0, 2, 9, 7, trns="key", seed=102)
    png("c2-d8-key", 2, 8, 9, 7, trns="key", seed=103)
    png("c2-d16-key", 2, 16, 9, 7, trns="key", seed=104)
    png("c3-d8-alpha", 3, 8, 9, 7, trns="palette", seed=105)
    png("c3-d4-alpha-adam7", 3, 4, 9, 7, True, trns="palette", seed=106)
    # Sizes where some Adam7 passes are empty.
    png("tiny-1x1-adam7", 6, 8, 1, 1, True, seed=107)
    png("tiny-3x2-adam7", 2, 8, 3, 2, True, seed=108)
    png("tiny-1x9-adam7", 0, 1, 1, 9, True, seed=109)


def gif(name, w, h, colors, seed, **save):
    from PIL import Image
    rng = Rng(seed)
    im = Image.new("P", (w, h))
    im.putpalette([rng.next() & 0xFF for _ in range(3 * colors)])
    # Runs of colours, so LZW finds repeated strings.
    px, c = [], 0
    for _ in range(w * h):
        if rng.next() % 3 == 0:
            c = rng.next() % colors
        px.append(c)
    im.putdata(px)
    buf = io.BytesIO()
    im.save(buf, "GIF", **save)
    data = buf.getvalue()
    write(name + ".gif", data)
    seen = Image.open(io.BytesIO(data))
    seen.seek(0)
    rgba = bytearray(seen.convert("RGBA").tobytes())
    # Transparent pixels are transparent black in foddi-image.
    for i in range(0, len(rgba), 4):
        if rgba[i + 3] == 0:
            rgba[i:i + 4] = b"\0\0\0\0"
    write(name + ".rgba", bytes(rgba))


def jpeg(name, w, h, mode="RGB", **save):
    """A smooth picture (gradients, a disc and a band) saved as JPEG by
    Pillow; Pillow's own decoding is the expected picture. Decoders may
    round and upsample differently, so the test allows small errors."""
    from PIL import Image, ImageDraw
    im = Image.new("RGB", (w, h))
    im.putdata([(x * 255 // max(w - 1, 1), y * 255 // max(h - 1, 1), (x + y) * 127 // max(w + h - 2, 1))
                for y in range(h) for x in range(w)])
    d = ImageDraw.Draw(im)
    d.ellipse((w // 4, h // 4, 3 * w // 4, 3 * h // 4), fill=(240, 200, 40))
    d.rectangle((0, h // 2 - 3, w, h // 2 + 3), fill=(20, 60, 160))
    if mode != "RGB":
        im = im.convert(mode)
    buf = io.BytesIO()
    im.save(buf, "JPEG", **save)
    data = buf.getvalue()
    write(name + ".jpg", data)
    write(name + ".rgba", Image.open(io.BytesIO(data)).convert("RGBA").tobytes())


def jpeg_fixtures():
    jpeg("jpeg-444", 64, 48, quality=90, subsampling=0)
    jpeg("jpeg-420-odd", 61, 37, quality=85, subsampling=2)
    jpeg("jpeg-422", 40, 24, quality=80, subsampling=1)
    jpeg("jpeg-grey", 45, 30, mode="L", quality=90)
    jpeg("jpeg-progressive", 70, 50, quality=85, progressive=True)
    jpeg("jpeg-progressive-grey", 33, 21, mode="L", quality=85, progressive=True)
    jpeg("jpeg-optimized", 50, 40, quality=95, optimize=True, subsampling=2)
    jpeg("jpeg-restart", 64, 64, quality=85, restart_marker_blocks=3)
    jpeg("jpeg-progressive-restart", 64, 40, quality=85, progressive=True, restart_marker_blocks=2)


def gif_fixtures():
    gif("gif-2colors", 17, 11, 2, 201)
    gif("gif-16colors-interlaced", 33, 29, 16, 202, interlace=True)
    gif("gif-transparent", 20, 20, 8, 203, transparency=3)
    # Big enough that the code table fills up and is cleared.
    gif("gif-256colors-big", 300, 200, 256, 204)


if __name__ == "__main__":
    os.makedirs(OUT, exist_ok=True)
    deflate_fixtures()
    png_fixtures()
    gif_fixtures()
    jpeg_fixtures()
