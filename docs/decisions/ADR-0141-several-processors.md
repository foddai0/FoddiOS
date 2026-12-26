# ADR-0141: Several processors (SMP), in steps

- Status: accepted (2026-12-24); steps 1 to 6 done; off by default (taken back on 2026-12-25, see step 5): `smp` turns it on, `nosmp` keeps it off; with `smp`, while a process drives a virtual machine it stays on processor 0 and the others run only their idle and pinned threads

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
2. **Per-CPU data (done).** Each CPU has a block that its
   `IA32_KERNEL_GS_BASE` points at (`arch::percpu`). The user's GS base
   stays loaded in kernel mode, as before (Windows programs keep their
   TEB there): the `syscall` stubs `swapgs` only for the four
   instructions that save the user stack pointer and load the kernel
   one, with interrupts off, and Rust code reads the MSR. Done: the
   `syscall` scratch slot, the kernel stack top and the TSS's ring-0
   stack are per CPU, and VT-x takes the host TSS from the block.
3. **Scheduling on every processor (done, behind the `smp` flag).**
   With `smp` on the kernel command line, each AP turns its boot context
   into its own idle thread, starts its Local APIC timer at the BSP's
   rate and takes threads. One lock still protects the whole scheduler;
   each processor has its own running thread, time slice and reschedule
   flag. A thread is `on_cpu` from the moment a processor picks it until
   the switch away from it has saved its registers (`finish_switch`, run
   by the thread switched to), and no other processor picks it, nor is
   an exited thread's stack freed, before that. A wake-up that finds its
   thread still running (it listed itself as a waiter and has not
   blocked yet) is kept and makes the block return at once; futex waits
   read the word and list the waiter under the waiters' lock. Only the
   BSP counts ticks, runs the timers and wakes sleepers. Threads that run
   virtual machines stay on the BSP, where VT-x and AMD-V are set up.
   The idle and kernel times are averaged over the processors, and the
   running thread is charged at every tick (one that has a processor to
   itself is never switched away from). When a thread becomes ready, an
   idle processor that may run it gets a reschedule interrupt (vector
   0xf0) instead of waiting for its next tick. The FPU state is saved and
   restored at every switch, as before.
4. **TLB shootdown (done).** After unmapping or narrowing mappings
   (`mem_unmap`, `mem_protect`, unmapping a memory object, freeing a
   kernel stack), `smp::flush_others` asks every other processor with an
   NMI to reload CR3 (the kernel maps nothing global) and waits until all
   did. An NMI comes in even while the processor spins with interrupts
   off on a lock the asking one holds, so this cannot deadlock. A panic
   stops the other processors the same way.
5. **Tests, then on by default (done).** The kernel self-test runs with
   four processors that take threads. `smp::parallel_speed` runs the
   same work on four threads, first pinned to one processor and then
   spread, and logs the speed-up (about 3x with four under QEMU; only
   that the work finishes is checked, since emulated timings vary).
   `smp::vector_registers_follow_threads` checks that each thread's SSE
   registers survive switches, timer preemption and moves between
   processors. The whole `make test` passed with two processors and
   scheduling on, after which it became the default: `nosmp` on the
   kernel command line keeps the extra processors parked, and
   `tools/qemu-test.sh` gives every test machine two processors unless
   `QEMU_SMP` says otherwise. A self-test image with `nosmp` keeps the
   one-processor path tested. One test assumed a slow single processor:
   the remote desktop's lossy check measured the first picture, which
   with two processors comes while the lock screen still opens; it now
   measures a second picture of the desktop at rest.
   On 2026-12-25 the default was taken back before it landed: once, on
   two processors, `llm-check` saw the vector registers of two threads
   changed, and the cause is not found yet. A thread that sees another
   thread's registers could compute or write wrong data, so the extra
   processors take threads only with `smp` on the kernel command line
   until the cause is found and a loop of that check is clean. Test
   machines keep two processors (the second waits), and the self-test
   runs three ways: default, `smp` and `nosmp`.
   Found the same day: the report is explained by memory, not by the
   registers. The check said "NOT kept" whenever it could not create the
   second thread's stack, and that run's log shows programs running out
   of memory just before. Run 60 times per boot in a debug build (two
   processors, UEFI, TCG), it found no changed register in 1622 runs
   that started both threads (19 boots at 512 MiB, 7 at 400, 3 at 330);
   at 330 MiB all 118 failed runs failed to allocate the stack. A kernel
   self-test with six AVX threads found none in 1440 checks. `llm-check`
   now waits and retries, and says so when the check could not run. The
   default stays off until memory exhaustion with two processors and the
   desktop test's lost clicks are understood.
   On 2026-12-26 the default was turned on again. Neither of those two
   was understood; neither came back. On develop f9e6e153 with `smp`,
   `test-boot-desktop` and `test-boot-online` passed on BIOS and UEFI
   (TCG, two processors) with no click sent again, and an idle
   two-processor machine had 303 MiB free of 400 after three minutes
   (lowest 300), the same as with one processor (303, lowest 300). A
   process that creates or runs a virtual machine now keeps all its
   threads on processor 0 (`Process::first_cpu_only`, set by a
   `VM_CREATE` that passed its capability and hardware checks, or by
   `VCPU_RUN`). That alone was not enough: the
   full `make test` on it failed `test-boot-vms` on UEFI twice (the
   built-in re-run included); in the same run `test-boot-devices` failed
   once on BIOS (the remote-desktop check; it passed when re-run alone)
   and the UEFI half of `test-winapps` once (a Chromium renderer ended
   with its out-of-memory code; the BIOS half passed). So while such a process exists, the other
   processors run only their idle threads (`sched::VM_PROCESSES`); they
   take threads again once the last one has ended. With that, 60 of 60
   runs of the Linux guest passed, against 4 of 113 failing with only
   the VM process pinned (below); a small sample, and the cause is
   still unknown. Everything else uses every processor.
   The default stayed off after all: on 2026-12-26 the full `make test`
   with every processor on by default passed in this environment (BIOS
   and UEFI, no target re-run), but on the build PC, whose emulated
   processors (TCG, two) run slower, 9 of 33 parts failed: clicks landed
   about 200 pixels from where they were sent or produced nothing
   (Settings, Disks, the app list), mail and cloud checks waited for
   answers that never came, the four-processor self-test with `smp` hung
   after its bad-system-call process, and in the Bochs run a disk device
   disappeared (`open /disk: -19`). None of these has been explained, so
   `smp` stays opt-in until they are; the VM rule above and the
   folder-listing fix found on the way stay.
