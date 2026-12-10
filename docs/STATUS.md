# Status

_Last updated: 2026-12-10_

## Done
- **M0 — Foundations**: docs, build system, Limine 12.11.3 built from source, hybrid BIOS/UEFI ISO, CI.
- **M1 — Boot and "Hello"**: kernel split into modules (`arch`, `boot`, `serial`, `console`, `log`, `panic`, `selftest`, `sync`); Limine requests for framebuffer, command line and bootloader info; framebuffer text console with an 8x16 font covering ASCII + Latin-1 (Italian accents); readable panic screen; in-kernel self tests.

- **M2 — CPU and interrupts**: GDT with kernel/user segments in `syscall`/`sysret` order, TSS with a dedicated double-fault stack (IST1), IDT with 256 entry stubs (`arch/x86_64/isr.rs`), exception dispatch with register dump, page-fault decoding (CR2), legacy PIC remapped to 32–47 and masked.
  - Note: Limine (base revision 6) masks the Local APIC LINT0 line, so legacy PIC/PIT interrupts never reach the CPU. The system timer moved to M3 (Local APIC timer, after paging lets us map the APIC registers).

## Testing
`make test` boots three images in both BIOS and UEFI:
- `build/foddios.iso` — normal boot must reach "boot complete";
- `build/test/selftest.iso` (cmdline `selftest`) — runs `kernel/src/selftest.rs`, must print "ALL TESTS PASSED";
- `build/test/panictest.iso` (cmdline `panictest`) — must show the panic screen;
- `build/test/divtest.iso` (cmdline `divtest`) — a division by zero must produce a "Divide error" panic with a register dump.

## Next
- **M3 — Memory and timer**: physical frame allocator from the Limine memory map, page-table management, kernel heap (`alloc`), Local APIC + APIC timer.

## Open problems / notes
- Git tags cannot be pushed from the agent session; milestones are tracked here instead.
- The Docker image has not been built in a real Docker environment yet.
