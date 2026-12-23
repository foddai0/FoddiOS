# What FoddiOS needs to run

These are the requirements of the release image (the ISO on GitHub
Releases) from FoddiOS 1.2.0 on; older releases were not tested against
them. FoddiOS is experimental: check the list of supported hardware in
[BUILDING.md](BUILDING.md#trying-foddios-on-a-real-computer) before you try it
on a real computer.

| | Minimum | Notes |
|---|---|---|
| Processor | a 64-bit x86 processor (x86-64), one core | The tests use QEMU's `qemu64` model, a basic x86-64 processor without SSSE3, SSE4 or AVX. With UEFI, the firmware must be 64-bit UEFI. |
| Memory | **256 MiB** | Tested live, without a disk: `make test-lowmem` (below). An installed system was not tested at this size. With more programs open, Windows programs, the network or a local model, plan for more. |
| Disk | none to try it live; **1 GiB** to install | The installer refuses a smaller disk, or a smaller free area next to another system. Your files need room on top of that. |
| Firmware | BIOS or UEFI | **Secure Boot must be off** (see BUILDING.md). |
| TPM | not needed | FoddiOS does not use a TPM. |
| Graphics | the firmware's framebuffer | No graphics driver is needed for the desktop. |

Optional features have their own needs:

- **Virtual machines**: AMD-V with nested paging, or Intel VT-x with EPT and
  "unrestricted guest", turned on in the firmware (ADR-0015), and memory for
  every guest on top of the minimum.
- **Local models**: memory for the whole model file on top of the minimum.
  The model service loads the file into memory and refuses a model that
  does not fit.
- **Network**: one of the supported network cards (BUILDING.md).

## How the minimum is tested

`make test-lowmem` builds the release image and starts it live, without a
disk, with 256 MiB of memory, first with BIOS and then with UEFI. It goes
through the first-boot setup, waits for the desktop, opens Files from the
Start menu and waits until Files has listed the system folder. `make test`
runs it as its last step.

When it was measured (2026-12-23, release image 1.2.0-dev, QEMU; a one-time measurement, not
part of `make test`), the same
steps also worked with 128 MiB with BIOS but not with UEFI. With UEFI the
firmware keeps more of the memory: 128 MiB left 75 MiB for FoddiOS, and
the shell could not start. With 96 MiB they failed with BIOS too. The
published minimum, 256 MiB, leaves room above that: 203 MiB are free for
FoddiOS with BIOS and 159 MiB with UEFI.

When the minimum changes, change `LOWMEM_MEM` in the Makefile and this page
together.
