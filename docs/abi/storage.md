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
| 7 `FORMAT` | `data[0]` disk, `data[1]` GPT entry, `data[3..6]` label (≤ 11 ASCII characters) | `data[0]` volume number (mounted as `/volN`) |
| 8 `HEALTH` | `data[0]` disk | `data[0]` bit 0 monitored, bit 1 failing; `data[1]` temperature (°C), `data[2]` power-on hours, `data[3]` reallocated sectors, `data[4]` pending sectors (`u64::MAX`: unknown) |
| 9 `MIRROR` | `data[0]`, `data[1]` two disks, `data[3..6]` label | `data[0]` volume number (a mirror of the largest free area of each, ADR-0025) |
| 10 `MIRROR_DETACH` | `data[0]` disk, `data[1]` GPT entry of a mirror member | – (the mirror goes on with the other member) |
| 11 `MIRROR_REPAIR` | `data[0]` disk, `data[1]` GPT entry of a member taken out | – (the copy runs in the background; item flags 2 degraded, 4 copying) |
| 12 `WATCH` | `cap` a notification (SEND), `data[0]` bits, `data[1]` slot (0 desktop, 1 Settings, 2–3 spare) | – (the bits are signalled when the disk alerts change or a disk comes or goes; replaces the slot's earlier watcher) |
| 13 `ALERTS` | – | `data[0]` failing disks, `data[1]` disks needing attention (a bit per disk), `data[2]` a counter that grows when they change, `data[3]` one that grows when a disk comes or goes |
| 14 `TEST_HEALTH` | `data[0]` disk, `data[1]` 0 as read, 1 failing, 2 needs attention | – (only with the test badge `0x7e57`, which init gives to `disk-check`) |

Items are a disk's partitions and free areas (1 MiB or more) in disk
order. Kinds: 0 free, 1 FAT32 volume, 2 EFI system partition, 3 another
partition. Flag 1: mounted. A disk without a partition table shows one
free area (or one FAT32 item when the whole disk holds a volume). The name
is the volume label for FAT32 volumes, otherwise the GPT partition name.

Rules: the disk FoddiOS runs from (`/disk`, `/system`) answers `EPERM` to
requests 4–7, so do MBR disks (`EINVAL`) and, for `NEW_TABLE`, disks that
are not empty. `CREATE` aligns the start to 1 MiB. `DELETE` and `FORMAT`
unmount the partition's volume first. Every FAT32 volume on another disk is
mounted at start and after each change.

Disk alerts (ADR-0026): `storaged` reads every disk's self-monitoring at
start and every 6 hours. A disk is *failing* when it predicts its own
failure, and *needs attention* when it has reallocated or pending sectors
or is at 60 °C or more (`storage::verdict`). The desktop shell watches the
alerts and shows a notification for each new one.

USB disks (ADR-0026): while a USB disk is plugged in it is listed after the
block driver's disks. Its volume is `/usb` (its own `fat` server):
storaged does not mount it and answers `EPERM` to requests 4–7 while it
holds a FAT32 volume.
