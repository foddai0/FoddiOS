# ADR-0014: Icons, Settings home and the lock screen

- Status: accepted (2026-12-11, after Valerio's first VirtualBox test)

## Context
After trying FoddiOS in VirtualBox, Valerio asked for real icons (the pack his product Maestrale uses), Settings laid out like Windows 11 Settings (account header, navigation on the left, a Home page with cards, rows with chevrons) but in FoddiOS's colours, a login screen like Windows' lock and sign-in screens, and File Station closer to Windows Explorer. He also asked to be able to type the API key when Claude is not connected.

## Decision
- **Lucide icons.** Maestrale uses `lucide-react`, so FoddiOS uses Lucide (ISC). `tools/icongen/gen_icons.py` reads the SVG files of `lucide-static`, flattens every element (paths with curves and arcs, circles, rectangles...) into polylines on the 24x24 grid and writes `libc/gfx/src/icons.rs`; only the icons FoddiOS uses are included, and the generated file is checked in (no network at build time). `foddi_gfx::icon` draws an icon at any size by measuring each pixel's distance to the nearest segment: coverage falls off over one pixel at half the stroke width, which reproduces Lucide's round caps and joins with anti-aliasing and no floating point. Icons are tinted with theme colours, not drawn on coloured tiles, except in the Dock.
- **Settings** gets a Home page (device header with a picture of the desktop and quick status, "Recommended settings", a Claude card), Maestrale's sidebar style (pill-shaped rows, 18 px icons, active row in the accent's soft fill) and the API key field on the Claude page (Connect / Disconnect), using the same `claude-d` calls as the Claude app. It is inspired by Windows' layout, not a copy of it.
- **Profile and lock screen.** The setup's language and name are saved in `/disk/FoddiOS/profile`. When a profile exists the shell starts on the lock screen (clock and date over the wallpaper; a click or a key shows the sign-in screen with the user's picture, name and "Sign in"). There is one local user and no password yet: accounts and passwords come with the accounts milestone, and the screens are ready for them. Without a disk nothing is saved and every boot starts with the setup, as before.
- **Clock face.** A 112 px Geist SemiBold face with digits and ':' only (`geist-semibold-112-digits.ffnt`, 58 KB) keeps the lock screen clock sharp without a scalable font renderer.

## Consequences
- New icons need a regeneration of `icons.rs` (add the name to the list in `gen_icons.py`).
- The F menu has no "Lock" item yet: the shell's event loop must first be able to hand the screen to the lock loop without dropping app events.
