# ADR-0019: USB (xHCI, hubs, keyboards and mice, USB disks)

- Status: accepted (2026-12-12)
- Number: 0015–0018 were taken by work running in parallel (server track,
  installer, virtual machines), so this one skips ahead.

## Context
Valerio wants FoddiOS on real desktops and servers. Until now input came
only from the PS/2 controller, which real PCs either lack or emulate
through the firmware (System Management Mode) only until an operating
system takes the USB controller. Every PC made in the last ten years has
an xHCI controller, which drives USB 1.1, 2.0 and 3.x ports alike, so one
driver covers keyboards, mice and USB sticks on all of them.

## Decision
- **One userspace driver, `drivers/xhci`**, written from the xHCI 1.2,
  USB 2.0/3.2, HID 1.11 (with the HID usage tables), Mass Storage
  Bulk-Only 1.0, SPC and SBC specifications. `devmgr` starts it for every
  PCI function of class 0C/03/30 with the controller's BAR0, an interrupt
  (MSI-X, else plain MSI; without either the driver polls every 10 ms) and
  the display server's input capability.
- **Taking the controller from the firmware**: the USB Legacy Support
  capability's "OS owned" semaphore, then the SMI enables cleared. On Intel
  7/8-series chipsets, whose ports start out routed to EHCI, `devmgr` writes
  the switchable-port masks to the xHCI's `USB3_PSSEN` and `XUSB2PR`
  registers first (the chipset datasheets document them).
- **Simple controller model**: one interrupter with one event ring
  segment, one command at a time, control and bulk transfers waited for by
  polling the event ring (other events that arrive meanwhile are handled),
  interrupt endpoints re-armed as each report arrives. Up to 16 devices
  with up to 4 endpoints each beside EP0; one 544 KiB DMA region holds the
  rings and contexts, a 64 KiB-aligned 64 KiB buffer the disk transfers.
  Contexts of 32 and 64 bytes, scratchpad buffers and 32-bit-only
  controllers (all DMA memory is checked against 4 GiB) are handled.
- **Keyboards and mice speak the HID boot protocol** (SET_PROTOCOL 0):
  every USB keyboard and mouse supports it and it needs no report
  descriptor parser. Keys become the same key codes as the PS/2 driver's
  (US layout until keyboard layouts come with the setup); the driver
  repeats held keys itself (500 ms, then 30 a second), because USB
  keyboards do not; Caps Lock lights the keyboard's LED. Mouse reports
  carry the wheel when the mouse sends a fourth byte.
- **USB disks** use the Bulk-Only Transport with SCSI commands (INQUIRY,
  TEST UNIT READY with REQUEST SENSE, READ CAPACITY 10/16, READ and WRITE
  10/16), with the class's reset recovery and halt clearing. The disk
  speaks the existing BLK protocol on a new block endpoint; `init` starts a
  second `fat` server on it (start argument 1: removable) and `vfs` mounts
  it as `/usb`; Files shows it as "USB drive". This is a stop-gap until the
  storage manager of the NAS work (one block endpoint per disk, registered
  and removed at run time) exists; the driver then registers its disks
  there instead.
- **Hot plugging**: port status change events (and a check of every root
  port once a second, in case an event is lost) attach and remove devices;
  hubs report changes through their status change endpoint. A transfer to
  a device whose port lost its connection stops at once with "no device".
  After the disk changes, reads and writes fail with "no device" until the
  client asks for the size again (`BLK_INFO`): the removable `fat` drops its
  volume on "no device" and mounts again on the next request, so it never
  writes what it knew of one stick onto another.
- **Hubs**: USB 2.0 hubs (with transaction translators for low- and
  full-speed devices behind high-speed hubs) and USB 3 hubs (hub depth,
  their own descriptor and port status bits), nested up to five deep.

## Alternatives
- *EHCI/UHCI/OHCI drivers*: needed only for PCs older than about 2012, and
  the PS/2 emulation of their firmware keeps keyboards working there. Later,
  if real machines need them.
- *Full HID report parsing* (absolute pointers, media keys, gamepads,
  touchpads): more code for little gain now; the boot protocol covers
  every keyboard and mouse. QEMU's `usb-tablet` is therefore not supported.
- *A driver per device class talking to a USB bus server*: cleaner
  isolation, but every report would cross one more process. One process is
  enough while the classes are few; the split can come with more classes
  (audio, network adapters).

## Consequences
- `make test` boots with an xHCI controller, a USB keyboard, mouse and
  stick (behind a hub under UEFI): the setup and the desktop are driven
  through USB, Files opens the stick, the test pulls the stick out and
  plugs it in again, and does the same with the keyboard.
- Only one USB disk is served (the first controller's first disk), FAT32
  only (exFAT, used by many sticks over 32 GB, is not supported yet), with
  512-byte blocks. A second controller drives keyboards, mice and hubs but
  not disks. These limits go away with the storage manager.
- Isochronous transfers (audio, webcams), USB 3 streams (UAS disks fall
  back to Bulk-Only, which every UAS disk also offers) and power management
  are not implemented.
- Only tested in QEMU (`qemu-xhci`); real controllers may need quirks.
