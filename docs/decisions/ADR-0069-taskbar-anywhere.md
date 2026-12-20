# ADR-0069: A taskbar on any edge, a floating style and icon shapes

- Status: accepted (2026-12-18)

## Context
The taskbar was fixed: a full-width strip at the bottom of the main
screen, 48 pixels tall, with coloured rounded-square app tiles. Valerio
asked to let the user move it (bottom, top, left, right, slimmer at the
top), to offer a floating bar with fully round ends, strong translucency
and minimal icons, and to let app icons be round, on the bar only or in
the whole system.

The display server reserved the bottom 48 pixels for the bar with a
constant, the shell drew the bar and placed the Start menu, the calendar
and the cards with coordinates that assumed the bottom edge.

## Decision
- **The taskbar is part of the appearance.** `foddi_gfx::theme::Taskbar`
  holds the edge (`BarEdge`), the style (docked or floating), the icon
  style (coloured tiles, soft tiles or one-colour line icons), the icon shape (rounded
  square or circle) and whether the shape applies outside the bar. It
  travels in bits 24–30 of the appearance code, so the display server and
  every program learn of a change at once, and it is saved in
  `FoddiOS/appearance` as `taskbar=`, `taskbar_style=`, `icons=` and
  `icon_style=` lines. A file without these lines gives the default bar.
- **One geometry for every edge.** The shell computes a `BarGeom` from the
  setting and the screen size: the strip it asks the display server for,
  the visible bar inside it, the buttons, the tray and the clock, laid out
  along the bar's main axis. Drawing, hit testing, tooltips, the Start
  menu, the calendar and the cards all take their positions from it. A
  vertical bar stacks the clock and the date and writes the keyboard
  layout under the tray icons. The bar at the top is slimmer (36 pixels)
  than at the bottom (48); on the sides it is 56 wide.
- **The floating style** is a sheet with round corners (17 pixels; it
  was a pill with a light rim until Valerio chose this shape on
  2026-12-20), centred on its edge with a 10 pixel margin and a soft
  shadow, over frosted
  glass (ADR-0070) with a lighter tint than the docked bar. Choosing it in
  Settings also turns on the one-colour icons, which the user can turn
  back.
- **The display server reserves what the bar takes.** `Taskbar::insets`
  gives the space on each side of the main screen; maximized windows and
  automatic window placement use it, and windows that are maximized when
  the bar moves are fitted again.
- **Icon shape.** `Taskbar::tile_radius` rounds the bar's tiles and their
  highlights. With "round icons everywhere", `ui::icon_radius` makes the
  tiles of the Start menu, the FoddiOS mark and the icon tiles of Settings
  round too; other programs get it by using the same helper.
- **Settings > Appearance > Taskbar** has the four edges as tiles with a
  small preview, and segmented controls for style, icons and shape.

## Consequences
- **The default (since 2026-12-20)** is the look Valerio chose: a
  floating bar at the bottom with soft icons in rounded squares. Until
  then it was the docked bar with coloured tiles, and most boot tests
  click that bar: their disks carry a `FoddiOS/appearance` that asks for
  it (`classic-bar` in the Makefile), so their coordinates hold. The
  tests without such a disk (bare, power, screens, installer, updates)
  run with the default bar and click it where it is. Choosing "Floating"
  in Settings turns coloured tiles into soft icons.
- Seven more bits of the appearance code are in use (24–30); 31 is free.
- **Soft icons (added 2026-12-20).** A third icon style between the
  coloured tiles and the one-colour icons: the tile is a faint neutral
  pane with a hairline (`ui::soft_tile`), and the glyph is drawn in a
  shade of the app's colour (lighter in dark mode, deeper in light
  mode), a little larger and with a thinner stroke (`ui::soft_ink`).
  Valerio chose it from a sheet of four styles and then on the real
  screen, with the floating bar at the bottom. That pair is the default.
- Programs that draw their own icon tiles keep rounded squares until they
  call `ui::icon_radius`.
- The design is FoddiOS's own: no artwork, icon or measurement is taken
  from another system.
