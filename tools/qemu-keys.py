#!/usr/bin/env python3
"""Drives a running QEMU through its monitor socket once a marker appears in
the serial log: types keys, moves and clicks the mouse, takes screenshots.
Used by tools/qemu-test.sh (QEMU_KEYS).

Usage: qemu-keys.py <monitor-socket> <serial-log> <marker> <action>...
Actions:
  a, shift-a, ret, spc, backspace ...  a key (QEMU `sendkey` names)
  move:DX,DY      relative mouse motion (DX, DY may be negative)
  press, release  left mouse button
  dump:PATH       screenshot (PPM) to PATH
  until:TEXT      wait until TEXT appears in the serial log
  wait:SECONDS    pause
"""
import os
import socket
import sys
import time

sock_path, log_path, marker, *actions = sys.argv[1:]


def wait_for(text, seconds=60):
    deadline = time.time() + seconds
    while time.time() < deadline:
        try:
            with open(log_path, "rb") as f:
                if text.encode() in f.read():
                    return
        except FileNotFoundError:
            pass
        time.sleep(0.2)
    sys.exit(f"qemu-keys: {text!r} never appeared")


wait_for(marker)
s = socket.socket(socket.AF_UNIX)
for _ in range(50):
    try:
        s.connect(sock_path)
        break
    except OSError:
        time.sleep(0.1)


def monitor(cmd, pause=0.15):
    s.sendall(f"{cmd}\n".encode())
    time.sleep(pause)


for action in actions:
    if action.startswith("move:"):
        dx, dy = (int(v) for v in action[5:].split(","))
        # PS/2 packets carry at most 255 per axis; move in steps.
        while dx or dy:
            sx = max(-200, min(200, dx))
            sy = max(-200, min(200, dy))
            monitor(f"mouse_move {sx} {sy}", 0.05)
            dx -= sx
            dy -= sy
        time.sleep(0.2)
    elif action == "press":
        monitor("mouse_button 1", 0.3)
    elif action == "release":
        monitor("mouse_button 0", 0.3)
    elif action.startswith("dump:"):
        path = os.path.abspath(action[5:])
        if os.path.exists(path):
            os.remove(path)
        monitor(f"screendump {path}", 0.5)
        for _ in range(50):
            if os.path.exists(path) and os.path.getsize(path) > 0:
                break
            time.sleep(0.1)
    elif action.startswith("until:"):
        wait_for(action[6:].replace("_", " "))
    elif action.startswith("wait:"):
        time.sleep(float(action[5:]))
    else:
        monitor(f"sendkey {action}")
s.close()
