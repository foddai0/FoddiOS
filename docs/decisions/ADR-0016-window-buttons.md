# ADR-0016: Title bar buttons and maximized windows

- Status: accepted (2026-12-12, at Valerio's request)

## Context
Windows had one round close button at the left of the title bar. Valerio asked for the classic desktop arrangement instead: minimize, maximize and close at the top right. Minimizing already existed (from the taskbar). Maximizing did not: a surface was a fixed block of shared memory, and neither the protocol nor the apps could change a window's size.

## Decision
- **Buttons.** The display server draws three buttons at the right end of the title bar (46 px wide, as tall as the bar): Lucide's `minus`, `square` (`copy` while maximized) and `x`, in the title's colour. Under the pointer a button gets the control hover fill; the close button turns the theme's danger red with a white cross. The title stays centred. A double click on the title bar acts like the maximize button.
- **Minimize** is done by the server alone (it hides the window); the taskbar brings it back as before.
- **Maximize needs the program.** The server cannot scale pixels usefully, so it asks: it sends a `Resize` event with the size that fills the screen, and the window changes only when the program has redrawn and answers with `SURFACE_RESIZE`. The server keeps the old rectangle and sends its size back on the next click. Programs opt in with `FLAG_RESIZABLE`; on the others the button is greyed out. Files (and its text viewer), Claude and Settings opt in; the small dialogs (Welcome, About) do not.
- **Memory only grows.** The kernel has no `mem_unmap` yet. A surface therefore keeps its memory when the new size fits in it (the program redraws with the new row length) and gets new memory only when it needs more. Going back and forth between two sizes costs nothing after the first time; each larger size leaves one unused mapping behind in the program and in the display server. _Update (merge with ADR-0017):_ the display server now unmaps the old memory once the program has drawn into the new one; the programs still keep theirs.
- **No free resizing yet.** Dragging a window's edges needs the same protocol plus continuous redraws; it will come with layouts that adapt to any size.

## Alternatives
- *Scale the pixels in the server*: blurry text and wrong proportions.
- *Allocate every resizable surface at screen size from the start*: simple, but 4 MB per window at 1280x800 and wrong as soon as a larger screen is attached.
- *Add `mem_unmap` first*: the right fix for the leak, but a kernel change (tracking mappings per address, TLB handling) that deserves its own step.

## Consequences
- A program that answers `Resize` late shows the old window a little longer; one that never answers keeps its size.
- Between the redraw and the answer the server may briefly compose the reused memory with the old row length (only if something else forces a redraw of that area in between).
- Settings keeps its fixed layout at the top left of a maximized window; Claude's and Files' layouts follow the window.
- `mem_unmap` stays on the list of open problems, now also for resized windows.
