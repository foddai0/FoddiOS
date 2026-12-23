# Remote desktop

FoddiOS can show its desktop on another computer and take that computer's
keyboard and mouse. It uses its own protocol, FoddiOS Remote Desktop (FRD,
`docs/abi/frd.md`), written from scratch with clients written from scratch
(ADR-0063). This page says what exists, how it was measured and what is
still open. The protocol's techniques and their sources are in the table at
the end of `docs/abi/frd.md`.

## The parts

| Part | Where | State |
|---|---|---|
| Server | `userland/servers/remoted` | Runs in the boot tests (BIOS, TCG). TLS 1.3 on TCP port 5791, off until an administrator turns it on |
| Protocol library | `libc/frd` (`foddi-frd`) | Host tests and fuzz targets |
| Client core | `clients/core` (`foddi-frd-client`) | Host tests and a fuzz target; used by every client below |
| Windows client | `clients/windows` (`foddios-remote.exe`) | Builds with MinGW-w64; tried under Wine only, **not yet on Windows** |
| FoddiOS client | `apps/remote` (the Remote app) | Tried between two virtual machines in the boot test |
| Test clients | `clients/headless`, `tools/frd-check.py`, `tools/frd-bench.py` | Used by `make test` and for the numbers below |

## How to use it

### On the FoddiOS computer

1. Remote desktop is off until an administrator turns it on. Turn it on
   in **Settings > Network > Remote desktop**, or from another computer in
   the web panel's overview (the "Remote desktop" card). A server without
   a monitor has only the web panel for this.
2. Sign-in uses the name of an administrator of the computer and the
   password of the web panel (the one set with the setup code,
   ADR-0067). While no administrator has a password, nobody can sign in.
3. The Settings page shows the **address**, the **port** (5791) and the
   **fingerprint** of the computer: 64 characters in groups of four. Write
   the fingerprint down or keep the page open for the first connection.
   The server console of a machine in server mode shows the address too.

The computers must reach each other on the local network. Turning the
switch on opens port 5791 in FoddiOS's firewall and turning it off closes
it. Nothing is set up for the internet: do not forward this port on a
router (see "Security" below).

### From a Windows PC

`foddios-remote.exe` is one file with no installer; build it with
`make remote-client`. It is not offered for download yet and it is not
signed, so Windows may warn about an unknown publisher. The project
distributes no built copy: run only one you built yourself from this
repository.

This client has been tried under Wine with one monitor. It has not run on
Windows itself yet; several monitors, scales other than 100 % and the
system keys are untested.

1. Start it, write the computer's address, the administrator's name and
   the password, and choose **Connect**.
2. The first time it shows the computer's fingerprint. Compare it with the
   one in Settings on the FoddiOS computer and accept only if they are the
   same. It is remembered; if it ever changes, a warning says so.
3. The desktop appears in the window. Resizing the window gives FoddiOS a
   screen of the new size.
4. (Written, not yet tried on Windows.) **Ctrl+Alt+Enter** (or the
   window's menu) switches to full screen on
   every monitor: each Windows monitor becomes a FoddiOS screen with its
   real resolution and place, and windows move between them. Touch the top
   edge of a screen for the bar: one button per monitor, Window, Minimize,
   Disconnect.
5. Copied text passes between the two computers unless "Share the
   clipboard" is turned off (in the window's menu, or in Settings on the
   FoddiOS computer). This includes anything copied, passwords too: turn
   it off if you do not want that.

### From another FoddiOS computer

Open **Remote** from the Start menu, write the address (for example
`192.168.1.20`, or `192.168.1.20:5791`), the administrator's name and the
password, and choose **Connect**; the first time, compare the fingerprint
and choose **Trust and connect**. The other desktop appears in a window
that can be resized and maximized. One screen only for now. Ctrl+Escape
and Ctrl+Space stay with the computer in front of you: open the other
computer's Start menu with the pointer.

### What happens on the computer itself

- A desktop computer shows a padlock on its own screens during a session
  and ignores its own keyboard and mouse. When the session ends the
  desktop comes back behind the lock screen.
- A machine started in server mode, or with no graphics card, keeps the
  desktop off its own screens altogether: its screen (if it has one)
  goes on showing the server console.
- **The desktop locks when a session ends.** Programs keep running behind
  the lock screen, which is the one of the user account (ADR-0096): it
  asks for that account's password when it has one. The remote desktop
  account that left the desktop is let in again without the lock screen,
  since it had the desktop open and has just signed in to the remote
  desktop server again. Another administrator finds the lock screen. A
  desktop that was locked already (the padlock in the Start menu, or no
  input for a while) opens for nobody by itself. **Without a password
  on the user account** a click or a key opens the lock screen: it then
  keeps the desktop out of sight and makes taking over someone's open
  windows a deliberate step, and does not keep anyone out.
- One session at a time. A second person is told that someone else is
  connected.
- An administrator can end a session in Settings (inside the session) or
  in the web panel (**Disconnect**).

## Security

What protects a session, and what does not yet:

- Everything travels inside TLS 1.3. The computer makes its own key and
  certificate; there is no certificate authority, so the first connection
  is trusted by comparing the fingerprint by eye, and later ones by
  remembering it.
- The TLS and all cryptography are FoddiOS's own code: unaudited and
  experimental (see `SECURITY.md`).
- The password is sent, inside TLS, to the computer whose fingerprint you
  accepted, and it is the web panel's password too: accepting a
  fingerprint without comparing it can give that password to another
  machine.
- The computer's key is kept unencrypted on its disk (`docs/abi/frd.md`,
  Transport).
- On a server without a monitor, read the fingerprint in the web panel
  over HTTPS only; over plain HTTP it can be altered on the network.