6. **What programs see (done).** The kernel keeps idle and kernel-thread
   time for each processor. The performance record (`sys_perf`) has one
   entry per processor that runs threads, so the Task Manager draws a
   chart per core and Windows programs get per-processor times. The
   system information says how many processors run threads, which is
   also what `GetSystemInfo` reports to Windows programs.

Open problems: guests under QEMU's emulated SVM (TCG) sometimes fail
when several processors run threads. Measured on 2026-12-25 with the
Linux guest of `test-boot-vms`:
- With two processors, about one run in six fails. Either the VMCB holds
  the host's state after a single VMRUN (RIP right after `vmrun`, the
  host's CR3; it was correct just before), or the guest finds its own
  memory changed (a page fault that repeats until the entry stack
  overflows, or a triple fault).
- With `nosmp`, or with every user thread pinned to processor 0, no run
  failed (20 of 20). Pinning only the VM monitor, or freeing only one
  group of servers (VM monitor and file systems; network and drivers),
  did not fail either. Freeing both groups together failed again.
- It is not the TLB-flush NMIs: with no NMI sent to a processor running
  a guest (it flushed on exit instead), runs still failed.
- Measured on 2026-12-26 (UEFI, two processors, VM process on processor
  0, the others free): 3 of 100 runs failed under QEMU 8.2 and 1 of 13
  under QEMU 10.1.0 built from source, with the same symptom, so it is
  not one QEMU release. Checks in a debug build: no physical frame was
  freed twice or written after being freed (freed frames poisoned and
  checked on every allocation, 100 runs); just before the failing VMRUN,
  VM_HSAVE_PA held the host save page, the VMCB was a different page and
  held the guest's RIP and CR3, and the thread ran on processor 0; right
  after it, the VMCB held the host's state with exit code 0x400 (nested
  page fault, during the guest page-table walk, at the host CR3's
  PML4 entry 511). No NMI reached processor 0 during that VMRUN.
- QEMU in single-threaded mode (`-accel tcg,thread=single`) fails often
  (2 of 2), but also with `nosmp` (1 of 3), with another symptom (a
  double fault on the guest's entry stack while it echoes a typed
  command). That is a separate problem, present with one processor too,
  and says nothing about this one.
The cause is not known yet; until it is found, the other processors run
no threads while a virtual machine exists (step 5), and a failed
`test-boot-vms` is re-run once. Under KVM the guest would use the processor's own
virtualization; that has not been tried. A guest triple fault now logs
the guest's registers.

Found on the way: an NMI between the two `swapgs` of a `syscall` stub
saw the bases swapped, and `percpu::this` read the user's GS base as
the processor's block. It now takes IA32_GS_BASE when IA32_KERNEL_GS_BASE
holds a lower-half address (every block is in the kernel half, and the
kernel only lets programs set lower-half GS bases).

## Consequences
- With `nosmp` the extra processors start and wait: nothing changes
  for the threads.
- With several processors, a multi-threaded process's CPU time can grow faster than
  the clock. Kernel self-tests that check the order of threads pin them
  to one processor.
- The x2APIC limitation above.
