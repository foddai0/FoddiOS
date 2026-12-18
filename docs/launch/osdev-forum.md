# forum.osdev.org (Announcements) draft

**Subject:** FoddiOS <version>: Rust microkernel, desktop, self-healing services

**Body:**

Hello all. FoddiOS is my from-scratch x86_64 OS in Rust. Screenshots and the ISO:
<release URL>.

What is original and what is not: the kernel, drivers, network and TLS stacks, file systems,
GUI and apps are written in the project. We use Limine as the bootloader for now (our own UEFI
loader is planned), and build with the usual toolchain (rustc, LLVM, xorriso, QEMU).

Highlights: capability-based IPC with badged endpoints; supervised user-space drivers that are
restarted after a crash (and the crash shows up in a journal the next boot can read); AHCI,
xHCI with USB hubs, HID and mass storage; IPv6; a Win32 subsystem written from Microsoft's
documentation that runs test programs so far; AMD-V virtual machines.

The whole test suite boots the ISO in QEMU (BIOS and UEFI) and scripts the desktop. I'd love
feedback on the capability model (ARCHITECTURE.md, ADR-0005) and on hardware it fails on.

_FoddiOS is an independent project, not affiliated with or endorsed by Anthropic. Claude is a
trademark of Anthropic, PBC. Windows is a trademark of Microsoft; FoddiOS is not affiliated with
Microsoft._
