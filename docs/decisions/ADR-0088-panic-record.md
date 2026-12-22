# ADR-0088: A panic record for the next start (A1)

- Status: accepted (2026-12-21, A track, ADR-0031 and ADR-0032)

## Context
When a program crashes, the journal keeps what happened. When the kernel itself panics, nothing
does: the file system is a user program, so after a panic nobody can write to the disk, and the
message is gone once the user restarts. The next start should know that the last one ended in a
panic, and why, so the journal, the Events page and the AI agent can tell the user.

## Decision
- **The record is kept in memory.** The panic handler copies its message and the end of the kernel
  log into pages of ordinary memory, with a magic number, a length and a checksum (FNV-1a), and
  writes the processor's caches back (`wbinvd`). The reset button restarts most machines without
  erasing memory, so the next kernel can read it (`kernel/src/panic_record.rs`).
- **Eight fixed pages** between 16 and 256 MiB, taken from the frame allocator at the start. Both
  starts must look at the same addresses, and the firmware and the boot loader use some of them
  before the kernel runs (under UEFI one page was not enough in the tests), so every page that
  exists gets a copy and the first one that is whole is used.
- **The next start prints it** into its own log: `[kernel] critical: the last session ended in a
  kernel panic: MESSAGE`, then the old log lines, each after `before the panic:`. eventd journals
  the first as a critical event; the repeated lines are plain information, because they were
  judged when they were new. The pages are erased, so a record is told once.
- **The panic screen asks for the reset button**, because switching the power off erases memory.

## Alternatives
- *Write to the disk from the panic handler*: needs a disk driver and a file system in the kernel,
  which the microkernel design leaves out (ADR-0003), and writing with a broken kernel risks the
  user's files.
- *UEFI variables or ACPI ERST*: they survive a power cut, but BIOS machines have neither, UEFI
  runtime services would have to be mapped and called from a broken kernel, and firmware stores
  are small and wear out. They can be added later as a second place.
- *Restart by itself after a panic*: the user would not see the message; the choice stays theirs.

## Consequences
- After a power cut, or on a machine whose firmware clears memory at every start, there is no
  record. Nothing wrong is told: a damaged record fails its checksum.
- 32 KiB of memory are set aside.
- The record can hold what the kernel log holds. It stays in the machine's memory until the next
  start, like the rest of memory, and then in the journal inside the `FoddiOS` folder.
- Boot test `panicrecord` (BIOS and UEFI): the first start panics on purpose, the machine is
  reset, and the second start must report that panic.
