# FoddiOS

FoddiOS is an operating system written from scratch in Rust: a microkernel for x86_64,
booted by Limine, producing an ISO that runs in QEMU or VirtualBox.
The long-term goal is an OS where Claude is a first-class citizen.

- [Vision](VISION.md) · [Architecture](ARCHITECTURE.md) · [Roadmap](ROADMAP.md) · [Status](docs/STATUS.md)
- [Building and running](docs/BUILDING.md)
- [Publishing updates](docs/RELEASING.md)

```sh
make iso    # build/foddios.iso
make run    # boot it in QEMU
make test   # headless boot test (BIOS + UEFI)
```
