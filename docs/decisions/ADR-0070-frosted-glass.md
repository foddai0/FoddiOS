# ADR-0070: Frosted glass for the taskbar, menus and cards

- Status: accepted (2026-12-18)

## Context
The taskbar was translucent, but what was behind it showed through
sharp, which reads as a tinted sheet rather than as a material and hurts
legibility over a busy window. The Start menu, the calendar and the cards
were opaque. Valerio asked for a more "glass" look. Everything is
composed by the CPU, so a blur must stay cheap.

## Decision
- **The compositor blurs, the program tints.** A program asks the display
  server for glass below one rounded rectangle of an alpha surface
  (`SURFACE_GLASS`: rectangle and corner radius, a width of 0 turns it
  off). When composing, the server blurs what it has drawn so far inside
  that shape, then blends the surface over it. The surface draws its own
  translucent tint, rim and content. Programs never see the pixels of
  other programs.
- **A cheap blur** (`foddi_gfx::frost`): the area is averaged down to a
  quarter of its size (4 x 4 cells), blurred with two box passes on the small copy and stretched back
  with bilinear interpolation. Each screen pixel is read once and written
  once whatever the blur radius. The working memory is a fixed table
  in the display server: 880 KiB, enough for a pane of 1600 x 1100 pixels
  (320 KiB and 1024 x 640 before ADR-0095); a
  larger pane is simply not blurred.
- **Only what is being redrawn is read.** The blur reads pixels inside
  the pane only, and the server grows a redraw that touches a pane to the
  whole pane. So the result never depends on stale pixels, and nothing
  outside the pane is redrawn because of it.
- **`ui::glass_panel`** draws the panel of a flyout (rim, tint at 77%
  opacity, a faint light on the top edge) and returns the shape to hand
  to the server. The Start menu, the calendar and the notice cards use
  it; the taskbar draws its own tint (80% of its former opacity when
  docked, 58% when floating).

## Consequences
- A redraw of a small part of a pane (a hover highlight) now recomposes
  the whole pane: a taskbar strip or a menu, a few hundred thousand
  pixels.
- An animated wallpaper already redraws the screen for each frame; the
  blur adds the panes on top of it.
- Any program may ask for glass. The cost is bounded by the table size.
- Shadows around a pane are outside the glass shape and stay sharp.
