# Status

_Last updated: 2026-12-10_

## Done
- **M0 — Foundations**: docs, build system, Limine 12.11.3 built from source, hybrid BIOS/UEFI ISO, CI.
- **M1 — Boot and "Hello"**: kernel split into modules (`arch`, `boot`, `serial`, `console`, `log`, `panic`, `selftest`, `sync`); Limine requests for framebuffer, command line and bootloader info; framebuffer text console with an 8x16 font covering ASCII + Latin-1 (Italian accents); readable panic screen; in-kernel self tests.

- **M2 — CPU and interrupts**: GDT with kernel/user segments in `syscall`/`sysret` order, TSS with a dedicated double-fault stack (IST1), IDT with 256 entry stubs (`arch/x86_64/isr.rs`), exception dispatch with register dump, page-fault decoding (CR2), legacy PIC remapped to 32–47 and masked.
  - Note: Limine (base revision 6) masks the Local APIC LINT0 line, so legacy PIC/PIT interrupts never reach the CPU. The system timer moved to M3 (Local APIC timer, after paging lets us map the APIC registers).

- **M3 — Memory and timer**: bitmap frame allocator over the Limine memory map (`mm/frame.rs`); 4-level page-table editing through the direct map with map/unmap/translate and an MMIO window (`mm/paging.rs`); all kernel-half PML4 entries pre-allocated so future address spaces can share the kernel half; first-fit, address-ordered, coalescing kernel heap that grows on demand (`mm/heap.rs`, `alloc` crate enabled); Local APIC mapped and enabled, timer calibrated with PIT channel 2 and running at 100 Hz (`arch/x86_64/apic.rs`).

## Testing
`make test` boots three images in both BIOS and UEFI:
- `build/foddios.iso` — normal boot must reach "boot complete";
- `build/test/selftest.iso` (cmdline `selftest`) — runs `kernel/src/selftest.rs`, must print "ALL TESTS PASSED";
- `build/test/panictest.iso` (cmdline `panictest`) — must show the panic screen;
- `build/test/divtest.iso` (cmdline `divtest`) — a division by zero must produce a "Divide error" panic with a register dump;
- `build/test/pftest.iso` (cmdline `pftest`) — reading an unmapped address must produce a decoded page-fault panic.

## Next
- **M4 — Threads and scheduler**: kernel threads with their own stacks, context switch, preemptive round-robin with priorities driven by the APIC timer, sleep/yield.

## Open problems / notes
- Bootloader-reclaimable memory is not reclaimed yet (the kernel still runs on Limine's page tables).
- The heap can lose up to 8 bytes per allocation when a tail is too small to track; fine for now, revisit with a slab allocator.
- Git tags cannot be pushed from the agent session; milestones are tracked here instead.
- The Docker image has not been built in a real Docker environment yet.
