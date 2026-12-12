# ADR-0023: Disk management (`storaged`) and run-time mounts

- Status: accepted (2026-12-12, S1)
- Number: 0021 is reserved for the firewall (PR 38), which renamed its ADR away from 0020.

## Context
Until now the storage layout was fixed at boot: init starts one `fat` for the data volume (`/disk`), one for the boot partition (`/system`, M19) and one for the USB disk (`/usb`), and `vfs` holds a constant mount table. A server or NAS needs more: several disks, partitions created and deleted by the user, new volumes formatted and used without a restart (S1 in `ROADMAP.md`, ADR-0020). M19 brought the pieces this builds on: GPT and MBR parsing and editing (`libc/part`), a FAT32 formatter (`libc/fatfmt`), several SATA disks behind one block endpoint (`BLK_SELECT`).

## Decision
- **`storaged`** is a new server that owns disk management. It holds the block endpoint (send and grant, unbadged, so it can mint a badge for each volume it serves) and a capability to register mounts with `vfs`. Its own endpoint serves the STG protocol (`libfoddi::storage`, `docs/abi/storage.md`) to Settings and the web panel:
  - list the disks (size, model, whether FoddiOS runs from it);
  - list a disk's partitions and free areas (GPT, MBR read-only), with the file system found in each and its mount name;
  - create a GPT partition table on an empty disk; create and delete GPT partitions; format a partition as FAT32 with a label.
- **Safety rules, enforced by `storaged`, not by the UI.** The disk FoddiOS runs from (the one holding the mounted `/disk` or `/system`) cannot be changed at all; a mounted partition cannot be deleted or formatted until it is unmounted; MBR disks are listed but not edited (converting them would destroy what is on them). Every change is logged.
- **Run-time mounts.** For each FAT32 partition on another disk, `storaged` starts a `fat` server bound to that exact partition (new start mode: disk index, first sector, sector count) and registers it with `vfs` under a stable name (`vol1`, `vol2`, …; the volume label is shown to the user). `vfs` gets `VFS_MOUNT` and `VFS_UNMOUNT`, accepted only from `storaged`'s badge, and `VFS_LIST` for Files, the panel and file sharing to show what is mounted. Unmounting removes the name first (new lookups fail), then stops the `fat` server; clients still holding a capability get errors, as with a removed USB stick.
- **Block client slots are reused.** A block client that attaches again under the same badge replaces its old buffer, so `storaged` can mount and unmount forever with a bounded set of badges (one per mount slot).
- **Clients keep volume connections.** A vfs lookup costs the file system server a client slot, so Files, the web panel and `smbd` connect to each volume once and refresh the list (`libfoddi::volumes`): a name vfs no longer lists, or a server that no longer answers (the volume was formatted again), drops the connection and unmaps its buffer.
- **SMB shares volumes by label.** `smbd` offers each volume as a share named after its label when the label is a valid share name not already taken, otherwise as `volN`; `volN` is always accepted too. Trees and open files on a volume that goes away are dropped.
- **NFS exports volumes the same way**: `/<share name>` and `/volN`, next to `/Disk`. Inside nfsd, paths below a volume start with `:volN` (`:` cannot appear in a FAT name) and file ids carry the volume's index in their top byte.
- **Disk health comes from the block driver.** `BLK_HEALTH` asks the driver for the disk's S.M.A.R.T. verdict and a few attributes (ATA8-ACS: RETURN STATUS, READ DATA); `storaged` passes it on (`STG_HEALTH`) so Settings and the web panel need no block access. Drivers without it answer `EINVAL` and the disk shows as not monitored (virtio-blk, USB; NVMe's health log can be added the same way).
- **No new filesystem yet.** S1 formats FAT32 only; FoddiOS's own filesystem is S5.

## Alternatives
- Let Settings edit partitions directly with the block capability (as the installer does): every client would need its own copy of the safety rules, and the web panel would need block access too. Rejected: one owner is easier to get right.
- A vfs that forwards requests to dynamically started servers: same reason as ADR-0006 (an extra hop per request). Clients still talk to the `fat` server directly.
- Mount names from volume labels: labels change, repeat and may contain any character; stable short names keep paths valid, and the UI shows the label.

## Consequences
- `vfs` is no longer a constant table; its answers depend on what `storaged` registered.
- Files, the web panel and file sharing must ask `vfs` for the list instead of assuming `/disk` and `/usb`.
- Hot-plug of SATA disks (S4) will reuse the same path: a new disk appears in the list and its volumes are mounted.
