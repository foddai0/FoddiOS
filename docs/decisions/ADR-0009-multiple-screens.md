# ADR-0009: Multiple screens

- Status: accepted (2026-12-10, M13)

## Context
Valerio uses two or three monitors and wants to arrange them from Settings
(position, main screen, how the pointer moves between them) from the
start. The bootloader framebuffer is a single screen. In virtual machines
the common multi-monitor device is the virtio GPU (QEMU `virtio-vga` /
`virtio-gpu-pci` with `max_outputs`); real graphics hardware comes much
later.

## Decision
- **A userspace virtio-gpu driver** (2D commands only), started by
  `devmgr` like the other virtio drivers, using the modern virtio PCI
  interface (vendor capabilities in a memory BAR). It owns no policy: it
  lists the outputs, turns memory the display server shares into a
  scanout resource per output, and copies dirty rectangles to the host.
- **The display server stays the only owner of the screens.** It starts
  on the bootloader framebuffer; when a GPU driver registers it switches to
  the GPU's outputs. Each output has a rectangle in one desktop coordinate
  space, a back buffer and a scanout buffer. Composition, decorations and
  input stay exactly as with one screen; only the final copy and the
  pointer are per output.
- **Arrangement rules live in the server**: screens may not overlap and
  must all be connected through touching edges, so the pointer can always
  reach every screen. One screen is the main screen (taskbar, new windows).
  Optional *eased* pointer movement jumps across partly-touching edges.
- **Arranging is a privilege**: only the shell and *system clients* (a
  badge bit set when the shell mints the capability, used for Settings) may
  move screens or change pointer options. Every client is told when the
  screens change.
- **The shell follows the main screen**: one wallpaper per screen, the
  taskbar and start menu on the main one.

## Alternatives
- *Several framebuffers from the bootloader*: Limine and UEFI GOP expose
  one usable framebuffer; no control over the other outputs.
- *Bochs/VGA "stdvga" with a huge virtual framebuffer split by software*:
  one physical output only.
- *A display server per screen*: windows could not move between screens
  and the pointer logic would be split across processes.

## Consequences
- In QEMU the extra screens appear only when a user interface shows them
  (for example the GTK window's View menu); the tests turn them on through
  one VNC server per screen (`tools/vnc-screen.py`).
- VirtualBox's own multi-monitor adapter (VMSVGA) needs another driver;
  until then FoddiOS shows one screen there.
- The arrangement is not saved yet; it will be stored on disk once FAT32
  writing exists (M14).
- Each GPU flush is an IPC round trip plus two device commands; the driver
  answers before copying so the server is not held up. A hardware cursor
  (virtio cursor queue) can later make pointer moves cheaper.
