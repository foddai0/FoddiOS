#!/usr/bin/env python3
"""Turns on a secondary screen of a QEMU virtio GPU for headless tests.

QEMU reports screens other than the first as disconnected until a user
interface shows them. This connects to a VNC server bound to that screen
(`-vnc unix:PATH,display=gpu0,head=N`) and asks for a desktop size with
the RFB SetDesktopSize message (RFC 6143 and the ExtendedDesktopSize
extension), which QEMU forwards to the GPU as a connected monitor. The
connection then stays open so the screen stays on.

Usage: vnc-screen.py SOCKET WIDTH HEIGHT
"""
import socket
import struct
import sys
import time


def main():
    path, width, height = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
    sock = socket.socket(socket.AF_UNIX)
    for _ in range(100):
        try:
            sock.connect(path)
            break
        except OSError:
            time.sleep(0.1)
    else:
        sys.exit(f"vnc-screen: cannot connect to {path}")

    def read(n):
        data = b""
        while len(data) < n:
            chunk = sock.recv(n - len(data))
            if not chunk:
                sys.exit("vnc-screen: connection closed")
            data += chunk
        return data

    read(12)                       # ProtocolVersion
    sock.sendall(b"RFB 003.008\n")
    count = read(1)[0]
    read(count)                    # security types
    sock.sendall(b"\x01")          # None
    if struct.unpack(">I", read(4))[0] != 0:
        sys.exit("vnc-screen: security handshake failed")
    sock.sendall(b"\x01")          # ClientInit: shared
    init = read(24)                # ServerInit, then the name
    read(struct.unpack(">I", init[20:24])[0])
    # SetEncodings: the ExtendedDesktopSize pseudo-encoding (-308).
    sock.sendall(struct.pack(">BxHi", 2, 1, -308))
    # SetDesktopSize with one screen covering the whole desktop.
    sock.sendall(struct.pack(">BxHHBx", 251, width, height, 1)
                 + struct.pack(">IHHHHI", 0, 0, 0, width, height, 0))
    # Keep the screen on until QEMU exits; drain what the server sends.
    while sock.recv(65536):
        pass


if __name__ == "__main__":
    main()
