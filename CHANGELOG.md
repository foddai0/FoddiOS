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
- Browser: PNG, JPEG (baseline and progressive) and GIF pictures and
  gzip-compressed pages, with the new `foddi-image` crate (ADR-0015).
- TLS: the secp256r1 (P-256) key exchange next to X25519, so TLS 1.3
  servers without X25519 work.
- Firewall in `netd` (ADR-0021): inbound traffic is blocked unless a rule
  allows its port (local network or anyone), silent drops, a ping policy,
  a log of blocked senders; rules saved in `FoddiOS/firewall.conf` and
  edited in Settings > Network & internet > Firewall, which also shows the
  connection. Network hardening: random DNS ids and ports with answers
  checked against the asked server, stricter DHCP and ARP, UDP checksums,
  random TCP ports and initial sequence numbers.

## [0.1.0] — 2026-12-12

Everything up to the merge of the system audit (PR 33) and the work merged
before it: the microkernel with capabilities and IPC, the desktop (display
server, taskbar, Start menu, Files, Settings, Claude, Browser, Task
Manager), storage (virtio-blk, AHCI, FAT), networking (virtio-net, DHCP,
DNS, TCP, TLS 1.3), USB (xHCI, HID, storage), the first Windows programs
(winrun, M18), virtual machines on AMD-V (V1), ACPI power off and restart.
See `docs/STATUS.md` for the milestone history.
