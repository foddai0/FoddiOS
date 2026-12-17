# ADR-0060: The FoddiOS design system ("Aurora")

- Status: accepted (2026-12-18)
- Extends: ADR-0008 (graphics foundation), ADR-0014 (UI refresh and taskbar),
  ADR-0016 (title bar buttons), ADR-0031 (themes and light/dark mode)

## Context
After watching the release demo, Valerio said the first-boot screen "is not a real
onboarding" and that FoddiOS still looks like a generic Linux desktop: it has no style of its
own. He likes how Windows 11 and macOS *behave* (the taskbar, the Start menu, Settings, the
flyouts, the animations) and wants FoddiOS to feel like a desktop operating system made with
care, with its own identity. His requests, in his order:

1. a real onboarding (out-of-box experience), polished and animated;
2. Maestrale blue in dark mode as the default look, not orange;
3. a choice of wallpapers in Settings > Appearance, including **animated aurora wallpapers whose
   colours follow the theme** (blue aurora with Maestrale, orange aurora with Orange), also on
   the lock and sign-in screens;
4. a profile picture the user chooses;
5. a better taskbar, Start menu, flyouts and app icons.

Two constraints shape every choice below:

- **FoddiOS draws in software.** There is no GPU acceleration yet (ADR-0049 plans one), so the
  display server composes with the CPU, and QEMU's TCG (used by `make test`) is much slower
  than real hardware. Every effect has to be cheap or degrade gracefully.
- **Our own look.** We learn from how other systems behave, but copy none of their assets:
  no Microsoft, Apple or Anthropic icons, logos, wallpapers, sounds or fonts, and no
  pixel-for-pixel imitation of their layouts. Common behaviour (a centred taskbar, a Start
  menu with a search field, a quick settings flyout) is functional and familiar to users, so we
  reuse the idea; the drawings, colours, layouts and wording are ours, and the overall look
  must not be mistaken for Windows or macOS.

## Decision

### 1. Principles
1. **Light, not chrome.** Depth comes from a softly lit background (the aurora) seen through
   translucent surfaces, not from heavy borders or bevels.
2. **Calm by default.** Dark graphite surfaces, one accent colour, generous spacing, few lines.
3. **Motion explains.** Every animation tells the user where something came from or went;
   nothing moves only to decorate, except the wallpaper, which moves slowly enough to be
   ambient. All motion stops when "Animations" is off in Settings > Appearance.
4. **Cheap to draw.** An effect that costs more than a few milliseconds per frame on a
   1920 x 1080 screen in software is redesigned, not shipped.
5. **Familiar where it helps.** Places users look for things (Start at the bottom, the clock
   at the bottom right, Settings with a sidebar) stay where Windows users expect them.

### 2. Colour
The two-layer token system of ADR-0031 stays (primitives, then semantic `Neutral` and `Brand`
tokens; programs use only `foddi_gfx::ui::color`). Changes:

- **Default appearance: Maestrale, dark** (`Appearance::DEFAULT`). Orange and Violet remain as
  themes. The display server, the shell and every program start from `DEFAULT`, so a system
  without a saved `FoddiOS/appearance` is blue.
- **Aurora colours per theme** (new `Brand` tokens, step 3): each theme gets an aurora palette
  of a night sky (`aurora_sky`, two stops) and three light colours (`aurora_lights`). They are
  richer than the UI accent (Maestrale's aurora uses blues close to Maestrale Lab's #2453c4,
  with a cyan and a deep indigo), because a large slow light behind the windows reads as
  atmosphere, while the same saturation on a button would shout.
- **Materials.** Two translucent surface materials, named after the Sardinian wind that gives
  the Maestrale theme its name:
  - *Mist* (flyouts, Start menu, quick settings, notification cards): `surface` at alpha
    ~232 (dark) / ~238 (light) with a 1 px inner highlight at the top (white, alpha 18).
  - *Haze* (taskbar, lock screen panels): `taskbar` at alpha ~210, the same highlight.
  A real background blur is too expensive in software, but the aurora is itself a very smooth
  image, so a translucent surface over it already looks frosted. Over windows the surfaces
  stay readable because their alpha is high.
- Contrast stays tested (WCAG 2.1 AA, `libc/gfx` host tests) for every theme and mode,
  including the new tokens used for text.

### 3. Spacing, sizes and radii
- **Spacing scale** (`ui::space`): 4, 8, 12, 16, 20, 24, 32, 40, 48, 64. Layouts use only these.
- **Radii** (`ui::size`): 4 small (chips, check boxes), 6 controls (buttons, fields; today's
  `CONTROL_RADIUS`), 10 menus and windows, 14 cards and panels, 24 onboarding sheets, full for
  pills and avatars.
