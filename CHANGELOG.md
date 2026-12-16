# Changelog

A short log of what changes in FoddiOS over time, newest first. The full detail
of each step is in [docs/STATUS.md](docs/STATUS.md) and the decisions in
[docs/decisions](docs/decisions).

## In progress

- Windows programs, written from public documentation: console programs, the C
  runtime, files, exceptions and C++ exceptions already run (M18, M20).
- Virtual machines inside FoddiOS (hypervisor core, AMD-V).

## 2026-12-12

- USB: keyboards, mice, hubs and USB disks.
- Windows-style title bar buttons: minimize, maximize, close.
- First web browser: HTML, CSS and HTTPS pages.
- Task Manager, Restart and Shut down; system audit and stability fixes.

## 2026-12-11

- New look: Lucide icons, redesigned Settings, lock screen and a taskbar at the
  bottom.
- Claude can act on the system: read and write files, open apps and windows,
  with a confirmation before deleting (M17).
- Claude app and "Ask Claude" with Ctrl+Space, using an Anthropic API key (M16).
- TLS 1.3 and HTTPS, with cryptography written from the standards (M15).
- Files app with a writable FAT32 disk (M14).
- Fixes for VirtualBox.

## 2026-12-10

- First desktop: windows, Dock, Start menu, multiple screens and Settings
  (M11 to M13).
- Networking: Ethernet, DHCP, DNS, TCP (M10).
- File system, supervised userspace drivers and services (M7 to M9).
- Microkernel basics: boot, interrupts, memory, threads, userspace, IPC and
  capabilities (M0 to M6).
