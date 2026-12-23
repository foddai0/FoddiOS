# ADR-0054: The app registry

- Status: accepted (2026-12-18). Several apps are being written at once (Calendar, Weather, Calculator, a models app, a redesign of the shell); each one had to edit the shell's hard-coded app table, the shared string catalogs and the desktop tests' screen coordinates, so their changes collided.

## Decision
- **One manifest per app**: `app.txt` in the app's folder (`apps/<id>/` for bundled apps, ADR-0052; `userland/apps/<id>/` for system apps), one `key value` per line:

  | Key | Meaning |
  |-----|---------|
  | `id` | program name and app id (lower case, digits, `-`) |
  | `version` | the app's own version (bundled apps) |
  | `name.en`, `name.it` | the app's name, shown in the Start menu, the taskbar and the Settings app list |
  | `icon` | a Lucide icon of `foddi_gfx::icons` (`GLOBE`, `FOLDER`...) |
  | `color` | the tile colour as six hex digits, or `brand` for the theme's accent |
  | `service` | what the shell gives it besides the display: `none`, `files`, `net`, `netfiles` (netd and the vfs), `accounts` (as `netfiles`, then `authd` for the app's own secrets: ADR-0096), `claude`, `settings`, `updates`, `system`, `storage`, `terminal` (the vfs, system control, claude-d and a netd badge), `models` (llmd, the Local models app), `mail` (netd, the vfs, a claude-d badge without tools, a shell badge that opens Calendar only, and `authd` as for `accounts`: ADR-0093), `installer`, `monitor` (system control, a look-only netd badge (`BADGE_LOOK`, SEC8: attach, counters and status only), and storaged's look-only badge: the Task Manager, ADR-0068) |
  | `order` | position in the Start menu (smaller first) |
  | `pinned` | `yes`: also a button on the taskbar |
  | `system` | `yes`: may change system-wide display settings |

  An `app.txt` without `icon` is not shown in the Start menu.
- **The shell's table is generated** from the manifests at build time (`userland/apps/shell/build.rs` writes `APPS`, `PINNED`, `CLAUDE_APP` and `BUNDLED`). Adding an app means adding its folder and `app.txt` (and its entry in the userland workspace and `USER_PROGRAMS`); the shell's code does not change.
- **App strings without shared files**: `foddi-locale`'s build script appends `app.<id> = <name>` from every manifest and the app's own catalogs `apps/<id>/locale/en.txt` and `it.txt` to the shared catalogs of `locale/`. They are still localization catalogs (the CLAUDE.md rule holds), only kept with the app.
- **Opening apps from tests by id**: the Start menu searches as the user types. Ctrl+Escape (a system shortcut the display server sends to the shell, like Ctrl+Space) opens it, the keys go to it while it is open, Enter opens the first app whose name or id contains the text, Escape closes it. The boot tests' `app:<id>` action (`tools/qemu-keys.py`) types Ctrl+Escape, the id and Enter, and waits until the shell says it opened that app; tests use it instead of the coordinates of taskbar buttons and menu rows, which move as apps are added.

## Alternatives
- **A registry file read at run time**: needs parsing in the shell and a file in the initrd for no gain while every app is built with the system; generation keeps the table checked at compile time (an unknown icon or service fails the build).
- **Keeping the hard-coded table**: every new app edits the same lines of the shell.

## Consequences
- The shell's order of apps is the manifests' `order`, pinned apps first.
- While a popup of the shell (the Start menu, the calendar, the notification list) is open, keys go to it rather than to the focused window.
- The existing desktop tests keep their coordinates until they are next touched; new tests use `app:<id>`.
