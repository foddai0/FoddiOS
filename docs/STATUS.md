# Status

_Last updated: 2026-12-10_

## Done
- **M0 — Foundations**: docs, build system, Limine 12.11.3 built from source, hybrid BIOS/UEFI ISO, CI.
- **M1 — Boot and "Hello"**: kernel split into modules (`arch`, `boot`, `serial`, `console`, `log`, `panic`, `selftest`, `sync`); Limine requests for framebuffer, command line and bootloader info; framebuffer text console with an 8x16 font covering ASCII + Latin-1 (Italian accents); readable panic screen; in-kernel self tests.

## Testing
`make test` boots three images in both BIOS and UEFI:
- `build/foddios.iso` — normal boot must reach "boot complete";
- `build/test/selftest.iso` (cmdline `selftest`) — runs `kernel/src/selftest.rs`, must print "ALL TESTS PASSED";
- `build/test/panictest.iso` (cmdline `panictest`) — must show the panic screen.

## Next
- **M2 — CPU and interrupts**: GDT + TSS, IDT, exception handlers with register dump, legacy PIC disabled, Local APIC timer, double-fault stack.

## Open problems / notes
- Git tags cannot be pushed from the agent session; milestones are tracked here instead.
- The Docker image has not been built in a real Docker environment yet.
