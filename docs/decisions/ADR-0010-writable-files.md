# ADR-0010: Writing to the disk, and the file explorer

- Status: accepted (2026-12-10, M14)

## Context
Until M13 the disk was read-only. M14 needs a user to create, rename and delete files and folders from a graphical explorer and find them again after a reboot; M15's installer will need to write a whole system to a disk. Valerio asked for an explorer in the style of the Windows one, with the details view.

## Decision
- **FAT32 stays the disk filesystem**, now writable in `fat`, written from the Microsoft FAT specification: allocation, freeing and cutting of cluster chains, long names with generated 8.3 aliases and checksums, growing directories, timestamps from the real-time clock.
- **Write-through, no cache.** Every change reaches the disk before the reply: data clusters first, then the FAT (every copy), then the directory entry. Simple and safe against power loss at the cost of speed; a write-back cache with explicit sync can come when speed matters.
- **Small, explicit requests** in the FS protocol: `CREATE`, `WRITE` (at most at the end of the file, so no holes), `TRUNCATE`, `RENAME` (also moves), `REMOVE` (empty folders only). Recursive deletion is a client-side loop: the server stays simple and each step is checked.
- **FSInfo** hints are marked unknown rather than kept up to date: the specification allows it and fsck tools recompute them.
- **The explorer (`apps/files`)** is a normal app that receives the vfs capability from the shell (only apps marked as using files do). It keeps no state on disk. Text files open in a viewer window of the same process.
- **Wheel and timestamps.** PS/2 wheel mice (IntelliMouse 4-byte packets) and a `Scroll` event were added for lists and text; events now carry the time the display server queued them, so a busy app still recognises double clicks.

## Alternatives
- A filesystem of our own: more interesting, but unreadable by any other OS and a lot of work before the installer. Later, if ever.
- Recursive delete in the server: one request, but long operations block every other client of the single-threaded server.
- Double-click detection in the display server (a `DoubleClick` event): less flexible than timestamps (different targets need different rules).

## Consequences
- Two clients writing the same file at once see each other's changes only through re-reading; there are no locks yet.
- A crash between steps can leave a lost cluster chain (harmless, recovered by fsck) but not a corrupted directory.
- `make test` now checks the written disk with `fsck.fat` and boots a second time on it to find the folder made in Files.
