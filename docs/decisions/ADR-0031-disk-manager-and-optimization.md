# ADR-0031: Disk Manager and automatic optimization with Claude

Status: accepted (2026-12-17)

## Context
Valerio asked for a disk manager in the spirit of the storage manager
of NAS systems such as Synology DSM: one place that lists the installed
disks with their health, temperature and use, lets a disk be removed
safely, builds RAID volumes, and keeps the disks fast (defragmentation
of hard disks, TRIM of SSDs). He also asked for automatic optimization:
every day (configurable) the disk manager sends the state of the disks
to Claude, which proposes and, within rules the user sets, runs
maintenance actions behind the scenes, so the user never has to notice
that the disks became slow.

Much of the base exists (ADR-0024 to ADR-0026): `storaged` lists disks
and partitions, formats FAT32 volumes, mounts them, builds and repairs
mirrors (RAID1), reads S.M.A.R.T. from SATA disks, raises health alerts
and follows USB disks. Settings > System > Storage shows it. What is
missing:

- the kind of each disk (hard disk, SSD, NVMe, virtual, USB), serial
  number, firmware, whether it supports TRIM, and health for NVMe;
- usage per disk (sum of its volumes);
- TRIM, fragmentation analysis and defragmentation;
- safe removal;
- a dedicated app with an overview, as in DSM's Storage Manager
  (Overview, Storage, HDD/SSD);
- the optimization schedule, rules, report, and the Claude link.

## Decision

### Block layer
- **`BLK_IDENTIFY`** (label 7) returns the disk's media kind (hard disk,
  SSD, NVMe, virtual, USB, mirror), rotation rate, feature bits (TRIM,
  S.M.A.R.T., self-test), serial number (20 bytes) and firmware revision
  (8 bytes). AHCI reads them from IDENTIFY DEVICE (words 10–19, 23–26,
  169 bit 0, 217), NVMe from Identify Controller (SN, FR, ONCS bit 2),
  virtio-blk reports a virtual disk and the discard feature.
- **`BLK_TRIM`** (label 8) tells the disk that `data[1]` sectors from
  `data[0]` hold no data any more: ATA DATA SET MANAGEMENT with the TRIM
  bit (ranges of up to 65,535 sectors, 64 per 512-byte block), NVMe
  Dataset Management with the deallocate attribute, virtio-blk
  `VIRTIO_BLK_T_DISCARD`. Disks without it answer `EINVAL`. The mirror
  server trims both members; the disk multiplexer forwards it.
- **NVMe health** comes from the SMART / Health Information log page
  (02h): critical warning, composite temperature, percentage used, power
  on hours, media errors. `Health` gains `wear` (percentage of the rated
  life used) and `media_errors`; the verdict counts a critical warning or
  wear of 100 % as failing and wear of 90 % or media errors as needs
  attention.
- `BLK_HEALTH` and the new labels are forwarded by the disk multiplexer
  (they were missing there: with SATA and NVMe in one machine, health
  never reached `storaged`).

### File system maintenance in `fat`
- **`FS_TRIM`** walks the allocation table and sends `BLK_TRIM` for each
  run of free clusters. It returns the number of sectors trimmed.
- **`FS_FRAGMENTATION`** walks the directory tree and counts files,
  fragmented files (more than one run of clusters), runs, and runs of
  free space. The score is the share of file clusters that are not in
  the first run of their file.
- **`FS_DEFRAG`** moves fragmented files, a few per call (bounded work,
  so the server answers other clients between calls), each into one free
  run that is big enough: copy the clusters, write the new chain, point
  the directory entry at it, then free the old chain. A crash in between
  leaves at worst lost clusters, never a damaged file. Open handles on a
  moved file are updated. Directories are not moved.
- Defragmentation is offered for hard disks only. SSDs and NVMe disks
  get TRIM instead (moving data on flash wears it and gains nothing).

### `storaged`
- `STG_IDENTIFY` passes `BLK_IDENTIFY` on. `STG_USAGE` sums the total and
  free bytes of the volumes on a disk (the system disk through `/disk`).
- `STG_TRIM`, `STG_ANALYZE` and `STG_DEFRAG` run the maintenance on a
  volume (by disk and partition) and log it. `STG_EJECT` prepares a disk
  for removal: its volumes are unmounted; the system disk and mirror
  members are refused (a mirror member must be taken out of its mirror
  first, which already asks for confirmation).
- **Permissions by badge.** Until now every holder of the storaged
  capability could do everything. A badge now carries rights: *view*
  (lists, health, usage), *maintain* (TRIM, analysis, defragmentation)
  and *manage* (tables, partitions, formatting, mirrors, eject). Settings,
  the Disk Manager app and the web panel get all three; the optimization
  service gets view and maintain only, so nothing it does can destroy
  data. storaged enforces it, not the UI.

