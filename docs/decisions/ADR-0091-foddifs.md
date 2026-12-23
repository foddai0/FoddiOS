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
  32 users and groups for each file. They hold for everybody who comes over
  the network, except administrators; see "Permissions" below.
- **Names** follow FAT's rules (any case finds a file, its case is kept), so
  programs see no difference between volumes.
- **FAT32 stays the default** and is needed for `/boot`-like partitions, USB
  disks and other computers. A volume becomes FoddiFS only when the user
  formats it so (`STG_FORMAT` with the filesystem named, "Format as FoddiFS"
  in Settings). Nothing converts a disk, and nothing in an update does.

## Permissions
The shared folders of ADR-0067 say who may open a share. On a FoddiFS
volume a folder inside a share can also have its own access.
- **One place decides.** `foddifs` checks every request that takes a path,
  for the user its client says it acts for (`FS_IDENTITY`): `smbd` and
  `webadmin` name the signed-in user and their groups; `nfsd` always names
  "nobody known", because NFS has no sign-in and the user number a client
  sends proves nothing. If naming the user fails, the request is refused.
  `fat` has no permissions and nothing changes there.
- **A folder follows the one it is in** until it gets permissions of its own
  (a bit in its mode, `MODE_OWN`; everything is made without it, the root is
  open). Whoever opens something must be let into every folder on the way.
  So closing a folder closes all that is in it at once, however large
  it is, and there is nothing to copy to new files or to old ones. A folder
  inside may give more rights than the one above, but only to people who can
  reach it. Volumes from before this step need no migration: nothing on
  them has the bit.
- **They only narrow.** The share's list still counts: people need the share,
  every folder on the way and the item itself. Adding, removing and renaming
  take the right to write in the folder and on the item.
- **Snapshots**: the permissions of then and those the same folder has today
  both count, so what was closed later does not stay open under
  `.snapshots`. What was moved into a closed folder later, or has been
  deleted since, goes by the permissions of then. Going back to a snapshot
  brings its permissions back too.
- **Numbers, not names.** The access lists hold the numbers of
  `FoddiOS/accounts` (the `ids` line), which are never given to somebody
  else: a new user with the name of a removed one gets nothing of theirs.
  This holds for one accounts file. After a reinstall, on another computer,
  with an older copy of the file, or after a FoddiOS from before this step
  saved it (it drops the line), numbers are given again from the start or
  from an earlier point, and an old access list may then name somebody
  else: check the folders' access before sharing such a volume again. The
  number of a removed user or group stays in the lists, without a name, until
  the folder's permissions are saved again (and in snapshots until they are
  deleted). It gives nobody access and is kept only so that it cannot fall
  to somebody else.
- **Users and their groups**: in a folder a user's own entry decides alone;
  without one ("No access") the person has what their groups have. In a
  share the larger of the two counts. The panel says so on both pages.
- **What they are not.** Administrators, and every program on the computer
  itself (Files, backups, an AI agent, Windows programs), are not limited:
  the desktop has one user. The contents are not encrypted: whoever has
  the disk can read them. When a folder's own access changes, a file that
  is open stays open with the rights it was opened with (over NFS for 3
  seconds at most); when somebody loses the share itself, smbd closes their
  files (ADR-0067). The names of closed
  folders are still listed. Backups and copies on FAT32 do not keep
  permissions.
- Who made a file is not recorded: nothing needs it, and it is personal data.
  Files belong to the system (owner 0).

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
  host has cached: lost caches are what the host tests are for. A third
  boot shares a folder of that volume with two users and a group, gives
  folders in it their own access in the web panel, and checks from the host
  that they hold over the panel, SMB and NFS (`tools/permissions-check.py`).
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

Access lists, and rights that follow the folder above, are old ideas too;
for this part there was only a first automated look at patents.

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
