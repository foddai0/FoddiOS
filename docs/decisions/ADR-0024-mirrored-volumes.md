# ADR-0024: Mirrored volumes (RAID1)

Status: accepted (2026-12-12)

## Context
A NAS keeps people's files on disks that will fail one day. The server track (ADR-0020, S4) asks for a mirror: the same data on two disks, so that one can break without losing anything, and the broken one can be replaced while the files stay available. Disk management (ADR-0023) already lists disks, creates GPT partitions and mounts volumes at run time through `storaged`; the block drivers serve several disks behind one endpoint (`BLK_SELECT`).

## Decision
- **A mirror pairs two GPT partitions of the same size on two different disks.** `storaged` creates them together (`STG_MIRROR`: two disks with free space; each partition gets the size of the smaller free area) with the GPT type "FoddiOS mirror member" (a FoddiOS GUID), then formats the mirror as FAT32 and mounts it like any volume (`/volN`, labelled). Member 1 starts in the "resyncing" state and is filled from member 0 in the background, so the copies also match in sectors the file system has not used yet (old data in a free area would otherwise make reads differ by member).
- **Each member starts with a 4 KiB header** (sector 0 of the partition, then reserved space): magic, version, the mirror's GUID, the member's index (0 or 1), the data size in sectors, a generation counter, and the state as this member sees it (clean, dirty, degraded with the other member missing, resyncing with the next sector to copy). Data starts at sector 8 of the partition. The header is written in place, with a CRC32, generation first so a torn write is detected.
- **A `mirror` server serves the mirror as a block device** (the BLK protocol, one disk, sectors 0..size). `storaged` starts it with the block capability (its own badge), the two members (disk, first sector) and the size. Reads go to one member (alternating per request, so both disks are read regularly and a bad sector shows early); writes go to both before the reply. The mirror's `fat` server talks to `mirror` instead of the disk driver, so nothing else changes.
- **Failures degrade, they do not stop.** When a member fails a read, the other member serves it and the failing one is written back from the good copy once; when a member fails a write, it is dropped: the other member's header becomes "degraded, member K missing" with a higher generation, and the mirror keeps working on one disk. `storaged` logs it and Settings shows the mirror as degraded.
- **Startup assembles mirrors from headers.** At start `storaged` looks for members on every disk, pairs them by GUID, and picks the member with the higher generation when they disagree (the other one is stale and gets resynchronised). A mirror with one member found starts degraded.
- **Repair copies in the background.** "Replace disk" in Settings takes a free area on another disk (at least the mirror's size), writes a member header with state "resyncing", and `mirror` copies the good member into it in 1 MiB steps between requests, saving progress in the header every 64 MiB; writes during the copy go to both members when they fall below the copy point. When the copy ends both headers become clean.
- **Dirty flag.** A member's header says "dirty" while writes may be in flight and "clean" after an idle second; a mirror found dirty at start is resynchronised from member 0 (the members may differ only in blocks written at the moment of the crash).

## Alternatives
- Mirror inside `fat`: every file system would need it again. Rejected: a block layer works for FAT32 today and FoddiOS's own file system (S5) later.
- A write-intent bitmap instead of a full resync after a crash: faster on big disks, more to get right; the header leaves room for it later.
- Whole-disk members (no partition table on the member disks): simpler, but other systems would see the disks as empty and offer to format them. GPT partitions with their own type are recognisable everywhere.

## Consequences
- `storaged` gets the mirror logic: creation, assembly at start, repair, and the state in `STG_ITEM` (a mirror is one item on each of its disks, kind "mirror member").
- The BLK protocol is spoken by a server that is not a driver; `BLK_SELECT` with disk 0 and `BLK_INFO` work as for a one-disk driver; `BLK_HEALTH` reports the worse of the two members.
- Tests: the SATA boot gets a third disk. `disk-check` makes a mirror and writes to it; the host compares both members. A member failure is simulated with a test-only request to `mirror` (fail every access to member 1), since QEMU cannot pull a SATA disk out of a running AHCI controller; the test then checks that files stay readable, that the mirror shows as degraded, and that a repair onto free space brings both copies back in line.
- Steps: (1) create, serve, assemble at start; (2) failure handling and degraded state; (3) repair and resync; (4) Settings and web panel views.
