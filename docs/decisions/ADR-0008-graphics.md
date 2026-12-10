# ADR-0008: Graphics stack

- Status: accepted (2026-12-10, M11)

## Context
FoddiOS must boot into a graphical setup and then a desktop with a mouse
pointer, in the Maestrale design style (Geist type, pill buttons, soft
colours). There is no GPU driver: the bootloader gives us a linear
framebuffer. Everything is drawn by the CPU.

## Decision
- **A display server owns the framebuffer.** Programs never map it. Each
  program draws into its own shared surface (a memory object) and asks the
  server to show dirty rectangles. The server composes the pointer on top,
  so moving the mouse costs only a small copy and never wakes the program.
- **Input goes through the display server**, which knows the pointer
  position and which program is shown. The PS/2 driver handles keyboard and
  mouse together (they share the i8042 controller) and reports raw events
  with a badged capability that only it holds.
- **Events travel through a ring in the surface** plus a notification, not
  as IPC messages: the program can wait on one notification for input and
  for its own timers (caret blink, animations).
- **Software rendering in `libc/gfx`**: rectangles, rounded rectangles and
  circles with 16-level anti-aliasing (4x4 supersampling, integer only, no
  floating point in user programs), alpha masks, and text.
- **Fonts are rasterized at build time** (`tools/fontgen/gen_ffnt.py`,
  Pillow/FreeType) into FFNT files with 8-bit alpha per glyph, at the sizes
  the UI uses, and bundled into the programs. No font engine at run time.
  Geist is used under the SIL Open Font License.
- **Widgets are immediate-mode drawing functions** (`foddi_gfx::ui`) with
  the Maestrale tokens; programs keep their own state and redraw only the
  rectangles that changed, with the canvas clipped to that region.
- **Strings come from `locale/` catalogs** (`foddi-locale`), English by
  default and Italian, chosen at setup.

## Alternatives
- Letting programs draw straight to the framebuffer: no pointer, no
  isolation between programs, impossible to have windows later.
- A run-time TrueType rasterizer: large and complex for a first version;
  fixed sizes are enough for a designed UI. Can come later for scaling.
- A retained widget tree: more code and allocation for no gain at this size.

## Consequences
- Since M12 the server composes several surfaces in layers (background,
  windows, top) into a back buffer and draws window frames itself
  (server-side decorations): every window looks the same and can be moved
  even when its program is busy. The desktop shell is an ordinary client
  with extra rights (window list, minting app capabilities).
- Text sizes are limited to the rasterized set; new sizes mean re-running
  the generator.
- Rendering speed depends on the CPU; full-screen redraws are avoided by
  redrawing only dirty rectangles.
- A surface mapping is never removed (no `mem_unmap` yet): the server's
  address space only grows. Fine for now; `mem_unmap` will fix it.
- On 2026-12-10 Valerio chose a new look from a reference picture: dark
  graphite surfaces with a warm orange accent, a menu bar at the top (app
  menu, app in front, date and time), a floating Dock at the bottom and
  windows with a centred title and a round close button. The colour tokens
  in `foddi_gfx::ui::color` keep semantic names, so a light theme can come
  back as a second set of values; the Maestrale type and proportions stay.
