# ADR-0006: Storage stack, badges and device access

- Status: accepted (2026-12-10, M9)

## Context
M9 brings the first real I/O path: a disk driver, filesystems and a way for programs to find them. Servers now have many clients and must tell them apart; drivers need device registers and memory the device can reach by DMA, without giving them the whole machine.

## Decision
- **Badges.** An endpoint capability can carry a 64-bit badge (`cap_mint`, only from an unbadged original). Every call made through it delivers the badge to the receiver (`ipc_recv` with a badge pointer). A server keys its per-client state (shared buffer, open files) by badge; a client cannot forge another client's badge.
- **Shape of the stack.** `devmgr` finds devices and starts their drivers; a block driver serves the BLK protocol; filesystem servers (`initfs`, `fat`) serve the FS protocol; `vfs` only holds the mount table and hands each client a freshly badged capability to the right filesystem server. File traffic then goes straight from client to filesystem server, with no extra hop through vfs. Protocols are in `docs/abi/fs.md`.
- **Bulk data** moves through one shared buffer per client/server pair (64 KiB), handed over once with `ATTACH`. Each server maps a client's buffer in its own 16 MiB window, so a client cannot make its buffer overlap another client's.
- **Device access.** init receives a capability for all I/O ports and passes it only to `devmgr`, which narrows it (`ports_narrow`) to one device's BAR for each driver. Drivers ask for physically contiguous memory (`mem_create` flag) and learn its physical address (`mem_phys`) to program DMA.
- **virtio-blk first**, through the legacy (transitional) I/O-port interface: simplest to drive, and QEMU's default. Completion is polled for now; PCI interrupt routing (needs ACPI `_PRT` or MSI) comes later. AHCI (needed for VirtualBox) follows.
- **FAT32 first** for the disk: universal, simple, readable by every host OS, and what UEFI system partitions use. Our own filesystem is a post-M18 idea.

## Alternatives
- A vfs that forwards every request: simpler clients, but every byte crosses one more process. Rejected.
- Passing the caller's identity implicitly (process id) instead of badges: ties identity to processes and makes delegation impossible.
- Giving drivers raw physical memory or an IOMMU-less "map any physical page" right: far too much power.

## Consequences
- Any process holding a memory object with read and write rights can learn its physical addresses. Harmless without device access, but DMA safety ultimately needs an IOMMU (later).
- A client that hands over a read-only buffer makes the server fault on write; servers must check rights before writing (to do with a `mem_info` call).
- Polling costs CPU while a request is in flight; acceptable on a virtual disk, to be replaced by interrupts.
