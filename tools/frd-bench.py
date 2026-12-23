#!/usr/bin/env python3
"""Measures a FoddiOS Remote Desktop session (ADR-0063, day 19).

Usage: tools/frd-bench.py <port> <switch file> [--link=KBIT,MS] [--size=WxH] [--verbose]

<port> is the server's port on 127.0.0.1 (a QEMU forward, or an SSH
tunnel to a real machine); <switch file> holds `test <password>`, as the
boot tests write it to FoddiOS/remote-desktop. The machine must be at its
first start (the panel that asks for a name), which gives a text field to
type into and, after the name, a window to drag.

--link=KBIT,MS puts a limited link between this client and the server: KBIT
kilobits a second in each direction and MS milliseconds of delay each
way (a small proxy in this program; no system settings are touched).

It prints one line per measure, `name: value unit`, and a Markdown table
row at the end. The client is the one of tools/frd-check.py: it decodes
every part, so its own time is in the numbers (it is Python: slower than
the real clients on large pictures).
"""
import importlib.util
import os
import queue
import socket
import struct
import sys
import threading
import time

here = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("frd_check", os.path.join(here, "frd-check.py"))
fc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fc)


class Link:
    """A TCP proxy on a free local port with a rate and a delay."""

    def __init__(self, target, kbit, ms):
        self.target, self.rate, self.delay = target, kbit * 125.0, ms / 1000.0
        self.listener = socket.socket()
        self.listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.listener.bind(("127.0.0.1", 0))
        self.listener.listen(8)
        self.port = self.listener.getsockname()[1]
        threading.Thread(target=self.accept, daemon=True).start()

    def accept(self):
        while True:
            a, _ = self.listener.accept()
            try:
                b = socket.create_connection(("127.0.0.1", self.target), timeout=30)
            except OSError:
                a.close()
                continue
            b.settimeout(None)
            for end in (a, b):
                end.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            for src, dst in ((a, b), (b, a)):
                q = queue.Queue()
                threading.Thread(target=self.read, args=(src, q), daemon=True).start()
                threading.Thread(target=self.write, args=(dst, q), daemon=True).start()

    def read(self, src, q):
        try:
            while True:
                data = src.recv(1400)
                if not data:
                    break
                q.put((time.time() + self.delay, data))
        except OSError:
            pass
        q.put((time.time() + self.delay, b""))

    def write(self, dst, q):
        # The link is free again at `free`: a piece leaves when it has
        # crossed the delay and the pieces before it have left.
        free = 0.0
        try:
            while True:
                ready, data = q.get()
                if not data:
                    break
                start = max(ready, free)
                free = start + len(data) / self.rate
                wait = free - time.time()
                if wait > 0:
                    time.sleep(wait)
                dst.sendall(data)
        except OSError:
            pass
        try:
            dst.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass


