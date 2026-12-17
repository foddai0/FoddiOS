# ADR-0041: Keyboard layouts in the display server

- Status: accepted (2026-12-17; backlog item D3)

## Context
The PS/2 and USB keyboard drivers each turned keys into characters with their own US table, so a second layout would have needed two copies, and a layout switch would have had to reach every keyboard driver. Valerio is Italian and types on Italian keyboards: `è`, `à`, `ò` and AltGr symbols such as `@` and `#` must work, and switching should be one click, as on other desktops.

## Decision
- **Drivers report positions, not characters.** `INPUT_KEY` now carries a key position, as a usage of the USB HID keyboard page, and the modifiers held (Shift, Ctrl, AltGr, Caps Lock). The USB driver sends the usages of its boot reports as they are; the PS/2 driver converts scancode set 1 into usages. Modifier keys stay inside the drivers.
- **One translation, in the display server.** The new host-tested crate `libc/keymap` (`foddi-keymap`) holds the layouts and the key codes; the display server keeps the layout in use and translates every key before routing it. `libfoddi::display::key` takes its codes from that crate, so programs are unchanged.
- **Layouts**: US English (as before) and Italian (the standard desktop layout: `è é + * ò ç à ° ù §`, AltGr for `@ # [ ] { } €`, Shift+7 for `/`). Caps Lock changes letters only. Ctrl with a text key always gives the US meaning of the key, so shortcuts such as Ctrl+C or Ctrl+Space stay on the same keys in every layout. There are no dead keys (the Italian layout needs none).
- **Switching**: the language code next to the clock (`ENG` / `ITA`) now shows the keyboard layout; a click switches to the next one (`KEYBOARD_LAYOUT`, system clients only; anyone may ask which is in use). The shell saves the choice in `FoddiOS/keyboard` and sets it again at the next sign-in. The layout does not follow the display language by itself: a US keyboard is the default, and the boot tests send US key positions.

## Alternatives
- *A layout table in each driver*: two copies, and the switch would need a message to every driver.
- *Scancodes in the protocol*: PS/2 set 1 does not cover every USB key, and USB usages are a published, complete list.
- *Translate in each program*: every program would need the layouts and the current choice.

## Consequences
- A driver that sends key codes the old way no longer works; both drivers in the tree were changed.
- The setup (M28) can offer the layout choice through the same request.
- More layouts are a table in `libc/keymap` and two catalog lines.
