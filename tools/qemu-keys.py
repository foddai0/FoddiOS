#!/usr/bin/env python3
"""Drives a running QEMU through its monitor socket once a marker appears in
the serial log: types keys, moves and clicks the mouse, takes screenshots.
Used by tools/qemu-test.sh (QEMU_KEYS).

Usage: qemu-keys.py <monitor-socket> <serial-log> <marker> <action>...
Actions:
  a, shift-a, ret, spc, backspace ...  a key (QEMU `sendkey` names)
  type:TEXT       types TEXT on the US layout: letters, digits and . , : / @ - =
                  (_ is a space)
  move:DX,DY      relative mouse motion (DX, DY may be negative)
  press, release  left mouse button
  dclick          double click with the left button
  wheel:N         turn the mouse wheel N steps (positive: towards the user)
  dump:PATH       screenshot (PPM) to PATH
  dump@N:PATH     screenshot of screen N of the virtio GPU (id gpu0)
  untilN:TEXT     like until, waiting up to N seconds and never sending
                  the mouse actions again
  until:TEXT      wait until TEXT appears in the serial log (after the
                  point where the previous until matched; _ is a space)
  seen:TEXT       wait until TEXT appears anywhere in the serial log, before
                  or after the previous match (_ is a space); later untils
                  still look after the previous until's match. For lines whose
                  order against the others depends on timing.
  wait:SECONDS    pause
  log:PATH        from here on `until` reads the serial log PATH, from its
                  present end (and `seen` all of it): for a test with two
                  machines, where what this one does shows in the other's log
  mon:COMMAND     any monitor command (+ is a space), e.g. mon:device_del+usbstick
  app:ID          opens the app ID (its `id` in app.txt, ADR-0054) through the
                  Start menu's search: Ctrl+Escape, waits for the menu, the
                  id, Enter; then waits for the shell to say it opened it. Use it instead of clicking
                  taskbar or menu coordinates, which change as apps are added.

Retries: under emulation QEMU's PS/2 mouse sometimes loses motion or a
button change, so a click lands in the wrong place or a double click
counts as one. When an `until` waits in vain, and the actions since the
last pointer reset (`move:-2000,-2000`, which pins the pointer to the top
left corner) are only mouse motion, clicks, waits and screenshots, those
actions are sent again, up to RETRIES times. Keys, wheel steps and
monitor commands are never repeated: sending them twice would change
what the test checks.
"""
import os
import re
import socket
import sys
import time

sock_path, log_path, marker, *actions = sys.argv[1:]

KEY_NAMES = {"-": "minus"}
TYPED = {"-": "minus", ".": "dot", ",": "comma", ":": "shift-semicolon", "@": "shift-2", "/": "slash", "_": "spc", "=": "equal"}

# The first-boot setup (ADR-0096), kept here because the Makefile's scripts
# repeat it and a recipe is one argument of the shell (128 KiB at most).
# `name`: Italian, which picks the Italian keyboard too, then the US one again
# (the scripts type with it) and the name. `skip`: on a disk the next page asks
# for a password and the last one for Claude; Escape goes on without. `live`:
# without a disk there is no password page.
SETUP = {
    "name": "move:-2000,-2000 move:616,370 press release until:shell:_language_it wait:0.3 "
    "move:-2000,-2000 move:500,454 press release until:shell:_keyboard_layout_us "
    "shift-v a l e r i o ret",
    "skip": "until:shell:_setup_page_Password esc until:shell:_setup_page_Claude esc",
    "live": "until:shell:_setup_page_Claude esc",
}


def expand(action):
    """`app:ID` becomes the keys that open it through the Start menu,
    `setup:STEPS` those that go through steps of the first-boot setup,
    `type:TEXT` the keys of its letters."""
    if action.startswith("setup:"):
        return SETUP[action[6:]].split()
    if action.startswith("type:"):
        return [TYPED.get(c, f"shift-{c.lower()}" if c.isupper() else c) for c in action[5:]]
    if not action.startswith("app:"):
        return [action]
    app = action[4:]
    keys = [KEY_NAMES.get(c, c) for c in app]
    # The menu can open later than any fixed pause under a loaded emulator,
    # and letters typed before that go to the window in use: wait for it.
    # The shell's answer to this Ctrl+Escape comes first, so an older
    # "start menu open" (a click on Start since the last until) can't match.
    return [
        "ctrl-esc",
        "until:shell:_Ctrl+Escape,_start_menu",
        "until:shell:_start_menu_open",
        *keys,
        "ret",
        f"until:start_menu_search_'{app}'_opens_",
    ]


actions = [a for action in actions for a in expand(action)]

