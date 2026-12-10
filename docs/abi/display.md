# Display protocol (provisional)

The display server (`userland/servers/display`) owns the framebuffer.
Programs draw into shared **surfaces** (windows, panels, popups) and ask the
server to show parts of them. The server composes the surfaces in stacking
order, draws window frames (title bar, border, shadow, close button) and
the mouse pointer, and routes input. Constants and the client
(`libfoddi::display`) are in `libc/libfoddi/src/display.rs`; drawing
helpers are in `libc/gfx`.

## Clients and badges

Every program talks to the server through an endpoint capability whose
badge identifies it:

| Badge | Who | Extra rights |
|-------|-----|--------------|
| 1 | PS/2 driver (from init) | `INPUT_*` |
| 2 | Desktop shell (from init) | `WINDOW_*`, `CLIENT_*` |
| 16+ | Apps, minted by the server on `CLIENT_NEW` and handed to the app by the shell | – |

A client starts with `DISPLAY_HELLO`, passing a 4 KiB memory object that
holds its **event ring**, then `DISPLAY_EVENTS` with a notification.

## Event ring

Single producer (server), single consumer (client): `head: u32` (next slot
the server writes), `tail: u32` (next slot the client reads), 8 reserved
bytes, then 120 events of 32 bytes: `kind, code: u32; x, y: i32;
surface: u32`, 12 reserved bytes. The server signals the notification
after queueing.

| Kind | Meaning | `code` | `x`, `y` |
|------|---------|--------|----------|
| 1 Key | Key press for the focused surface | key code | – |
| 2 MouseMove | Pointer over the surface | 0 | surface coordinates |
| 3 ButtonDown / 4 ButtonUp | Button on the surface (moves and the release follow the press even outside) | 0 left, 1 right, 2 middle | surface coordinates |
| 5 Leave | The pointer left the surface | – | – |
| 6 Close | The window's close button was clicked | – | – |
| 7 Focus | Keyboard focus gained (1) or lost (0) | 1 / 0 | – |
| 8 Dismissed | A popup was hidden by a click outside it | – | – |
| 9 WindowsChanged | (shell) windows were added, removed, focused, hidden or retitled | – | – |

Key codes are Unicode scalar values for text, `\n` Enter, `\t` Tab, `0x08`
Backspace, `0x1b` Escape, `0xE000`–`0xE006` for Left, Right, Up, Down, Home,
End, Delete; `0x100000` is added for Shift+Tab.

## Surfaces

A surface is a memory object of `w * h` pixels (`u32`, `0x00RRGGBB`, rows
of `w` pixels) plus a layer and flags:

- layers: 0 background (wallpaper), 1 normal (windows), 2 top (taskbar,
  menus, full-screen setup);
- `FLAG_DECORATED` (`1 << 8`): the server draws a 38 px title bar above the
  content, a border, rounded corners and a shadow; the user moves the window
  by its title bar and closes it with its button;
- `FLAG_POPUP` (`1 << 9`): a click outside hides it and sends `Dismissed`.

Clicking a normal-layer surface raises it and gives it the keyboard focus;
showing a surface does the same (except background surfaces and popups).

## Messages

Coordinates travel packed as `x << 32 | y` (each an `i32`).

| Label | Name | Request | Reply |
|-------|------|---------|-------|
| 1 | `DISPLAY_HELLO` | `cap` = event ring | `data[0]` width, `data[1]` height |
| 2 | `DISPLAY_EVENTS` | `cap` = notification (`SEND`), `data[0]` bits | – |
| 3 | `SURFACE_CREATE` | `cap` = pixels, `data[0]` w,h, `data[1]` x,y (`i32::MIN` = let the server place a window), `data[2]` layer \| flags | `data[0]` surface id (hidden) |
| 4 | `SURFACE_TITLE` | `data[0]` id, `data[1]` length ≤ 32, `data[2..6]` UTF-8 | – |
| 5 | `SURFACE_PRESENT` | `data[0]` id, `data[1..5]` x, y, w, h in surface coordinates | – once on screen |
| 6 | `SURFACE_SHOW` | `data[0]` id, `data[1]` 1 show / 0 hide | – |
| 7 | `SURFACE_MOVE` | `data[0]` id, `data[1]` x,y | – |
| 8 | `SURFACE_DESTROY` | `data[0]` id | – |
| 16 | `WINDOW_LIST` | `data[0]` index (bottom first) | `data[0]` id (0 = none), `data[1]` bit 0 focused, bit 1 visible, title length `<< 8`, `data[2..6]` title |
| 17 | `WINDOW_ACTIVATE` | `data[0]` id | – (shows, raises and focuses; minimizes if already focused) |
| 18 | `CLIENT_NEW` | – | `cap` = new client capability, `data[0]` its badge |
| 19 | `CLIENT_GONE` | `data[0]` badge | – (its surfaces are destroyed) |
| 32 | `INPUT_KEY` | `data[0]` key code | – |
| 33 | `INPUT_MOUSE` | `data[0]` dx, `data[1]` dy (y down), `data[2]` buttons | – |

Errors: `EINVAL` (bad id or arguments), `EPERM` (privileged message from
the wrong badge), `ENOMEM` (no free slot).
