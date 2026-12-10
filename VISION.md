# FoddiOS — Vision

> Status: **approved** by Valerio on 2026-12-10.

## Founding statement

FoddiOS is an operating system written **from scratch**. It is not derived from Linux, BSD, Windows, Minix, SerenityOS or any other existing kernel: every line of the kernel, drivers, system library and userland is born in this repository.

The output of every milestone is a **bootable `foddios.iso`** that runs in a virtual machine (QEMU as the reference, VirtualBox as the second platform). If the ISO does not boot, the milestone is not done.

The long-term goal is an operating system where **Claude is a first-class citizen**: the user connects their Claude account and the system offers native features built around the assistant (a terminal that understands natural language, apps that can ask Claude for help, system automation). This integration comes **after** the base system boots and handles memory, processes, files, networking and a minimal GUI.

## Goals

1. **Bootable**: every step produces an ISO that starts in QEMU with a single command (`make run`).
2. **From scratch, without reinventing what doesn't matter**: we write the kernel, drivers, libc, userland and UI ourselves. External tools are used only *to build* (compiler, assembler, linker, `xorriso`, QEMU) and, as approved, a standard bootloader (Limine) for the early milestones.
3. **Understandable**: readable, commented code and documentation in `docs/` for every subsystem.
4. **Incremental**: small milestones, each with a verifiable "done" criterion (see ROADMAP.md).
5. **Automatically tested**: CI boots the ISO headless in QEMU and checks the serial output.
6. **Ready for Claude**: networking, TLS and a system API designed from the start to be usable by an agent.
7. **Open source ready**: code, comments, commits and documentation are in English so that anyone can read and contribute.

## Languages

- **Project language is English**: documentation, code comments, commit messages, issue and PR text.
- **The OS user interface is bilingual: English (default) and Italian.** Every user-visible string goes through a localization layer (message catalogs, e.g. `locale/en` and `locale/it`) from the first milestone that shows text to a user (shell). Kernel logs and panic messages stay in English.

## Non-goals (for now)

- Running on real hardware (VMs first; real hardware is a future bonus).
- Compatibility with Linux/Windows applications or full POSIX.
- Architectures other than x86_64.
- Production-grade security, advanced multi-user, optimized SMP.
- Performance: correct and simple first, fast later.

## Working principles

- **One step at a time**: a milestone opens, and closes with a working ISO and a git tag (`m0`, `m1`, …).
- **Decisions are written down**: every important choice goes into `docs/decisions/` as an ADR (Architecture Decision Record) with rationale and rejected alternatives.
- **Serial first**: every subsystem logs to the serial port; it is our main debugging tool.
- **No copied code**: we study specifications and documentation (Intel SDM, UEFI spec, OSDev wiki, papers), we do not copy code from other kernels.

## Ownership

Valerio owns the project and approves the vision, the architecture and every milestone. Claude acts as technical lead: proposes, implements, documents and flags risks.
