# ADR-0081: 32-bit Windows programs

- Status: accepted (2026-12-20)

## Context
Many Windows programs people still use are 32-bit x86 (PE32) builds.
Windows runs them on x64 through WOW64: the program's code runs in the
processor's compatibility mode, and a layer of thunks turns its calls
into calls to the 64-bit system. Days 21 to 24 of the Windows plan
(ADR-0040) bring the same to winrun. The kernel is 64-bit only and its
system calls take 64-bit registers.

## Decision
- **The kernel gives 32-bit code a segment and nothing else.** The GDT
  gets a ring-3 32-bit code descriptor (selector `0x3b`) beside the
  64-bit one (`0x23`); both use the flat data selector `0x1b`. User code
  switches between them itself, with far jumps and far returns. Interrupts,
  faults and thread switches already save and restore CS with the rest of
  the interrupt frame, so the mode survives them. There are no 32-bit
  system calls: `syscall` from 32-bit code (AMD only, through `CSTAR`)
  ends the process, `int` and `sysenter` fault. The fault record given to
  user fault handlers ends with the code segment of the faulting code,
  and the handler always runs as 64-bit code.
- **winrun stays one 64-bit process** and loads the PE32 image below
  4 GiB (relocatable images in the same range as 64-bit images that are
  not large address aware, fixed ones at their base if it is free). The
  main thread's 32-bit stack ends at `0x0e00_0000`.
- **Thunks.** Every import slot of a 32-bit program points at a 16-byte
  32-bit stub below 4 GiB: `mov eax, number | argument bytes << 16`, then
  a far jump to the gate, 64-bit code in the same area. The gate calls a
  64-bit dispatcher with the function's number and the address of its
  32-bit arguments, on the program's own stack, then pops the arguments
  (`stdcall`) and far-returns to the caller with the result in EAX and
  EDX. The 32-bit callee-saved registers are callee-saved in the x64
  convention too. Each provided function has a small conversion from its
  32-bit arguments; day 22 generates them from the function signatures.
  An import FoddiOS does not provide gets a stub that reports the call
  and ends the program, as for 64-bit programs.
- **Exceptions.** Until 32-bit structured exception handling exists
  (day 23), a CPU exception in 32-bit code ends the program with the
  exception's code, as an unhandled exception does on Windows.
- **Tests.** The first program is made by hand with `nasm -f bin`
  (`userland/win/fixtures/pe32/calc32.asm`): no 32-bit linker is needed.
  Its result depends on one-byte `inc`/`dec`, which are REX prefixes in
  64-bit mode, and it spins long enough for timer interrupts to land in
  32-bit code. Later fixtures use MinGW-w64's i686 compiler.

## Sources
The Intel 64 and IA-32 Architectures Software Developer's Manual (volume 3:
IA-32e and compatibility mode, segment descriptors, far CALL, JMP and RET,
SYSCALL and `IA32_CSTAR`), the AMD64 Architecture Programmer's Manual
(volumes 2 and 3), and Microsoft's public "PE Format" specification. WOW64
is referred to only as a publicly documented concept; no Microsoft, Wine or
ReactOS code or binaries were studied or used.

## Alternatives
- **A separate 32-bit winrun.** It would need a 32-bit build of all of
  winrun and 32-bit system calls in the kernel. Rejected: two subsystems
  to keep in step.
- **Emulating x86 instructions.** Slow and large; the processor runs
  32-bit code natively.
- **Calling the kernel from 32-bit code** through a 32-bit system call
  ABI. Not needed: every system call already goes through winrun's
  64-bit code.

## Consequences
- 32-bit programs share winrun's address space with its 64-bit code, as
  under WOW64; they cannot see or reach memory above 4 GiB.
- The 64-bit code called through thunks runs on the program's 32-bit
  stack, which must be large enough for it (the program's own reserve,
  at least 256 KiB).
