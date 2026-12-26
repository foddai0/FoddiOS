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
  convention too. An import FoddiOS does not provide gets a stub that
  reports the call and ends the program, as for 64-bit programs.
- **Signatures, not hand-written thunks** (day 22). Most 32-bit functions
  take the same arguments as their 64-bit versions, only narrower. A table
  (`api/thunk32.rs`) gives each function's signature in letters (signed
  or unsigned integer, pointer, handle, module handle, 64-bit integer,
  double, variadic rest) and the dispatcher widens each argument and calls
  winrun's own 64-bit function, with the first four arguments in both the
  integer and the XMM registers so that doubles arrive too. A variadic
  function such as `printf` is called as its `v` version with a pointer to
  the 32-bit arguments: in a 32-bit process every `va_list` has 4-byte
  slots. Functions whose structures differ (`CRITICAL_SECTION`,
  `MEMORY_BASIC_INFORMATION`, `lconv`, `argv`), that hand out thunks
  (`GetProcAddress`) or that call back into the program (`_initterm`,
  `atexit`, `qsort`) have 32-bit adapters. `_setjmp3` and `longjmp` are
  32-bit machine code, because they must see the caller's registers.
  Module handles of built-in DLLs get 32-bit stand-ins; a pointer result
  above 4 GiB ends the program with a message, never silently truncated.
- **Calling 32-bit code from winrun** goes through a 64-bit helper below
  4 GiB that saves the registers the x64 convention preserves (including
  XMM6-XMM15), copies the arguments, far-returns into a 32-bit trampoline
  and comes back with a far jump. It runs on the program's stack: the
  callbacks before the entry point run after winrun has moved to it.
- **Memory below 4 GiB.** When a 32-bit program is loaded, winrun's heap
  (which also serves `malloc` and `HeapAlloc`) and `VirtualAlloc` move to
  ranges below 4 GiB (`0x2400_0000` and `0x6000_0000`); blocks allocated
  before stay valid, and the command line is copied down. winrun's own
  image is at `0x40_0000`, so its static data is reachable as it is.
- **FS and the TEB.** A new system call, `set_fs_base` (70), loads the
  user data selector into FS and sets the thread's FS base; the kernel
  restores both at every thread switch (32-bit code cannot use a null
  FS). The 32-bit TEB (`0x0e80_0000`) has its exception list, stack
  bounds, `Self`, ids, TLS array, PEB and last error, which the
  dispatcher keeps in step with the 64-bit TEB's. The image's static TLS
  and its callbacks are read from the 32-bit TLS directory.
- **Exceptions** (day 23). The x86 model: a chain of registration
  records on the stack, its head at `FS:[0]`. `RaiseException`, CPU
  exceptions in 32-bit code and `RtlUnwind` walk it in winrun (`seh32.rs`)
  and call each handler through `call32`; a handler that takes the
  exception continues the program from a context (`resume32`, an
  interrupt return into 32-bit code). msvcrt's `_except_handler3`, the
  language handler of `__try` blocks, is winrun's own: filters and
  `__finally` blocks run with EBP set to their frame. The gate keeps the
  caller's EBX, ESI, EDI and EBP so that `RaiseException` can capture and
  continue its caller's context. An exception no handler takes ends the
  program with its code, as an unhandled exception does on Windows.
  Sources for the layouts: Microsoft's documentation of `EXCEPTION_RECORD`,
  the x86 `CONTEXT`, `NT_TIB` and `RtlUnwind`; Matt Pietrek's public
  article "A Crash Course on the Depths of Win32 Structured Exception
  Handling" (Microsoft Systems Journal, January 1997) for the
  `_except_handler3` frame and scope table; and the code clang emits for
  `__try` on i686, read from its own disassembly.
