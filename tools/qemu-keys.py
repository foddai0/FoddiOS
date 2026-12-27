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
  tcp:PORT:TEXT   connects to PORT on this machine (a QEMU_HOSTFWD forward) and
                  waits until the answer holds TEXT (_ is a space), connecting
                  again while it does not, for as long as an until waits
  app:ID          opens the app ID (its `id` in app.txt, ADR-0054) through the
                  Start menu's search: Ctrl+Escape, waits for the menu, the
                  id, Enter; then waits for the shell to say it opened it. Use it instead of clicking
                  taskbar or menu coordinates, which change as apps are added.

Thread dump: when a wait lasts QEMU_DUMP_AFTER seconds (default 60), and
again when it gives up, the script sends the monitor command `nmi`, which
makes the kernel print every thread with what it waits for (see
kernel/src/diag.rs).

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
# How long a wait lasts before the kernel is asked for its thread dump
# (QEMU_DUMP_AFTER, in seconds), and how long to wait for the dump when
# giving up.
DUMP_AFTER_SECONDS = float(os.environ.get("QEMU_DUMP_AFTER", "60"))
DUMP_SECONDS = 20
# Moves larger than this are split; each part is one monitor command.
# Motion towards the top left corner only needs to reach it (the pointer
# stops there), so it goes in larger steps.
MOVE_STEP = 100
RESET_STEP = 200
# What the display server prints when the pointer arrives in the top left
# corner, and how long a reset waits for it (a screen elsewhere than at
# 0,0 never says it, and then the reset goes on after this time).
CORNER_LINE = b"display: pointer in the top left corner"
CORNER_SECONDS = 20
# Whether the pointer is known to be in that corner already (no line comes
# then); at boot it is in the middle of the screen.
at_corner = False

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


# When the current `until` (or `seen`) started waiting, and whether it
# asked for a thread dump already (see `ask_dump`); None before the monitor
# is connected.
waiting_since = None
dumped = False


def ask_dump():
    """Asks the kernel for its thread dump (an NMI, see kernel/src/diag.rs)
    once the current wait has lasted DUMP_AFTER_SECONDS: the log then shows
    what every thread waits for, so a hang names the stuck call even when
    QEMU's own timeout ends the run before the wait gives up."""
    global dumped
    if dumped or waiting_since is None or time.time() - waiting_since < DUMP_AFTER_SECONDS:
        return
    dumped = True
    try:
        monitor("nmi", 0.2)
    except OSError as e:
        print(f"qemu-keys: cannot ask for the thread dump: {e}", file=sys.stderr)


def start_waiting():
    global waiting_since, dumped
    waiting_since = time.time()
    dumped = False


def wait_for(text, seconds):
    """Waits for `text` after the previous match; True if it appeared."""
    global seen
    deadline = time.time() + seconds
    while time.time() < deadline:
        ask_dump()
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
        ask_dump()
        try:
            if text.encode() in read_log():
                return True
        except FileNotFoundError:
            pass
        time.sleep(0.2)
    return False


def tcp_answer(port, text, seconds):
    """Connects to `port` on this machine until an answer holds `text`."""
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        answer = b""
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=10) as c:
                while len(answer) < 4096:
                    part = c.recv(4096)
                    if not part:
                        break
                    answer += part
        except OSError:
            pass
        if text.encode() in answer:
            print(f"qemu-keys: port {port} answered {answer.decode(errors='replace').strip()!r}", file=sys.stderr)
            return True
        time.sleep(1)
    return False


def monitor(cmd, pause=0.15):
    s.sendall(f"{cmd}\n".encode())
    time.sleep(pause)


def run(action):
    if action.startswith("move:"):
        dx, dy = (int(v) for v in action[5:].split(","))
        # PS/2 packets carry at most 255 per axis, and QEMU drops motion
        # when many large moves come quickly: move in small steps.
        global at_corner
        reset = dx <= -1000 and dy <= -1000 and not at_corner
        at_corner = dx <= -1000 and dy <= -1000 or at_corner and dx <= 0 and dy <= 0
        corner_from = len(read_log()) if reset else 0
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
        if reset:
            # A busy guest reads the mouse late, and QEMU then adds motion
            # that has not been sent yet to the next move: what is left of
            # this one would be taken off the move that follows. Wait until
            # the display server says the pointer reached the corner.
            deadline = time.time() + CORNER_SECONDS
            while time.time() < deadline:
                if read_log().find(CORNER_LINE, corner_from) >= 0:
                    break
                monitor("mouse_move 0 0", 0.2)
            else:
                print("qemu-keys: the pointer did not report the top left corner", file=sys.stderr)
            # The line comes as soon as the pointer first reaches the
            # corner, while QEMU may still hold part of the reset's motion;
            # that part would then be taken off the next move. Step out by
            # one and back: the line comes again only once nothing older is
            # left in front of this probe.
            deadline = time.time() + CORNER_SECONDS
            while time.time() < deadline:
                probe_from = len(read_log())
                monitor("mouse_move 1 1", 0.1)
                monitor("mouse_move -2 -2", 0.1)
                for _ in range(2):
                    monitor("mouse_move 0 0", 0.1)
                end = time.time() + 2
                while time.time() < end and read_log().find(CORNER_LINE, probe_from) < 0:
                    time.sleep(0.1)
                if read_log().find(CORNER_LINE, probe_from) >= 0:
                    break
            else:
                print("qemu-keys: motion from the reset was still arriving", file=sys.stderr)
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


def give_up(text):
    """Ends the run because `text` never appeared, after asking the kernel
    for its thread dump (again: the state may have changed since the dump
    of `ask_dump`)."""
    try:
        start = len(read_log())
        monitor("nmi", 0.2)
        deadline = time.time() + DUMP_SECONDS
        while time.time() < deadline:
            if b"[kernel] thread dump end" in read_log()[start:]:
                break
            time.sleep(0.2)
        else:
            print("qemu-keys: no thread dump in the log", file=sys.stderr)
    except OSError as e:
        print(f"qemu-keys: cannot ask for the thread dump: {e}", file=sys.stderr)
    sys.exit(f"qemu-keys: {text!r} never appeared")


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
    start_waiting()
    if action.startswith("tcp:"):
        port, _, text = action[4:].partition(":")
        text = text.replace("_", " ")
        if not tcp_answer(int(port), text, UNTIL_SECONDS):
            give_up(text)
        continue
    if action.startswith("seen:"):
        text = action[5:].replace("_", " ")
        if not seen_anywhere(text, UNTIL_SECONDS):
            give_up(text)
        continue
    slow = re.match(r"until(\d+):", action)
    if slow:
        # For what takes minutes by itself (a guest system booting under
        # emulation): no resend, which would only start it again.
        text = action[slow.end() :].replace("_", " ")
        if not wait_for(text, int(slow.group(1))):
            give_up(text)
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
                give_up(text)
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
