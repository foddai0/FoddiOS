# Filesystem and block protocols

Implemented in `libc/libfoddi/src/fs.rs` (constants, client `Mount`, server
helper `Clients`). See ADR-0006 for the design. Messages use the layout in
`syscalls.md`; a reply's label is 0 on success or a negative error code
(`ENOENT` -2, `EIO` -5, `EBADF` -9, `ENOMEM` -12, `ENOTDIR` -20, `EISDIR`
-21, `EINVAL` -22, `EEXIST` -17, `ENOSPC` -28, `EROFS` -30,
`ENAMETOOLONG` -36, `ENOTEMPTY` -39).

## vfs

| Label | Request | Reply |
|-------|---------|-------|
| 1 `LOOKUP` | `data[0..5]` mount name bytes, `data[5]` length (≤ 40) | `cap`: badged capability (send + grant) to the filesystem server |
| 2 `MOUNT` | name as for `LOOKUP`, `cap` the server's endpoint (send + grant); only from `storaged` | – (`EEXIST` if the name is taken, `EPERM` from anyone else) |
| 3 `UNMOUNT` | name; only from `storaged` | – |
| 4 `LIST` | `data[0]` position (from 0) | the mount's name as for `LOOKUP`; `ENOENT` past the last one |

Mounts: `boot` (initfs over the initrd, read-only), `disk` (fat on the
first virtio or SATA disk) and `usb` (a second fat on the USB disk served
by the xHCI driver; requests answer `ENODEV` while no stick is plugged
in). See ADR-0019. `storaged` adds `vol1`, `vol2`, … for the FAT32
volumes of the other disks (ADR-0024, `storage.md`).

## Filesystem servers

Paths are relative to the mount; `""` or `"/"` is the root directory.
Every request after `ATTACH` uses the client's shared buffer (64 KiB).