- **C++ exceptions** (day 23). vcruntime140's x86 `_CxxThrowException`
  and `__CxxFrameHandler3` are winrun's (`cxx32.rs`). The exception data
  is that of x64 programs with absolute pointers and without an
  IP-to-state map: each function keeps its state in its registration
  record `{ next, handler, state }`, with its stack pointer just below.
  The handler thunk passes the `FuncInfo` in EAX; a native shim turns it
  into a first argument. Funclets (cleanups and catch blocks) run with
  EBP 12 bytes above the record, through a native shim that keeps EBX,
  ESI and EDI, which funclets may change and `call32` needs; copy
  constructors and destructors are called as `thiscall` through another
  shim. A catch block runs on top of the abandoned frames, so `throw;`
  still finds the object; the code after it continues with the stack
  pointer that was in the record when the catch began (a catch funclet
  stores its own there for the try blocks inside it). `longjmp` unwinds
  the chain to the `setjmp` frame first, running destructors. The layouts
  were read from clang's own output for i686 (`cxx32.exe`, the
  disassembly and tables of `vcxx.cpp`), with the x64 descriptions
  already used by `api::cxx`. `_except_handler4`, which only Visual C++
  emits, is not done yet: clang uses `_except_handler3` even with stack
  protection, so there is no program to test it with.
- **Windows** (day 24). winrun's window manager keeps procedures as
  64-bit addresses. A window or timer procedure of a 32-bit program gets
  a reverse thunk in the thunk area (from `AREA + 0x8_0000`, 32 bytes
  each): 64-bit code that loads the procedure and its kind into R10 and
  jumps to common code, which calls `gui32::proc_entry` with them as a
  fifth argument; it calls the procedure through `call32`. The program
  gets its own procedure back from `GetWindowLong(GWL_WNDPROC)`, and a
  stub for a procedure of winrun's (a built-in class). Messages whose
  parameter points to a structure with pointers or handles
  (`CREATESTRUCT`, `WINDOWPOS`, `NCCALCSIZE_PARAMS`) reach the program in
  the 32-bit form; when it passes one on to `DefWindowProc` or
  `CallWindowProc`, winrun gets the 64-bit original with the program's
  changes. `WNDCLASS(EX)`, `MSG`, `PAINTSTRUCT`, the common dialogs'
  structures and `BITMAP` are converted field by field by the adapters
  in `gui32.rs`; structures without pointers (rectangles, `TEXTMETRIC`,
  `LOGFONT`, `BITMAPINFO`) are the same in both forms. Layouts from
  Microsoft's documentation of each structure.
- **Common controls** (day 24). Messages a 32-bit program sends to
  winrun's common controls with a structure holding pointers or handles
  (`LVITEM`, `LVCOLUMN`, `TVINSERTSTRUCT`, `TVITEM`, `TCITEM`, `HDITEM`,
  `TBBUTTON` arrays, `TBADDBITMAP`, `TTTOOLINFO`, `TVSORTCB`) are
  converted by `SendMessage` (by the control's class and the message) and
  copied back; comparison functions get reverse thunks. Notifications
  (`WM_NOTIFY`) reach the program converted by their sender's class and
  code (`NMLISTVIEW`, `NMITEMACTIVATE`, `NMLVDISPINFO`, `NMTREEVIEW`,
  `NMTVDISPINFO`, `NMTTDISPINFOW`, `NMUPDOWN`, `NMMOUSE`, else `NMHDR`),
  and the program's changes go back. Only the fields every version of a
  structure has are copied, so a program's older, shorter version is
  never written past its end. Subclass procedures take six arguments: the
  reverse thunks pass the address of the caller's stack arguments too.
- **Threads** (day 23). In a 32-bit program thread slots (stack and TEBs)
  live below 4 GiB, each with a 32-bit TEB after the 64-bit one; the
  64-bit TEB records it, and FS points at it. Functions that winrun runs
  without its lock for x64 programs (locks, waits) run without it for
  32-bit ones too.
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

## Addendum (2026-12-26): large address aware PE32 images

`IMAGE_FILE_LARGE_ADDRESS_AWARE` on a 32-bit image means it may use
addresses up to 4 GiB, not that it may live above them. winrun's loader
put every large-address-aware relocatable image in its high range (above
4 GiB) and then refused a PE32 there, so Chrome's 32-bit installer
(167 MiB image, characteristics 0x122) did not start. Relocatable PE32
images now always get a base in the low range. `seh32.exe` is linked
with `/largeaddressaware` so the desktop boot test covers it.

