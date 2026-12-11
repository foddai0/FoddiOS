# Building and running FoddiOS

## Requirements

Linux (or WSL2 on Windows) with:

- Rust via `rustup` (the exact toolchain is pinned in `rust-toolchain.toml` and installed automatically)
- `make`, `curl`, `clang`, `lld`, `llvm`, `nasm`, `mtools`, `xorriso` (to build Limine and the ISO)
- `gcc-mingw-w64-x86-64-win32` (MinGW-w64, to build a Windows test program)
- `qemu-system-x86_64` and `ovmf` (to run and test)

On Ubuntu/Debian:

```sh
sudo apt install build-essential curl clang lld llvm nasm mtools xorriso qemu-system-x86 ovmf gcc-mingw-w64-x86-64-win32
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
- **VirtualBox**: new VM, type "Other", version "Other/Unknown (64-bit)", attach the ISO as optical drive.
  Output currently goes only to the serial port: enable *Serial Port 1* in the VM settings
  with mode *Raw File* to see it. Screen output arrives with milestone M1.
