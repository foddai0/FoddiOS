#!/usr/bin/env python3
"""Types keys into a running QEMU through its monitor socket once a marker
appears in the serial log. Used by tools/qemu-test.sh (QEMU_KEYS).

Usage: qemu-keys.py <monitor-socket> <serial-log> <marker> <key>...
Keys use QEMU `sendkey` names (a, b, shift-a, ret, spc, backspace...).
"""
import socket
import sys
import time

sock_path, log_path, marker, *keys = sys.argv[1:]

deadline = time.time() + 60
while time.time() < deadline:
    try:
        with open(log_path, "rb") as f:
            if marker.encode() in f.read():
                break
    except FileNotFoundError:
        pass
    time.sleep(0.2)
else:
    sys.exit(f"marker {marker!r} never appeared")

s = socket.socket(socket.AF_UNIX)
for _ in range(50):
    try:
        s.connect(sock_path)
        break
    except OSError:
        time.sleep(0.1)
for key in keys:
    s.sendall(f"sendkey {key}\n".encode())
    time.sleep(0.15)
s.close()
