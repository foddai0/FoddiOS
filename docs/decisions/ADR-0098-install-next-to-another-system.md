# ADR-0098: Installing next to another system (M36)

- Status: accepted (2026-12-21). Valerio asked for it to start now. It extends ADR-0018, whose installer only knew how to erase a whole disk.

## Context
Most people who try a new system keep the one they have. Until now the installer erased the disk it was given. It must also be able to use free space on a disk that holds Windows, Linux or something else, without putting that system at risk, and both must start afterwards.

## Decision

### What is never touched
- No partition is moved, resized, formatted or written, except the ones the installer has just added. The user makes the free space with the other system's own tools: resizing a file system that FoddiOS does not own is the riskiest step of all, and most systems have tools to shrink their own volumes.
- The GUID partition table only gains entries. `libc/part::existing` checks both copies (signatures, CRCs, positions, overlaps) and refuses anything unusual; adding an entry changes that entry and the checksums, every other byte stays.
- The installer offers this only for a sound GUID table with at least 1 GiB in one free area, and no FoddiOS already on the disk. Otherwise the choice is shown greyed out with the reason. Disks with an old MBR table are not supported.

### Order of the work
1. The files are loaded in memory and the table is read again and checked.
2. The partitions are added: "FoddiOS boot" (512 MiB, FAT32, EFI system type) and "FoddiOS data" (the rest of the free area), plus, under BIOS, a 1 MiB BIOS boot partition. The backup table is written first, so a power cut leaves one sound copy, and both are read back.
3. FoddiOS is copied.
4. Only then is the start-up changed (below).

If a step up to the copy fails, the old table and first sector are written back, and the window says whether that worked.

### Its own EFI partition
FoddiOS does not put files on the other system's EFI partition: that partition belongs to the other system and is often small (100 MB on many Windows computers, while two FoddiOS slots need far more). The UEFI specification allows more than one on a disk. The fat server therefore looks for our partitions by name, and a live FoddiOS does not mount another system's data partition as `/disk` on such a disk.

### Starting under UEFI
- The installer adds a `Boot####` entry called "FoddiOS" and puts it first in `BootOrder`; the old entries follow in their old order. If the firmware refuses, the installation is still complete, and the window says to choose FoddiOS in the firmware's own menu.
- The kernel calls the firmware's runtime services (`kernel/src/efi.rs`, system calls 61 and 62, behind the system control capability) in an address space of their own; a fault inside the firmware ends the call instead of the system.
- The kernel enforces the policy, not the installer: only a new entry, or one already called "FoddiOS", can be written or removed; a new `BootOrder` must keep every old entry; no other variable is reachable, in particular none of Secure Boot's.
- The start-up menu (Limine) shows FoddiOS and up to three other systems for 8 seconds, FoddiOS first. An entry the firmware knows is started by asking the firmware (`BootNext` and a restart) rather than by loading its program: the other system then starts without FoddiOS's boot program in the chain. That matters for BitLocker: loading Windows through another boot program changes what the security chip measures and makes Windows ask for the recovery key ([Red Hat bug 2049849](https://bugzilla.redhat.com/show_bug.cgi?id=2049849)). The new entry and order may still be measured by some firmwares, so a request for the key cannot be ruled out; this has not been tried with a real BitLocker.
- Limine finds firmware entries by name. If the name is not unique or has unusual characters, or the system has no entry but its EFI partition holds `EFI/BOOT/BOOTX64.EFI`, its program is started directly.

### Starting under BIOS
There is one first sector per disk, so Limine's boot code must go there. The old first sector is kept at the start of our BIOS boot partition, Limine's second stage goes 8 sectors in, and the menu starts the old boot code from the copy. A disk with an EFI system partition is refused in this mode: its system probably starts in UEFI mode, which this menu cannot do, and the window asks to restart the stick in UEFI mode. The 440 bytes of boot code are replaced; the disk signature and the table after them stay. `tools/mkbootcode.sh` checks at build time that the only part of Limine's first stage that depends on the place is the field the installer fills in.

### The window
When the disk holds something, the installer shows two choices, "Next to Windows" (or Linux, or the other system) and "Erase the disk", with the first one selected when it is possible. The confirmation says what will and will not change, and advises a backup and, for Windows, having the BitLocker recovery key at hand. It also says that this is experimental, that FoddiOS starts when nobody chooses, and under BIOS that the start-up code is replaced. If no other system could be added to the menu, the last page says so. What the disk holds is guessed from its partition types (Windows: a Microsoft reserved and an EFI system partition; data disks have only the first); no file of the other system is read, except to see whether its EFI partition has the standard boot program.

## Test
`make test-install-alongside` (part of `make test`) uses a stand-in for another system written for this purpose (`tools/other-system/`): a boot sector and an EFI program that say on the serial port that they are running, on a disk with an EFI, a reserved and a data partition full of known bytes (under BIOS, the same partitions with Linux types). No real system is used. It installs with the mouse and keyboard, then checks that every other partition and its table entry have the same checksums, that `sgdisk` finds no problem, that FoddiOS starts and that the other system starts from the menu: under UEFI (boot entries kept in a variables file) and under BIOS. A third run makes the disk fail in the middle of the installation: the disk must be as before. A fourth one shows the UEFI disk to a computer started in BIOS mode: the installer must refuse and leave it alone.

## Alternatives
- **Resizing the other system's partition**: more convenient, but a mistake or a power cut loses the user's files. Not planned.
- **Sharing the EFI partition**: see above.
- **Loading the other system's program from our menu every time**: no restart, but BitLocker would ask for its key.
- **Leaving FoddiOS out of the boot order**: safest for the other system, but many firmwares hide their boot menu, and people would think the installation had failed.

## Consequences
- ADR-0018's note that FoddiOS takes a whole disk no longer holds.
- A big update of the other system may put its own entry first again, or replace the first sector under BIOS. FoddiOS stays on the disk and can be chosen in the firmware's menu under UEFI; a repair tool is in `docs/BACKLOG.md`.
- Removing FoddiOS (its partitions, its entry, the old first sector) is not automatic yet: in `docs/BACKLOG.md`.
- It has been tried on virtual disks only, not on a real computer with Windows. The release notes must say so until it has.
- Secure Boot must be off to start FoddiOS: ADR-0099.
