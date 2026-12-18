# r/osdev draft

**Title:** FoddiOS: Rust microkernel with capabilities, user-space drivers, a desktop, and a Win32 subsystem written from the docs

**Body:**

I've been building FoddiOS, an x86_64 OS from scratch in Rust, and it is now at a point where
others can try it: <release URL>.

Design in brief:
- Microkernel: threads, address spaces, synchronous IPC endpoints with badges, notifications,
  shared memory objects, per-process capability tables. Drivers (PS/2, virtio, AHCI, xHCI/USB,
  e1000, GPU) and servers (vfs, FAT32, netd, display) run in user space under a supervising
  init that restarts them.
- Networking: own IPv4/IPv6 stack, DHCP/DHCPv6/SLAAC, DNS, TCP, a default-deny firewall;
  TLS 1.3 and 1.2 with X.509 checks, all written from the RFCs.
- Boot via Limine (our own UEFI loader is on the roadmap), BIOS and UEFI.
- `winrun`: PE32+ loader and kernel32/msvcrt/UCRT/user32/gdi32 written from Microsoft Learn
  only (no Wine/ReactOS code read or copied); it runs test
  programs so far.
- An event bus and journal that every service reports to; a health service that finds
  incidents; optional diagnosis and repair by Claude under rules the user sets.

Testing: `make test` boots about a dozen images in QEMU under BIOS and UEFI and drives the
desktop through the QEMU monitor (clicks, typing, screenshot checks).

Architecture notes are in ARCHITECTURE.md and docs/decisions (ADRs). Feedback on the IPC and
capability design especially welcome.

_FoddiOS is an independent project, not affiliated with or endorsed by Anthropic. Claude is a
trademark of Anthropic, PBC. Windows is a trademark of Microsoft; FoddiOS is not affiliated with
Microsoft._
