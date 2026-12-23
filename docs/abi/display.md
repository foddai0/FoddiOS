# Display protocol (provisional)

The display server (`userland/servers/display`) owns the screens: the
bootloader's framebuffer at start, then the outputs of a GPU driver when
one registers (see [Screens](#screens)).
Programs draw into shared **surfaces** (windows, panels, popups) and ask the
server to show parts of them. The server composes the surfaces in stacking
order, draws window frames (title bar with its buttons, border, shadow) and
the mouse pointer, and routes input. Constants and the client
(`libfoddi::display`) are in `libc/libfoddi/src/display.rs`; drawing
helpers are in `libc/gfx`.

## Clients and badges

Every program talks to the server through an endpoint capability whose
badge identifies it:

| Badge | Who | Extra rights |
|-------|-----|--------------|
| 1 | PS/2 driver (from init) | `INPUT_*` |
| 2 | Desktop shell (from init) | `WINDOW_*`, `CLIENT_*`, `OUTPUT_CONFIGURE`, `POINTER_EASE`, `SCREEN_LOCK`, `INPUT_IDLE` |
| 3 | GPU driver (from init through devmgr) | `GPU_REGISTER` |
| 4 | Remote desktop server (from init; its test `remote-check` until the server exists) | `REMOTE_*`, `INPUT_POINTER`, `INPUT_KEY`, `INPUT_CODE` |
| 5 | Server console `srvcon` (from init) | its one surface is shown on the machine's screens in server mode, apart from the desktop |
| 16+ | Apps, minted by the server on `CLIENT_NEW` and handed to the app by the shell | – |
| 16+ with bit 32 | System apps (Settings), minted with `CLIENT_NEW` bit 0 | `OUTPUT_CONFIGURE`, `POINTER_EASE` |

A client starts with `DISPLAY_HELLO`, passing a 4 KiB memory object that
holds its **event ring**, then `DISPLAY_EVENTS` with a notification.

## Event ring

Single producer (server), single consumer (client): `head: u32` (next slot
the server writes), `tail: u32` (next slot the client reads), 8 reserved
bytes, then 120 events of 32 bytes: `kind, code: u32; x, y: i32;
surface, time, position: u32`, 4 reserved bytes. `time` is when the server queued
the event, in milliseconds since boot (wrapping); programs use it for
double clicks, since they may read events late. The server signals the
notification after queueing. `position` says which key a Key or KeyUp
event was, whatever the layout: a usage of the HID keyboard page in bits
0-7 and the modifiers of `INPUT_KEY` in bits 8-15 (0: not known, for keys
that came as `INPUT_CODE`).

| Kind | Meaning | `code` | `x`, `y` |
|------|---------|--------|----------|
| 1 Key | Key press for the focused surface | key code | – |
| 2 MouseMove | Pointer over the surface | 0 | surface coordinates |
| 3 ButtonDown / 4 ButtonUp | Button on the surface (moves and the release follow the press even outside) | 0 left, 1 right, 2 middle | surface coordinates |
| 5 Leave | The pointer left the surface | – | – |
| 6 Close | The window's close button was clicked | – | – |
| 7 Focus | Keyboard focus gained (1) or lost (0); 2: the window was minimized by its caption button (it also loses the focus) | 1 / 0 / 2 | – |
| 8 Dismissed | A popup was hidden by a click outside it | – | – |
| 9 WindowsChanged | (shell) windows were added, removed, focused, hidden or retitled | – | – |
| 10 OutputsChanged | (every client) screens were added or rearranged, or a pointer option changed | – | – |
| 11 Scroll | The mouse wheel turned over the surface (or the one holding the pointer while a button is down) | steps as `i32`, positive towards the user (scroll down) | surface coordinates |
| 12 Resize | The user maximized or restored a resizable window, or resized it by its edges: redraw it at the new size and answer with `SURFACE_RESIZE` | 0 for maximize and restore, else the edges being dragged (1 left, 2 right, 4 top, 8 bottom) | new width, height |
| 13 AppearanceChanged | (every client) the theme or the light/dark mode changed: apply it and redraw everything | new appearance code | – |
| 14 KeyUp | A key was released while the surface had the focus (every key that sends Key). Programs that only type ignore it; games use it to follow held keys, and take every key as released when they lose the focus | key code, with the modifiers held at the release | – |
| 15 Summon | The shell asks the program to show its panel (`CLIENT_SUMMON`), growing from a rectangle of the desktop | the rectangle's width in bits 16–31, height in bits 0–15; `position`: the character that opened it, or 0 | the rectangle's corner, in desktop coordinates |

Key codes are Unicode scalar values for text, `\n` Enter, `\t` Tab, `0x08`
Backspace, `0x1b` Escape, `0xE000`–`0xE008` for Left, Right, Up, Down, Home,
End, Delete, Page Up, Page Down, `0xE012` for F2; `0x100000` (Shift) is added for
Shift+Tab, and Shift (`0x100000`) and Ctrl (`0x200000`) are added to the
navigation keys `0xE000`–`0xE012` while held (`key::plain` drops them for
programs that do not care).

## Surfaces

A surface is a memory object of `w * h` pixels (`u32`, `0x00RRGGBB`, rows
of `w` pixels) plus a layer and flags:

- layers: 0 background (wallpaper), 1 normal (windows), 2 top (taskbar,
  menus, full-screen setup);
- `FLAG_DECORATED` (`1 << 8`): the server draws a 38 px title bar above the
  content (centred title; minimize, maximize and close buttons at the
  right), a border, rounded corners and a shadow; the user moves the
  window by its title bar. Title bars stay below the menu bar
  (`MENU_BAR_SPACE`) and windows above the dock (`TASKBAR_SPACE`);
- `FLAG_POPUP` (`1 << 9`): a click outside hides it and sends `Dismissed`.
  On a popup with frosted glass, outside means outside the glass: the
  surface can be larger than the panel that moves in it;
- `FLAG_ALPHA` (`1 << 10`): pixels are `0xAARRGGBB` with straight alpha and
  are blended over what is below; fully transparent pixels let the pointer
  through to the surface below.

- `FLAG_RESIZABLE` (`1 << 11`, decorated windows): the program redraws
  the window at another size when asked, so it can be maximized;
- `FLAG_ALL_KEYS` (`1 << 12`): the surface also gets the keys that have no
  key code (F1, F3 to F12, Insert...), with code 0 and their `position`.
  The Virtual machines app uses it for a machine's screen;
- `FLAG_NO_FOCUS` (`1 << 13`): showing the surface does not give it the
  keyboard (notification cards);
- `FLAG_FOCUS` (`1 << 14`): a popup that takes the keyboard focus when it
  is shown.

Clicking a normal-layer surface raises it and gives it the keyboard focus;
showing a surface does the same (except background surfaces, popups
without `FLAG_FOCUS` and `FLAG_NO_FOCUS` surfaces).

## Title bar buttons

Decorated windows have three buttons at the right end of the title bar,
46 px wide each, in the usual desktop order:

- **minimize** hides the window (like `SURFACE_SHOW` 0); the program is
  not told, and the shell shows it again from the taskbar with
  `WINDOW_ACTIVATE`;
- **maximize / restore** (also a double click on the title bar) works on
  `FLAG_RESIZABLE` windows and is greyed out on the others. The server
  sends `Resize` with the size of the screen the window is mostly on, less
  the title bar and, on the main screen, the taskbar (`TASKBAR_HEIGHT`);
  nothing changes on screen until the program answers with
  `SURFACE_RESIZE` of that size. The server then moves the window to fill
  the screen and remembers the old rectangle; the next click sends
  `Resize` with the old size and puts the window back. A maximized window
  cannot be dragged or resized by its edges;
- **close** sends `Close`.

## Resizing by the edges

A `FLAG_RESIZABLE` window that is not maximized can be resized by dragging
its edges and corners: the frame's border and a band of 6 px around it
grab an edge, and the 16 px of an edge next to a corner grab the corner.
The pointer shows a double arrow there. While the button is down the
server sends `Resize` with the size the pointer asks for, one request at a
time: the next one goes out when the program has answered with
`SURFACE_RESIZE`, so a slow program is simply asked for the latest size.
The edges that do not move stay where they are. The content is at least
160 x 80; a program that answers with a larger size than asked (its own
minimum) keeps it, and the server stops asking for less. The title bar
stays below the menu bar. When the button goes up and the last answer is
in, the server logs `display: window 'T' resized to WxH at X,Y`.

A program resizes in two steps so that the new size never shows old
pixels: it draws the window at the new size, then sends `SURFACE_RESIZE`.
If the pixels fit in the memory the surface already has, it draws there
(rows are then `w` pixels of the new width) and sends no capability;
otherwise it sends new memory. Memory only grows: there is no `mem_unmap`
yet, so the old mapping stays in both address spaces, once per larger
size (ADR-0016). `libfoddi` wraps the two steps as `Display::resize` and
`Display::resized`. A program may answer with another size (a minimum,
say): the window then keeps its position.

## Messages

Coordinates travel packed as `x << 32 | y` (each an `i32`).

| Label | Name | Request | Reply |
|-------|------|---------|-------|
| 1 | `DISPLAY_HELLO` | `cap` = event ring | `data[0]` width, `data[1]` height, `data[2]` appearance code |
| 2 | `DISPLAY_EVENTS` | `cap` = notification (`SEND`), `data[0]` bits | – |
| 3 | `SURFACE_CREATE` | `cap` = pixels, `data[0]` w,h, `data[1]` x,y (`i32::MIN` = let the server place a window), `data[2]` layer \| flags | `data[0]` surface id (hidden) |
| 4 | `SURFACE_TITLE` | `data[0]` id, `data[1]` length ≤ 32, `data[2..6]` UTF-8 | – |
| 5 | `SURFACE_PRESENT` | `data[0]` id, `data[1..5]` x, y, w, h in surface coordinates; `data[5]` 0, or `dx << 32 \| dy` when the program scrolled the rectangle's content that far (a hint for remote screens) | – once on screen |
| 6 | `SURFACE_SHOW` | `data[0]` id, `data[1]` 1 show / 0 hide | – |
| 7 | `SURFACE_MOVE` | `data[0]` id, `data[1]` x,y | – |
| 8 | `SURFACE_DESTROY` | `data[0]` id | – |
| 9 | `SURFACE_RESIZE` | `data[0]` id, `data[1]` w,h, `cap` = new pixels (only when the old memory is too small) | – (`EINVAL` if the memory is too small) |
| 10 | `SURFACE_CURSOR` | `data[0]` id, `data[1]` pointer shape: 0 arrow, 1 text (I-beam), 2 wait, 3 cross, 4 hand, 5 resize left-right, 6 resize up-down, 7 resize top-left to bottom-right, 8 resize top-right to bottom-left, 9 move, 10 not allowed, 11 none (hidden); other values give the arrow | – (shown while the pointer is over the surface's content, and while a press on it holds the pointer) |
| 11 | `SURFACE_GLASS` | `data[0]` id, `data[1]` x,y and `data[2]` w,h of a rounded rectangle in surface coordinates (w = 0: off; clipped to the surface), `data[3]` corner radius | – (alpha surfaces only: the server blurs what is below that shape before blending the surface, ADR-0070) |
| 16 | `WINDOW_LIST` | `data[0]` index (bottom first) | `data[0]` id (0 = none), `data[1]` bit 0 focused, bit 1 visible, title length `<< 8`, owner's client id `<< 32`, `data[2..6]` title |
| 17 | `WINDOW_ACTIVATE` | `data[0]` id | – (shows, raises and focuses; minimizes if already focused) |
| 18 | `CLIENT_NEW` | `data[0]` bit 0: system client | `cap` = new client capability, `data[0]` its badge |
| 19 | `CLIENT_GONE` | `data[0]` badge | – (its surfaces are destroyed) |
| 20 | `OUTPUT_LIST` | `data[0]` index | `data[0]` 1 if it exists, `data[1]` x,y, `data[2]` w,h, `data[3]` bit 0 main screen, bit 1 eased pointer, bit 2 not a screen of this machine (a remote session's, or the parked one) |
| 29 | `DISPLAY_STATS` | – | `data[0]` frames composed since start, `data[1]` pixels composed, `data[2]` time spent composing (time-stamp counter ticks), `data[3]` 1 when a GPU driver drives the screens, `data[4]` number of screens (any client, ADR-0072) |
| 30 | `SCREEN_LOCK` | `data[0]` surface, 0 to unlock (shell only, ADR-0096). While locked, only that surface is shown and gets input; the other screens are black, also after the surface or the shell is gone | – |
| 31 | `INPUT_IDLE` | – (shell only) | `data[0]` ms since the last key, pointer movement or remote input |
| 21 | `OUTPUT_CONFIGURE` | `data[0]` index, `data[1]` x,y, `data[2]` bit 0 make it the main screen, bit 1 more screens follow (nothing changes until the call without it, which places them all at once) | – (`EINVAL` if screens would overlap or not all touch) |
| 22 | `POINTER_EASE` | `data[0]` bit 0 on/off | – |
| 24 | `GPU_REGISTER` | `cap` = the driver's endpoint (`SEND`) | – (the server then drives the GPU protocol) |
| 25 | `CLIPBOARD_SET` | `cap` = memory holding the text, `data[0]` its length in bytes (≤ 4 MiB; 0 without `cap` empties the clipboard) | `data[0]` new sequence number |
| 26 | `CLIPBOARD_GET` | `cap` (optional) = memory to copy the text into, as much as fits | `data[0]` text length in bytes, `data[1]` sequence number |
| 27 | `APPEARANCE_SET` | `data[0]` appearance code (shell and system clients) | – (every client gets `AppearanceChanged`) |
| 28 | `KEYBOARD_LAYOUT` | `data[0]` layout (0 US English, 1 Italian; `u64::MAX` only asks). Setting needs a system client | `data[0]` the layout in use |
| 32 | `INPUT_KEY` | `data[0]` key position (a usage of the HID keyboard page), `data[1]` modifiers (bit 0 Shift, 1 Ctrl, 2 AltGr, 3 Caps Lock), `data[2]` 1 when the key was released (0 or absent: pressed) | – (the server applies the keyboard layout, ADR-0041) |
| 33 | `INPUT_MOUSE` | `data[0]` dx, `data[1]` dy (y down), `data[2]` buttons, `data[3]` wheel steps (positive towards the user) | – |

Errors: `EINVAL` (bad id or arguments), `EPERM` (privileged message from
the wrong badge), `ENOMEM` (no free slot).

## Appearance

The server keeps the appearance every program draws with (ADR-0031): a
code with the theme in bits 0–7 (0 Orange, 1 Maestrale, 2 Violet) and the
mode in bits 8–15 (0 dark, 1 light), bit 16 set when animations are off
(ADR-0062), the wallpaper in bits 20–23
(0 Aurora, 1 Currents, 2 Glow, 3 Plain; ADR-0068) and the taskbar in bits 24–30
(edge in 24–25: 0 bottom, 1 top, 2 left, 3 right; 26 floating; 27 round icons;
28 round icons everywhere; 29 one-colour icons; 30 soft icons; ADR-0069), as `foddi_gfx::theme::Appearance`
encodes it. Programs read it from `DISPLAY_HELLO` and apply it with
`foddi_gfx::theme::apply` before drawing; the server draws window frames
with the same tokens. The shell sets the saved appearance at boot and
saves every change in `FoddiOS/appearance`; Settings changes it.

## Clipboard

The server keeps the system clipboard: one UTF-8 text, copied into its
own memory on `CLIPBOARD_SET`, so it outlives the program that set it.
Lines end with `\n` (Windows programs convert their `\r\n`). The sequence
number grows by one with every `CLIPBOARD_SET`; a program that keeps a
copy compares it to know whether another program changed the clipboard.
Every client may read and write it (no notification is sent on changes).

## Screens

Desktop coordinates span all screens. Each output has a rectangle in
them, one is the **main screen** (where the shell puts the taskbar and the
server places new windows; `DISPLAY_HELLO` answers its size), and the
pointer moves from one screen to another only across edges that touch.
With **eased pointer movement** (on by default) the pointer that leaves a
screen where no neighbour is directly beside it jumps to the nearest point
of a screen sharing that edge, instead of stopping.

Every output has a back buffer the server composes into and a scanout
buffer the user sees; the pointer is drawn only on the scanout buffer.

### GPU protocol

A GPU driver calls `GPU_REGISTER` with its own endpoint. After replying,
the server calls the driver (constants in `libfoddi::display::gpu`):

| Label | Name | Request | Reply |
|-------|------|---------|-------|
| 1 | `GPU_OUTPUTS` | – | `data[0]` count ≤ 5, `data[1 + i]` = connected \| width `<< 16` \| height `<< 32` |
| 2 | `GPU_SETUP` | `cap` = memory (`w * h * 4`, `0x00RRGGBB`, `READ`/`WRITE`/`GRANT`), `data[0]` output, `data[1]` w, `data[2]` h | – (the memory becomes that output's scanout buffer) |
| 3 | `GPU_FLUSH` | `data[0]` output, `data[1..5]` x, y, w, h | – (answered before the copy) |

The server sets up every connected output, places them left to right with
the first one as main screen, stops using the bootloader framebuffer and
sends `OutputsChanged`. The arrangement is not saved yet: it is lost at
reboot until FAT32 writing (M14) gives settings a place on disk.

### Remote screens

Screens that exist only in memory, for a remote desktop session
(ADR-0063): one per monitor of the client. The remote desktop server
(badge 4) lists them and the desktop moves onto them; the machine's own
screens keep their last picture and get the desktop back when the session
ends. The display server never calls the remote desktop server: that one
gives the memory and polls, so a slow network cannot hold up the desktop.

| Label | Name | Request | Reply |
|-------|------|---------|-------|
| 34 | `REMOTE_BEGIN` | `cap` = 4 KiB of memory for the damage ring | – (a list started earlier and not committed is dropped) |
| 35 | `REMOTE_OUTPUT` | `cap` = memory of `w * h * 4` bytes (`0x00RRGGBB`, rows of `w` pixels), `data[0]` x,y, `data[1]` w,h, `data[2]` bit 0 primary | – (`EINVAL` without a ring or for a side outside 320–7680, `ENOMEM` after 5 screens) |
| 36 | `REMOTE_COMMIT` | – | – (`EINVAL` if the screens overlap or do not all touch: the list is dropped and nothing changes) |
| 37 | `REMOTE_END` | – | – |
| 38 | `INPUT_POINTER` | `data[0]` x,y in desktop coordinates, `data[1]` buttons (bit 0 left, 1 right, 2 middle), `data[2]` wheel steps, `data[4]` time of the event in ms since boot (0 = now) | – |
| 39 | `INPUT_CODE` | `data[0]` a key code of `foddi_keymap` (a character, or a named key with its modifier bits): the remote server translated the key with the layout of the client's keyboard | – (`EINVAL` above 32 bits) |
| 40 | `CLIENT_SUMMON` | (shell) `data[0]` client, `data[1]` x,y and `data[2]` w,h of the rectangle to grow from, `data[3]` the character typed, or 0 | – (`EPERM` for others, `EINVAL` for an unknown client) |

`REMOTE_COMMIT` makes the listed screens the desktop's screens, numbered
in the order they were listed, with one primary (the first marked, else
the first). The pointer goes to the middle of the primary screen, windows
left on no screen move to it, and every client gets `OutputsChanged`. A
commit during a session replaces the session's screens: the previous
ones stay the desktop until the commit, so the desktop does not pass
through the machine's own screens. Maximized windows take the size of
the screen they are on now. `REMOTE_END` brings back the machine's own
screens.

While the desktop is on remote screens the machine's own screens show a
padlock on a dark background, and its keyboard and mouse do nothing (a
key that was down when the session began may still come up). There is
no way yet to take the desktop back from the machine itself.

**Server mode, and a machine without a screen.** With bit 24 of the
fourth start argument (`START_CONSOLE`, set by init for the `server`
boot entry), or with no framebuffer at all, the desktop is never on the
machine's own screens. It starts on a *parked screen*, 1024x768 of
memory that nobody sees; `REMOTE_COMMIT` moves it to the session's
screens and `REMOTE_END` back to the parked one. The machine's keyboard
and mouse never reach it (the power button still shuts the machine
down). Nothing locks or signs out when a session ends: programs keep
running, and the next administrator who signs in gets the desktop as it
was left, open windows included. The machine's screens, if any, show what the
client with badge 5 (`BADGE_CONSOLE`, the server console `srvcon`)
draws: its `DISPLAY_HELLO` answers with the size of the machine's first
screen, and its one surface is copied to the top left of each of them
whenever it is shown or presented; it is no part of the desktop (no
stacking, no focus, no events for it). The padlock is not used.
`OUTPUT_LIST` sets bit 2 of the flags while the desktop is on remote
screens or parked: the shell then keeps a moving wallpaper still, since
each of its frames would redraw every remote screen.

The server draws each remote screen into its memory exactly as into a
scanout buffer, pointer included, and notes every rectangle it changed in
the **damage ring** (`libfoddi::display::remote::Damage`): `head: u32`
(next slot the display server writes), `tail: u32` (next slot the reader
takes), `lost: u32`, 4 reserved bytes, then 254 entries of 16 bytes:
`output: u32` (the screen's number in bits 0–30), `x, y, w, h: u16` in
that screen's own coordinates, `from_x, from_y: u16`. With bit 31 of
`output` set the entry is a **move**: the rectangle is about to show what
the same screen had at (`from_x`, `from_y`), because a window was moved
or a program presented scrolled content. A move is only a hint for
sending a copy: the changed rectangles that follow cover the same pixels,
and the reader checks the pixels before relying on it. When the ring is full the display
server sets `lost` instead of waiting, and the reader then treats every
screen as changed.

A remote pointer sends positions, not movements: `INPUT_POINTER` puts the
pointer at a point of the desktop (clamped to the screens) and reports
buttons and the wheel as `INPUT_MOUSE` does. Keys come as `INPUT_KEY`.

Not yet: telling the server when the process holding badge 4 dies during
a session (the remote screens then stay until the next `REMOTE_END`),
taking the desktop back at the machine after signing in there, and a
machine with no screen of its own at boot.
