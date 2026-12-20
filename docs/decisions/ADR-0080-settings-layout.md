# ADR-0080: The layout of Settings

- Status: accepted (2026-12-20)

## Context
Settings grew page by page: a menu on the left, a large title, cards on
the window's background. After a design review Valerio asked for a look
of its own, on the model of the settings of his Maestrale design (the
source of the FoddiOS themes, ADR-0062): a calm frame around one sheet,
quiet headers, generous round corners.

Many boot tests drive Settings by coordinates, so the places of the menu
rows, of the cards and of the controls should not move without need.

## Decision
- **One frame, one sheet.** The window is filled with the `surface`
  colour, which the menu shares; the page is a sheet in the `canvas`
  colour with a 16 pixel radius and a one pixel border, set 8 pixels in
  from the top, right and bottom edges. Cards stay `surface` on the sheet.
- **Quiet headers.** A section's title is 20 pixels, medium weight, with
  one muted line under it that says what the page is for
  (`settings.desc.*`, English and Italian). A sub-page shows the path
  ("Section > page") in the same size; the section's name goes back.
- **Rounder cards**: 12 pixels instead of 8.
- **Same places.** Menu rows, cards and controls keep their coordinates.
- **Pills (step 2).** Push buttons and segmented controls are pills in
  the whole system (`foddi_gfx::ui::button`, `ui::segmented`): their ends
  are half as round as they are tall. Text fields keep their corners, so
  a field and the button next to it read as different things.
- **Switches stay on the right.** A settings row is a label and a
  description on the left with its control on the right, which is also
  the model's list row; nothing moves.
- A later step, on its own: group labels in the menu.

## Alternatives
- **A menu that replaces itself with the sub-page's own menu**, as the
  model does on the web. Settings has two levels at most, and the path in
  the header already says where one is; not now.
- **Move everything to a new grid at once.** Every test that clicks in
  Settings would have to change in the same commit; small steps keep the
  gate meaningful.

## Consequences
- Settings no longer looks like a window with cards on a flat background;
  the frame and the sheet are its own.
- Each section needs a description line in both languages.
- The header is lower than before; the space under it is used by the
  description.
