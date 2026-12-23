# ADR-0037: Running on the Dell PowerEdge R710

## Context

The project targets the Dell PowerEdge R710, a common second-hand 11th
generation Dell server (2009-2012), at Valerio's request:

- one or two Intel Xeon 5500 (Nehalem) or 5600 (Westmere) processors, up to
  12 cores and 24 threads, up to 288 GiB of memory in two NUMA nodes;
- legacy BIOS (no UEFI boot on most firmware versions), Intel 5520 I/O hub
  and ICH10 south bridge, several I/O APICs;
- disks behind a RAID controller: PERC 6/i (LSI SAS1078) or PERC H700 (LSI
  SAS2108), both "MegaRAID" controllers that show virtual disks, never the
  physical ones; some machines have the simpler SAS 6/iR (LSI SAS1068E,
  Fusion-MPT) instead; the built-in SATA port (for the optical drive) runs
  in legacy IDE mode only;
- four Broadcom NetXtreme II BCM5709 gigabit ports;
- Matrox G200eW graphics (VESA BIOS only), USB 2.0 through UHCI and EHCI
  controllers (no xHCI), no PS/2 ports: the BIOS emulates a PS/2 keyboard
  and mouse for USB devices;
- iDRAC6 management card: remote screen, keyboard and mouse, virtual media
  (an ISO on the administrator's computer shows up as a USB CD), and serial
  over LAN on COM2.

The machine is not reachable from the build machine, so everything is
checked in QEMU with the closest models it has: `-cpu Westmere`, 2 sockets
of 4 cores with 2 threads, two NUMA nodes, SeaBIOS, and QEMU's `megasas`
(SAS1078, the PERC 6/i chip) and `megasas-gen2` (SAS2108, the PERC H700
chip) devices.

## Decision

1. **Processor baseline**: FoddiOS stays on the plain x86-64 baseline
   (`x86_64-unknown-none` without extra target features); every newer
   instruction (RDRAND, RDSEED, SMEP, SMAP, UMIP, x2APIC) is used only when
   CPUID reports it. A boot on `-cpu Westmere` and `-cpu Nehalem` works as
   it is; nothing to change.
2. **Memory for 32-bit DMA**: the frame allocator hands out single frames
   from above 4 GiB while there are any, and keeps the memory below 4 GiB
   for physically contiguous allocations (DMA buffers, searched from the
   bottom). On a machine with hundreds of GiB the ordinary allocations would
   otherwise fill the low memory first, and drivers of 32-bit controllers
   (the MegaRAID driver gives the firmware 32-bit addresses) would get
   buffers they cannot use. The MegaRAID driver checks its buffer and
   refuses to start if it is above 4 GiB.
3. **MegaRAID driver** (`userland/drivers/megaraid`): MFI frames posted
   through the inbound queue port, as on the SAS1078 and the SAS2108. The
   driver brings the firmware to the ready state (from operational,
   handshake or boot-message states), gives it a reply queue with the INIT
   frame, lists the virtual disks with the LD_GET_LIST firmware command,
   reads their names with a SCSI INQUIRY passed through to the virtual disk,
   and reads and writes with LD_READ and LD_WRITE frames. One frame is in
   flight at a time; completion is found by polling the status byte the
   firmware writes into the frame ("don't post in reply queue"), with the
   controller's interrupts masked, as the other disk drivers do. Up to eight
   virtual disks are served, in the order of their numbers, through the
   usual BLK protocol and `BLK_SELECT`, so the installer, `fat`, `storaged`
   and the disk multiplexer see them as ordinary disks. The register
   offsets, states, frame layouts, the state handshake and the command
   codes are facts of the interface, taken from general knowledge of the
   MFI interface as the open-source drivers use it (Linux megaraid_sas,
   FreeBSD mfi) and checked against QEMU's `megasas` device model:
   `hw/scsi/megasas.c` (LGPL-2.1+) and `hw/scsi/mfi.h` (BSD-2-Clause, from
   FreeBSD's mfireg.h) were read as a description of the device; reading
   them corrected the LD_READ, LD_WRITE and LD_SCSI_IO codes. Only interface
   facts were used; no code, comments or structure definitions were copied. devmgr starts it for PCI IDs 1000:0060, 007c, 0078
   and 0079, with the registers in the first memory BAR (BAR0 on the
   SAS1078, BAR1 on the SAS2108). The skinny models (SAS2008 MegaRAID) and
   the Fusion controllers (PERC H310/H710 and later) are left out.
4. **Serial console**: with `com2` on the kernel command line the kernel
   log, and with it every program's output, also goes to COM2, where the
   iDRAC's serial over LAN listens. The ISO's "hardware report" menu entry
   passes `textmode com2`.
5. **Network**: the BCM5709 needs Broadcom's firmware for its on-chip
   processors loaded by the driver at every start, its programming manual is
   not public, and QEMU has no model of it, so a driver written blind would
   almost certainly not work. FoddiOS does not drive it for now; the hardware
   report says so and recommends an Intel gigabit card, which the e1000
   driver already supports (82576 and I350 server cards fit the R710's
   PCIe slots). A bnx2 driver is left for when the real machine can be
   tested. *Superseded by ADR-0102 (2026-12-22): the firmware turned out to
   be redistributable, and a `bnx2` driver now drives the first port; the
   Intel card stays the fallback.*
6. **Keyboard and mouse**: with no xHCI controller, USB keyboards and mice
   (and the iDRAC's virtual ones) reach FoddiOS through the BIOS's PS/2
   emulation and the `ps2` driver. A UHCI/EHCI driver would have to switch
   that emulation off when it takes the controllers over, so a driver that
   fails on the real machine would leave it without a keyboard; it is
   written only if Valerio's report shows the emulation is not enough.
   The desktop works at 1024x768, the resolution the G200eW gets without
   a monitor's EDID (and the iDRAC console's usual one).
7. **Tests**: `make test-r710` (part of `make test`) boots the test disk on a
   PERC 6/i model under BIOS and UEFI with 6 GiB of memory, 16 threads and
   two NUMA nodes and the log on COM2, runs the file checks, then installs
   FoddiOS onto a PERC H700 model and boots the installed system from it
   under SeaBIOS.

## Consequences

- FoddiOS installs on an R710 with a PERC 6/i or H700 once a virtual disk
  exists (Ctrl+R in the controller's set-up at boot). Machines with a SAS
  6/iR still have no disk driver.
- Only one processor is used (SMP is a later milestone); NUMA does not
  matter yet.
- The real firmware may behave differently from QEMU's model in details
  (state transitions, the reply queue): the driver logs each step, and the
  hardware report on COM2 or on the screen is how Valerio reports back.

## Number

First written as ADR-0031; renumbered to 0037 because 0031 to 0036 were
taken by other decisions in the meantime (`docs/BACKLOG.md`, "ADR numbers").
