# ADR-0002: Limine now, our own bootloader later

- Status: accepted (2026-12-10, Valerio)

## Context
Getting from firmware (UEFI or BIOS) to a 64-bit higher-half kernel takes a lot of code that is not the core of the OS.

## Decision
Use the Limine boot protocol and bootloader (version pinned and built from source in `tools/limine.sh`) for both BIOS and UEFI from one hybrid ISO. Write our own UEFI bootloader as milestone M13b, after the GUI.

## Alternatives
- Our own bootloader from day one: fully ours, but 1–2 weeks before seeing the kernel.
- GRUB + Multiboot2: drops us in 32-bit mode, more setup work in the kernel.

## Consequences
The kernel depends on the Limine protocol until M13b; our bootloader will have to provide the same information (memory map, framebuffer, modules, ACPI tables) or the kernel boot interface will be abstracted.
