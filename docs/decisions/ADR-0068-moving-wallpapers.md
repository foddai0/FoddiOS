# ADR-0068: Wallpapers that move and follow the theme

- Status: accepted (2026-12-18)

## Context
FoddiOS had one wallpaper: a still gradient with soft glows in the theme's
colours (ADR-0031). Valerio asked for backgrounds the user can choose in
Settings > Appearance, and for animated ones: an aurora whose colours
follow the accent colour (blue with Maestrale, orange with Orange), on the
desktop and behind the lock and sign-in screens.

Everything is drawn by the CPU (there is no GPU acceleration yet), the
shell had a 64 KiB stack (128 KiB since the aurora preview went into Settings) and no heap, and the boot tests run under
emulation, where the same code is tens of times slower. A wallpaper that
moves must not make the desktop slower to use, on any of these.

## Decision
- **Four wallpapers, all procedural** (`foddi_gfx::theme::Wallpaper`):
  *Aurora* (curtains of light over a night sky, the default), *Currents*
  (large soft lights drifting through each other), *Glow* (the still
  wallpaper FoddiOS had) and *Plain* (a still gradient). No picture files:
  each is computed from five colours, so it fits any screen size and every
  theme and mode. Light mode gets pastel versions of the same pictures.
- **The colours are tokens.** `Brand` gained `aurora_sky` (top and bottom)
  and `aurora_lights` (three lights) for every theme in both modes. The
  first light is close to the theme's accent; the other two are its
  neighbours on the colour wheel, so the picture is not flat.
- **The wallpaper is part of the appearance.** `Appearance` carries it in
  bits 20–23 of its code, next to the theme and the mode; the display
  server already tells every program when the appearance changes, and the
  shell saves it in `FoddiOS/appearance` (`wallpaper=<id>`). A file saved
  before this change has no such line and gets Aurora. Settings has a new
  page, Appearance > Background, with a picture of each wallpaper in the
  current theme.
- **Drawn on a coarse grid.** `foddi_gfx::aurora` evaluates the picture
  once every 8 pixels each way, in 10-bit colour, and fills the pixels in
  between by bilinear interpolation, with an ordered dither down to 8 bits
  (no banding in the dark gradients). A 1920 x 1080 frame is about 33,000
  samples and one interpolation per pixel: about 16 ms (the `speed` test of `libc/gfx` on the development
  machine) on a current
  desktop processor, in integer arithmetic only, with under 24 KiB of
  stack. Small pictures (the previews in Settings) use a finer grid.
- **A bounded share of the processor.** The shell draws a frame, measures
  how long drawing it and composing the screen took, and waits at least
  eight times as long before the next one, and never less than 125 ms. A
  moving wallpaper therefore takes at most about an eighth of one
  processor: on fast hardware it runs at up to 8 frames per second. Where
  a frame takes more than 50 ms (an old computer, or an emulated one, as
  in the boot tests) the wait is forty times the frame instead, up to ten
  seconds: each frame
  holds up the display server for that long, so there the wallpaper moves
  once every few seconds and leaves the machine to the user. The motion is
  slow (the waves take minutes to come round), so low frame rates still
  look smooth.
- **Time is the time since boot**, so the lock screen and the desktop
  continue each other's motion, and a picture drawn once (the previews)
  uses a fixed moment.

## Alternatives
- *Photos or bundled pictures*: they would need an image per theme, mode
  and screen size, a licence for each, and megabytes in the ISO.
- *Animating in the display server*: it would save the copy of the
  wallpaper surface, but the server would have to know about wallpapers.
  The shell already owns one background surface per screen.
- *A fixed frame rate*: simple, but under emulation the wallpaper alone
  would keep the processor busy and slow every boot test.
- *Per-pixel evaluation*: about 60 times more work for a picture that has
  no detail finer than the grid.

## Consequences
- The default desktop now moves. Screenshots taken by the tests no longer
  have fixed wallpaper pixels: `tools/check-screen.py` gained `X,Y!=RRGGBB`
  and `moved=OTHER`, and the desktop test checks that two pictures taken
  a frame apart differ and that Glow and Aurora can be chosen.
- The wallpaper still redraws while a maximized window hides it. Skipping
  that needs the display server to tell the shell what is visible; it is
  noted in `docs/BACKLOG.md`.
- Turning animations off (ADR-0062, `animations=off`) stops the moving
  wallpapers too: the shell draws no further frames on the desktop or the
  lock screen.
