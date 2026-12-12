# ADR-0020: Windows programs with windows (user32 and gdi32)

- Status: accepted
- Date: 2026-12-12
- Milestone: M21 (see ADR-0013 for the Windows subsystem as a whole)

## Context

M21 brings graphical Windows programs to FoddiOS: windows, messages,
input and GDI drawing, written from scratch from Microsoft's public
documentation, like the rest of winrun. Programs are never modified. The
first step must already run a real GUI-subsystem program end to end and be
checked by `make test`, which boots without a display for the Windows test
programs (init starts them).

## Decision

**Windows.** `user.rs` keeps window classes, windows and one message queue
per thread. A top-level window is a display surface the size of its client
area; the display server draws its title bar and border, so the window
rectangle is the client area plus those insets (1 px sides and bottom, the
title bar on top). Child windows have no surface: they draw into their
top-level window's pixels, clipped by their parents. Without a display
(programs started by init, a console program that already uses the display
for its console window) a top-level window is a pixel buffer in memory:
the program runs and draws exactly the same way, so tests can read the
pixels back with `GetPixel`. Handles: windows are small numbers from
0x10000, GDI objects from 0x4000000, both below 2^31 because programs
store handles in 32-bit variables.

**Messages.** Posted messages and input go to the queue of the window's
thread; `WM_PAINT` and `WM_TIMER` are made when the queue is empty, in the
documented order (sent, posted and input, paint, timers). A message sent to
another thread's window waits until that thread takes it (in its
`GetMessage`, `PeekMessage` or own `SendMessage`); the sender answers
messages sent to itself meanwhile, so two threads sending to each other do
not deadlock. A queue waits on a kernel notification object: posts from
other threads signal it, timers arm it with `notify_after`. The thread that
creates the first top-level window with the display reads the display's
events (its queue waits on the display's notification) and turns them into
`WM_KEYDOWN`/`WM_KEYUP` (the typed character travels in `MSG.lPrivate` for
`TranslateMessage`), mouse messages for the deepest child under the
pointer (or the capture), `WM_MOUSEWHEEL`, `WM_SYSCOMMAND SC_CLOSE`,
activation and focus, and resizing. Window procedures are called through
`threads::call_out`, without the winrun lock; nothing in `user` keeps a
reference to a window across such a call, because the program may destroy
it. Text in messages is converted between the A and W forms where the
caller and the window procedure differ (`WM_SETTEXT`, `WM_GETTEXT`,
`CREATESTRUCT` names).

**Drawing.** `gdi.rs` rasterizes on the CPU into 32-bit pixels
(`0x00RRGGBB`, the layout of 32-bit DIBs and display surfaces). Only
`MM_TEXT` exists; window and viewport origins move it. Shapes are drawn row
by row: the pen on the outline, the brush inside. Fonts are FoddiOS's
bundled Geist faces at their fixed sizes; a `LOGFONT` gets the nearest size
and weight, fixed-pitch requests get Geist Mono. Bitmaps are 32-bit; DIB
sections hand the program their bits directly, top-down or bottom-up.
`StretchDIBits`/`SetDIBitsToDevice` read 32, 24, 8, 4 and 1-bit DIBs.
Drawing into a window marks its top-level window "dirty"; the dirty part is
presented to the display when the thread runs out of messages (and on
`UpdateWindow`, `RedrawWindow`, `GdiFlush`).

## Alternatives

- One surface per child window: the display server would have to know
  about nesting and clipping; Windows itself draws children into the
  parent's surface, and so do we.
- Using `foddi_gfx::Canvas` for GDI: it cannot address bottom-up DIBs
  (negative stride) or apply raster operations, so `gdi` has its own small
  rasterizer; it reuses `foddi_gfx` for fonts and rectangles.
- Running window procedures on a dedicated GUI thread: simpler queues, but
  wrong for programs that check which thread runs their procedures, and
  `SendMessage` semantics depend on it.

## Consequences

- `gui.exe` (MinGW, GUI subsystem) runs in the boot test: classes, a main
  and a child window, painting, pixel checks, DIB sections, timers, posted
  and cross-thread sent messages, window data and text (exit code 43).
- Step 2 adds resources, dialogs from templates, the BUTTON, STATIC and
  EDIT controls (as window classes whose procedures are winrun functions
  reached through thunks, so programs can subclass them) and a clipboard;
  `dialogs.exe` checks them (exit code 45). Message boxes are dialogs made
  in code when there is a display; without one they are logged and
  answered with their first button, so programs started by init never
  wait for a user. The clipboard is per process until FoddiOS has a
  system clipboard service.
- Step 3 adds menus and accelerators. The menu bar is not part of the
  display's decorations: winrun draws it at the top of the window's own
  pixels, so a top-level window's surface holds the menu bar and the
  client area, and the client area starts below the bar. Open menus are
  drawn over the window's pixels and take the mouse and keyboard until
  they close (surfaces cannot yet show anything past their own edges);
  what they covered is repainted by the program. `menus.exe` checks the
  menu and accelerator functions (exit code 46).
- Step 4 adds `xnote.exe`, a small editor written for the tests, and the
  first check of a GUI program through the display: the persistence test
  drives it with keys and the mouse, checks a screenshot of its open menu
  and the file it saved.
- Step 5 adds scroll bars, list boxes and combo boxes. Scroll bars are
  non-client parts drawn by winrun. A combo box's drop-down list cannot
  be a top-level pop-up as in Windows (a surface cannot be placed
  relative to another yet), so it is a list box made as a child of the
  top-level window while it is open, painted again after anything that
  paints under it, and holding the mouse until it closes. `lists.exe`
  checks them (exit code 47).
- Step 6 adds COMDLG32.dll's Open and Save As dialogs, made in code from
  the standard controls rather than from a dialog template (there is no
  COMDLG32 resource to load). Without a display they answer at once like
  message boxes do, so test programs never wait. `filedlg.exe` checks
  them (exit code 48), and the persistence test uses the Save As dialog
  of `xnote.exe` on the desktop.
- Step 7 wraps long lines in multi-line edits that do not scroll
  sideways, breaking after the last space that fits. The line messages
  count lines as shown, as on Windows, so a program sees the same line
  numbers it would see there.
- Step 8 adds a system clipboard to the display server rather than a
  new service: the server already knows every graphical program, and a
  clipboard only matters to them. It holds one UTF-8 text with "\n" line
  ends and a sequence number; winrun mirrors its text formats there
  (converting to and from "\r\n") and keeps other formats per process.
  Any client may read it, which is acceptable while every program on the
  desktop is started by the user; a permission may be added later.
- Not yet: icons and cursors, regions,
  minimized/maximized state, or anti-aliased shapes. A DLL whose preferred
  base is in the display's surface area (from 0x2_0000_0000) is not yet
  kept away from it. These are the next steps of M21.
