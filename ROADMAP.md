# FoddiOS — Roadmap

> Status: **approved** by Valerio on 2026-12-10. Every milestone ends with an ISO that boots in QEMU, a git tag and a verifiable "done" criterion. Durations are rough effort estimates, not deadlines.

| # | Milestone | What we build | Done when | Estimate |
|---|-----------|---------------|-----------|----------|
| M0 | **Foundations** | Repo, documents, build environment (container), Makefile, CI | `make iso` produces a bootable ISO and CI is green | 1 day |
| M1 | **Boot and "Hello"** | Minimal microkernel loaded by Limine, serial output and text on the framebuffer | "FoddiOS" appears on screen and on serial in QEMU; `make test` checks it | 1–2 days |
| M2 | **CPU and interrupts** | GDT, TSS, IDT, exception handling with register dump, legacy PIC remapped and masked | A division by zero shows a clear panic with registers | 2–3 days |
| M3 | **Memory and timer** | Physical frame allocator, 4-level paging (map/unmap/translate, MMIO mappings), kernel heap; Local APIC timer | Dynamic allocation in the kernel; memory stress tests pass; the timer counts ticks | 3–4 days |
| M4 | **Threads and scheduler** | Threads, context switch, preemptive priority scheduler | Two threads print alternately, driven by the timer | 3–4 days |
| M5 | **Userspace and syscalls** | Separate address spaces, ring 3, `syscall`/`sysret`, ELF loader, first `init` process loaded from the initrd | An isolated user process prints "hello" through a debug syscall | 3–5 days |
| M6 | **IPC and capabilities** | IPC endpoints, synchronous messages, notifications, shared memory, capability system | Two processes exchange 1 million messages; a process without a capability is rejected | 5–7 days |
| M7 | **First userspace drivers** | Interrupt forwarding, controlled access to I/O ports and device memory; keyboard and console drivers as servers | Typing on the keyboard shows text on screen, with the driver entirely outside the kernel | 3–4 days |
| M8 | **Supervision** | `init` starts, monitors and restarts servers; `devmgr` discovers PCI devices | If the keyboard driver crashes it is restarted and the keyboard works again | 2–3 days |
| M9 | **Filesystem** | `vfs` server, in-RAM initfs, virtio-blk/AHCI driver, FAT32 server | A program reads a file from the virtual disk through vfs and the driver | 6–8 days |
| M10 | **Shell, utilities and localization** | Fuller libfoddi, text shell, basic commands (`ls`, `cat`, `echo`, `ps`, `kill`), message catalogs EN/IT | The filesystem can be browsed from the shell, in English or Italian | 4–5 days |
| M10b | **Setup and first boot** | Graphical boot splash with animated progress while drivers and disks are detected; setup screen to choose "Try FoddiOS" (live, nothing written) or "Install on disk" (partition, format, copy the system, install the bootloader); short onboarding (language, keyboard layout, user name); welcome screen. EN/IT throughout | From the ISO, a user installs FoddiOS on an empty virtual disk, reboots from the disk without the ISO and is greeted by name; the live mode reaches the same welcome screen without touching the disk | 6–8 days |
| M11 | **Networking** | virtio-net/e1000 driver, `netd` server with Ethernet, ARP, IPv4, ICMP, UDP, DHCP, DNS, TCP | `ping` to the QEMU gateway and DNS resolution work | 8–10 days |
| M12 | **TLS and HTTP** | HTTPS client (TLS 1.3) and credential storage | An HTTPS request to a real website gets a response | 7–10 days |
| M13 | **GUI** | `display` server (compositor) with shared memory, mouse, windows, minimal toolkit, fonts | Desktop with draggable windows and a graphical terminal | 10–15 days |
| M13b | **FoddiOS bootloader** | Our own UEFI bootloader replacing Limine | The ISO boots without Limine | 7–10 days |
| M14 | **Claude integration** | `claude-d` server, "Claude" app and natural-language terminal | From inside FoddiOS you ask Claude a question and read the answer | TBD |

## After M14 (ideas)

- SMP (multiple cores), our own filesystem, audio, USB, real hardware support.
- App SDK for third parties, package manager.
- More UI languages.

## How we work on each milestone

1. Claude opens a branch `mN-name` and a pull request.
2. Every PR includes code, QEMU tests and documentation in `docs/`.
3. Valerio tries the ISO (downloadable from the CI artifacts) and approves.
4. Merge, tag `mN`, move on to the next one.
5. Work happens in short sessions; progress is always committed and pushed so the next session can resume from the repository alone.