- **Hit targets** are at least 32 x 32 px; taskbar buttons are 40 x 40 in a 48 px taskbar.
- **Elevation** (shadow blur / offset / alpha in dark mode): desktop items 0; windows 24/8/150
  (unchanged); flyouts and menus 32/10/170; dialogs and the onboarding sheet 40/12/180. Light
  mode uses the same geometry at roughly half the alpha.

### 4. Typography
Geist (SIL OFL 1.1, already bundled) for everything, Geist Mono for code and consoles. The
type ramp, with the faces built at fixed sizes by the font tool:

| Role | Face and size | Line height |
|------|---------------|-------------|
| Clock (lock screen) | Semibold 112, digits only | – |
| Display (onboarding titles) | Medium 44 | 52 |
| Title (page titles) | Medium 28 | 36 |
| Subtitle | Medium 20 | 28 |
| Body strong | Semibold 16 / Medium 16 | 24 |
| Body | Regular 16 / Regular 14 | 24 / 20 |
| Caption | Regular 14 in `muted` | 20 |

Sentence case everywhere; no all-caps labels. Every string goes through the `locale/`
catalogs (English default, Italian).

### 5. Motion
A small animation module in `foddi_gfx` (`anim`) gives every program the same timing:

- **Durations**: *instant* 0 ms (state changes with Animations off), *micro* 100 ms (hover,
  press), *short* 167 ms (fades, tooltips), *medium* 250 ms (flyouts, Start menu, toasts),
  *long* 400 ms (onboarding page transitions, sign-in), *hero* 700 ms (the first greeting).
- **Easing curves** (fixed-point, no floating point needed):
  - *decelerate* (cubic ease-out) for things that enter;
  - *accelerate* (cubic ease-in) for things that leave, at about 70% of the entering time;
  - *standard* (ease-in-out) for things that move from one place to another;
  - *spring* (a light overshoot of ~4%) only for the onboarding's checkmark and avatar pop.
- **Patterns**: flyouts and the Start menu rise 12 px while fading in; pages of the onboarding
  slide 32 px and fade (forward from the right, back from the left); dialogs scale from 96%;
  the desktop appears after sign-in with a fade from the lock screen.
- **Frame pacing**: animations are driven by the program's own timer (`notify_after`) at
  ~60 Hz for areas under about a fifth of the screen and at ~30 Hz for larger ones; every
  frame presents only the rectangle that changed. A frame that would land after the
  animation's end draws the end state, so slow machines skip frames instead of slowing down.
- **Animations off** (Settings > Appearance, saved as `animations=off` in `FoddiOS/appearance`)
  makes every duration instant and freezes the aurora on one frame. It is a respect for users
  who are bothered by motion, and a help on slow virtual machines.

