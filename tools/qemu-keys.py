#!/usr/bin/env python3
"""Drives a running QEMU through its monitor socket once a marker appears in
the serial log: types keys, moves and clicks the mouse, takes screenshots.
Used by tools/qemu-test.sh (QEMU_KEYS).

Usage: qemu-keys.py <monitor-socket> <serial-log> <marker> <action>...
Actions:
  a, shift-a, ret, spc, backspace ...  a key (QEMU `sendkey` names)
  move:DX,DY      relative mouse motion (DX, DY may be negative)
  press, release  left mouse button
  dclick          double click with the left button
  wheel:N         turn the mouse wheel N steps (positive: towards the user)
  dump:PATH       screenshot (PPM) to PATH
  dump@N:PATH     screenshot of screen N of the virtio GPU (id gpu0)
  until:TEXT      wait until TEXT appears in the serial log (after the
                  point where the previous until matched; _ is a space)
  wait:SECONDS    pause
  mon:COMMAND     any monitor command (+ is a space), e.g. mon:device_del+usbstick
"""
import os
import socket
import sys
import time

sock_path, log_path, marker, *actions = sys.argv[1:]


# Each wait looks only at the log after the previous match, so a line
# that appears several times (such as "created folder") is waited for anew.
seen = 0


def wait_for(text, seconds=60):
    global seen
    deadline = time.time() + seconds
    while time.time() < deadline:
        try:
            with open(log_path, "rb") as f:
                log = f.read()
            at = log.find(text.encode(), seen)
            if at >= 0:
                seen = at + len(text)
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
        # QEMU's PS/2 mouse keeps motion that did not fit in its small
        # queue and sends it only with the next input event: nudge it so
        # nothing is left over to merge with the next move.
        for _ in range(4):
            monitor("mouse_move 0 0", 0.1)
        time.sleep(0.1)
    elif action.startswith("wheel:"):
        # One monitor command is one wheel step, whatever its size, and a
        # positive value turns the wheel away from the user (up).
        steps = int(action[6:])
        for _ in range(abs(steps)):
            monitor(f"mouse_move 0 0 {-1 if steps > 0 else 1}", 0.15)
        for _ in range(2):
            monitor("mouse_move 0 0", 0.1)
    elif action == "dclick":
        for state in (1, 0, 1, 0):
            monitor(f"mouse_button {state}", 0.02)
        time.sleep(0.3)
    elif action == "press":
        monitor("mouse_button 1", 0.3)
    elif action == "release":
        monitor("mouse_button 0", 0.3)
    elif action.startswith("dump:") or action.startswith("dump@"):
        head, _, path = action[5:].partition(":") if action[4] == "@" else (None, None, action[5:])
        path = os.path.abspath(path)
        if os.path.exists(path):
            os.remove(path)
        monitor(f"screendump {path}" + (f" gpu0 {head}" if head else ""), 0.5)
        for _ in range(50):
            if os.path.exists(path) and os.path.getsize(path) > 0:
                break
            time.sleep(0.1)
    elif action.startswith("until:"):
        wait_for(action[6:].replace("_", " "))
    elif action.startswith("mon:"):
        monitor(action[4:].replace("+", " "), 0.5)
    elif action.startswith("wait:"):
        time.sleep(float(action[5:]))
    else:
        monitor(f"sendkey {action}")
s.close()
