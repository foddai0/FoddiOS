#!/usr/bin/env python3
"""A FoddiOS Remote Desktop client for the boot tests.

Written from docs/abi/frd.md alone, in another language than the server
and sharing no code with it, so that a mistake in the Rust protocol crate
does not hide itself by being on both sides.

Waits for remoted in the serial log, then through the QEMU port forward on
127.0.0.1:`port`:

- a connection that starts with something else than HELLO is refused;
- the certificate has the fingerprint remoted logged;
- a wrong password is refused, the right one accepted (the test account
  whose password the Makefile made up for this run, read from
  `switch-file`);
- the administrator signs in with the password the web panel's check set
  (`FODDIOS_TEST_PASSWORD`, also made up for the run), and after five
  wrong passwords sign-in pauses for everybody;
- PING is answered, a message of an unknown kind is skipped;
- three monitors with a gap and negative coordinates become three screens
  that touch, and each arrives whole and is acknowledged;
- the pointer moved to the third screen changes that screen;
- without acknowledgements at most two frames of a screen arrive;
- keys and typed text reach the welcome screen, which greets the name;
- the Welcome window is dragged by its title bar from the first screen to
  the third, and across the third: the moves arrive as copy parts with
  few bytes, and the pictures built from them equal the ones the server
  sends whole afterwards;
- a new monitor list during the session gives a new layout, five times
  (a monitor removed, added, another resolution, one window, another
  primary), and the window on the removed screen comes back;
- clipboard text from FoddiOS (copied in the Calculator, opened with the
  keyboard) to the client and from the client to FoddiOS, where it does
  not stay after the session;
- a second sign-in with another layout;
- a client that takes lossy parts gets the wallpaper's tiles lossy first
  (decoded here from the protocol document, in floating point), far
  smaller and close to the exact picture, then each once more without
  loss, and its screen ends equal to the server's record;
- with the web panel's port in FRD_PANEL_PORT: the panel shows the
  address, the fingerprint and who is connected, its Disconnect button
  ends the session, and its switch turns the server off (the port is
  closed, the firewall rule gone) and on again with the same
  fingerprint, without a restart;
- with a command in FRD_APP_CHECK (tools/frd-app-check.sh): a second
  machine's Remote app connects and works this one's desktop;
- with FRD_SERVER_MODE set (the `server` boot entry, only log, port and
  switch file as arguments): the desktop, parked while nobody is
  connected, comes to a remote session twice, and keys typed at the
  machine do not reach it;
- a connection that does not sign in gives way to the next one, and
  FRD_FUZZ_SECONDS (default 20) of random and damaged messages, before
  and after sign-in, leave the server running and usable;
- the headless client (`clients/headless`, named by the environment
  variable FRD_HEADLESS) receives three screens equal to the server's
  record and refuses a server with another fingerprint.

The screens are saved as `<out-prefix>-<n>.ppm`.

Usage: frd-check.py <serial-log> <port> <switch-file> <out-prefix> [<line to wait for first>]
"""
import hashlib
import http.client
import math
import os
import random
import re
import socket
import ssl
import struct
import sys
import subprocess
import time
import zlib

CONTROL, INPUT, CLIPBOARD = 0, 1, 3
OFFER, REQUEST, DATA = 1, 2, 3
PIECE = 1008
SCREEN = 16
HELLO, WELCOME, SIGN_IN, SIGNED_IN, MONITORS, SCREENS, PING, PONG, BYE = range(1, 10)
KEY, TEXT, POINTER, WHEEL, RELEASE_ALL = range(1, 6)
KEYBOARD = 10
FRAME, PART, DONE, ACK = range(1, 5)
RAW, FILL, PALETTE, COMPRESSED, COPY, LOSSY = 0, 1, 2, 3, 4, 5
LOSSY_TILES = 16  # the feature bit
FEATURES = 7 | 32  # palette tiles, compressed tiles, copies, clipboard text
TILE = 64


class Failed(Exception):
    pass


def check(ok, what):
    if not ok:
        raise Failed(what)


def wait_log(log, pattern, limit=240):
    end = time.time() + limit
    while time.time() < end:
        try:
            with open(log, "rb") as f:
                m = re.search(pattern, f.read())
                if m:
                    return m
        except FileNotFoundError:
            pass
        time.sleep(0.5)
    raise Failed(f"the serial log never showed {pattern!r}")


class Client:
    def __init__(self, port):
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        ctx.check_hostname = False
        ctx.verify_mode = ssl.CERT_NONE
        ctx.minimum_version = ssl.TLSVersion.TLSv1_3
        raw = socket.create_connection(("127.0.0.1", port), timeout=60)
        # As the real clients do: a key or a pointer step leaves at once.
        raw.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.tls = ctx.wrap_socket(raw)
        self.fingerprint = hashlib.sha256(self.tls.getpeercert(binary_form=True)).hexdigest()
        self.buf = b""

    def send(self, channel, kind, body=b""):
        self.tls.sendall(struct.pack("<BBI", kind, channel, len(body)) + body)

    def recv(self, limit=60):
        """The next message as (channel, kind, body); None when the server closed."""
        self.tls.settimeout(limit)
        while True:
            if len(self.buf) >= 6:
                kind, channel, length = struct.unpack_from("<BBI", self.buf)
                check(length <= 1 << 20, f"message of {length} bytes")
                if len(self.buf) >= 6 + length:
                    body = self.buf[6 : 6 + length]
                    self.buf = self.buf[6 + length :]
                    return channel, kind, body
            try:
                data = self.tls.recv(65536)
            except (ConnectionResetError, ssl.SSLError):
                # An SSL error here is the connection ending without a close alert.
                return None
            if not data:
                return None
            self.buf += data

    def expect(self, channel, kind, limit=60):
        """Waits for a message, answering pings and skipping pictures on the way."""
        end = time.time() + limit
        while time.time() < end:
            try:
                m = self.recv(max(0.1, end - time.time()))
            except socket.timeout:
                break
            check(m is not None, f"closed while waiting for message {kind} on channel {channel}")
            if m[0] == CONTROL and m[1] == PING:
                self.send(CONTROL, PONG, m[2])
                continue
            if m[0] == CONTROL and m[1] == BYE and kind != BYE:
                raise Failed(f"the server said goodbye: {m[2]!r}")
            if (m[0], m[1]) == (channel, kind):
                return m[2]
        raise Failed(f"no message {kind} on channel {channel}")

    def close(self):
        try:
            self.tls.close()
        except OSError:
            pass


def hello(name=b"frd-check", features=FEATURES):
    return b"FRD0" + struct.pack("<HIB", 0, features, len(name)) + name


def sign_in(user, password):
    return struct.pack("<B", len(user)) + user + struct.pack("<H", len(password)) + password


def monitors(mons):
    body = struct.pack("<B3x", len(mons))
    for x, y, w, h, primary in mons:
        body += struct.pack("<iiHHHH8x", x, y, w, h, 100, 1 if primary else 0)
    return body


def parse_screens(body):
    count, layout_id = struct.unpack_from("<BB2x", body)
    check(len(body) == 4 + 16 * count, "SCREENS has the wrong size")
    out = []
    for i in range(count):
        monitor, x, y, w, h = struct.unpack_from("<B3xiiHH", body, 4 + 16 * i)
        out.append((monitor, x, y, w, h))
    return layout_id, out


def unpalette(data):
    check(len(data) >= 1 and 2 <= data[0] <= 16, "palette of a wrong size")
    count = data[0]
    check(len(data) >= 1 + 4 * count, "palette cut short")
    colours = [data[1 + 4 * i : 5 + 4 * i] for i in range(count)]
    out = bytearray()
    i = 1 + 4 * count
    while i < len(data):
        index, run = data[i] >> 4, (data[i] & 15) + 1
        i += 1
        if run == 16:
            check(i + 2 <= len(data), "run cut short")
            run = 16 + struct.unpack_from("<H", data, i)[0]
            i += 2
        check(index < count, "colour outside the palette")
        out += colours[index] * run
    return bytes(out)


# ITU-T T.81 annex K: the example quantization tables (K.1, K.2) in row
# order, and the example Huffman tables (K.3 to K.6) as the number of codes
# of each length followed by the values in code order.
K1 = [16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56,
      14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113, 92,
      49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99]