### 6. Wallpapers
- A **wallpaper picker** in Settings > Appearance offers: *Aurora* (animated, the default),
  *Aurora still* (the same image, not moving), *Dunes* and *Sea* (still, procedural, drawn by
  FoddiOS's own code from the theme's colours), and *Plain* (the theme's gradient only). All
  are generated by code: no image files, nothing licensed from anyone. The choice is saved as
  `wallpaper=<id>` in `FoddiOS/appearance`.
- **Aurora**: three or four soft curtains of light, each a band whose height follows a sum of
  slow sines along x, coloured from the theme's `aurora_lights`, over the `aurora_sky`
  gradient, plus a faint grain of fixed stars. It is evaluated on a coarse grid (one sample
  per 8 x 8 pixels), upsampled bilinearly with ordered dithering, and advances at 8 frames
  per second with motion slow enough (a full cycle takes minutes) that the low rate is not
  visible. The shell pauses it while a window is maximized or covers most of a screen, while
  the screen is locked by a screen saver, and when Animations are off.
- The **lock and sign-in screens and the onboarding** draw the same aurora, so the system
  has one face from the first boot.

### 7. Iconography
- **Glyphs** stay Lucide (ISC licence, ADR-0014), drawn as polylines by `foddi_gfx::icon` at
  1.75 px stroke for 20 px icons, 2 px for 24 px and above.
- **App icons** get one consistent FoddiOS style (step 5): a rounded square tile (radius 28% of
  the size, close to a squircle), filled with a diagonal two-stop gradient of the app's own
  hue, a soft top highlight and a white glyph centred at 55% of the tile. Each app keeps a
  fixed hue so it is recognisable in every theme (Files amber, Settings slate, Claude indigo,
  Browser cyan, Task Manager violet, Disk Manager green, Terminal graphite, About teal). The
  Claude app's tile uses FoddiOS's own indigo and a neutral glyph (a chat bubble), never
  Anthropic's logo, its spark mark or a look-alike, and never Anthropic's brand colours.
- System icons in the taskbar tray (network, sound, language, Claude) are monochrome glyphs in
  `foreground`, never tiles.

### 8. Components (behaviour learned from Windows 11 and macOS, drawn our way)
- **Taskbar**: 48 px, *Haze* material, centred Start button and app tiles with a small pill
  under running apps (longer and in the accent colour for the app in front); tray at the right
  with Claude, keyboard language, network, then time and date; hover shows the name in a
  tooltip after 500 ms.
- **Start menu**: *Mist* sheet that rises from the taskbar; a search field at the top (typing
  anywhere on an open Start menu searches apps and settings), a grid of pinned apps (4 x n
  tiles with names), and a footer with the user's picture and name (opens Settings > Account)
  and the power button with a small menu (Lock, Restart, Shut down).
- **Quick settings flyout** (from the tray): tiles for network, Animations, light/dark mode
  and theme accent, and a link to Settings.
- **Calendar and notifications**: the existing calendar flyout and notification centre get the
  *Mist* material and the motion above.
- **Windows**: frames stay as in ADR-0016; the focused window's title bar is a hair lighter.
- **Settings**: sidebar with icons and the user's card at the top; each page is a stack of
  rounded *cards* (14 px radius) of setting rows: icon, title, description, control at the
  right; sub-pages show a breadcrumb title ("Appearance > Wallpaper").

### 9. Onboarding (out-of-box experience)
A full-screen flow over the aurora, one question per page, on a centred sheet (*Mist*, radius
24) with a progress indicator of dots:

1. **Hello**: the FoddiOS mark and a greeting that changes language every two seconds
   ("Hello", "Ciao"); Get started.
2. **Language and keyboard**: English or Italiano, with the keyboard layout preselected from it.
3. **Your name**: one field, with a friendly line about what it is used for.
4. **Profile picture**: the initial on a gradient in one of eight colours, or a picture from
   the disk (PNG or JPEG, cropped to a circle); can be changed later in Settings.
5. **Appearance**: theme (Maestrale, Orange, Violet) and mode (dark, light) with a live
   preview: the aurora behind the sheet changes colour as the user picks.
6. **Claude**: what Claude can do on FoddiOS, and a short notice that, once connected, what the
   user writes and the files Claude reads are sent to Anthropic (a US company) with the user's
   own key, under Anthropic's terms and privacy policy; "Connect now" (the existing key flow)
   or "Later". Nothing is sent until a key is connected. FoddiOS works fully without a key.
7. **All set**: a checkmark, then the sheet fades away and the desktop rises in.

Back works on every page (button and Escape); Enter continues; Tab moves between controls. The
profile (`FoddiOS/profile`) gains `picture=<id>` (a colour index or `file`) and the picture
itself is saved as `FoddiOS/avatar.png`, 256 x 256 px. The picture stays on the local disk: it
is never sent to Claude or shown by the web admin panel unless the user signs in there.

### 10. Delivery
In steps, each a pull request to `develop` that passes the local gate:
1. this ADR and the Maestrale dark default;
2. the onboarding flow and the motion module;
3. the aurora wallpapers, the picker and the lock and sign-in screens;
4. profile pictures (onboarding, Settings > Account, Start menu, lock screen);
5. the taskbar, Start menu, flyouts and the app icon set.

## Alternatives
- **Copy the Windows 11 look closely** (Fluent icons, Segoe-like type, the "bloom"
  wallpaper). Rejected: those are Microsoft's assets and trade dress, and FoddiOS would look
  like an imitation. We keep the behaviour users know and draw everything ourselves.
- **A real blur (acrylic) behind flyouts.** A 30 px Gaussian blur of the area behind a 400 x
  600 flyout costs tens of milliseconds per frame in software. Translucency over the smooth
  aurora gives most of the effect for almost nothing; real blur can come with the GPU driver.
- **Video or image-sequence wallpapers.** Large files and costly decoding; a procedural aurora
  is a few hundred lines, follows the theme colours exactly and costs little.
- **Keep orange as the default.** Valerio prefers Maestrale blue in dark mode.

## Consequences
- `Appearance::DEFAULT` is Maestrale dark; boot tests that looked for the orange accent on a
  fresh system look for the Maestrale accent instead.
- New `foddi_gfx` modules: `anim` (durations, easing, timelines), `aurora` (the wallpaper),
  later `avatar` and the app tile drawing.
- `FoddiOS/appearance` gains `wallpaper=` and `animations=` lines; old files keep working
  (missing lines keep the defaults).
- The demo video and the README screenshots are re-recorded after steps 2 and 3.
