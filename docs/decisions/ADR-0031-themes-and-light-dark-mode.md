# ADR-0031: Themes and light/dark mode

- Status: accepted (2026-12-17)

## Context
Until now FoddiOS had one look: dark graphite surfaces with an orange
accent (ADR-0008, ADR-0014), as constants in `foddi_gfx::ui::color`, plus
a few dozen colours written straight into the apps, the shell and the
display server. Valerio asked for an Appearance section in Settings with
colour themes (the orange one, a blue one close to his Maestrale Lab brand
but calmer than its #2453c4, and a violet one), and for every theme to work
in both light and dark mode. That needs the whole interface to draw with
design tokens.

## Decision
- **Two layers of colours** in the new `foddi_gfx::theme`:
  - *primitives* (`theme::palette`): meaningless ramps, 50 (lightest) to
    950 (darkest), one per theme (`ORANGE`, `MAESTRALE`, `VIOLET`), plus a
    graphite ramp for dark mode, a paper ramp for light mode and status
    hues;
  - *semantic tokens*: `Neutral` (surfaces, text, borders, window frames,
    taskbar, shadows, status colours) chosen by the **mode**, and `Brand`
    (accent fills, selection, focus halo, accent text, wallpaper) chosen by
    the **theme and the mode**. Programs use only semantic tokens, through
    `foddi_gfx::ui::color::<token>()`.
- **Themes only swap the brand.** Every theme maps the same ramp steps:
  in dark mode the accent is step 500 with dark text on it (light accent on
  dark surfaces, as Material 3 does), hover 400, pressed 300, the selected
  row 950 with 300 text; in light mode the accent is step 600 with white
  text, hover 700, pressed 800, the selected row 100 with 800 text. A new
  theme is one more ramp and two wallpaper rows.
- **Contrast is tested.** `libc/gfx` is now a host-tested crate: a test
  computes WCAG 2.x contrast ratios for every theme in both modes and
  fails below 4.5:1 for text pairs (body, muted, accent text, text on the
  accent, on selected rows, on hover fills, status colours, title bars,
  taskbar, tooltips) and 3:1 for shapes that show a control's state (the
  accent on the canvas and on surfaces, switch outlines). Disabled controls
  and decorative borders are exempt, as in WCAG. Consequence for the
  default look: the dark orange buttons now have dark text, since white on
  #ec7a32 is only 2.8:1; the orange itself is unchanged.
- **Maestrale blue**: the hue of #2453c4 with about half the saturation
  (light accent #4565a6, dark accent #6383c6). **Violet**: #6c4fbd / #8d6fd7.
- **The display server owns the setting.** `DISPLAY_HELLO` answers the
  current appearance (`theme | mode << 8`), `APPEARANCE_SET` (shell and
  system clients) changes it, and every client gets `AppearanceChanged`
  with the new code; programs call `theme::apply(code)` and redraw. The
  server draws window frames with the same tokens. The current appearance
  is a per-process static (an atomic), so drawing code does not pass a
  theme around.
- **The shell saves it** in `FoddiOS/appearance` (`theme=` and `mode=`
  lines) when it sees `AppearanceChanged`, and sets it at boot before the
  lock screen, so the whole session starts in the saved look. Settings only
  asks the display server; there is one writer.
- **Settings > Appearance** replaces the "Personalization" placeholder:
  a Mode card (Light, Dark) and a Theme card (Orange, Maestrale, Violet),
  each choice a tile with a small desktop drawn with that choice's own
  tokens (the real wallpaper painter, `ui::wallpaper`, at small size).
- **The lock and sign-in screens stay dark** in both modes (a scene with
  white text, like a photo lock screen) but follow the theme.

## Alternatives
- *One token set per theme and mode, written by hand* (6 full tables):
  more freedom, but themes would drift apart and a new theme would cost a
  full table. Deriving the brand from ramp steps keeps them consistent.
- *Passing a theme value to every widget*: explicit, but it touches every
  drawing call for nothing, since a process draws with one look at a time.
- *Settings saving the file itself*: two writers (Settings and the shell's
  boot code) and no way for the change to reach programs that are already
  running.
- *White text on the dark-mode accent*: keeps the old buttons pixel for
  pixel but fails AA for every theme's light accent.

## Consequences
- Colours with no semantic meaning (file type tints in Files, category
  colours of partitions, app tiles, Claude's brand colour) stay as they
  are; those that must change with the mode use `color::by_mode(dark,
  light)`.
- Web pages in the browser keep their own colours; the browser's built-in
  pages (`about:home`, errors) are still light and orange for now.
- Windows programs (winrun) pick up the appearance when they start, not
  while they run.
