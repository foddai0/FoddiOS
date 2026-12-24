# Building and running FoddiOS

## Requirements

Linux (or WSL2 on Windows) with:

- Rust via `rustup` (the exact toolchain is pinned in `rust-toolchain.toml` and installed automatically)
- `make`, `curl`, `clang`, `lld`, `llvm`, `nasm`, `mtools`, `xorriso` (to build Limine and the ISO)
- `gcc-mingw-w64-x86-64-win32` and `g++-mingw-w64-x86-64-win32` (MinGW-w64, to build the Windows test programs), and `gcc-mingw-w64-i686-win32` for the 32-bit ones
- `git` and access to github.com and gitlab.com the first time `make test` runs: `tools/win-apps.sh` fetches the open-source programs of the real-programs test (ADR-0086)
- `qemu-system-x86_64` and `ovmf` (to run and test), `openssl` (its test server, for the AES-GCM TLS test)
- `flex`, `bison`, `bc`, `libelf-dev`, `libssl-dev`, `cpio` (to build the small Linux kernel the virtual machine test runs as a guest; `tools/mklinux-guest.sh` downloads its source from the Ubuntu archive once and caches it in `~/.cache/foddios`)
- optional: the Bochs emulator for `make test-vmx` (virtual machines on an emulated Intel PC): `tools/docker/build-bochs.sh build/bochs` downloads and builds it; without it that test is skipped

On Ubuntu/Debian:

```sh
sudo apt install build-essential curl clang lld llvm nasm mtools xorriso qemu-system-x86 ovmf openssl gcc-mingw-w64-x86-64-win32 g++-mingw-w64-x86-64-win32 gcc-mingw-w64-i686-win32 gdisk dosfstools smbclient libnfs-utils flex bison bc libelf-dev libssl-dev cpio
curl https://sh.rustup.rs -sSf | sh
```

Alternatively, with Docker installed, `make docker-iso` / `make docker-test` run everything
inside the pinned container defined in `tools/docker/Dockerfile`.

## Targets

| Command | What it does |
|---------|--------------|
| `make iso` | Builds the kernel, fetches and builds the pinned Limine release, creates `build/foddios.iso` |
| `make run` | Boots the ISO in QEMU (legacy BIOS) with the test disk attached, serial output on the terminal |
| `make run-uefi` | Same with UEFI firmware (OVMF) |
| `make test` | Headless boot test with BIOS and UEFI; fails if the expected serial output is missing |
| `make disk` | Builds `build/disk.img`, a FAT32 test disk (needs mtools) |
| `make test-ntfs` | Opens a Windows (NTFS) test disk in Files, copies its files and compares them (ADR-0108) |
| `make clean` | Removes build outputs (keeps the Limine build) |

## Cloud drives in Settings > Backup

Dropbox, Google Drive and OneDrive are offered only by a build that has the
app's client ids, from `cloud-registrations.mk` or the environment:
see [CLOUD-REGISTRATION.md](CLOUD-REGISTRATION.md). Never commit them.

## Running the ISO on Windows

The CI uploads `foddios.iso` as an artifact on every push. You can also boot it directly on Windows:

- **QEMU for Windows**: `qemu-system-x86_64 -M q35 -m 256M -cdrom foddios.iso -serial stdio`
- **VirtualBox** (tested with 7.2): new VM, type "Other", version "Other/Unknown (64-bit)",
  1 GB of memory, attach the ISO as optical drive. Then, in the VM settings:
  - *Network > Adapter 1 > Advanced > Adapter Type*: the default **Intel PRO/1000 MT Desktop**
    works, and so do the other Intel PRO/1000 models and **Paravirtualized Network (virtio-net)**.
    The PCnet cards are not supported; with them FoddiOS runs offline.
    VirtualBox's default chipset (PIIX3) has no MSI, so the card runs on its legacy
    interrupt line; the log says `devmgr: started e1000 ... with INTx interrupts`.
    With *NAT* the machine gets 10.0.2.15 by DHCP; with *Bridged Adapter* it gets an
    address from the home router, and an IPv6 address too when the router offers one.
    Settings > Network > Connection shows both.
  - *Storage*: add a disk of at least 2 GB to the **SATA** (AHCI) controller, then choose
    *Install FoddiOS* on the welcome screen to install it there. Remove the ISO afterwards and
    the VM boots from the disk, keeping files, the Claude key and settings across restarts.
  - *Serial Ports > Port 1*: enable it in *Raw File* mode to keep the system log, useful when
    reporting a problem.

  If the VirtualBox window shows a green turtle in its status bar (or `VBox.log` says
  "NEM"), Windows' own hypervisor (Hyper-V, also used by WSL 2, Docker and Memory
  Integrity) is active and VirtualBox runs on top of it, much more slowly: the pointer
  lags and the screen redraws slowly. Turning off "Virtual Machine Platform", "Windows
  Hypervisor Platform" and Memory Integrity makes VirtualBox fast again, but stops WSL 2
  and Docker; QEMU for Windows with `-accel whpx` is an alternative that works with
  Hyper-V on.

