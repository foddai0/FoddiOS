# Disk management protocol (`storaged`)

Implemented in `libc/libfoddi/src/storage.rs` (constants and the client
`Storage`); the server is `userland/servers/storaged`. Design: ADR-0024.
Messages use the layout in `syscalls.md`; a reply's label is 0 on success
or a negative error code. Disks are numbered from 0 in the block driver's
order. Text (names, labels, models) travels as UTF-8 in message words,
zero padded.

| Label | Request | Reply |
|-------|---------|-------|
| 1 `DISKS` | – | `data[0]` number of disks |
| 2 `DISK` | `data[0]` disk | `data[0]` sectors, `data[1]` flags (1 system disk, 2 GPT, 4 MBR, 8 removable: the USB disk, served as `/usb`), `data[2..6]` model (32 bytes) |
| 3 `ITEM` | `data[0]` disk, `data[1]` item (from 0) | `data[0]` first sector, `data[1]` sectors, `data[2]` kind \| GPT entry << 8 \| flags << 16 \| volume number << 24, `data[3..6]` name (24 bytes); `ENOENT` past the last item |
| 4 `NEW_TABLE` | `data[0]` disk | – (an empty GPT) |
| 5 `CREATE` | `data[0]` disk, `data[1]` first sector of a free area, `data[2]` sectors (0: all of it), `data[3..6]` name | `data[0]` GPT entry |
| 6 `DELETE` | `data[0]` disk, `data[1]` GPT entry | – |
| 7 `FORMAT` | `data[0]` disk, `data[1]` GPT entry, `data[2]` file system (0 FAT32, 1 FoddiFS: not on a USB disk), `data[3..6]` label (FAT32: ≤ 11 ASCII characters; FoddiFS: ≤ 24 bytes) | `data[0]` volume number (mounted as `/volN`) |
| 8 `HEALTH` | `data[0]` disk | `data[0]` bit 0 monitored, bit 1 failing; `data[1]` temperature (°C), `data[2]` power-on hours, `data[3]` reallocated sectors, `data[4]` pending sectors (`u64::MAX`: unknown) |
| 9 `MIRROR` | `data[0]`, `data[1]` two disks, `data[2]` file system as `FORMAT`, `data[3..6]` label | `data[0]` volume number (a mirror of the largest free area of each, ADR-0025) |
| 10 `MIRROR_DETACH` | `data[0]` disk, `data[1]` GPT entry of a mirror member | – (the mirror goes on with the other member) |
| 11 `MIRROR_REPAIR` | `data[0]` disk, `data[1]` GPT entry of a member taken out | – (the copy runs in the background; item flags 2 degraded, 4 copying) |
| 12 `WATCH` | `cap` a notification (SEND), `data[0]` bits, `data[1]` slot (0 desktop, 1 Settings, 2–3 spare) | – (the bits are signalled when the disk alerts change or a disk comes or goes; replaces the slot's earlier watcher) |
| 13 `ALERTS` | – | `data[0]` failing disks, `data[1]` disks needing attention (a bit per disk), `data[2]` a counter that grows when they change, `data[3]` one that grows when a disk comes or goes |
| 15 `IDENTIFY` | `data[0]` disk | as the block `IDENTIFY` (`fs::Identity`; a USB disk reports media 5) |
| 16 `USAGE` | `data[0]` disk | `data[0]` bytes in its mounted volumes, `data[1]` free bytes, `data[2]` volumes |
| 17 `TRIM` | `data[0]` volume (0 `/disk`, N `/volN`) | `data[0]` sectors trimmed |
| 18 `ANALYZE` | `data[0]` volume | as the file system `FRAGMENTATION` |
| 19 `DEFRAG` | `data[0]` volume, `data[1]` files at most | as the file system `DEFRAG` |
| 20 `EJECT` | `data[0]` disk, `data[1]` 1 eject, 0 use again | – (its volumes are unmounted and it is skipped until used again or unplugged; `EPERM` for the system disk and mirror members) |
| 21 `VOLUME_SPACE` | `data[0]` volume | `data[0]` size in bytes, `data[1]` free bytes |
| 14 `TEST_HEALTH` | `data[0]` disk, `data[1]` 0 as read, 1 failing, 2 needs attention | – (only with the test badge `0x7e57`, which init gives to `disk-check`) |

Items are a disk's partitions and free areas (1 MiB or more) in disk
order. Kinds: 0 free, 1 FAT32 volume, 2 EFI system partition, 3 another
partition, 4 mirror member, 5 FoddiFS volume (ADR-0091), 6 NTFS volume
(Windows, mounted read-only, ADR-0108). Flag 1: mounted. A disk without a
partition table shows one free area (or one FAT32 item when the whole disk
holds a volume). The name is the volume label for FAT32, FoddiFS and NTFS
volumes, otherwise the GPT partition name.

Rules: the disk FoddiOS runs from (`/disk`, `/system`) answers `EPERM` to
requests 4–7, so do MBR disks (`EINVAL`) and, for `NEW_TABLE`, disks that
are not empty. `CREATE` aligns the start to 1 MiB. `DELETE` and `FORMAT`
unmount the partition's volume first. Every FAT32 or FoddiFS volume on another
disk is mounted at start and after each change.

Rights (ADR-0048): each badge has view, maintain and manage rights
(`storage::rights_of`). Requests 4–7, 9–11 and 20 need manage, 17 and 19
need maintain; the optimization service's badge (`OPTIMIZE_BADGE`
`0x0971`) has view and maintain only and gets `EPERM` for the others.
`DISK` flag 16 marks an ejected disk; item flag 16 the system volume.

Disk alerts (ADR-0026): `storaged` reads every disk's self-monitoring at
start and every 6 hours. A disk is *failing* when it predicts its own
failure, and *needs attention* when it has reallocated or pending sectors
or is at 60 °C or more (`storage::verdict`). The desktop shell watches the
alerts and shows a notification for each new one.

USB disks (ADR-0026): while a USB disk is plugged in it is listed after the
block driver's disks. Its volume is `/usb` (its own `fat` server):
storaged does not mount it and answers `EPERM` to requests 4–7 while it
holds a FAT32 volume. NTFS volumes on it are mounted as `/volN`, and
unmounted when it is pulled out; so are those on the system disk.
