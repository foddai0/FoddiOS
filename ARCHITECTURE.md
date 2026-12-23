# FoddiOS — Architecture

> Status: **approved** by Valerio on 2026-12-10.

## 1. Code organization: a single monorepo

Repository: `foddai0/foddios` (private for now, open source later).

In an operating system built from scratch, the kernel, the syscall/IPC interface (ABI), the system library and the build change **together** almost every week. With several repositories every ABI change would need coordinated commits across 3–4 repos; with a monorepo it is one commit, one CI, one ISO. Once a component becomes stable (for example an app SDK or the Claude integration) it can be split into its own repository.

```
foddios/
├── boot/        bootloader configuration and ISO creation
├── kernel/      the microkernel (arch/x86_64, mm, sched, ipc, cap)
├── servers/     userspace system servers (init, devmgr, vfs, netd, display)
├── drivers/     device drivers, each running as a userspace process
├── libc/        system library for user programs (libc/libfoddi)
├── userland/    init, shell and basic utilities (separate Cargo workspace)
├── clients/     programs for other computers: the remote desktop client core, headless and Windows clients (ADR-0063)
├── ui/          GUI toolkit and desktop (from the GUI milestone)
├── locale/      message catalogs (en, it)
├── tools/       build scripts, toolchain, QEMU test runner
├── docs/        documentation and decisions (docs/decisions/ADR-xxxx.md)
├── VISION.md  ARCHITECTURE.md  ROADMAP.md
└── Makefile     `make iso`, `make run`, `make test`
```

## 2. Technical choices

| # | Topic | Choice | Alternatives considered | Status |
|---|-------|--------|-------------------------|--------|
| 1 | CPU architecture | **x86_64** | i386, AArch64, RISC-V | Decided |
| 2 | Firmware | **UEFI + BIOS** (hybrid ISO) | UEFI only, BIOS only | Decided |
| 3 | Bootloader | **Limine now, our own bootloader later** (milestone M30) | GRUB + Multiboot2 | Decided (ADR-0002) |
| 4 | Kernel language | **Rust** (`no_std`, target `x86_64-unknown-none`) + minimal assembly | C, Zig | Decided (ADR-0001) |
| 5 | Kernel type | **Microkernel** | monolithic modular, hybrid | Decided (ADR-0003) |
| 6 | Image format | **Hybrid ISO 9660** built with `xorriso` | raw disk image | Decided |
| 7 | Reference emulator | **QEMU** (OVMF for UEFI); VirtualBox for verification | Bochs, VMware | Decided |
| 8 | Build environment | **Docker container** with a pinned toolchain, usable from Windows (WSL2/Docker Desktop) and CI | manually installed toolchain | Decided |
| 9 | UI languages | **English (default) + Italian** | English only | Decided |

### Rationale

- **Limine**: loads the kernel in 64-bit long mode, hands us the memory map, framebuffer and ACPI tables, and supports UEFI and BIOS in a single ISO. It lets us reach our own kernel code in days instead of weeks. Writing our own UEFI bootloader is planned as milestone M18, after the GUI.
- **Rust**: most kernel bugs are memory errors (dangling pointers, overflows, use-after-free) that the Rust compiler rejects. `unsafe` code stays confined to low-level parts.
- **Microkernel**: the kernel keeps only the minimum, i.e. address spaces, threads, scheduling, IPC, interrupt routing and capabilities. Drivers, filesystems, networking and the GUI are **userspace servers**: if a driver crashes, the system restarts it instead of panicking. The price is that **IPC** becomes the heart of the system and must be designed well (fast and simple) before drivers and filesystems can be written. This is why the roadmap puts IPC and userspace before the filesystem.

### Microkernel principles

- **Small kernel**: indicative target under 15,000 lines of Rust.
- **Synchronous short-message IPC** (L4/seL4 style) for calls, plus **shared memory** for bulk data (framebuffer, disk and network buffers).
- **Capabilities**: a process can use a resource (an IPC endpoint, a memory region, an interrupt, an I/O port range) only if it holds the corresponding capability. No global privileges.
- **Interrupts as messages**: the kernel forwards a hardware interrupt to the driver server that owns it.
- **Main servers**: `init` (starts and supervises servers), `devmgr` (PCI discovery, launches drivers), drivers as separate processes, `vfs` + filesystem servers, `netd` (TCP/IP stack), `display` (compositor), and later `claude-d`.
- These principles are inspired by the literature (L4, seL4, Minix 3), but all code is our own.

## 3. Big picture

```
+-----------------------------------------------------------------+
|  Apps: terminal, file manager, "Claude" assistant (future)      |
+-----------------------------------------------------------------+
|  System servers (userspace, each an isolated process):          |
|   init/supervisor | devmgr | display (compositor) | netd        |
|   vfs + fat32/initfs | drivers: keyboard, mouse, framebuffer,   |
|   virtio-blk/AHCI, virtio-net/e1000 | (future) claude-d         |
|  libfoddi: system library, IPC wrappers, localization           |
+------------------------- IPC + syscalls ------------------------+
|  Microkernel                                                    |
|   - arch/x86_64: GDT, IDT, APIC, timer, syscall/sysret          |
|   - mm: physical memory, paging, address spaces                 |
|   - threads and preemptive scheduler                            |
|   - IPC: synchronous messages, notifications, shared memory     |
|   - capabilities and interrupt forwarding to drivers            |
|   - debug only: serial port and emergency console               |
+-----------------------------------------------------------------+
|  Limine (bootloader)   |   UEFI / BIOS (QEMU, VirtualBox)       |
+-----------------------------------------------------------------+
```

## 4. Localization

User-visible strings are never hard-coded in programs: they are looked up by key in a message catalog (`locale/en/*.ftl`-like key/value files, format to be fixed in an ADR at milestone M10). English is the default and the fallback; Italian is the second shipped language. The active language is a system setting.

## 5. Claude integration

Talking to Claude requires: a network driver, a TCP/IP stack, DNS, **TLS** (HTTPS), an HTTP client and storage for the API key that other programs cannot reach. TLS and its cryptography are written from scratch from the standards (M15). A system server, `claude-d`, owns the API key and the only connection to the Claude API; apps hold a capability to it and never see the key. The design, the account connection and the agent's permission model are in ADR-0011.

## 6. Build and test

- `make iso` → `build/foddios.iso`
- `make run` → boots QEMU with the ISO, serial output on the terminal
- `make test` → boots QEMU headless, checks the serial output, exits 0/1
- CI on GitHub Actions: build + `make test` on every push; the ISO is uploaded as a build artifact.