| Label | Request | Reply |
|-------|---------|-------|
| 1 `ATTACH` | `cap`: memory object to share | – |
| 2 `OPEN` | path in the buffer, `data[0]` its length | `data[0]` file id, `data[1]` size, `data[2]` 1 for a directory, `data[3]` last change |
| 3 `READ` | `data[0]` file id, `data[1]` offset, `data[2]` length | bytes in the buffer, `data[0]` count (0 at the end) |
| 4 `READDIR` | `data[0]` directory id, `data[1]` entry index | name in the buffer (≤ 255 bytes), `data[0]` name length, `data[1]` size, `data[2]` 1 for a directory, `data[3]` 0 past the last entry, `data[4]` last change |
| 5 `CLOSE` | `data[0]` file id | – |
| 6 `CREATE` | path in the buffer, `data[0]` its length, `data[1]` 1 for a directory | as `OPEN` (the new item is open); `EEXIST` if the name is taken |
| 7 `WRITE` | `data[0]` file id, `data[1]` offset (at most the size), `data[2]` length, bytes in the buffer | `data[0]` bytes written, `data[1]` new size |
| 8 `TRUNCATE` | `data[0]` file id, `data[1]` new size (at most the size) | – |
| 9 `RENAME` | old path then new path in the buffer, `data[0]` and `data[1]` their lengths | – |
| 10 `REMOVE` | path in the buffer, `data[0]` its length | – (`ENOTEMPTY` for a folder with entries) |
| 11 `STATFS` | – | `data[0]` size of the file system in bytes, `data[1]` free bytes; from `fat` on a fixed disk also `data[2]` the disk's number plus one and `data[3]` the volume's first sector |
| 12 `DETACH` | – | – (the client's open files are closed and its buffer slot is freed; servers keep 64 slots) |
| 13 `TRIM` | – | `data[0]` sectors of free space passed to the disk's `TRIM` (ADR-0031); `EINVAL` when the disk cannot trim |
| 14 `FRAGMENTATION` | – | `data[0]` files, `data[1]` files in more than one piece, `data[2]` pieces, `data[3]` clusters in files, `data[4]` clusters of fragmented files, `data[5]` runs of free clusters (`fs::Fragmentation`) |
| 15 `DEFRAG` | `data[0]` files to move at most | `data[0]` files moved, `data[1]` fragmented files left, `data[2]` files that found no free run large enough |
| 16 `SHARE` | `data[0]` file id, `data[1]` what this open does, `data[2]` what it lets other opens do (bits 1 read, 2 write, 4 delete) | – (`EBUSY` when it conflicts with another open's claim) |
| 17 `LOCK` | `data[0]` file id, `data[1]` offset, `data[2]` length, `data[3]` flags (1 exclusive, 2 unlock) | – (`EAGAIN` when another open holds a conflicting lock, `ENOENT` when unlocking a range that is not locked) |

File ids belong to the client (badge) that opened them. "Last change" is
a FAT date and time: date in bits 16–31 (year − 1980 << 9 | month << 5 |
day), time in bits 0–15 (hour << 11 | minute << 5 | second / 2); 0 when
unknown. Read-only filesystems (`initfs`) answer requests 6–10 with
`EROFS`.

### fat

Writes go straight to the disk (each FAT change is written to every copy
of the table at once), so a crash loses at most the operation in
progress. New names that do not fit 8.3 get long-name (VFAT) entries and a
unique alias (`NUOVAC~1`); all-lower-case 8.3 names use the Windows NT
case flags instead. Directories grow by a cleared cluster when full. The
FSInfo free-cluster hints are marked unknown before the first change.
Lookups ignore ASCII case; `RENAME` can move an item to another folder
(not a folder into itself).

`SHARE` and `LOCK` give Windows programs their sharing modes and
byte-range locks (winrun's `CreateFile` and `LockFileEx`). A claim lives as
long as the open file. Two claims on the same file conflict when one does
something the other does not allow; opens without a claim take part in no
check. `REMOVE` and `RENAME` answer `EBUSY` while a claim on the file does
not allow deleting. Locks of other opens of the file make `READ` (under an
exclusive lock) and `WRITE` (under any lock) of an overlapping range answer
`EAGAIN`; exclusive locks overlap no other lock, shared ones may overlap
each other. Closing a file, or `DETACH`, drops its claim and its locks.
Servers without these requests (`initfs`) answer `EINVAL`, which clients
take as "no sharing modes here".

## Block drivers

| Label | Request | Reply |
|-------|---------|-------|
| 1 `ATTACH` | `cap`: memory object to share | – |
| 2 `INFO` | – | `data[0]` number of 512-byte sectors |
| 3 `READ` | `data[0]` first sector, `data[1]` count | sectors in the buffer, `data[0]` count |
| 4 `WRITE` | `data[0]` first sector, `data[1]` count, data in the buffer | `data[0]` count |
| 6 `HEALTH` | – | self-monitoring (`fs::Health`: SMART for SATA, the health log page for NVMe); `ENOSYS` without it |
| 7 `IDENTIFY` | – | `data[0]` media (0 unknown, 1 hard disk, 2 SSD, 3 NVMe, 4 virtual, 5 USB, 6 mirror) \| features << 8 (1 TRIM, 2 self-monitoring) \| rpm << 32; `data[1..4]` serial (20 bytes); `data[4]` firmware (8 bytes) (`fs::Identity`) |
| 8 `TRIM` | `data[0]` first sector, `data[1]` count | – (the sectors' contents are no longer needed: ATA DATA SET MANAGEMENT, NVMe Dataset Management, virtio discard; `ENOSYS` when the disk cannot) |

`fat` defragments a file by copying it into a free run of clusters large
enough for all of it, linking the run, pointing the directory entry at it
and only then freeing the old chain, so a power cut leaves either the old
or the new copy. The mirror server trims only while both members can and
are in step, so the two copies stay identical.

A removable disk (the USB disk) can change under its client. After a
change, `READ` and `WRITE` answer `ENODEV` until the client has sent
`INFO` again; the removable `fat` (start argument 1) then drops what it
knew of the volume and mounts it again on its next request.
