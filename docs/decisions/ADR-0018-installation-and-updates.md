# ADR-0018: Installation on a disk and signed updates (M19)

- Status: accepted (2026-12-12). Valerio asked to install FoddiOS on an old server of his, first in a virtual machine and then from a USB stick, and to have it update itself instead of reinstalling each version. He will publish the updates on a domain of his own (chosen over GitHub Releases, since the repository is private).

## Context
Until now FoddiOS only ran from the ISO: the disk held user files (FAT32, whole disk or first MBR partition) and every new version meant a new ISO. Limine is still the bootloader (ADR-0002), and its BIOS boot code is installed by its own host tool (`limine bios-install`), which FoddiOS cannot run. The block drivers serve one disk; several clients can share it, each with its own buffer, found by the client's badge.

## Decision

### Disk layout
The installer writes a GUID partition table (UEFI specification, chapter 5; `libc/part`) with three partitions, the same on every disk:

| # | Name | Type | Where | Contents |
|---|------|------|-------|----------|
| 1 | BIOS boot | BIOS boot | LBA 2048, 1 MiB | Limine's second BIOS stage |
| 2 | FoddiOS boot | EFI system | next, 512 MiB, FAT32 "FODDIBOOT" | `EFI/BOOT/BOOTX64.EFI`, `boot/limine/limine-bios.sys` and `limine.conf`, `foddios/a/` and `foddios/b/` (kernel, initrd, version), `foddios/state` |
| 3 | FoddiOS data | basic data | the rest, FAT32 "FODDIDATA" | user files (`/disk`) |

Both FAT32 volumes are made by `libc/fatfmt` (Microsoft FAT specification). The fat server picks its partition from a start argument: the data partition (by name, else the first basic data partition) is `/disk` as before, the EFI system partition is the new `/system` mount, served by a second fat instance. Disks without a GPT work as before.

### Boot code without the host tool
`limine bios-install` writes boot code into the first 440 bytes of the MBR and its second stage into the BIOS boot partition, patching stage 1 with that partition's sector. Because every installed disk has its BIOS boot partition at LBA 2048, `tools/mkbootcode.sh` runs the official tool at build time on a template image with that layout and keeps the two pieces (`limine-mbr.bin`, `limine-stage2.bin`) in the initrd. The installer copies them to the disk; it does not reimplement Limine's installer. UEFI needs only `BOOTX64.EFI` on the EFI system partition (the removable-media path, so no firmware variables are written).

### The installer
Offered only when FoddiOS runs live (no `slot=` on the kernel command line): the welcome window has an "Install FoddiOS…" button, which asks the shell to start the `installer` app with the block endpoint (to mint badged connections), the vfs (for `/boot`) and the system control capability (used to restart). The app shows the disk and its size, warns that it will be erased, asks again, then partitions, formats, starts two fat servers of its own on the new partitions and copies the system into slot A. The kernel and the initrd it copies are the running ones: the initrd carries a stripped copy of the kernel and the Limine files, and initfs serves the whole archive as `/boot/.initrd.tar`.

### Several disks
A block driver may have several disks; each client works on one, the first until it sends `BLK_SELECT`. The installer lists them by model and size and installs on the chosen one. At boot `fat` searches every disk for the partitions named "FoddiOS boot" and "FoddiOS data"; only for the data volume, and only when no disk has them, does it fall back to any FAT32 volume (the live system's test disks). Another system's EFI partition is never mounted.

Each disk controller (virtio-blk, AHCI, NVMe) has its own driver. With more than one, devmgr gives each driver an endpoint of its own and starts a copy of itself as a multiplexer on the block endpoint: it lists the disks of all drivers in order (SATA first, where firmware usually boots), passes each client's buffer on to every driver and forwards requests under a per-client badge. A single controller keeps serving the block endpoint directly.

### Two system slots (A/B)
`/system/foddios/state` (`libc/slots`) records the current slot, the version in each slot and whether the current slot is on trial. The Limine configuration is written from it: entry 1 (the default) boots the slot to try first with `cmdline: slot=a` or `slot=b`, entry 2 offers the other slot as the previous version. The kernel passes the slot to init, which gives it to the shell (live or installed) and to the updater.

### Updates
- **Package**: the new `initrd.tar` (which contains the kernel and the version) plus a manifest: version line, size and SHA-256 of the package. The manifest is signed with Ed25519 (RFC 8032); the public key is built into FoddiOS, the private key stays out of the repository (a CI secret on the machine that publishes).
- **Channel**: an HTTPS base URL (Valerio's domain; any static host will do, since the signature, not the server, is what FoddiOS trusts). The updater fetches `<base>/stable/manifest` and, when its build number is higher than the running one, `<base>/stable/<file>`.
- **Install**: the package goes into the other slot; the state marks it current and on trial, and the Limine configuration boots it first. At the next boot the updater, seeing a trial, immediately rewrites the configuration to boot the old slot first again, and only after the system has run for a while (desktop up, services running) makes the new slot permanent. If the new version dies before that, the next restart boots the old one: a broken update costs one restart, not the machine.
- **When**: at boot once the network is up (after a trial boot is confirmed), then every six hours; the restart into an installed update happens at night (03:00-04:59 local time) or when the user asks.
- **Settings**: `updated` serves an endpoint (`libfoddi::update`: status, check now, restart into the update). init gives the shell a capability to it, which the shell passes to Settings (Updates page) and About (the running version). A check asked from Settings runs inside the call, so the page shows "Checking..." until the answer comes back; `updated` keeps one thread and answers other requests between checks.

### Server hardware
x86_64 only (every server CPU of the last fifteen years is 64-bit); 32-bit x86 is not planned. Real-hardware drivers (Intel and Realtek network cards, NVMe, several SATA disks, USB keyboards) are separate steps chosen from the hardware Valerio reports.

## Alternatives
- **Reimplementing `limine bios-install` in FoddiOS**: needs Limine's internal stage 1 format; the fixed layout and the build-time template avoid it.
- **One FAT32 partition for everything**: simpler, but user files and the system would share a volume that the firmware also writes (UEFI variables files), and a full disk would block updates.
- **Unsigned packages over HTTPS only**: trusts every server and every certificate authority on the way; a signature lets the files live anywhere (a CDN, Vercel, a USB stick).
- **GitHub Releases**: proposed, but the repository is private and release downloads would need a token on every machine.

## Consequences
- The installer erases the whole disk; there is no dual boot yet. (Since ADR-0098 it can also use the free space next to another system.)
- Disks smaller than 1 GiB are refused.
- Until the AHCI driver handles several ports and NVMe exists, the installer sees one disk only (the first SATA or virtio disk). A USB stick is not seen at all (no USB storage driver), so the installer cannot erase the stick it booted from.
- `make test` installs onto an empty SATA disk and boots the result without the ISO under BIOS and UEFI.
