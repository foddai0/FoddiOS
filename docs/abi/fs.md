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
and FoddiFS volumes of the other disks (ADR-0024, ADR-0091, `storage.md`).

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
| 11 `STATFS` | – | `data[0]` size of the file system in bytes, `data[1]` free bytes; from `fat` on a fixed disk also `data[2]` the disk's number plus one and `data[3]` the volume's first sector; bit 32 of `data[2]` is set by servers that never change their volume (`ntfs`) |
| 12 `DETACH` | – | – (the client's open files are closed and its buffer slot is freed; servers keep 64 slots) |
| 13 `TRIM` | – | `data[0]` sectors of free space passed to the disk's `TRIM` (ADR-0048); `EINVAL` when the disk cannot trim |
| 14 `FRAGMENTATION` | – | `data[0]` files, `data[1]` files in more than one piece, `data[2]` pieces, `data[3]` clusters in files, `data[4]` clusters of fragmented files, `data[5]` runs of free clusters (`fs::Fragmentation`) |
| 15 `DEFRAG` | `data[0]` files to move at most | `data[0]` files moved, `data[1]` fragmented files left, `data[2]` files that found no free run large enough |
| 16 `SHARE` | `data[0]` file id, `data[1]` what this open does, `data[2]` what it lets other opens do (bits 1 read, 2 write, 4 delete) | – (`EBUSY` when it conflicts with another open's claim) |
| 17 `LOCK` | `data[0]` file id, `data[1]` offset, `data[2]` length, `data[3]` flags (1 exclusive, 2 unlock) | – (`EAGAIN` when another open holds a conflicting lock, `ENOENT` when unlocking a range that is not locked) |
| 18 `SYNC` | – | – (every change so far survives a power cut; `EIO` when earlier changes were lost; `fat` writes through and answers `EINVAL`) |
| 19 `ATTRIBUTES` | `data[0]` file id | `data[1]` mode (9 bits, and 0o1000 when the file's own permissions count and not those of the folder it is in), `data[2]` owner \| group << 32, `data[3]` last change, `data[4]` creation (milliseconds since 1970), `data[5]` entries of the access list, which is in the buffer (`fs::Access`, 8 bytes each: 1 for a group, rights, 2 zeros, id) |
| 20 `SET_ATTRIBUTES` | `data[0]` file id \| what to set << 32 (1 mode, 2 owner, 4 group, 8 last change, 16 access list), the rest as above | – |
| 21 `SNAPSHOT` | `data[0]` 0 list, 1 make, 2 delete, 3 go back to; `data[1]` position (list) or length of the name in the buffer | list: name in the buffer, `data[0]` its length, `data[1]` when it was made; `ENOENT` past the last |
| 22 `CHECK` | – | `data[0]` problems, `data[1]` files, `data[2]` folders, `data[3]` blocks in use, `data[4]` blocks lost (the volume is read in full and not changed) |
| 23 `IDENTITY` | `data[0]` user number, `data[1]` 1, `data[2]` groups (at most 16), whose numbers are in the buffer (4 bytes each); `data[1]` 0: for itself again | – (`EINVAL` from servers without permissions, which refuse nothing) |
| 24 `ENCRYPT` | `data[0]` 1 encrypt the files under `Users/`, 0 change them back; `data[1..5]` their key; only from `authd`, on `/disk`, without `ATTACH` (ADR-0112) | – (`EPERM` from anyone else) |
| 25 `ENCRYPTION` | – | `data[0]` bit 0 on, bit 1 encrypted files can be opened; `data[1]` files changed; `data[2]` files left out; `data[3]` 1 while there are more to change (`fat` only) |
| 26 `ANY_ENCRYPTED` | only from `authd`, on `/disk`, without `ATTACH` | `data[0]` 1 when any file on the volume is encrypted (every folder is read) |

An encrypted file answers `EACCES` to `OPEN` until `authd` has sent the key.

`IDENTITY` says for whom a client asks from then on. A client that never
sends it asks for itself and is not limited; it is for the file servers of
the network (`smbd`, `nfsd`, `webadmin`), and it is not a sign-in: the server
believes its client. What the permissions refuse answers `EACCES`
(ADR-0091), and so do `TRIM`, `SET_ATTRIBUTES`, `SNAPSHOT` and `CHECK` for
anybody but the client itself. The rights on a file are settled when it is
opened: `OPEN` and `CREATE` also reply `data[4]`, what the user may *not* do
with it (4 read, 2 write, 1 enter; 0 without permissions).

File ids belong to the client (badge) that opened them. "Last change" is
a FAT date and time: date in bits 16–31 (year − 1980 << 9 | month << 5 |
day), time in bits 0–15 (hour << 11 | minute << 5 | second / 2); 0 when
unknown. Read-only filesystems (`initfs`) answer requests 6–10 with
`EROFS`.

### ntfs

Windows volumes, read-only (ADR-0108): requests 6–10 and every other one
that would change the volume answer `EROFS`; `SYNC` succeeds. `OPEN` and
`READ` answer `EACCES` for encrypted files and `ENOTSUP` (-95) for links
and for files stored in a way the reader does not know. Names ignore case
as the volume's own table says. This server never changes the disk.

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

### foddifs

FoddiFS volumes (ADR-0091). Changes are made permanent together: when a
written file is closed, at `DETACH` and `SYNC`, and at most a second after
the first of them. An open file that was removed can no longer be used.
`WRITE` may start past the end and `TRUNCATE` may make a file longer; what
was never written reads as zeros. `.snapshots` in the root lists the
snapshots; it is not shown in the root's listing, and everything in it
answers `EROFS` to changes. Going back to a snapshot closes every open file.
Requests 14 and 15 answer `EINVAL`. Requests 18–22 are its own.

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
| 10 `FLUSH` | – | – (every write answered before is on the disk itself, not in its cache; ATA FLUSH CACHE, NVMe Flush, SCSI SYNCHRONIZE CACHE, virtio flush; `megaraid` answers success without flushing) |

`fat` defragments a file by copying it into a free run of clusters large
enough for all of it, linking the run, pointing the directory entry at it
and only then freeing the old chain, so a power cut leaves either the old
or the new copy. The mirror server trims only while both members can and
are in step, so the two copies stay identical.

A removable disk (the USB disk) can change under its client. After a
change, `READ` and `WRITE` answer `ENODEV` until the client has sent
`INFO` again; the removable `fat` (start argument 1) then drops what it
knew of the volume and mounts it again on its next request.
