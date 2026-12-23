#!/usr/bin/env python3
"""Makes the `Music` folder of the music player's test (ADR-0110): tones of
our own as WAV, FLAC and MP3 files, with titles, a cover and a playlist.

Usage: tools/mkmusic.py FOLDER

The first songs are steady tones that tools/wavcheck.py finds again in
what QEMU's sound card played; the others are there to fill the list.
Plain Python, no libraries: the FLAC writer uses the format's second-order
fixed predictor and one Rice parameter per frame (RFC 9639).
"""
import hashlib
import math
import os
import struct
import sys
import zlib


def tone(hz, seconds, rate, level=9000):
    """A sine with a hundredth of a second of fade at both ends."""
    n, fade = int(seconds * rate), rate // 100
    return [int(level * min(1, i / fade, (n - 1 - i) / fade) * math.sin(2 * math.pi * hz * i / rate))
            for i in range(n)]


def wav(samples, rate, tags):
    info = b"INFO"
    for key, text in tags:
        text = text.encode() + b"\0"
        info += key.encode() + struct.pack("<I", len(text)) + text + b"\0" * (len(text) & 1)
    data = struct.pack(f"<{len(samples)}h", *samples)
    body = b"WAVEfmt " + struct.pack("<IHHIIHH", 16, 1, 1, rate, rate * 2, 2, 16)
    body += b"LIST" + struct.pack("<I", len(info)) + info
    body += b"data" + struct.pack("<I", len(data)) + data
    return b"RIFF" + struct.pack("<I", len(body)) + body


def crc(data, poly, bits):
    top, mask, table = 1 << (bits - 1), (1 << bits) - 1, []
    for b in range(256):
        c = b << (bits - 8)
        for _ in range(8):
            c = (c << 1 ^ poly if c & top else c << 1) & mask
        table.append(c)
    c = 0
    for b in data:
        c = (c << 8 ^ table[(c >> (bits - 8)) ^ b]) & mask
    return c


