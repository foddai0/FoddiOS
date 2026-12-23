# ADR-0091: FoddiFS, our own filesystem

- Status: accepted (2026-12-21)

## Context
Milestone S5. FAT32 is what every computer reads, but it has no owners or
permissions, no file over 4 GiB, no checksums and no snapshots, and a
power cut in the middle of a change can leave lost clusters or a damaged
folder. A NAS and a desktop need better for the disks that stay in the
machine. The rule of the project holds here too: written from scratch,
from papers and general knowledge, with no code or on-disk format of
another filesystem.

Done when: a 5 GB file is written and survives a power cut in the middle
of a write.

## Decision
**A copy-on-write tree with a small journal**, in a library without I/O of
its own (`libc/foddifs`, host tested), and a server that runs it on a
partition (`userland/servers/foddifs`).

On the disk (little endian, blocks of 4 KiB, 4 MiB to 16 TiB):

| Blocks | What |
|--------|------|
| 0, 1 | Two superblocks, each inside one sector, written in turn |
| 2 … | The journal: 1/128 of the volume, 64 to 2048 blocks |
| then | The bitmap of blocks in use; every sector has its own CRC-32C |
| the rest | Tree nodes and file data |

- **One B+tree** holds everything: inodes, directory entries (by a keyed
  SipHash of the name in lower case, so that crafted names cannot pile up
  in one place), extents, snapshots and removed files still open. A pointer to
  a node carries its block, the transaction that wrote it and its CRC-32C;
  an extent carries a CRC-32C for each of its blocks. A block that is not
  what was written is reported as an error instead of being handed out as
  data. A CRC finds accidental damage, not tampering.
- **Nothing in use is overwritten.** A change writes new nodes and new data
  to free blocks. A *commit* writes them, empties the disk's cache, writes
  one journal record (the new root, the blocks taken and let go) and
  empties the cache again. Blocks let go can be used only after that. The
  bitmap and a superblock are written in place only at a *checkpoint*, when
  the journal is full or the volume is unmounted; mounting replays the
  journal. A power cut at any point leaves the last commit, whole, provided
  that the disk honours its flush command and writes a 512-byte sector
  whole. A damaged journal record ends the replay there: later commits are
  lost, and this is not reported yet.
- **When changes become permanent**: when a written file is closed, when a
  client leaves, when one asks (`FS_SYNC`), and at most a second after the
  first change otherwise; also when a transaction grows large. A power cut
  loses what came after. The volume is consistent, a file may not be: one
  that was being overwritten can be part new and part old, and cutting or
  removing a very long file takes several commits.
- **Disk caches.** The block protocol gets `FLUSH` (10), in the drivers, the
  mirror and the multiplexer. `megaraid` is the exception: it answers
  success without flushing and relies on the controller's own cache policy,
  which it does not check. The virtio driver keeps flushing after each
  write for clients that never send it (`fat`), as the host did for it
  before.
- **Snapshots** are kept roots: making one takes no space and no time. They
  are read under `.snapshots/<name>`, can be deleted (blocks that only
  that snapshot used are found by walking the other trees) and the whole volume
  can go back to one.
- **Permissions**: owner, group, nine mode bits and an access list of up to
  32 users and groups for each file. They are stored and served only: no
  request is refused because of them today, for local programs or for
  network shares. The servers that know the user (`smbd`, `nfsd`) are to
  enforce them in a later step (docs/BACKLOG.md); until then FoddiFS
  volumes are shared under the same rules as FAT32 ones (ADR-0067).
- **Names** follow FAT's rules (any case finds a file, its case is kept), so
  programs see no difference between volumes.
- **FAT32 stays the default** and is needed for `/boot`-like partitions, USB
  disks and other computers. A volume becomes FoddiFS only when the user
  formats it so (`STG_FORMAT` with the filesystem named, "Format as FoddiFS"
  in Settings). Nothing converts a disk, and nothing in an update does.

## Checks
- Host tests: the simulated disk keeps a volatile cache and is cut after
  every write in turn, with a random part of the unflushed sectors lost; each
  time the volume must mount, pass the full check and hold a state that was
  committed. A 5 GiB file is cut in the middle of a write; damaged and
  random images must give errors, not crashes. Removing any one of the
  flushes, or using freed blocks early, makes these tests fail.
- `make test-foddifs`: FoddiOS in QEMU makes the volumes through `storaged`,
  checks files, permissions, snapshots, a mirror and a change of
  filesystem, then QEMU is killed while a file is written; the next boot must
  find everything that was synced. Killing QEMU does not lose what the
  host has cached: lost caches are what the host tests are for.
- `make test-foddifs-5g` (not in `make test`: it takes some minutes and
  5 GB of disk): the same with a 5 GiB file, finished after the cut and read
  back in full.

## Alternatives
- **Journaling on a classic layout** (inode tables, bitmaps, a log of
  metadata). Data would not be protected without writing it twice, and
  snapshots would need a second mechanism.
- **ext4, exFAT or another existing format**, from its public
  description. Useful to read other systems' disks, and may come for that,
  but it would bring decades of details and, for some, patents or licences to
  study, and no snapshots or data checksums.
- **A pure copy-on-write design without a journal**: each commit would have
  to write the free-space map as well. The journal makes a commit a few
  sequential writes and two flushes.

## Prior art and patents
Copy-on-write trees, checksums in parent pointers, snapshots as kept
roots and write-ahead logs are described in published papers, for example
O. Rodeh, "B-trees, Shadowing, and Clones" (2008). Some ideas are common to
other copy-on-write filesystems: one tree ordered by inode, kind and offset
and a list of removed files still open, as in Btrfs; birth transactions
in pointers, as in ZFS. The layout and the code are our own; no code of
theirs was used.

Early patents on snapshots by kept roots (filed in the 1990s) are past
their term. Later patents exist and have not been cleared: this needs a
lawyer before any commercial step (docs/BACKLOG.md, LEG17). Until then the
design keeps to these rules, and a change to any of them needs a new
review:
- no field that names the checksum function in pointers or extents;
- no list, kept per snapshot, of the blocks freed since;
- no writable clones.

## Consequences
- A disk formatted as FoddiFS can be read only by FoddiOS; Settings says so.
- It is new code: users are told to keep a backup.
- A removed or changed file stays readable in the snapshots made before.
  Deleting a snapshot, or formatting, does not erase the blocks, and the
  volume is not encrypted. Any program that can open the volume can make,
  delete and go back to snapshots; none of FoddiOS's own does yet.
- The bitmap is in memory: 32 MiB for each TiB.
- Each volume's server uses more memory than `fat`, and random overwrites
  fragment files; there is no defragmentation (`FRAGMENTATION` and `DEFRAG`
  answer `EINVAL`).
- The format has a version; a FoddiOS that does not know it does not
  mount the volume and does not change it.