def median(values):
    return sorted(values)[len(values) // 2]


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    opts = dict(a[2:].split("=", 1) if "=" in a else (a[2:], "") for a in sys.argv[1:] if a.startswith("--"))
    if len(args) != 2:
        sys.exit(__doc__)
    port = int(args[0])
    with open(args[1], "rb") as f:
        password = f.read().strip().split(b" ", 1)[1]
    w, h = (int(v) for v in opts.get("size", "1920x1080").split("x"))
    link = "direct"
    if opts.get("link"):
        kbit, ms = (int(v) for v in opts["link"].split(","))
        port = Link(port, kbit, ms).port
        link = f"{kbit} kbit/s, {2 * ms} ms round trip"

    # Every message's bytes are counted as they arrive.
    got, last = [0], [0.0]
    plain = fc.Client.recv

    def counted(self, limit=60):
        m = plain(self, limit)
        if m is not None:
            got[0] += 6 + len(m[2])
            # A blinking caret is a few small messages twice a second:
            # they are counted, but the session is at rest with them.
            if len(m[2]) > 128:
                last[0] = time.time()
        return m

    fc.Client.recv = counted

    t0 = time.time()
    c = fc.Client(port)
    c.send(fc.CONTROL, fc.HELLO, fc.hello(b"frd-bench"))
    c.expect(fc.CONTROL, fc.WELCOME)
    fc.check(fc.signed_in(c, b"test", password)[0] == 0, "could not sign in")
    signed = time.time()
    c.send(fc.CONTROL, fc.MONITORS, fc.monitors([(0, 0, w, h, True)]))
    layout_id, screens = fc.parse_screens(c.expect(fc.CONTROL, fc.SCREENS))
    s = fc.Session(c, layout_id, screens)

    def settle(seconds):
        """Handles messages until nothing but small ones came for `seconds`."""
        start = time.time()
        while time.time() - max(last[0], start) < seconds:
            fc.check(time.time() - start < 300, "the session never came to rest")
            s.step(0.3)

    x = s.screens[0]
    s.until(lambda: x.covered == x.tiles() and x.frame is None, "the first picture", 300)
    first, first_bytes = time.time() - signed, got[0]
    print(f"link: {link}")
    print(f"sign-in: {signed - t0:.2f} s")
    print(f"first picture {w}x{h}: {first:.2f} s, {first_bytes} bytes ({first_bytes * 100 / (w * h * 4):.1f} % of the pixels' bytes)")
    settle(4)

    c.send(fc.CONTROL, fc.KEYBOARD, b"us\0\0")
    key = lambda usage, down: c.send(fc.INPUT, fc.KEY, struct.pack("<HBB", usage, down, 0))

    def answer(act):
        """Seconds and bytes from `act` to the end of the next frame."""
        settle(0.6)
        before, start, bytes0 = x.last, time.time(), got[0]
        act()
        s.until(lambda: x.last > before and x.frame is None, "a frame after input", 30)
        return time.time() - start, got[0] - bytes0

    # A letter into the name field, timed, then Backspace; twenty times.
    typed = []
    for i in range(20):
        usage = 0x04 + i % 20
        typed.append(answer(lambda: (key(usage, 1), key(usage, 0))))
        key(0x2A, 1)
        key(0x2A, 0)
    if "verbose" in opts:
        print("keys (ms, bytes): " + " ".join(f"{t * 1000:.0f},{b}" for t, b in typed))
    # The field's caret blinks, and a blink is a frame too (under 100
    # bytes): only frames large enough to hold a letter count as answers.
    typed = [(t, b) for t, b in typed if b >= 150]
    fc.check(len(typed) >= 10, f"only {len(typed)} of 20 letters were answered by a frame with a letter")
    key_ms, key_bytes = median([t for t, _ in typed]) * 1000, median([b for _, b in typed])
    worst = sorted(t for t, _ in typed)[len(typed) * 9 // 10] * 1000
    print(f"key to picture ({len(typed)} letters): {key_ms:.0f} ms median, {worst:.0f} ms at nine in ten, {key_bytes} bytes a frame")

    # The pointer, drawn by the server, in steps across the screen.
    moves = [answer(lambda i=i: s.pointer(0, 100 + 37 * i, 100 + 23 * i)) for i in range(16)]
    move_ms, move_bytes = median([t for t, _ in moves]) * 1000, median([b for _, b in moves])
    print(f"pointer step to picture: {move_ms:.0f} ms median, {move_bytes} bytes a frame")

    # A name and Enter: the desktop with its Welcome window, then a drag
    # of that window by its title bar in 30 steps of 8+6 pixels.
    for usage in (0x05, 0x08, 0x11, 0x06, 0x0B):
        key(usage, 1)
        key(usage, 0)
    settle(1)
    start, bytes0 = time.time(), got[0]
    key(0x28, 1)
    key(0x28, 0)
    settle(6)
    desk_bytes, desk_s = got[0] - bytes0, max(last[0] - start, 0)
    print(f"from the name panel to the desktop: {desk_bytes} bytes in {desk_s:.1f} s")
    # Where the display server puts the first window of 462x311: left of
    # the middle, above the taskbar's space; its title bar is 38 high.
    px, py = (w - 462) // 2 - 50, (h - 391) // 2 - 19
    s.pointer(0, px, py)
    settle(0.5)
    s.pointer(0, px, py, 1)
    settle(0.5)
    frames0, bytes0, start = x.last, got[0], time.time()
    for i in range(1, 31):
        s.pointer(0, px + 8 * i, py + 6 * i, 1)
        s.quiet(0.05)
    s.pointer(0, px + 240, py + 180, 0)
    settle(3)
    drag_s, drag_bytes, drag_frames = max(last[0] - start, 0.1), got[0] - bytes0, x.last - frames0
    copies = sum(1 for b in x.copy_frames if b)
    print(f"window drag, 30 steps, shown after {drag_s:.1f} s: {drag_frames} frames ({copies} with a copy), {drag_bytes} bytes, {drag_bytes * 8 / max(drag_s, 0.1) / 1000:.0f} kbit/s")

    # At rest: what a session costs when nothing changes.
    bytes0, frames0 = got[0], x.last
    s.quiet(20)
    print(f"at rest, 20 s: {got[0] - bytes0} bytes, {x.last - frames0} frames")
    fc.leave(c)
    print(
        f"| {link} | {first:.1f} s, {first_bytes // 1024} KiB | {key_ms:.0f} ms ({worst:.0f}), {key_bytes} B | "
        f"{move_ms:.0f} ms, {move_bytes} B | {drag_frames} frames, {drag_bytes // 1024} KiB, {drag_bytes * 8 / max(drag_s, 0.1) / 1000:.0f} kbit/s | {got[0] - bytes0} B |"
    )


if __name__ == "__main__":
    try:
        main()
    except fc.Failed as e:
        if os.environ.get("FRD_DEBUG"):
            raise
        sys.exit(f"frd-bench: FAILED: {e}")
