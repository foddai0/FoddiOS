# Installing FoddiOS on a Dell PowerEdge R710

Dell, PowerEdge, PERC and iDRAC are trademarks of Dell Inc. or its
subsidiaries; FoddiOS is not affiliated with or endorsed by Dell. Broadcom
and NetXtreme are trademarks of Broadcom Inc.; FoddiOS is not affiliated
with or endorsed by Broadcom, QLogic or Marvell. Rufus and balenaEtcher
are named only as tools to write the image.

What is supported (ADR-0037, tested in an emulated R710, not yet on the
real machine): the processors (one is used for now), the memory, disks
behind a PERC 6/i or PERC H700 RAID controller, the screen, the keyboard and
mouse through the BIOS's USB emulation (also the iDRAC's remote console),
the serial console on COM2, and the network on the first built-in
Broadcom port (ADR-0102: written without the hardware, so the first boot
on the real server is its first real test). This R710 is the first real
machine FoddiOS runs on.

**Network cable: plug it into port 1** (labelled "1" or "Gb1" on the
back panel). Only that port is used for now. If an Intel gigabit
PCIe card (for example an I350 or 82576 server card) is installed,
FoddiOS uses it instead: it is the safer choice if the Broadcom port does
not work.

## 1. Prepare the RAID controller

The PERC shows FoddiOS "virtual disks", not the physical disks. Back up
anything you need first.

1. Turn the server on and press **Ctrl+R** when the PERC screen appears.
2. If a virtual disk from Windows Server is still there and you no longer
   need its data, delete it (this erases it). Otherwise keep it: FoddiOS can
   be installed on another virtual disk.
3. Create a new virtual disk on the disks you want (RAID 1 with two disks is
   a good choice for a server; RAID 0 with one disk is fine for a test).
4. Leave with Esc and restart.

## 2. BIOS settings (F2 at start)

- **Boot Settings > Boot Mode**: BIOS (it is the only mode on most R710s).
- **Serial Communication** (optional, for a text console over the network):
  "On with Console Redirection via COM2".

## 3. Boot the FoddiOS ISO

Either:

- **USB stick**: write `foddios.iso` to a stick of at least 1 GB (its
  content is erased) with **balenaEtcher** (Windows, macOS, Linux: *Flash
  from file*, pick the stick, *Flash*), with **Rufus** (Windows: when it
  asks, choose *"Write in DD Image mode"*, not ISO mode), or with `dd` on
  Linux. Plug it into a USB port of the server and choose it with **F11**
  (BIOS Boot Manager; it is listed under the hard disks or as "USB"). This
  path is tested in an emulated R710 (the ISO on a USB stick on a USB 2
  controller, booted by the BIOS and installed onto a PERC H700); or
- **iDRAC virtual media**: open the iDRAC web page, launch the Virtual
  Console, choose *Virtual Media > Map CD/DVD* and pick `foddios.iso`, then
  restart and press **F11** to boot from the "Virtual CD".

## 4. Install

On the welcome screen choose the language, type a name, then **Install
FoddiOS**. The installer lists the PERC's virtual disks ("DELL PERC H700
VD 0"...); pick one, confirm twice. **Everything on the chosen virtual disk
is erased.** At the end remove the stick (or unmap the virtual CD) and
restart: the server boots FoddiOS from the RAID controller.

## 5. First start and updates

After the restart, FoddiOS starts from the PERC's virtual disk. With the
cable in port 1 it gets an address from your router (DHCP) and checks for
updates by itself, at start and every six hours (Settings > Updates shows
the state). The update package comes from the project's releases on
GitHub, which sees the server's IP address; writing `off` in
`/system/foddios/server` turns the checks off. An update is installed
next to the running system and used at the next restart.

## If something does not work

Boot the ISO again and choose **FoddiOS: hardware report** in the boot
menu. It lists the controllers and what FoddiOS does with each; the
network driver writes every step of its start (lines beginning with
`bnx2:`), including the one that failed and why. Take a photo of the
screen; with serial redirection on COM2 the same log can be read with
`ssh` to the iDRAC and the `console com2` command, and copied as text.
Send the `devmgr:` and `bnx2:` lines (they include the network port's
hardware (MAC) address; remove it if you post the log publicly).
