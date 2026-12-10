# Display protocol (provisional)

The display server (`userland/servers/display`) owns the framebuffer.
Programs draw into a shared **surface** and ask the server to show parts of
it; the server draws the mouse pointer on top and forwards input. Constants
and a client (`libfoddi::display::Display`) are in
`libc/libfoddi/src/display.rs`. Drawing helpers are in `libc/gfx`.

## Surface

One memory object, created by the program:

| Offset | Content |
|--------|---------|
| 0 | Event ring (4 KiB header page) |
| 4096 | `width * height` pixels, `u32` `0x00RRGGBB`, rows of `width` pixels |

The event ring is single-producer (server) and single-consumer (program):
`head: u32` (next slot the server writes), `tail: u32` (next slot the
program reads), 8 reserved bytes, then 128 events of 16 bytes:
`kind: u32, code: u32, x: i32, y: i32`.

| Kind | Meaning | `code` | `x`, `y` |
|------|---------|--------|----------|
| 1 | Key pressed | key code | pointer position |
| 2 | Pointer moved | 0 | new position |
| 3 | Button pressed | 0 left, 1 right, 2 middle | position |
| 4 | Button released | as above | position |

Key codes are Unicode scalar values for text, `\n` Enter, `\t` Tab,
`0x08` Backspace, `0x1b` Escape, and `0xE000`–`0xE006` for Left, Right,
Up, Down, Home, End, Delete. `0x100000` is added for Shift+Tab.

## Messages

| Label | Name | Request | Reply |
|-------|------|---------|-------|
| 1 | `DISPLAY_INFO` | – | `data[0]` width, `data[1]` height |
| 2 | `DISPLAY_ATTACH` | `cap` = surface | – (`EINVAL` if too small) |
| 3 | `DISPLAY_EVENTS` | `cap` = notification (`SEND`), `data[0]` bits | – |
| 4 | `DISPLAY_PRESENT` | `data[0..4]` x, y, w, h | – once copied to the screen |
| 16 | `INPUT_KEY` | `data[0]` key code | – (input badge only) |
| 17 | `INPUT_MOUSE` | `data[0]` dx, `data[1]` dy (y down), `data[2]` buttons | – (input badge only) |

`init` gives the PS/2 driver a capability with badge 1 (input) and the
program a capability with badge 2; the server refuses `INPUT_*` from any
other badge with `EPERM`.

Only one surface is shown at a time; a new `DISPLAY_ATTACH` replaces it.
Windows and several programs on screen come with the desktop (M12).