K2 = [17, 18, 24, 47, 18, 21, 26, 66, 24, 26, 56, 99, 47, 66, 99, 99]
K2 = [K2[(i // 8) * 4 + i % 8] if i % 8 < 4 and i < 32 else 99 for i in range(64)]
K3 = ([0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0], list(range(12)))
K4 = ([0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0], list(range(12)))
K5 = ([0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 125], list(bytes.fromhex(
    "01020300041105122131410613516107227114328191a1082342b1c11552d1f02433627282090a161718191a25262728292a3435363738393a"
    "434445464748494a535455565758595a636465666768696a737475767778797a838485868788898a92939495969798999aa2a3a4a5a6a7a8a9aa"
    "b2b3b4b5b6b7b8b9bac2c3c4c5c6c7c8c9cad2d3d4d5d6d7d8d9dae1e2e3e4e5e6e7e8e9eaf1f2f3f4f5f6f7f8f9fa")))
K6 = ([0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 119], list(bytes.fromhex(
    "0001020311040521310612415107617113223281081442 91a1b1c109233352f0156272d10a162434e125f11718191a262728292a35363738393a"
    "434445464748494a535455565758595a636465666768696a737475767778797a82838485868788898a92939495969798999aa2a3a4a5a6a7a8a9aa"
    "b2b3b4b5b6b7b8b9bac2c3c4c5c6c7c8c9cad2d3d4d5d6d7d8d9dae2e3e4e5e6e7e8e9eaf2f3f4f5f6f7f8f9fa".replace(" ", ""))))


def zigzag():
    """The order of T.81 figure A.6, walked along the diagonals."""
    order = []
    for d in range(15):
        cells = [(d - x, x) for x in range(8) if 0 <= d - x < 8]
        if d % 2:
            cells.reverse()
        order += [y * 8 + x for y, x in cells]
    return order


ZIGZAG = zigzag()


def unlossy(data, w, h):
    """Decodes a lossy part (docs/abi/frd.md) to rows of B, G, R, 0 bytes."""
    check(len(data) > 2 and data[0] > 0 and data[1] == 0, "a lossy part without its two first bytes")
    scale = data[0]
    bits = "".join(f"{b:08b}" for b in data[2:])
    pos = 0

    def take(n):
        nonlocal pos
        check(pos + n <= len(bits), "a lossy part ends early")
        v = int(bits[pos : pos + n], 2) if n else 0
        pos += n
        return v

    def value(table):
        counts, values = table
        code = first = index = 0
        for count in counts:
            code = code << 1 | take(1)
            if code - first < count:
                return values[index + code - first]
            index += count
            first = (first + count) << 1
        raise Failed("a code no table of a lossy part has")

    def extend(size):
        v = take(size)
        return v - (1 << size) + 1 if size and v < 1 << (size - 1) else v

    def block(dc, ac, quant, last):
        f = [0] * 64
        last[0] += extend(value(dc))
        f[0] = last[0] * quant[0]
        k = 1
        while k < 64:
            symbol = value(ac)
            run, size = symbol >> 4, symbol & 15
            if size == 0:
                if run != 15:
                    check(run == 0, "a run without a value in a lossy part")
                    break
                k += 16
                continue
            k += run
            check(k < 64, "a lossy block with more than 64 values")
            f[ZIGZAG[k]] = extend(size) * quant[ZIGZAG[k]]
            k += 1
        out = [0.0] * 64
        for y in range(8):
            for x in range(8):
                total = 0.0
                for v in range(8):
                    for u in range(8):
                        if f[v * 8 + u]:
                            total += C[u] * C[v] * f[v * 8 + u] * COSINE[x][u] * COSINE[y][v]
                out[y * 8 + x] = min(255, max(0, round(total / 4 + 128)))
        return out

    qy = [min(255, max(1, (q * scale + 50) // 100)) for q in K1]
    qc = [min(255, max(1, (q * scale + 50) // 100)) for q in K2]
    pw, ph = (w + 15) // 16 * 16, (h + 15) // 16 * 16
    luma = [0] * (pw * ph)
    cb = [0] * (pw * ph // 4)
    cr = [0] * (pw * ph // 4)
    last = [[0], [0], [0]]

    def put(plane, stride, x, y, samples):
        for r in range(8):
            plane[(y + r) * stride + x : (y + r) * stride + x + 8] = samples[r * 8 : r * 8 + 8]

    for my in range(0, ph, 16):
        for mx in range(0, pw, 16):
            for dx, dy in ((0, 0), (8, 0), (0, 8), (8, 8)):
                put(luma, pw, mx + dx, my + dy, block(K3, K5, qy, last[0]))
            put(cb, pw // 2, mx // 2, my // 2, block(K4, K6, qc, last[1]))
            put(cr, pw // 2, mx // 2, my // 2, block(K4, K6, qc, last[2]))
    check(len(bits) - pos < 8 and "0" not in bits[pos:], "a lossy part does not end with its fill")
    out = bytearray(w * h * 4)
    clamp = lambda v: min(255, max(0, round(v)))
    for y in range(h):
        for x in range(w):
            l = luma[y * pw + x]
            b, r = cb[y // 2 * (pw // 2) + x // 2] - 128, cr[y // 2 * (pw // 2) + x // 2] - 128
            at = (y * w + x) * 4
            out[at] = clamp(l + 1.772 * b)
            out[at + 1] = clamp(l - 0.344136 * b - 0.714136 * r)
            out[at + 2] = clamp(l + 1.402 * r)
    return bytes(out)


C = [1 / math.sqrt(2)] + [1.0] * 7
COSINE = [[math.cos((2 * x + 1) * u * math.pi / 16) for u in range(8)] for x in range(8)]


class Screen:
    def __init__(self, w, h):
        # Tiles shown from a lossy part and not yet sent again whole
        # without loss; bytes of the lossy parts and of what replaced them.
        self.lossy = set()
        self.lossy_bytes = 0
        self.exact_bytes = 0
        self.lossy_px = {}
        self.lossy_errors = []
        # The parts since the caller last emptied this: (encoding, x, y, w, h).
        self.recent = []
        self.w, self.h = w, h
        self.pixels = bytearray(w * h * 4)
        self.covered = set()
        self.frame = None
        self.parts = 0
        self.last = 0
        self.changed = []
        # The screen's DEFLATE stream, read by zlib: another implementation
        # than the server's compressor.
        self.stream = zlib.decompressobj(-15)
        self.kinds = {}
        self.bytes = 0
        # What the screen showed before the frame now arriving (kept when
        # the frame has a copy part), and bytes of the frames with one.
        self.before = None
        self.copy_frames = []
        # Bytes of the other parts that lie inside the copied rectangle.
        self.copied = None
        self.inside = []
        # How far each copy moved its rectangle, in pixels (|dx| + |dy|).
        self.moved = []

    def tiles(self):
        return {(tx, ty) for ty in range(0, self.h, TILE) for tx in range(0, self.w, TILE)}

    def part(self, body):
        check(self.frame is not None, "PART outside a frame")
        check(len(body) >= 12, "PART too short")
        enc, x, y, w, h = struct.unpack_from("<B3xHHHH", body)
        data = body[12:]
        self.recent.append((enc, x, y, w, h))
        check(w > 0 and h > 0 and x + w <= self.w and y + h <= self.h, f"part {x},{y} {w}x{h} outside the screen")
        if enc == RAW:
            check(x // TILE == (x + w - 1) // TILE and y // TILE == (y + h - 1) // TILE, "raw part crosses tiles")
            check(len(data) == w * h * 4, "raw part has the wrong size")
            check(all(data[i] == 0 for i in range(3, len(data), 4)), "fourth byte of a pixel is not 0")
            for r in range(h):
                at = ((y + r) * self.w + x) * 4
                self.pixels[at : at + w * 4] = data[r * w * 4 : (r + 1) * w * 4]
        elif enc == FILL:
            check(len(data) == 4 and data[3] == 0, "fill part is not one pixel")
            row = data * w
            for r in range(h):
                at = ((y + r) * self.w + x) * 4
                self.pixels[at : at + w * 4] = row
        elif enc in (PALETTE, COMPRESSED):
            check(x // TILE == (x + w - 1) // TILE and y // TILE == (y + h - 1) // TILE, "packed part crosses tiles")
            if enc == COMPRESSED:
                check(data[-4:] == b"\0\0\xff\xff", "compressed part does not end with an empty stored block")
                pixels = self.stream.decompress(data)
                check(not self.stream.eof, "the stream of a screen ended")
            else:
                pixels = unpalette(data)
            check(len(pixels) == w * h * 4, f"part of {len(pixels)} bytes for {w}x{h} pixels")
            check(all(pixels[i] == 0 for i in range(3, len(pixels), 4)), "fourth byte of a pixel is not 0")
            for r in range(h):
                at = ((y + r) * self.w + x) * 4
                self.pixels[at : at + w * 4] = pixels[r * w * 4 : (r + 1) * w * 4]
        elif enc == LOSSY:
            check(x // TILE == (x + w - 1) // TILE and y // TILE == (y + h - 1) // TILE, "lossy part crosses tiles")
            pixels = unlossy(data, w, h)
            for r in range(h):
                at = ((y + r) * self.w + x) * 4
                self.pixels[at : at + w * 4] = pixels[r * w * 4 : (r + 1) * w * 4]
            self.lossy.add((x - x % TILE, y - y % TILE))
            self.lossy_px[(x - x % TILE, y - y % TILE)] = (x, y, w, h, pixels)
            self.lossy_bytes += len(data)
        elif enc == COPY:
            check(len(data) == 4, "copy part without a place")
            fx, fy = struct.unpack("<HH", data)
            check(fx + w <= self.w and fy + h <= self.h, f"copy from {fx},{fy} {w}x{h} outside the screen")
            check((fx, fy) != (x, y), "copy onto itself")
            check(self.parts == 0, "a copy part after other parts of its frame")
            self.before = bytes(self.pixels)
            for r in range(h):
                at = ((y + r) * self.w + x) * 4
                src = ((fy + r) * self.w + fx) * 4
                self.pixels[at : at + w * 4] = self.before[src : src + w * 4]
            self.copy_frames.append(0)
            self.moved.append(abs(x - fx) + abs(y - fy))
            self.copied = (x + 8, y + 8, x + w - 8, y + h - 8)
            self.inside.append(0)
        else:
            raise Failed(f"encoding {enc} is not known")
        tile = (x - x % TILE, y - y % TILE)
        whole = (w, h) == (min(TILE, self.w - tile[0]), min(TILE, self.h - tile[1]))
        if enc in (RAW, FILL, PALETTE, COMPRESSED) and tile in self.lossy and whole:
            self.lossy.discard(tile)
            # How far the lossy picture was from the exact one that
            # replaces it (levels per colour value, on average).
            lx, ly, lw, lh, was = self.lossy_px.pop(tile)
            total = 0
            for r in range(lh):
                at = ((ly + r) * self.w + lx) * 4
                total += sum(abs(p - q) for p, q in zip(was[r * lw * 4 : (r + 1) * lw * 4], self.pixels[at : at + lw * 4]))
            self.lossy_errors.append(total / (lw * lh * 3))
            self.exact_bytes += len(data)
        self.kinds[enc] = self.kinds.get(enc, 0) + 1
        self.bytes += len(body) + 6
        if self.before is not None:
            self.copy_frames[-1] += len(body) + 6
            a = self.copied
            if enc != COPY and x >= a[0] and y >= a[1] and x + w <= a[2] and y + h <= a[3]:
                self.inside[-1] += len(body) + 6
        self.parts += 1
        self.changed.append((x, y, w, h))
        for ty in range(y - y % TILE, y + h, TILE):
            for tx in range(x - x % TILE, x + w, TILE):
                # Tiles count as covered when a part holds them whole (edge tiles are smaller).
                if x <= tx and y <= ty and x + w >= min(tx + TILE, self.w) and y + h >= min(ty + TILE, self.h):
                    self.covered.add((tx, ty))

    def grey(self):
        """How many pixels are the neutral dark grey of a window (the wallpaper is brown)."""
        p = self.pixels
        return sum(
            1
            for i in range(0, len(p), 4)
            if 25 < p[i] < 70 and abs(p[i] - p[i + 1]) < 6 and abs(p[i + 1] - p[i + 2]) < 6
        )

    def colours(self):
        return len({bytes(self.pixels[i : i + 3]) for i in range(0, len(self.pixels), 4 * 7)})

    def save(self, path):
        rgb = bytearray(self.w * self.h * 3)
        rgb[0::3] = self.pixels[2::4]
        rgb[1::3] = self.pixels[1::4]
        rgb[2::3] = self.pixels[0::4]
        with open(path, "wb") as f:
            f.write(b"P6\n%d %d\n255\n" % (self.w, self.h) + rgb)


class Session:
    """Receives pictures for a layout and keeps count of frames."""

    def __init__(self, client, layout_id, screens):
        self.c = client
        self.layout_id = layout_id
        self.screens = [Screen(w, h) for _, _, _, w, h in screens]
        self.ack = True
        self.unacked = [[] for _ in screens]
        self.clips = []

    def step(self, limit):
        """Handles one message; False on a timeout."""
        try:
            m = self.c.recv(limit)
        except socket.timeout:
            return False
        check(m is not None, "the server closed the connection")
        return self.handle(m)

    def handle(self, m):
        channel, kind, body = m
        if channel == CONTROL:
            if kind == PING:
                self.c.send(CONTROL, PONG, body)
            elif kind == BYE:
                raise Failed(f"the server said goodbye: {body!r}")
            return True
        if channel == CLIPBOARD:
            self.clips.append((kind, body))
            return True
        check(SCREEN <= channel < SCREEN + len(self.screens), f"message on channel {channel}")
        n = channel - SCREEN
        s = self.screens[n]
        if kind == FRAME:
            layout_id, frame = struct.unpack("<B3xI", body)
            check(layout_id == self.layout_id, f"frame of layout {layout_id}, expected {self.layout_id}")
            check(s.frame is None, "FRAME inside a frame")
            check(frame == s.last + 1 or s.last == 0, f"frame {frame} after {s.last}")
            s.frame, s.parts = frame, 0
            self.unacked[n].append(frame)
            check(len(self.unacked[n]) <= 2, f"{len(self.unacked[n])} frames of screen {n} without acknowledgement")
        elif kind == PART:
            s.part(body)
        elif kind == DONE:
            frame, parts = struct.unpack("<II", body)
            check(frame == s.frame and parts == s.parts, "DONE does not match its frame")
            s.last, s.frame, s.before = frame, None, None
            if self.ack:
                self.acknowledge(n)
        return True

    def acknowledge(self, n):
        s = self.screens[n]
        if self.unacked[n] and s.frame is None:
            self.c.send(SCREEN + n, ACK, struct.pack("<II", s.last, 5))
            self.unacked[n] = []

    def until(self, done, what, limit=120):
        end = time.time() + limit
        while not done():
            check(time.time() < end, f"timed out: {what}")
            self.step(1)

    def clip(self, kind, limit=30):
        """Waits for a clipboard message of `kind`; others are dropped."""
        end = time.time() + limit
        while True:
            while self.clips:
                k, body = self.clips.pop(0)
                if k == kind:
                    return body
            check(time.time() < end, f"timed out: clipboard message {kind}")
            self.step(1)

    def quiet(self, seconds):
        """Handles messages until nothing arrives for a while."""
        end = time.time() + seconds
        while time.time() < end:
            self.step(0.3)

    def pointer(self, n, x, y, buttons=0):
        self.c.send(INPUT, POINTER, struct.pack("<BBHH6x", n, buttons, x, y))


def seen(log, pattern):
    """How often the serial log shows `pattern` so far."""
    with open(log, "rb") as f:
        return len(re.findall(pattern, f.read()))


def more(log, pattern, before, what, limit=30):
    """Waits until the serial log shows `pattern` more often than `before`."""
    end = time.time() + limit
    while seen(log, pattern) <= before:
        check(time.time() < end, what)
        time.sleep(0.3)


LOCKED = rb"shell: locked when a remote session ended"
LET_IN = rb"shell: desktop unlocked for the account that left it"


def desktop_locks(log, port, password):
    """The desktop locks when a session ends and opens again for the same
    account, which has just given its password."""
    more(log, LOCKED, 0, "the desktop did not lock when the session ended")
    locked, let_in = seen(log, LOCKED), seen(log, LET_IN)
    c = connect_when_free(port)
    c.send(CONTROL, HELLO, hello())
    c.expect(CONTROL, WELCOME)
    check(signed_in(c, b"test", password)[0] == 0, "could not sign in to a locked desktop")
    c.send(CONTROL, MONITORS, monitors([(0, 0, 800, 600, True)]))
    layout_id, screens = parse_screens(c.expect(CONTROL, SCREENS))
    s = Session(c, layout_id, screens)
    more(log, LET_IN, let_in, "the account that left the desktop was not let in again")
    s.until(lambda: all(x.covered == x.tiles() and x.frame is None for x in s.screens), "the unlocked desktop whole", 120)
    leave(c)
    more(log, LOCKED, locked, "the desktop did not lock again")
    print("frd-check: the desktop locks when a session ends and opens for the account that left it")


def refused(port):
    c = Client(port)
    c.send(INPUT, POINTER, struct.pack("<BBHH6x", 0, 0, 10, 10))
    body = c.expect(CONTROL, BYE, 30)
    check(body[0] == 1, "an early input message was not called a protocol error")
    check(c.recv(30) is None, "the connection stayed open after BYE")
    c.close()
    c = Client(port)
    c.send(CONTROL, HELLO, b"NOPE" + hello()[4:])
    check(c.expect(CONTROL, BYE, 30)[0] == 1, "a wrong HELLO was not called a protocol error")
    check(c.recv(30) is None, "the connection stayed open after BYE")
    c.close()


def gone(c):
    """Waits until the server closed the connection: it serves one client at a time."""
    end = time.time() + 30
    while c.recv(30) is not None:
        check(time.time() < end, "the server kept the connection")
    c.close()


def leave(c):
    c.send(CONTROL, BYE, bytes([0, 0]))
    gone(c)


def signed_in(c, user, password):
    c.send(CONTROL, SIGN_IN, sign_in(user, password))
    return struct.unpack("<BHB", c.expect(CONTROL, SIGNED_IN, 120))


def connect_when_free(port, tries=10):
    """A new client once the server has let the last session go: until
    then it refuses the connection ("busy") and the handshake fails."""
    for k in range(tries):
        try:
            return Client(port)
        except (ssl.SSLError, ConnectionError):
            if k == tries - 1:
                raise
            time.sleep(3)


def lossy_at_rest(s, x):
    """Waits until every lossy tile has followed without loss and no
    more parts come for a desktop at rest."""
    end = time.time() + 90
    while True:
        parts = sum(x.kinds.values())
        x.recent.clear()
        s.quiet(2)
        late = list(x.recent)
        if not x.lossy and x.frame is None and parts == sum(x.kinds.values()):
            return
        if time.time() >= end:
            # Where the last parts were says what on the desktop keeps changing.
            where = "none in the last 2 s"
            if late:
                left, top = min(p[1] for p in late), min(p[2] for p in late)
                right, bottom = max(p[1] + p[3] for p in late), max(p[2] + p[4] for p in late)
                where = f"{len(late)} parts in the last 2 s inside {left},{top} to {right},{bottom}"
            check(False, f"{len(x.lossy)} tiles stayed lossy, or parts kept coming for a desktop at rest ({where})")


def lossy_tiles(log, port, password):
    """A client that takes lossy parts: the wallpaper arrives lossy and
    small, then again without loss, and ends equal to the server's record."""
    c = connect_when_free(port)
    c.send(CONTROL, HELLO, hello(features=FEATURES | LOSSY_TILES))
    features = struct.unpack_from("<HIBB", c.expect(CONTROL, WELCOME))[1]
    check(features == FEATURES | LOSSY_TILES, f"the server did not agree to lossy parts (features {features})")
    check(signed_in(c, b"test", password)[0] == 0, "could not sign in for the lossy check")
    # The first picture can come while the desktop still changes for the
    # session (the lock screen opening, windows finding the new screen):
    # a tile that changed between its lossy and its exact form says
    # nothing about the lossy picture. Once the desktop is at rest, the
    # same layout again brings a whole new picture of a still desktop,
    # and that one is measured.
    for attempt in ("first", "measured"):
        c.send(CONTROL, MONITORS, monitors([(0, 0, 800, 600, True)]))
        layout_id, screens = parse_screens(c.expect(CONTROL, SCREENS))
        s = Session(c, layout_id, screens)
        x = s.screens[0]
        s.until(lambda: x.covered == x.tiles() and x.frame is None, f"the screen whole, partly lossy ({attempt})", 120)
        check(x.kinds.get(LOSSY, 0) > 0, f"no tile of the wallpaper came lossy ({attempt})")
        lossy_at_rest(s, x)
    lossy_parts, exact = x.kinds[LOSSY], len(x.lossy_errors)
    check(exact >= 8, f"only {exact} tiles went from lossy to exact")
    # A tile may have changed between its lossy and its exact form, so
    # the middle one counts: close to the exact picture, and far smaller.
    error = sorted(x.lossy_errors)[exact // 2]
    check(error < 4, f"the lossy tiles were {error:.1f} levels from the exact ones")
    lossy_bytes, exact_bytes = x.lossy_bytes // lossy_parts, x.exact_bytes // exact
    check(lossy_bytes * 3 < exact_bytes, f"a lossy part has {lossy_bytes} bytes on average, an exact tile {exact_bytes}")
    c.send(CONTROL, BYE, bytes([0, 0]))
    gone(c)
    with open(log, "rb") as f:
        text = f.read()
    theirs = re.findall(rb"remoted: test: screen 0 ended as ([0-9a-f]{8})", text)
    check(theirs and int(theirs[-1], 16) == zlib.adler32(bytes(x.pixels)), "after the lossy tiles the screen is not the server's record")
    print(
        f"frd-check: {lossy_parts} lossy parts of {lossy_bytes} bytes on average (error {error:.1f}), "
        f"{exact} tiles then without loss in {exact_bytes} bytes on average; the screen ended exact"
    )


def fuzz_server(log, port, password, seconds):
    """Day 18: the server must outlast anything a client sends. First a
    connection that says HELLO and then nothing: after a few seconds it
    gives way to the next one instead of keeping the only place. Then
    `seconds` of connections that send random and damaged messages before
    HELLO, before signing in and in a session. At the end the server
    program is still the same one and a client signs in as usual."""
    idle = connect_when_free(port)
    idle.send(CONTROL, HELLO, hello(b"idle"))
    idle.expect(CONTROL, WELCOME)
    time.sleep(7)
    c = connect_when_free(port, tries=3)
    c.send(CONTROL, HELLO, hello())
    c.expect(CONTROL, WELCOME)
    wait_log(log, rb"remoted: 10\.0\.2\.2: not signed in, gives way to 10\.0\.2\.2", 20)
    check(idle.recv(20) is None, "the idle connection was kept beside the new one")
    idle.close()
    leave(c)
    print("frd-check: a connection that does not sign in gives way to the next one")

    rng = random.Random(int(os.environ.get("FRD_FUZZ_SEED", "1")))
    noise = lambda n: bytes(rng.randrange(256) for _ in range(n))
    # Valid bodies to damage: (channel, kind, body).
    valid = [
        (CONTROL, MONITORS, monitors([(0, 0, 800, 600, True), (800, 0, 800, 600, False)])),
        (CONTROL, KEYBOARD, b"it\0\0"),
        (CONTROL, PING, struct.pack("<Q", 1)),
        (CONTROL, HELLO, hello()),
        (INPUT, KEY, struct.pack("<HBB", 4, 1, 0)),
        (INPUT, POINTER, struct.pack("<BBHH6x", 0, 0, 10, 10)),
        (INPUT, TEXT, "così".encode()),
        (CLIPBOARD, OFFER, struct.pack("<II", 7, 1)),
        (CLIPBOARD, 2, struct.pack("<II", 7, 1)),
        (CLIPBOARD, 3, struct.pack("<IIII", 7, 1, 5, 0) + b"hello"),
        (SCREEN, 4, struct.pack("<II", 1, 0)),
    ]
    end = time.time() + seconds
    connections = messages = 0
    while time.time() < end:
        try:
            c = connect_when_free(port, tries=20)
            stage = rng.randrange(3)
            if stage >= 1:
                c.send(CONTROL, HELLO, hello(b"fuzz"))
                c.expect(CONTROL, WELCOME)
            if stage == 2:
                check(signed_in(c, b"test", password)[0] == 0, "could not sign in for the fuzz run")
                c.send(CONTROL, MONITORS, monitors([(0, 0, 640, 480, True)]))
                c.expect(CONTROL, SCREENS)
            for _ in range(rng.randrange(1, 40)):
                how = rng.randrange(6)
                channel, kind, body = rng.choice(valid)
                if how == 0:
                    # Any channel and kind, except a sign-in: wrong passwords
                    # would pause sign-in for the checks that follow.
                    channel, kind, body = rng.randrange(256), rng.randrange(256), noise(rng.randrange(300))
                    if (channel, kind) == (CONTROL, SIGN_IN):
                        kind = PING
                elif how == 1 and body:
                    body = bytearray(body)
                    body[rng.randrange(len(body))] ^= 1 << rng.randrange(8)
                elif how == 2:
                    body = body[: rng.randrange(len(body) + 1)] + noise(rng.randrange(4))
                elif how == 3:
                    # A length far beyond what follows.
                    c.tls.sendall(struct.pack("<BBI", kind, channel, rng.choice([4097, 65536, 1 << 31, 0xFFFFFFFF])) + noise(8))
                    messages += 1
                    continue
                elif how == 4:
                    c.tls.sendall(noise(rng.randrange(1, 64)))
                    messages += 1
                    continue
                c.send(channel, kind, bytes(body))
                messages += 1
            # What the server answers, a goodbye included, is not looked at.
            c.tls.settimeout(0.3)
            try:
                while c.tls.recv(65536):
                    pass
            except (OSError, ssl.SSLError):
                pass
            c.close()
        except (OSError, ssl.SSLError, Failed):
            pass
        connections += 1
    with open(log, "rb") as f:
        text = f.read()
    check(len(re.findall(rb"init: started remoted \(pid", text)) == 1, "the server program was started again")
    check(not re.search(rb"\[kernel\] process \d+ \(remoted\)", text), "the server program ended")
    c = connect_when_free(port, tries=20)
    c.send(CONTROL, HELLO, hello())
    c.expect(CONTROL, WELCOME)
    result = signed_in(c, b"test", password)
    check(result[0] == 0, f"after the fuzz run sign-in answers {result}")
    c.send(CONTROL, MONITORS, monitors([(0, 0, 640, 480, True)]))
    layout_id, screens = parse_screens(c.expect(CONTROL, SCREENS))
    s = Session(c, layout_id, screens)
    x = s.screens[0]
    s.until(lambda: x.covered == x.tiles() and x.frame is None, "a whole screen after the fuzz run", 120)
    leave(c)
    print(f"frd-check: {messages} random and damaged messages on {connections} connections; the server went on")


class Panel:
    """The web panel, signed in as the administrator."""

    def __init__(self, port, password):
        self.port = port
        self.headers = {
            "Content-Type": "application/x-www-form-urlencoded",
            "Origin": f"http://127.0.0.1:{port}",
            "Host": f"127.0.0.1:{port}",
        }
        r, _ = self.request("POST", "/login", f"password={password}")
        self.headers["Cookie"] = (r.getheader("Set-Cookie") or "").split(";")[0]
        check(self.headers["Cookie"] != "", "the web panel did not let the administrator in")

    def request(self, method, path, body=None):
        # A connection for each request: the panel closes idle ones.
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=90)
        conn.request(method, path, body, self.headers)
        r = conn.getresponse()
        data = r.read()
        conn.close()
        return r, data

    def page(self):
        return self.request("GET", "/")[1].decode(errors="replace")

    def remote(self, body):
        r, _ = self.request("POST", "/remote", body)
        check(r.status == 303, f"the web panel answered {r.status} to '{body}'")


def grouped(fingerprint):
    return " ".join(fingerprint[i:i + 4] for i in range(0, 64, 4))


def panel_disconnects(log, port, panel, password, fingerprint):
    """The panel shows the session and its Disconnect button ends it."""
    page = panel.page()
    check("10.0.2.15:5791" in page, "the web panel does not show where to connect")
    check(grouped(fingerprint) in page, "the web panel does not show the fingerprint")
    check('name="disconnect"' not in page, "the web panel offers to disconnect nobody")
    c = connect_when_free(port)
    c.send(CONTROL, HELLO, hello(b"<b>study</b>"))
    c.expect(CONTROL, WELCOME)
    # Not shown before the sign-in: anybody can send a name.
    check("study" not in panel.page(), "the web panel shows a client that has not signed in")
    check(signed_in(c, b"test", password)[0] == 0, "could not sign in for the panel's check")
    c.send(CONTROL, MONITORS, monitors([(0, 0, 640, 480, True)]))
    c.expect(CONTROL, SCREENS)
    page = panel.page()
    check("&lt;b&gt;study&lt;/b&gt; · test · 10.0.2.2" in page, "the web panel does not show who is connected")
    check("<b>study" not in page, "the web panel shows the client's name as HTML")
    panel.remote("disconnect=now")
    body = c.expect(CONTROL, BYE, 30)
    check(body[0] == 0, f"the goodbye after Disconnect has reason {body[0]}")
    gone(c)
    wait_log(log, rb"remoted: 10\.0\.2\.2: disconnected by an administrator", 30)
    end = time.time() + 15
    while 'name="disconnect"' in panel.page():
        check(time.time() < end, "the web panel still shows the session that was ended")
        time.sleep(0.5)
    print("frd-check: the web panel shows who is connected and its Disconnect button ends the session")


def panel_switch(log, port, panel, fingerprint):
    """The panel's switch turns the server off and on without a restart."""
    panel.remote("remote=off")
    wait_log(log, rb"remoted: switched off, not listening any more", 30)
    wait_log(log, rb"netd: firewall: closed TCP port 5791", 30)
    try:
        Client(port)
        raise Failed("the server still answers after it was switched off")
    except (ssl.SSLError, OSError):
        pass
    page = panel.page()
    check(grouped(fingerprint) not in page and 'value="on"' in page, "the web panel does not show remote desktop as off")
    panel.remote("remote=on")
    end = time.time() + 30
    while True:
        with open(log, "rb") as f:
            if len(re.findall(rb"remoted: ready at ", f.read())) >= 2:
                break
        check(time.time() < end, "the server did not start again after it was switched on")
        time.sleep(0.5)
    c = connect_when_free(port)
    check(c.fingerprint == fingerprint, "the server has another certificate after off and on")
    c.send(CONTROL, HELLO, hello())
    c.expect(CONTROL, WELCOME)
    leave(c)
    check(grouped(fingerprint) in panel.page(), "the web panel does not show remote desktop as on again")
    print("frd-check: the web panel's switch turns remote desktop off and on without a restart")


def administrator(log, port, password):
    """The machine's administrator signs in; then wrong passwords pause sign-in."""
    c = connect_when_free(port)
    c.send(CONTROL, HELLO, hello())
    c.expect(CONTROL, WELCOME)
    check(signed_in(c, b"admin", password + b"x")[0] == 1, "a wrong administrator password was not refused")
    check(signed_in(c, b"admin", password)[0] == 0, "the administrator could not sign in")
    # The desktop is as the account `test` left it, so it stays locked for
    # this one: the lock screen opens with Enter (the test image has no
    # password).
    stays = rb"shell: the desktop stays locked for another account"
    kept, opened, let_in = seen(log, stays), seen(log, rb"shell: signed in as"), seen(log, LET_IN)
    locked = seen(log, LOCKED)
    c.send(CONTROL, MONITORS, monitors([(0, 0, 800, 600, True)]))
    layout_id, screens = parse_screens(c.expect(CONTROL, SCREENS))
    s = Session(c, layout_id, screens)
    s.until(lambda: all(x.covered == x.tiles() and x.frame is None for x in s.screens), "the lock screen whole", 120)
    more(log, stays, kept, "another account found the desktop open")
    check(seen(log, LET_IN) == let_in, "the desktop opened by itself for another account")
    for _ in range(2):
        c.send(INPUT, KEY, struct.pack("<HBB", 0x28, 1, 0))
        c.send(INPUT, KEY, struct.pack("<HBB", 0x28, 0, 0))
        s.quiet(1)
    more(log, rb"shell: signed in as", opened, "the lock screen did not open with Enter")
    leave(c)
    more(log, LOCKED, locked, "the desktop did not lock after the administrator's session")
    print("frd-check: another account finds the desktop locked and opens it at the lock screen")
    print("frd-check: the administrator signed in")

    c = Client(port)
    c.send(CONTROL, HELLO, hello())
    c.expect(CONTROL, WELCOME)
    for _ in range(4):
        check(signed_in(c, b"admin", b"guess")[0] == 1, "a guess was not refused")
    result, wait, _ = signed_in(c, b"admin", b"guess")
    check(result == 2 and 0 < wait <= 60, f"after five guesses: result {result}, wait {wait}")
    check(c.expect(CONTROL, BYE, 30)[0] == 1, "no goodbye after the fifth refusal")
    gone(c)
    # The pause holds for a new connection and for the right password too.
    c = Client(port)
    c.send(CONTROL, HELLO, hello())
    c.expect(CONTROL, WELCOME)
    result, wait, _ = signed_in(c, b"admin", password)
    check(result == 2 and 0 < wait <= 60, f"during the pause: result {result}, wait {wait}")
    c.close()
    print("frd-check: five wrong passwords pause sign-in for everybody")


THREE = [(-800, 0, 800, 600, False), (0, 0, 800, 600, True), (900, 0, 800, 600, False)]


def new_layout(c, old, session):
    """Waits for the answer to a monitor list sent during a session; frames
    of the old layout that were on their way are still drawn."""
    while True:
        m = c.recv(60)
        check(m is not None, "closed while waiting for the new layout")
        if m[0] == CONTROL and m[1] == SCREENS:
            layout_id, screens = parse_screens(m[2])
            break
        session.ack = False
        session.handle(m)
    check(layout_id == (old + 1) % 256, f"layout {layout_id} after {old}")
    return layout_id, screens


def disconnections(log):
    """How many connections the server has closed so far."""
    with open(log, "rb") as f:
        return f.read().count(b"remoted: 10.0.2.2: disconnected (")


def check_headless(log, port, program, password, fingerprint, prefix):
    """Runs the headless client (another implementation of the client side,
    built on the shared client core) with three monitors and compares its
    pictures with the server's record of what it sent."""
    # The moving wallpaper keeps frames coming, so the client often
    # leaves while one is on its way: try a few times.
    for attempt in range(8):
        with open(log, "rb") as f:
            start = len(f.read())
        r = subprocess.run(
            [program, f"127.0.0.1:{port}", fingerprint, "test", f"{prefix}-headless"],
            env={**os.environ, "FRD_PASSWORD": password.decode()},
            capture_output=True,
            text=True,
            timeout=300,
        )
        sys.stdout.write(r.stdout)
        check(r.returncode == 0, f"the headless client failed: {r.stderr.strip()}")
        mine = [int(x, 16) for x in re.findall(r"screen \d+ 800x600 adler32 ([0-9a-f]{8})", r.stdout)]
        check(len(mine) == 3, "the headless client did not print three screens")
        end = time.time() + 20
        while True:
            with open(log, "rb") as f:
                tail = f.read()[start:]
            theirs = [int(x, 16) for x in re.findall(rb"remoted: test: screen \d ended as ([0-9a-f]{8})", tail)]
            if len(theirs) == 3 or b"remoted: test: a frame was on its way" in tail:
                break
            check(time.time() < end, "the server did not log the screens it sent to the headless client")
            time.sleep(0.5)
        if len(theirs) == 3:
            check(mine == theirs, f"the headless client's screens are not the server's: {mine} {theirs}")
            print("frd-check: the headless client's three screens equal the server's, pixel for pixel")
            # The server logs the end of the connection a little after
            # the screens: only then is it free for the next client, and
            # only then can the next closed connection be told from
            # this one.
            end = time.time() + 30
            while True:
                with open(log, "rb") as f:
                    tail = f.read()[start:]
                last = tail.rfind(b"remoted: test: screen 2 ended as")
                if tail.find(b"remoted: 10.0.2.2: disconnected (", last) >= 0:
                    break
                check(time.time() < end, "the server did not close the headless client's connection")
                time.sleep(0.3)
            # A wrong fingerprint must stop it before sign-in.
            closed = disconnections(log)
            r = subprocess.run(
                [program, f"127.0.0.1:{port}", "00" * 32, "test", f"{prefix}-headless"],
                env={**os.environ, "FRD_PASSWORD": password.decode()},
                capture_output=True,
                text=True,
                timeout=60,
            )
            check(r.returncode != 0 and "fingerprint" in r.stderr, "the headless client accepted another fingerprint")
            print("frd-check: the headless client refuses a server with another fingerprint")
            # The server takes one client at a time: wait until it has
            # noticed that this one is gone.
            end = time.time() + 30
            while disconnections(log) == closed:
                check(time.time() < end, "the server did not notice that the headless client left")
                time.sleep(0.3)
            return
        # The server was sending a frame when the client left: once more.
        time.sleep(2)
    raise Failed("the headless client never left between frames")


def run(log, port, switch, prefix, first):
    if first:
        wait_log(log, re.escape(first.encode()))
    fingerprint = wait_log(log, rb"remoted: fingerprint ([0-9a-f]{64})").group(1).decode()
    wait_log(log, rb"remoted: ready at ")
    with open(switch, "rb") as f:
        password = f.read().strip().split(b" ", 1)[1]

    refused(port)
    print("frd-check: connections that do not start with HELLO are refused")

    c = Client(port)
    check(c.fingerprint == fingerprint, "the certificate is not the one remoted logged")
    c.send(CONTROL, HELLO, hello())
    version, features, auth, name_len = struct.unpack_from("<HIBB", c.expect(CONTROL, WELCOME))
    check((version, auth) == (0, 1), f"WELCOME says version {version}, sign-in {auth}")
    check(features & ~FEATURES == 0, "the server announced features the client does not have")
    check(features == FEATURES, f"the server has features {features}, expected palette and compressed tiles")
    c.send(CONTROL, SIGN_IN, sign_in(b"test", b"not the password"))
    check(c.expect(CONTROL, SIGNED_IN)[0] == 1, "a wrong password was not refused")
    c.send(CONTROL, SIGN_IN, sign_in(b"nobody", password))
    check(c.expect(CONTROL, SIGNED_IN)[0] == 1, "a wrong name was not refused")
    c.send(CONTROL, SIGN_IN, sign_in(b"test", password))
    result, _, max_screens = struct.unpack("<BHB", c.expect(CONTROL, SIGNED_IN))
    check(result == 0 and max_screens >= 3, f"sign-in result {result}, {max_screens} screens")
    print("frd-check: signed in after two refusals")

    c.send(CONTROL, PING, struct.pack("<Q", 0x1122334455667788))
    check(c.expect(CONTROL, PONG) == struct.pack("<Q", 0x1122334455667788), "PONG with another token")
    c.send(CONTROL, 200, b"from a later version")

    # The primary monitor in the middle, one on its left, and one on the
    # right after a gap of 100 pixels, which the server must close.
    c.send(CONTROL, MONITORS, monitors(THREE))
    layout_id, screens = parse_screens(c.expect(CONTROL, SCREENS))
    check(
        screens == [(1, 800, 0, 800, 600), (0, 0, 0, 800, 600), (2, 1600, 0, 800, 600)],
        f"unexpected screens {screens}",
    )
    s = Session(c, layout_id, screens)
    s.until(lambda: all(x.covered == x.tiles() and x.frame is None for x in s.screens), "the three screens whole")
    check(s.screens[0].colours() >= 20, "the primary screen is not a desktop")
    print(f"frd-check: three screens received whole ({s.screens[0].colours()} colours on the first)")
    first = sum(x.bytes for x in s.screens)
    raw = sum(x.w * x.h * 4 for x in s.screens)
    check(first * 10 < raw, f"the first pictures took {first} bytes, more than a tenth of {raw}")

    s.quiet(2)
    for x in s.screens:
        x.changed.clear()
    s.pointer(2, 400, 300)
    near = lambda: any(x < 420 and x + w > 380 and y < 330 and y + h > 280 for x, y, w, h in s.screens[2].changed)
    s.until(near, "the pointer on the third screen", 60)
    print("frd-check: the pointer moved to the third screen and was drawn there")

    # No acknowledgements: after two frames the server must wait.
    s.quiet(1)
    s.ack = False
    before = s.screens[2].last
    for i in range(12):
        s.pointer(2, 100 + 40 * i, 100 + 20 * i)
        s.quiet(0.4)
    got = s.screens[2].last - before
    check(got == 2, f"{got} frames arrived without acknowledgement, expected 2")
    s.ack = True
    for n in range(len(s.screens)):
        s.acknowledge(n)
    s.until(lambda: s.screens[2].last > before + 2, "a frame after the acknowledgement", 60)
    print("frd-check: two frames without acknowledgement, the rest after it")

    # A name for the welcome screen: Shift+F, R, D by key position on a US
    # keyboard, a letter no key of it has as text, then Enter.
    c.send(CONTROL, KEYBOARD, b"us\0\0")
    shown = s.screens[0].last
    key = lambda usage, down: c.send(INPUT, KEY, struct.pack("<HBB", usage, down, 0))
    key(0xE1, 1)
    key(0x09, 1)
    key(0x09, 0)
    key(0xE1, 0)
    for usage in (0x15, 0x07):
        key(usage, 1)
        key(usage, 0)
    c.send(INPUT, TEXT, "è".encode())
    s.quiet(1)
    key(0x28, 1)
    key(0x28, 0)
    end = time.time() + 60
    while not re.search("shell: name 'Frdè' language en".encode(), open(log, "rb").read()):
        check(time.time() < end, "the welcome screen did not get the name typed")
        s.quiet(0.5)
    # The steps after the name, skipped with Escape: the password, Claude.
    for page in ("Password", "Claude"):
        end = time.time() + 60
        while f"shell: setup page {page}".encode() not in open(log, "rb").read():
            check(time.time() < end, f"the setup did not get to the page {page}")
            s.quiet(0.5)
        shown = s.screens[0].last
        key(0x29, 1)
        key(0x29, 0)
    # The desktop replaces the welcome window on the first screen.
    s.until(lambda: s.screens[0].last > shown, "a new picture of the first screen after the setup", 60)
    s.quiet(5)
    print("frd-check: keys and text typed a name into the welcome screen")

    # Drag the Welcome window by its title bar from the first screen to the
    # third: press, move in steps (a client reports the pointer per screen),
    # release.
    before = (s.screens[0].grey(), s.screens[2].grey())
    check(before[0] > 50000 and before[1] < 5000, f"no window on the first screen to drag: {before}")
    s.pointer(0, 200, 84)
    s.quiet(0.5)
    s.pointer(0, 200, 84, 1)
    s.quiet(0.5)
    for i in range(1, 9):
        s.pointer(0, 200 + 70 * i, 84 + 10 * i, 1)
        s.quiet(0.2)
    for i in range(0, 8):
        s.pointer(2, 30 + 40 * i, 170 + 5 * i, 1)
        s.quiet(0.2)
    s.pointer(2, 310, 205, 0)
    s.quiet(4)
    after = (s.screens[0].grey(), s.screens[2].grey())
    check(after[1] > 50000 and after[0] < before[0] // 2, f"the window did not move to the third screen: {before} -> {after}")
    print("frd-check: the Welcome window was dragged from the first screen to the third")

    # Now across the third screen, where every step can be a copy.
    s.pointer(2, 310, 205, 1)
    s.quiet(0.5)
    for i in range(1, 25):
        s.pointer(2, 310 + 6 * i, 205 + 8 * i, 1)
        s.quiet(0.15)
    s.pointer(2, 454, 397, 0)
    s.quiet(4)
    copies = [b for x in s.screens for b in x.copy_frames]
    # 24 steps; a slow machine joins some of them into one frame.
    check(len(copies) >= 16, f"only {len(copies)} frames with a copy part while dragging")
    # A copy must leave next to nothing to send inside the moved window;
    # its shadow and what it uncovers still travel as tiles.
    inside = sorted(b for x in s.screens for b in x.inside)
    typical, within = sorted(copies)[len(copies) // 2], inside[len(inside) // 2]
    check(within < 2000, f"{within} bytes of tiles inside a copied window in a typical frame")
    # What a copy frame still sends is the strip the window uncovered and its
    # shadow's edges, so it grows with how far the frame moved the window. A
    # machine that joins two pointer steps into one frame sends one frame of
    # twice the distance, so the bound is per pixel moved: one 6+8 pixel step
    # used to be held under 40000 bytes, about 2860 bytes a pixel.
    moved = [m for x in s.screens for m in x.moved]
    per_pixel = sorted(b / max(m, 1) for b, m in zip(copies, moved))[len(copies) // 2]
    check(per_pixel < 2860, f"a frame with a copy typically takes {per_pixel:.0f} bytes a pixel moved ({typical} bytes a frame)")
    check(typical < 120000, f"a frame with a copy typically takes {typical} bytes")
    print(
        f"frd-check: {len(copies)} moves arrived as copies, typically {typical} bytes a frame, "
        f"{per_pixel:.0f} a pixel moved, {within} inside the window"
    )

    for n, x in enumerate(s.screens):
        x.save(f"{prefix}-{n}.ppm")
    kinds = {k: sum(x.kinds.get(k, 0) for x in s.screens) for k in (RAW, FILL, PALETTE, COMPRESSED)}
    check(kinds[FILL] and kinds[PALETTE] and kinds[COMPRESSED], f"not every kind of part was used: {kinds}")
    print(
        f"frd-check: parts: {kinds[FILL]} one colour, {kinds[PALETTE]} palette, {kinds[COMPRESSED]} compressed, "
        f"{kinds[RAW]} raw; first pictures {first} bytes for {raw} of pixels"
    )

    # Text copied in FoddiOS: the Calculator is opened from the Start menu
    # with the keyboard, works out 12+30 and copies the result; the
    # server offers it, and the text comes when asked for. A request for
    # an offer that does not exist is ignored.
    def tap(usage, *held):
        for m in held:
            key(m, 1)
        key(usage, 1)
        key(usage, 0)
        for m in held:
            key(m, 0)

    def logged(pattern, what, limit=90):
        s.until(lambda: re.search(pattern, open(log, "rb").read()), what, limit)

    s.clips.clear()
    tap(0x29, 0xE0)
    logged(rb"shell: Ctrl\+Escape, start menu", "the Start menu after Ctrl+Esc")
    s.quiet(2)
    for usage in (0x06, 0x04, 0x0F, 0x06):
        tap(usage)
        s.quiet(0.3)
    s.quiet(1)
    tap(0x28)
    logged(rb"calculator: ready", "the Calculator opened from the Start menu")
    s.quiet(3)
    for usage, held in ((0x1E, ()), (0x1F, ()), (0x2E, (0xE1,)), (0x20, ()), (0x27, ()), (0x28, ())):
        tap(usage, *held)
        s.quiet(0.3)
    logged(rb"calculator: result 42", "the Calculator's result")
    tap(0x06, 0xE0)
    logged(rb"calculator: copied 42", "the Calculator copying its result")
    serial, formats = struct.unpack("<II", s.clip(OFFER))
    check(formats == 1, f"the offer of FoddiOS's text has formats {formats}")
    c.send(CLIPBOARD, REQUEST, struct.pack("<II", serial + 1, 1))
    c.send(CLIPBOARD, REQUEST, struct.pack("<II", serial, 1))
    body = s.clip(DATA)
    check(struct.unpack_from("<IIII", body) == (serial, 1, 2, 0) and body[16:] == b"42", f"unexpected clipboard text {body!r}")
    print("frd-check: a result copied in FoddiOS's Calculator arrived as clipboard text")

    # Text copied on the client: offered, asked for at once, sent in
    # pieces, and what FoddiOS's clipboard got is what was sent.
    copied = ("Copied on the client: perché, 字\n" * 90).encode()
    check(len(copied) > 2 * PIECE, "the test text fits two pieces")
    c.send(CLIPBOARD, OFFER, struct.pack("<II", 1, 1))
    check(s.clip(REQUEST) == struct.pack("<II", 1, 1), "the server did not ask for the offered text")
    for at in range(0, len(copied), PIECE):
        c.send(CLIPBOARD, DATA, struct.pack("<IIII", 1, 1, len(copied), at) + copied[at : at + PIECE])
    theirs = int(wait_log(log, rb"remoted: test: clipboard from the client ([0-9a-f]{8})", 30).group(1), 16)
    check(theirs == zlib.adler32(copied), "FoddiOS's clipboard did not get the text the client sent")
    # FoddiOS's own change is not offered back.
    s.quiet(1)
    check(not any(k == OFFER for k, _ in s.clips), "the client's own text was offered back to it")
    print(f"frd-check: {len(copied)} bytes of clipboard text went to FoddiOS")

    # Two other monitors, as when the client's window moves.
    s.quiet(1)
    c.send(CONTROL, MONITORS, monitors([(0, 0, 1024, 768, True), (1024, 0, 640, 480, False)]))
    layout_id, screens = new_layout(c, layout_id, s)
    built = [zlib.adler32(bytes(x.pixels)) for x in s.screens]
    # Before the old screens went, the server logged what it believes this
    # client showed: the parts, copies included, must have built the same.
    for n, mine in enumerate(built):
        theirs = int(wait_log(log, rb"remoted: test: screen %d sent as ([0-9a-f]{8})" % n, 20).group(1), 16)
        check(mine == theirs, f"screen {n} here is not what the server sent ({mine:08x}, {theirs:08x})")
    print("frd-check: the pictures built from the parts are the ones the server sent")
    check(screens == [(0, 0, 0, 1024, 768), (1, 1024, 0, 640, 480)], f"unexpected screens {screens}")
    s = Session(c, layout_id, screens)
    s.until(lambda: all(x.covered == x.tiles() and x.frame is None for x in s.screens), "the two new screens whole")
    print("frd-check: new layout with two screens received whole")
    # The Welcome window was on the screen that went: it is on the main
    # screen now, and this machine's own screens show nothing of it.
    wait_log(log, rb"display: this machine's screens are locked during the remote session", 20)
    wait_log(log, rb"display: window '[^']*' brought back to the main screen at ", 20)
    check(s.screens[0].grey() > 50000, "the window of the removed screen is not on the main screen")
    print("frd-check: the window on the removed screen came back to the main screen")

    # Four more changes in the same session: a monitor added below the
    # first, another resolution for the second, one window of another
    # size instead of the monitors, and two monitors with the primary on
    # the right.
    changes = [
        (
            "a monitor added",
            [(0, 0, 1024, 768, True), (1024, 0, 640, 480, False), (0, 768, 800, 600, False)],
            [(0, 0, 0, 1024, 768), (1, 1024, 0, 640, 480), (2, 0, 768, 800, 600)],
        ),
        (
            "another resolution",
            [(0, 0, 1024, 768, True), (1024, 0, 800, 600, False), (0, 768, 800, 600, False)],
            [(0, 0, 0, 1024, 768), (1, 1024, 0, 800, 600), (2, 0, 768, 800, 600)],
        ),
        ("one window resized", [(0, 0, 1000, 700, True)], [(0, 0, 0, 1000, 700)]),
        (
            "the primary monitor on the right",
            [(0, 0, 800, 600, False), (800, 0, 800, 600, True)],
            [(1, 800, 0, 800, 600), (0, 0, 0, 800, 600)],
        ),
    ]
    for what, mons, expected in changes:
        s.quiet(1)
        c.send(CONTROL, MONITORS, monitors(mons))
        layout_id, screens = new_layout(c, layout_id, s)
        check(screens == expected, f"{what}: unexpected screens {screens}")
        s = Session(c, layout_id, screens)
        s.until(lambda: all(x.covered == x.tiles() and x.frame is None for x in s.screens), f"{what}: the screens whole", 120)
        # The pointer follows to the last screen of each layout.
        last = len(screens) - 1
        s.pointer(last, 50, 50)
    print("frd-check: five layout changes in one session, each received whole")

    leave(c)

    # Back with another layout: one small monitor.
    c = connect_when_free(port)
    c.send(CONTROL, HELLO, hello())
    c.expect(CONTROL, WELCOME)
    check(signed_in(c, b"test", password)[0] == 0, "could not sign in again")
    c.send(CONTROL, MONITORS, monitors([(0, 0, 640, 480, True)]))
    layout_id, screens = parse_screens(c.expect(CONTROL, SCREENS))
    check(screens == [(0, 0, 0, 640, 480)], f"unexpected screens after coming back {screens}")
    s = Session(c, layout_id, screens)
    s.until(lambda: all(x.covered == x.tiles() and x.frame is None for x in s.screens), "the screen whole after coming back", 120)
    # The text that came from the first session's client went with that
    # session: this one is told that the clipboard holds no text.
    serial, formats = struct.unpack("<II", s.clip(OFFER))
    check(formats == 0, f"text of the session before is still offered (formats {formats})")
    print("frd-check: the client's clipboard text did not stay after its session")
    print("frd-check: signed in again with another layout")
    leave(c)

    desktop_locks(log, port, password)

    lossy_tiles(log, port, password)

    headless = os.environ.get("FRD_HEADLESS")
    if headless:
        check_headless(log, port, headless, password, fingerprint, prefix)

    # FoddiOS's own client, in a second machine (tools/frd-app-check.sh).
    app = os.environ.get("FRD_APP_CHECK")
    if app:
        done = subprocess.run(app, shell=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=420)
        sys.stdout.write(done.stdout.decode(errors="replace"))
        check(done.returncode == 0, "the Remote app's check failed")

    fuzz_server(log, port, password, float(os.environ.get("FRD_FUZZ_SECONDS", "20")))

    admin = os.environ.get("FODDIOS_TEST_PASSWORD")
    web = os.environ.get("FRD_PANEL_PORT")
    panel = Panel(int(web), admin) if admin and web else None
    if panel:
        panel_disconnects(log, port, panel, password, fingerprint)
    if admin:
        administrator(log, port, admin.encode())
    if panel:
        panel_switch(log, port, panel, fingerprint)
    print("frd-check: done")


def server_mode(log, port, switch):
    """A server (the `server` boot entry): its own screen shows the console
    and takes no part in the desktop, which a remote session still gets.
    The test types x, y, z on the machine's keyboard while the session's
    welcome screen waits for a name: they must not arrive."""
    wait_log(log, rb"display: the desktop is on a parked screen")
    wait_log(log, rb"remoted: ready at ")
    with open(switch, "rb") as f:
        password = f.read().strip().split(b" ", 1)[1]
    names = []
    for visit in range(2):
        c = connect_when_free(port)
        c.send(CONTROL, HELLO, hello())
        c.expect(CONTROL, WELCOME)
        check(signed_in(c, b"test", password)[0] == 0, "could not sign in to the server")
        c.send(CONTROL, MONITORS, monitors([(0, 0, 1024, 768, True)]))
        layout_id, screens = parse_screens(c.expect(CONTROL, SCREENS))
        check(screens == [(0, 0, 0, 1024, 768)], f"unexpected screens {screens}")
        s = Session(c, layout_id, screens)
        x = s.screens[0]
        s.until(lambda: x.covered == x.tiles() and x.frame is None, "the server's desktop whole", 120)
        # The wallpaper has thousands of colours, the console a few dozen.
        check(x.colours() > 1000, f"the picture has {x.colours()} colours: not the desktop")
        if visit == 0:
            wait_log(log, rb"display: the desktop goes from its parked screen to the remote session", 20)
            # Time for the keys typed at the machine, then the name.
            s.quiet(8)
            c.send(CONTROL, KEYBOARD, b"us\0\0")
            for usage, held in ((0x16, 1), (0x08, 0), (0x15, 0), (0x19, 0), (0x08, 0), (0x15, 0), (0x28, 0)):
                if held:
                    c.send(INPUT, KEY, struct.pack("<HBB", 0xE1, 1, 0))
                c.send(INPUT, KEY, struct.pack("<HBB", usage, 1, 0))
                c.send(INPUT, KEY, struct.pack("<HBB", usage, 0, 0))
                if held:
                    c.send(INPUT, KEY, struct.pack("<HBB", 0xE1, 0, 0))
                s.quiet(0.3)
            end = time.time() + 60
            while not names:
                names = re.findall(rb"shell: name '([^']*)' language", open(log, "rb").read())
                check(time.time() < end, "the welcome screen of the server's desktop did not get a name")
                s.quiet(0.5)
            check(names[0] == b"Server", f"the name is {names[0]!r}: keys of the machine reached the desktop")
            # The setup pages after the name (the password, Claude) are
            # skipped with Escape, each once it is shown.
            end, skipped = time.time() + 180, 0
            while not seen(log, rb"shell: desktop ready"):
                check(time.time() < end, "the server's desktop did not get through the setup")
                if seen(log, rb"shell: setup page (Password|Claude)") > skipped:
                    skipped += 1
                    c.send(INPUT, KEY, struct.pack("<HBB", 0x29, 1, 0))
                    c.send(INPUT, KEY, struct.pack("<HBB", 0x29, 0, 0))
                s.quiet(0.5)
        leave(c)
        wait_log(log, rb"display: remote screens gone, the desktop waits on its parked screen", 30)
    more(log, LOCKED, 1, "the server's desktop did not lock after each session")
    check(seen(log, LET_IN) == 1, "the server's desktop did not open for the account that left it")
    check(not re.search(rb"display: this machine's screens are locked", open(log, "rb").read()), "the console was replaced by the padlock")
    print("frd-check: a server's desktop came to a remote session twice; its own screen and keyboard took no part")


def main():
    if os.environ.get("FRD_SERVER_MODE"):
        try:
            server_mode(sys.argv[1], int(sys.argv[2]), sys.argv[3])
        except Failed as e:
            print(f"frd-check: FAILED: {e}")
            sys.exit(1)
        return
    if len(sys.argv) < 5:
        sys.exit(__doc__)
    log, port, switch, prefix = sys.argv[1], int(sys.argv[2]), sys.argv[3], sys.argv[4]
    first = sys.argv[5] if len(sys.argv) > 5 else None
    try:
        run(log, port, switch, prefix, first)
    except Failed as e:
        print(f"frd-check: FAILED: {e}")
        sys.exit(1)


if __name__ == "__main__":
    main()