def flac(samples, rate, tags, cover):
    """One channel, 16 bits, frames of 4096 samples."""
    size = 4096
    code = {44100: 9, 48000: 10}[rate]
    frames = []
    for number, at in enumerate(range(0, len(samples), size)):
        x = samples[at:at + size]
        head = bytes([0xFF, 0xF8, 7 << 4 | code, 4 << 1])
        # The frame's number, written like a UTF-8 character.
        head += chr(number).encode()
        head += struct.pack(">H", len(x) - 1)
        head += bytes([crc(head, 0x07, 8)])
        rest = [x[i] - 2 * x[i - 1] + x[i - 2] for i in range(2, len(x))]
        folded = [r << 1 if r >= 0 else (-r << 1) - 1 for r in rest]
        k = min(14, max(0, int(sum(folded) / max(1, len(folded))).bit_length() - 1))
        bits = ["0" + f"{8 + 2:06b}" + "0"]
        bits += [f"{v & 0xFFFF:016b}" for v in x[:2]]
        bits.append("00" + "0000" + f"{k:04b}")
        for v in folded:
            bits.append("0" * (v >> k) + "1" + (f"{v & (1 << k) - 1:0{k}b}" if k else ""))
        bits = "".join(bits)
        bits += "0" * (-len(bits) % 8)
        frame = head + int(bits, 2).to_bytes(len(bits) // 8, "big")
        frames.append(frame + struct.pack(">H", crc(frame, 0x8005, 16)))
    raw = struct.pack(f"<{len(samples)}h", *samples)
    info = struct.pack(">HH", size, size) + b"\0" * 6
    info += (rate << 44 | 0 << 41 | 15 << 36 | len(samples)).to_bytes(8, "big")
    info += hashlib.md5(raw).digest()
    lines = [f"{k}={v}".encode() for k, v in tags]
    text = struct.pack("<I", 7) + b"FoddiOS" + struct.pack("<I", len(lines))
    text += b"".join(struct.pack("<I", len(t)) + t for t in lines)
    kind = b"image/png"
    picture = struct.pack(">II", 3, len(kind)) + kind + struct.pack(">IIIIII", 0, 128, 128, 24, 0, len(cover))
    picture += cover
    out = b"fLaC"
    blocks = [(0, info), (4, text), (6, picture)]
    for i, (tag, body) in enumerate(blocks):
        last = 0x80 if i == len(blocks) - 1 else 0
        out += bytes([last | tag]) + len(body).to_bytes(3, "big") + body
    return out + b"".join(frames)


def mp3(seconds, tags):
    """A tone of 1000 Hz, 48 kHz, one channel, 128 kbit/s: with these numbers
    it is the same frequency line at the same size in every frame, which the
    format's plain table for groups of four can say."""
    def put(*fields):
        return "".join(f"{value:0{width}b}" for value, width in fields)

    line = put(*[(15, 4)] * 6, (7, 4), (0, 1))
    bits = put((0xFFFB94C0, 32), (0, 18))
    # For each half: the length, no pairs, the gain, nothing else, and the
    # plain table.
    bits += put((len(line), 12), (0, 9), (202, 8), (0, 29), (1, 1)) * 2 + line * 2
    frame = int(bits + "0" * (-len(bits) % 8), 2).to_bytes((len(bits) + 7) // 8, "big")
    parts = b""
    for key, text in tags:
        text = b"\3" + text.encode()
        parts += key.encode() + struct.pack(">IH", len(text), 0) + text
    n = len(parts)
    size = bytes([n >> 21 & 127, n >> 14 & 127, n >> 7 & 127, n & 127])
    return b"ID3\3\0\0" + size + parts + frame.ljust(384, b"\0") * int(seconds * 48000 / 1152)


def png(size):
    """The cover: a night sky, a moon and the sea."""
    rows = b""
    for y in range(size):
        rows += b"\0"
        for x in range(size):
            u, v = x / size, y / size
            r, g, b = 18 + 40 * v, 30 + 90 * v, 80 + 110 * v
            if math.hypot(u - 0.68, v - 0.3) < 0.13:
                r, g, b = 240, 236, 214
            if v > 0.66 + 0.03 * math.sin(u * 15):
                r, g, b = 10, 40 + 60 * (1 - v), 90 + 60 * (1 - v)
            rows += bytes([int(r), int(g), int(b)])

    def chunk(tag, body):
        return struct.pack(">I", len(body)) + tag + body + struct.pack(">I", zlib.crc32(tag + body))

    head = struct.pack(">IIBBBBB", size, size, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b"")


def main():
    out = sys.argv[1]
    os.makedirs(os.path.join(out, "Sere"), exist_ok=True)

    def put(name, data):
        with open(os.path.join(out, name), "wb") as f:
            f.write(data)

    put("alba.flac", flac(tone(440, 60, 44100), 44100, [
        ("TITLE", "Alba sul molo"), ("ARTIST", "Prova Marina"), ("ALBUM", "Toni di prova"),
    ], png(128)))
    put("Sere/faro.wav", wav(tone(660, 40, 48000), 48000, [
        ("INAM", "Il faro e la città"), ("IART", "Prova Marina"), ("IPRD", "Toni di prova")]))
    put("Sere/vento.wav", wav(tone(880, 40, 22050), 22050, [
        ("INAM", "Vento di maestrale"), ("IART", "Prova Terra")]))
    put("onda.mp3", mp3(40, [
        ("TIT2", "Onda lunga"), ("TPE1", "Prova Marina"), ("TALB", "Toni di prova")]))
    others = ["Barche", "Pioggia leggera", "Mattina presto", "Corsa in salita", "Quiete", "Ritorno a casa"]
    for i, title in enumerate(others):
        put(f"tono{i + 1}.wav", wav(tone(300 + 40 * i, 3 + i, 8000), 8000, [
            ("INAM", title), ("IART", ["Prova Terra", "Prova Bosco"][i % 2])]))
    put("Serata.m3u8", "#EXTM3U\n#EXTINF:40,Vento\nSere/vento.wav\nSere\\faro.wav\n".encode())


main()