### The Disk Manager app (`apps/disks`)
A new app, "Disk Manager" ("Gestione dischi"), with three pages like
DSM's Storage Manager: **Overview** (capacity used and free, disk count,
health summary, last optimization), **Disks** (one card per disk: model,
kind, size, temperature, health, power-on hours, wear, used space,
serial; actions: eject, TRIM, analyse, defragment) and **Volumes & RAID**
(volumes with label, size, use and state; create a mirror from two disks,
take a member out, repair). Destructive actions (making a mirror,
formatting, ejecting) always ask in a dialog that names the disk.
Settings > Storage stays as it is and links to the app.

### Optimization (`optimd` and Settings > Optimization)
- **`optimd`** is a new service. It holds a storaged capability with view
  and maintain rights, a capability to `claude-d`, and the vfs. Its rules
  are in `FoddiOS/optimization.conf`; it writes the latest report and
  what was done to `FoddiOS/optimization-report.txt` and appends every
  action to `FoddiOS/optimization.log`.
- **Rules** (Settings > Optimization): on or off; how often (every day,
  every 3 days, every week) and at what hour; the mode: *suggest only*
  (Claude's proposals are shown, nothing runs) or *automatic* (the
  allowed actions run); which actions are allowed: TRIM of SSDs,
  defragmentation of hard disks (with a fragmentation threshold), and
  whether to use Claude at all. Without Claude (no key, or turned off),
  `optimd` applies the built-in rules (TRIM SSDs, defragment hard disks
  over the threshold) in the same way, so the feature works without a
  key.
- **The report** is plain text with one block per disk and volume:
  kind, size, use, health, temperature, wear, fragmentation, TRIM support,
  last maintenance, and the memory use of the system (`sys_info`).
- **Claude's side.** `claude-d` gets an optimization session
  (`CLAUDE_OPTIMIZE`): its own system prompt and a fixed set of tools
  defined in `claude-d` (`trim_volume`, `analyze_volume`,
  `defragment_volume`, `report_finding`). The tools are not run by
  `claude-d`: each call is handed to the client as a new piece
  (`PIECE_TOOL`) and the client answers with `CLAUDE_TOOL_RESULT`. So
  `claude-d` never needs storage rights, and `optimd` applies the user's
  rules to every call: an action that is not allowed, or any action in
  suggest mode, is recorded as a proposal and returns "not run: the user's
  rules allow only suggestions" to Claude. There is no tool that formats,
  deletes or changes partitions, mirrors or RAID: those stay with the
  user, behind confirmation dialogs, as in ADR-0012.
- A user chat in progress is never interrupted: `CLAUDE_OPTIMIZE`
  answers `EAGAIN` while another session runs, and `optimd` tries again
  after 15 minutes.
- Settings > Optimization shows the last report, Claude's summary,
  the actions run and the proposals, with "Run now".

## Alternatives
- **Defragment all volumes, SSDs too:** DSM and Windows do not; flash
  gains nothing from contiguous files and wears from rewriting.
- **Let `claude-d` run storage tools itself** (like the file tools of
  ADR-0012): it would need storage rights and the user's rules; handing
  calls to the asking client keeps one owner of each permission.
- **Let the client send its own tool definitions:** any program with a
  `claude-d` capability could then give Claude arbitrary tools; the fixed
  set is simpler to review.
- **RAID levels beyond 1 (0, 5, 6, 10, SHR):** a later step. The mirror
  server's block layer is where they would go; RAID 5/6 need a write
  journal against the write hole first.

## Consequences
- The BLK protocol grows two labels, the FS protocol three, the STG
  protocol six, the Claude protocol three (`docs/abi`).
- `make test` checks: identification of SATA, NVMe and virtio disks;
  TRIM reaching the image file (holes in the host file with
  `discard=unmap`); fragmentation analysis and a defragmentation that
  `fsck.fat` accepts with every file intact; the Disk Manager app; an
  optimization run against the stand-in API in `tools/nethelper.py` in
  automatic and in suggest mode.
- Steps: (1) block identify, TRIM, NVMe health, multiplexer; (2) fat
  TRIM, analysis, defragmentation; (3) storaged requests, rights,
  eject; (4) the Disk Manager app; (5) optimd, Claude optimization
  session, Settings > Optimization.

## Implementation notes
- `optimd` has two threads: the main one answers Settings at once (status,
  rules, "Run now") from atomics, the worker owns the disks, the files and
  the claude-d session, so a run that waits for Claude never freezes
  Settings. The worker sleeps on a futex with a 10-minute timeout to look
  at the schedule.
- A system that never ran waits one interval from its boot before its
  first scheduled run, so a fresh install (or a test boot) is not
  optimized as it starts.
- optimd keeps its claude-d connection (one shared buffer per badge).
- Settings polls the status every second while a run it started is going
  on, through a display-notification timer bit.
- Privacy (legal review, 2026-12-17): out of the box optimd uses the
  built-in rules and only suggests (`Rules::DEFAULT` has `claude` and
  `automatic` off). Nothing goes to Anthropic until the user turns on
  "Plan with Claude", whose description says what the report holds (disk
  models, sizes, volume names, health) and that it is sent with the
  user's own API key.
- claude-d passes the report through `foddi_events::redact` (ADR-0042)
  before it is sent, like the A track's system data: the user's name and
  personal paths (in a volume label, say) never leave the computer. The
  report carries no serial numbers.
