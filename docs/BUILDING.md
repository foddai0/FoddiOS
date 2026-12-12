# Building and running FoddiOS

## Requirements

Linux (or WSL2 on Windows) with:

- Rust via `rustup` (the exact toolchain is pinned in `rust-toolchain.toml` and installed automatically)
- `make`, `curl`, `clang`, `lld`, `llvm`, `nasm`, `mtools`, `xorriso` (to build Limine and the ISO)
- `gcc-mingw-w64-x86-64-win32` and `g++-mingw-w64-x86-64-win32` (MinGW-w64, to build the Windows test programs)
- `qemu-system-x86_64` and `ovmf` (to run and test), `openssl` (its test server, for the AES-GCM TLS test)

On Ubuntu/Debian:

```sh
sudo apt install build-essential curl clang lld llvm nasm mtools xorriso qemu-system-x86 ovmf openssl gcc-mingw-w64-x86-64-win32 g++-mingw-w64-x86-64-win32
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
| `make clean` | Removes build outputs (keeps the Limine build) |

## Running the ISO on Windows

The CI uploads `foddios.iso` as an artifact on every push. You can also boot it directly on Windows:

- **QEMU for Windows**: `qemu-system-x86_64 -M q35 -m 256M -cdrom foddios.iso -serial stdio`
- **VirtualBox** (tested with 7.2): new VM, type "Other", version "Other/Unknown (64-bit)",
  1 GB of memory, attach the ISO as optical drive. Then, in the VM settings:
  - *Network > Adapter 1 > Advanced > Adapter Type*: **Paravirtualized Network (virtio-net)**.
    FoddiOS has no driver for the default PCnet or Intel cards yet; without virtio-net it runs
    offline (Claude says that no network card was found).
  - *Storage*: add a disk to the **SATA** (AHCI) controller to keep files, the Claude key and
    settings across restarts. FoddiOS uses the first SATA disk and needs it formatted as FAT32
    (formatting from FoddiOS comes later); without a disk, everything works but nothing is saved.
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
