# ADR-0141: Several processors (SMP), in steps

- Status: accepted (2026-12-24), step 1 done, step 2 started

## Context
FoddiOS has run on one processor since M0: the scheduler, the `syscall`
entry path (two global scratch slots), the TSS, the FPU switching and
the TLB all assume it. Programs already have several threads (M20,
`thread_create`), but they take turns on that one processor. Real
Windows programs (M39–M42: Chrome, Spotify, Edge, Visual Studio) start
dozens of threads and several processes, so one processor makes them
slow, and the local models (A13) want several threads too. The R710
test machine has 16 logical processors and uses one.

Sources: the Limine boot protocol (PROTOCOL.md of the limine-protocol
repository, MP feature, accessed 2026-12-24) and the Intel 64 and IA-32
Architectures Software Developer's Manual, Vol. 3A (APIC, TSS, TLB
invalidation). No code from other kernels was read or copied.

## Decision
Use the bootloader's MP feature to start the application processors
(APs) instead of our own INIT-SIPI-SIPI trampoline: Limine starts each
AP in long mode with the kernel's page tables and a 64 KiB stack in
memory the kernel keeps (bootloader-reclaimable memory is never
reclaimed today), parks it, and releases it when the kernel writes the
entry point into its `goto_address`. The request leaves the x2APIC flag
clear, so the Local APICs keep the mode they have; per the protocol, a
machine whose firmware enabled x2APIC and cannot turn it off would then
fail to boot, which we accept until such a machine shows up.

The work comes in steps, each one tested in QEMU:

1. **Processors started and parked (done).** `smp::start` releases every
   AP. Each loads a GDT and a TSS of its own (a TSS can be busy on only
   one CPU) with its own interrupt stacks, the shared IDT, the SSE, AVX
   and SMEP/SMAP/UMIP settings of the bootstrap processor and its Local
   APIC with the timer off, then halts with interrupts off. The log says
   `Processors: N of M started`. The kernel self-test runs with four
   processors, the R710 machine with sixteen.
2. **Per-CPU data (started).** Each CPU has a block that its
   `IA32_KERNEL_GS_BASE` points at (`arch::percpu`). The user's GS base
   stays loaded in kernel mode, as before (Windows programs keep their
   TEB there): the `syscall` stubs `swapgs` only for the four
   instructions that save the user stack pointer and load the kernel
   one, with interrupts off, and Rust code reads the MSR. Done: the
   `syscall` scratch slot, the kernel stack top and the TSS's ring-0
   stack are per CPU, and VT-x takes the host TSS from the block. Still
   to move in step 3: the scheduler's current thread and the FPU owner.
3. **Scheduling on every processor.** Each AP gets an idle thread and
   its Local APIC timer; the run queue keeps one lock at first; a thread
   woken for an idle processor gets an IPI. The FPU state is saved on
   every switch away (no lazy ownership across CPUs).
4. **TLB shootdown.** Unmapping or protecting memory of an address space
   that runs on another processor sends it an IPI to invalidate, and
   waits for it.
5. **Tests.** A program whose threads compute in parallel finishes
   faster with four processors than with one, and the thread and IPC
   tests pass with four processors.

## Consequences
- Until step 3 the extra processors do nothing; the log and the Task
  Manager still say one in use.
- The x2APIC limitation above.
- Every global that assumes one CPU must be found in step 2; the
  `SAFETY:` comments that say "single CPU" mark most of them.