- The lock screen that covers the desktop after a session asks for a
  password only when the user account has one; without it anyone at the
  machine, or any other administrator who signs in, opens it with a
  click or a key. The remote desktop account that left the desktop does
  not meet the lock screen at its next session, so it reaches the
  desktop without the user account's password. Notifications may appear
  over the lock screen, and a program that opens a window meanwhile may
  receive the keyboard (not yet tested). Close what others should not
  see before disconnecting.
- Wrong passwords are counted over all connections and pause sign-in for
  a minute, then longer. The pause is for everybody: someone on the
  network who keeps guessing also keeps the administrator out for that
  time.
- A connection that does not sign in gives way to the next one after 5
  seconds and is closed after 2 minutes at most.
- The protocol's parsers and decoders are fuzzed (`make fuzz-frd`) and
  the running server gets random and damaged messages in the boot test.
  This is testing; nobody outside the project has reviewed the code, and
  the TLS layer below is not fuzzed yet.
- It is meant for a local network you trust. It has not been examined for
  exposure to the internet.

## Performance

### How it was measured

`tools/frd-bench.py` signs in with one monitor of 1920 x 1080, waits for the
first picture, types into the name field of the first-start panel, moves
the pointer, lets the desktop come up, drags the Welcome window by its
title bar in 30 steps and then watches a desktop at rest for 20 seconds. It
counts every byte of every message it receives and takes its times from
sending an input message to the end of the next frame.

The numbers below are from **one run per link on 2026-12-22, in a QEMU
virtual machine without hardware virtualization (TCG) on a 4-core cloud
machine, BIOS boot**. They are not from real hardware and not from a real
network:

- The virtual machine is much slower than real hardware is expected to
  be, so times that are work on the server (the first picture, a dragged
  window) should be lower on a real machine; this has not been measured
  yet. The bytes of a single frame do not depend on speed; the number of
  frames in a drag does.
- The link is a small proxy inside the tool (`--link=KBIT,MS`: a rate and a
  delay in each direction). It models neither loss nor a queue that fills:
  it takes everything the server sends and lets it out at the rate, so the
  server is held back only by its own rule of at most two frames without
  acknowledgement.
- The client is Python and decodes every part itself; on a whole screen
  that takes it longer than the real clients need.
- Lossy tiles were off, as in the Windows and FoddiOS clients today.

### Numbers

One screen of 1920 x 1080 (8.3 MB of pixels).

| Link (each direction) | Sign-in | First picture | A letter typed, to its picture | A pointer step, to its picture | First start panel to the desktop | Window dragged in 30 steps | 20 s at rest |
|---|---|---|---|---|---|---|---|
| Direct (loopback into the virtual machine) | 0.2 s | 1.9 s, 1038 KiB | 27 ms (36 ms), 784 B | 2 ms, 460 B | 4.0 s, 1937 KiB | 30 frames in 2.9 s, 1165 KiB | 580 B |
| 10 Mbit/s, 20 ms round trip | 0.3 s | 2.3 s, 1039 KiB | 49 ms (55 ms), 828 B | 24 ms, 376 B | 4.1 s, 2082 KiB | 31 frames in 2.2 s, 1161 KiB | 28 B |
| 2 Mbit/s, 40 ms round trip | 0.5 s | 5.3 s, 1051 KiB | 72 ms (79 ms), 814 B | 46 ms, 358 B | 9.7 s, 2106 KiB | 10 frames in 2.1 s, 475 KiB | 375 B |
| 500 kbit/s, 100 ms round trip | 0.9 s | 18.1 s, 1047 KiB | 121 ms (149 ms), 403 B | 113 ms, 366 B | 35.3 s, 2051 KiB | 5 frames in 5.7 s, 332 KiB | 28 B |

How to read the columns:

- **First picture**: from the monitor list to the whole screen shown (the
  first-start panel over the wallpaper), and its bytes: about 13 % of the
  pixels' bytes, without lossy tiles.
- **A letter typed**: the median of 10 to 18 letters, in brackets the
  time nine in ten stayed under, and the bytes of the frame that shows
  the letter. On a link it is the round trip plus about 25 to 35 ms.
  The network server's waits were fixed because of this measure: the
  direct figure was 106 ms before and 39 ms after, both taken while other
  jobs ran on the machine; the table's run had the machine to itself.
- **A pointer step**: the server draws the pointer into the picture; the
  clients do not draw it themselves yet.
- **First start panel to the desktop**: the name is entered, the greeting
  crosses the screen and the desktop appears: about 2 MiB, which is two
  whole screens. This is the heaviest moment of a session and it is as
  long as the link needs for the bytes.
- **Window dragged**: the Welcome window (462 x 311) by its title bar, 30
  pointer steps sent 50 ms apart, until the last frame is shown. Every
  frame moves the window with a copy; what remains, about 39 KiB a frame,
  is nearly all the window's shadow over the wallpaper. On the slower
  links the server sends fewer, larger steps (it never has more than two
  frames unacknowledged), so the window jumps: 5 frames in 5.7 s at
  500 kbit/s.
- **At rest**: a desktop where nothing changes costs nothing but the
  keep-alive. The 580 and 375 byte figures are one small frame each
  (probably the clock's minute; not looked at).

What the numbers say: typing and the pointer are close to the link's own
delay at every rate tried; whole-screen changes and dragged windows are
what a slow link feels. The two known costs are the shadow of a moving
window and the first picture; both are in `docs/BACKLOG.md`.

## Open

- Measurements on a real machine and a real network (Valerio's server and
  PC), with the Windows client.
- The Windows client on Windows (three monitors).
- Everything listed under S8 in `docs/STATUS.md` and under "Remote desktop"
  in `docs/BACKLOG.md`.
