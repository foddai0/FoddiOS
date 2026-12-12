# Changelog

All notable changes to FoddiOS are recorded here, following
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and
[semantic versioning](https://semver.org/spec/v2.0.0.html) (ADR-0022).
Work in progress is listed under "Unreleased" on the `develop` branch; a
release moves it under its version when `develop` is merged into `main`.

## [Unreleased] — 0.2.0-dev

### Added
- Versioning: the `VERSION` file, this changelog, the `develop` branch for
  day-to-day work and `main` for releases (ADR-0022).
- The merge gate is local: `tools/local-gate.sh` runs `make lint` and the
  full `make test` (BIOS and UEFI); GitHub Actions runs only by hand
  (CONTRIBUTING.md).
- Installation and updates (M19, ADR-0018): the ISO boots from a USB stick
  in BIOS and UEFI mode and has an installer (choose the disk, GPT, FAT32,
  Limine) and a text-mode hardware report; installed systems keep two
  system slots and install Ed25519-signed updates from a configurable
  server, with a trial boot and rollback (`make release`,
  `docs/RELEASING.md`); Settings > Updates. New drivers: NVMe, Intel
  e1000/e1000e/igb, Realtek RTL8169/8168/8111 (untested on hardware), and
  several disks at once.

## [0.1.0] — 2026-12-12

Everything up to the merge of the system audit (PR 33) and the work merged
before it: the microkernel with capabilities and IPC, the desktop (display
server, taskbar, Start menu, Files, Settings, Claude, Browser, Task
Manager), storage (virtio-blk, AHCI, FAT), networking (virtio-net, DHCP,
DNS, TCP, TLS 1.3), USB (xHCI, HID, storage), the first Windows programs
(winrun, M18), virtual machines on AMD-V (V1), ACPI power off and restart.
See `docs/STATUS.md` for the milestone history.
