# Installing FoddiOS on a Dell PowerEdge R710

Dell, PowerEdge, PERC and iDRAC are trademarks of Dell Inc. or its
subsidiaries; FoddiOS is not affiliated with or endorsed by Dell.

What is supported (ADR-0037, tested in an emulated R710, not yet on the
real machine): the processors (one is used for now), the memory, disks
behind a PERC 6/i or PERC H700 RAID controller, the screen, the keyboard and
mouse through the BIOS's USB emulation (also the iDRAC's remote console),
the serial console on COM2. The built-in Broadcom network ports have no driver yet: add an Intel
gigabit PCIe card (for example an Intel I350 or 82576 server card) for
networking.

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

- **USB stick**: write `foddios.iso` to a stick (for example with Rufus in
  "DD image" mode, or `dd` on Linux), plug it in and choose it with **F11**
  (BIOS Boot Manager); or
- **iDRAC virtual media**: open the iDRAC web page, launch the Virtual
  Console, choose *Virtual Media > Map CD/DVD* and pick `foddios.iso`, then
  restart and press **F11** to boot from the "Virtual CD".

## 4. Install

On the welcome screen choose the language, type a name, then **Install
FoddiOS**. The installer lists the PERC's virtual disks ("DELL PERC H700
VD 0"...); pick one, confirm twice. **Everything on the chosen virtual disk
is erased.** At the end remove the stick (or unmap the virtual CD) and
restart: the server boots FoddiOS from the RAID controller.

## If something does not work

Boot the ISO again and choose **FoddiOS: hardware report** in the boot
menu. It lists the controllers and what FoddiOS does with each. Take a
photo of the screen; with serial redirection on COM2 the same log can be
read with `ssh` to the iDRAC and the `console com2` command.
