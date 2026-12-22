# ADR-0102: A driver for the R710's built-in Broadcom ports

## Context

The Dell PowerEdge R710 (ADR-0037) will be the first real machine FoddiOS
runs on, and Valerio needs it on the network: without a driver for its four
built-in Broadcom NetXtreme II BCM5709 ports it gets no updates, no web
panel and no Claude. ADR-0037 left those ports without a driver and
recommended an Intel card, for three reasons. This ADR revisits them:

- **Firmware.** The chip runs five small MIPS processors (RXP, TXP, TPAT,
  COM, CP) and two RV2P engines whose code the host driver loads at every
  start. Broadcom (later QLogic) published that code as data, with
  permission to distribute it "in hexadecimal or equivalent format,
  provided this copyright notice also accompanies it". FreeBSD carries it,
  under that notice and a BSD-2-Clause licence, in
  `sys/dev/bce/if_bcefw.h`.
- **Documentation.** Broadcom's programming manual is not public, but the
  register map, the data structure layouts and the start-up order are
  visible in FreeBSD's `bce` driver (BSD licence), which can be read as
  documentation.
- **No emulator.** QEMU has no model of the chip. That is still true, so
  the driver must be checked in other ways (below) and on the real machine.

## Decision

1. **A `bnx2` driver for the BCM5709 (copper)**, written for FoddiOS. The
   logic that touches the chip lives in a host-testable library,
   `libc/bnx2` (`foddi-bnx2`), generic over a register bus; the driver
   program (`userland/drivers/bnx2`) only maps memory, serves netd's NIC
   protocol and polls every 10 ms, like `r8169`. Provenance: written for
   FoddiOS in Rust; no source text or comments were copied. The register
   map, bit values, structure layouts, the order of the start-up steps and
   the default coalescing values follow FreeBSD's `bce` driver
   (`if_bce.c`, BSD-2-Clause; `if_bcereg.h`, tagged BSD-3-Clause with the
   same two clauses in its text; Copyright QLogic), used as the chip's
   documentation, and its notice is shipped (`docs/THIRD_PARTY.md`,
   `firmware/NOTICE`). The Broadcom PHY's auxiliary status encoding was
   checked against FreeBSD's `brgphy` (facts only). The legal review
   pointed out that this follows `bce` more closely than ADR-0037's
   interface facts did. Valerio accepted this on 2026-12-22: following
   the BSD-licensed `bce` driver this closely is fine, with its notice
   shipped.
2. **What it does**: the bootcode handshake (driver mailbox messages with
   sequence numbers, the reset signature, the driver pulse every second),
   the 5709's software reset, DMA set-up, context memory in two host pages,
   loading the RV2P and processor code (the receive processor starts
   last), host coalescing with the status block, one receive and one
   transmit chain of one page each (255 usable 16-byte descriptors), a
   receive filter for our address, broadcast and all multicast (IPv6), the
   PHY's auto-negotiation at 10/100/1000 and the MAC's port mode from the
   PHY's resolved speed. Interrupts stay masked; the driver asks the chip to
   write its status block on every poll. Not done: jumbo frames, checksum
   offload, the other three ports, SerDes (fibre) models, other
   NetXtreme II chips (BCM5706/5708/5716), PHY errata fixes for revision A
   and B chips (production R710s have revision C).
3. **The firmware is shipped in the repository**, because a network
   driver cannot download its own firmware: `tools/bnx2fw.py` converts the
   BCM5709 parts of FreeBSD's `if_bcefw.h` (release 6.0.17: the b09
   processor images and the xi/xi90 RV2P code), without changing any
   word, into `userland/drivers/bnx2/firmware/bcm5709.bin` (116 KiB), which
   the driver embeds; `firmware/NOTICE` next to it carries the original
   notices and the SHA-256 of the source file. This differs from the
   NVIDIA case (ADR-0049), whose licence forbids it; here the licence
   explicitly allows redistribution with the notice. `tools/mknotices.sh`
   puts it into `NOTICES.txt` on the ISO and `notices.txt` in the update
   package.
4. **Which port**: devmgr starts `bnx2` on the first BCM5709 function it
   finds (function 0 of the first chip: "Gb1" on the R710's back panel).
   An Intel or Realtek card, if present, is still preferred: those drivers
   are better tested. devmgr switches the register window on through PCI
   configuration space before starting the driver; after its reset the
   driver writes the same register through the memory BAR's mirror of that
   space and checks the byte-order diagnostic word, failing clearly if the
   write did not take.
5. **Checking it without the hardware**: the library's host tests
   (`make test` runs them) drive the whole start against a model of the
   chip (`libc/bnx2/src/model.rs`): a register file, the indirect window, a
   bootcode that acknowledges mailbox messages, context memory, an MDIO bus
   with a PHY and enough DMA to receive and send. They check that every
   processor's code lands at the right scratch address with its program
   counter set, the RV2P code is loaded whole, the bootcode messages come
   in order, the rings and contexts point at the right memory, frames are
   received (bad ones dropped) and sent, the transmit ring refuses to
   overflow, and link changes set the MAC's port mode. The firmware image
   itself is checked (format, release string, entry points inside the
   text). What the model cannot show is whether the real chip agrees, so:
6. **One boot tells everything**: the driver logs each step with what it
   read: chip id and revision, bootcode version, shared memory base,
   management firmware, media bond id, PHY id, MAC address, firmware
   release, then each failure by name with the value that caused it, and
   link changes. The ISO's "hardware report" entry shows that on screen and
   on COM2 (the iDRAC's serial over LAN).

## Consequences

- The R710 may have a network without any extra card; if the first boot
  shows a failure, its log line names the step and the value to fix.
- The repository now contains third-party firmware (data, not code) with
  its notice; any change to it goes through `tools/bnx2fw.py` from a named
  upstream file.
- The Intel card remains the fallback, as ADR-0037 said.
- ADR-0037's decision 5 is superseded by this ADR.