## USB in QEMU

FoddiOS drives xHCI controllers (ADR-0019). To try USB devices, add for
example:

```
-device qemu-xhci,id=xhci -device usb-kbd,bus=xhci.0 -device usb-mouse,bus=xhci.0 \
-drive if=none,id=stick,file=stick.img,format=raw -device usb-storage,bus=xhci.0,drive=stick
```

QEMU then sends its keyboard and mouse input to the USB devices. The stick
must hold a FAT32 volume (whole disk or first MBR partition); it appears
in Files as "USB drive" and to programs as `/usb`. Use `usb-mouse`, not
`usb-tablet` (absolute pointers are not supported yet). In VirtualBox,
enable the USB 3.0 (xHCI) controller in the machine's USB settings.

## Trying FoddiOS on a real computer

What the computer needs (memory, disk, firmware) is in [REQUIREMENTS.md](REQUIREMENTS.md).

Write `foddios.iso` to a USB stick as a raw image (Rufus in "DD image" mode on Windows, or
`dd if=foddios.iso of=/dev/sdX bs=4M` on Linux) and boot from it, in BIOS or UEFI mode. The boot
menu has two entries:

- **FoddiOS**: the live desktop, with *Install FoddiOS* on the welcome window.
- **FoddiOS: hardware report (text mode, no desktop)**: nothing graphical starts and the log stays
  on screen. It lists the disk, network, display and USB controllers with what FoddiOS does with
  each ("AHCI: supported", "no driver yet"...), the disk and network card the drivers found and
  the address the network gave. Use it when the desktop cannot be used (for example no working
  keyboard) and send a photo of the screen with the problem report.

**Secure Boot must be off** to start FoddiOS. Turning it off lowers the protection of the other
system too, and can make Windows ask for the BitLocker recovery key: have the key at hand before
you change it. On a disk that already holds another system the installer can use the free space
next to it (ADR-0098); that is experimental and has been tried on virtual disks only, so back up
your files first, and start the stick in the same mode (UEFI or BIOS) as the other system.

What works today on real hardware: SATA disks on an AHCI controller and NVMe SSDs (the installer
lets you choose the disk when there are several), Intel
gigabit network cards, Realtek RTL8111/8168/8169 cards (not yet tried on real hardware), PS/2 keyboards and mice (or USB ones the firmware presents as PS/2, usually
only when booting in BIOS/legacy mode). RAID and SAS controllers and other network cards have no
driver yet (on many servers the RAID controller can be switched to AHCI or HBA mode in the
firmware setup).

## When a test hangs: the thread dump

A non-maskable interrupt makes the kernel print every thread with what it
is doing (`kernel/src/diag.rs`): for a blocked thread what it waits for (a
call names the endpoint and the server thread that has it, or the one that
served that endpoint last while the call is still queued), and for a user
thread its instruction pointer and the return addresses found on its
stack. In QEMU, type `nmi` in the monitor. `tools/qemu-keys.py` does it
by itself when a line it waits for is 60 seconds late, and again when it
gives up, so a failed boot test's log shows the dump between
`[kernel] thread dump:` and `[kernel] thread dump end`. To turn an address
into a function, run `addr2line -f -C -e userland/target/x86_64-unknown-none/release/<program> <address>`.
The dump shows program and thread names, ids and memory addresses only,
not file or memory contents. On a real machine the names can include the
names of programs you ran: check a log before you attach it to a public
issue.