# How long an `until` waits before its mouse actions are sent again, and
# how often. The last attempt waits the full UNTIL_SECONDS.
FIRST_TRY_SECONDS = 30
RETRIES = 2
# An `until`, a `seen:` line and the start marker can come minutes late
# on a loaded machine (the gate runs its parts side by side, and programs
# such as installcheck or backup-check run beside the test); the test's own
# QEMU timeout still bounds the run.
UNTIL_SECONDS = 180
# Moves larger than this are split; each part is one monitor command.
# Motion towards the top left corner only needs to reach it (the pointer
# stops there), so it goes in larger steps.
MOVE_STEP = 100
RESET_STEP = 200

# Each wait looks only at the log after the previous match, so a line
# that appears several times (such as "created folder") is waited for anew.
seen = 0

# The terminal codes of the start-up menu: UEFI's serial console puts one
# before every letter, so its words are found only without them.
TERMINAL_CODES = re.compile(rb"\x1b\[[0-9;=?]*[A-Za-z]")


def read_log():
    """The serial log so far, without terminal codes."""
    with open(log_path, "rb") as f:
        return TERMINAL_CODES.sub(b"", f.read())


def wait_for(text, seconds):
    """Waits for `text` after the previous match; True if it appeared."""
    global seen
    deadline = time.time() + seconds
    while time.time() < deadline:
        try:
            log = read_log()
            at = log.find(text.encode(), seen)
            if at >= 0:
                seen = at + len(text)
                return True
        except FileNotFoundError:
            pass
        time.sleep(0.2)
    return False


if not wait_for(marker, UNTIL_SECONDS):
    sys.exit(f"qemu-keys: {marker!r} never appeared")
s = socket.socket(socket.AF_UNIX)
for _ in range(50):
    try:
        s.connect(sock_path)
        break
    except OSError:
        time.sleep(0.1)


def seen_anywhere(text, seconds):
    """Waits for `text` anywhere in the log; leaves the match point alone."""
    deadline = time.time() + seconds
    while time.time() < deadline:
        try:
            if text.encode() in read_log():
                return True
        except FileNotFoundError:
            pass
        time.sleep(0.2)
    return False


def monitor(cmd, pause=0.15):
    s.sendall(f"{cmd}\n".encode())
    time.sleep(pause)


def run(action):
    if action.startswith("move:"):
        dx, dy = (int(v) for v in action[5:].split(","))
        # PS/2 packets carry at most 255 per axis, and QEMU drops motion
        # when many large moves come quickly: move in small steps.
        step = RESET_STEP if dx <= 0 and dy <= 0 else MOVE_STEP
        while dx or dy:
            sx = max(-step, min(step, dx))
            sy = max(-step, min(step, dy))
            monitor(f"mouse_move {sx} {sy}", 0.1)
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
            monitor(f"mouse_button {state}", 0.04)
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
    elif action.startswith("mon:"):
        monitor(action[4:].replace("+", " "), 0.5)
    elif action.startswith("wait:"):
        time.sleep(float(action[5:]))
    else:
        monitor(f"sendkey {action}")


def repeatable(action):
    """Actions that can be sent again without changing what is tested."""
    return (
        action.startswith(("move:", "wait:", "dump:", "dump@"))
        or action in ("press", "release", "dclick")
    )


# Index of the first action since the last pointer reset, or None when
# something that must not be repeated came after it.
replay_from = None
for i, action in enumerate(actions):
    if action.startswith("log:"):
        log_path = action[4:]
        # Counted as `wait_for` reads it, without the terminal codes (a
        # UEFI firmware writes many).
        seen = len(read_log()) if os.path.exists(log_path) else 0
        replay_from = None
        continue
    if action.startswith("seen:"):
        text = action[5:].replace("_", " ")
        if not seen_anywhere(text, UNTIL_SECONDS):
            sys.exit(f"qemu-keys: {text!r} never appeared")
        continue
    slow = re.match(r"until(\d+):", action)
    if slow:
        # For what takes minutes by itself (a guest system booting under
        # emulation): no resend, which would only start it again.
        text = action[slow.end() :].replace("_", " ")
        if not wait_for(text, int(slow.group(1))):
            sys.exit(f"qemu-keys: {text!r} never appeared")
        replay_from = None
        continue
    if action.startswith("until:"):
        text = action[6:].replace("_", " ")
        mouse = replay_from is not None and any(
            a in ("press", "release", "dclick") for a in actions[replay_from:i]
        )
        tries = RETRIES if mouse else 0
        while not wait_for(text, FIRST_TRY_SECONDS if tries else UNTIL_SECONDS):
            if not tries:
                sys.exit(f"qemu-keys: {text!r} never appeared")
            tries -= 1
            print(
                f"qemu-keys: {text!r} did not appear, sending again: "
                + " ".join(actions[replay_from:i]),
                file=sys.stderr,
            )
            # Let a press that did arrive end before the replay starts.
            monitor("mouse_button 0", 0.3)
            for a in actions[replay_from:i]:
                run(a)
        replay_from = None
        continue
    if action == "move:-2000,-2000":
        replay_from = i
    elif replay_from is not None and not repeatable(action):
        replay_from = None
    run(action)
s.close()
