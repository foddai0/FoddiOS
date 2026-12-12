# ADR-0016: System control, process accounting and power

- Status: accepted (2026-12-12, from the system audit Valerio asked for; see `docs/AUDIT-2026-12.md`)

## Context
The audit found that FoddiOS could not show what was running, end a program that hung, give
memory back before a process exited, or turn the machine off. A program that used all the
memory took the kernel down with it. These are basics of a system that has to stay up, on a
desktop and even more on a server. They had to fit the capability design of ADR-0005: no
ambient authority, and nothing in the kernel that a server could do instead.

## Decision
- **One root capability, "system control".** A new kernel object, `Object::System`, given to
  init with the other root capabilities (handle 9). It is the right to list all processes, end
  one, change a priority, power off and restart. init passes it to the shell (Start menu
  power buttons), which passes it to the Task Manager; `devmgr` gets it to raise the GPU
  driver's priority. Everything else runs without it. One capability instead of four keeps
  the model small; it can be split when a program needs one right without the others.
- **`sys_info` is open to every program.** RAM, processor name and count, uptime and idle time
  reveal nothing about other programs, and an About window should not need a root capability.
- **Ending a process is cooperative inside the kernel.** `proc_kill` sets a flag on the process
  and wakes its thread if it sleeps or waits. The thread ends itself at the next point where
  nothing of a system call is left on its kernel stack: on the way back to user mode from a
  system call or an interrupt. Blocking operations (`ipc_call`, `ipc_recv`, `notify_wait`,
  `sleep_ms`) refuse to block once the flag is set. The alternative, tearing the thread down
  from outside wherever it is, would leak whatever its kernel stack owned (reference counts,
  buffers) and needs every kernel path to be cancellable. init (pid 1) cannot be ended.
- **CPU time comes from the time-stamp counter**, charged to the running process at every
  switch. Sampling at the 100 Hz tick would miss programs that wake on the tick and finish
  before the next one, such as drivers. The counter's frequency is measured with the APIC
  timer calibration. Interrupt time is charged to whatever was running.
- **Memory per process** is its own pages (image and stack) plus the memory objects it maps.
  Shared objects count in full for each process that maps them, so the column can add up to
  more than the RAM in use: the meter at the top of the Task Manager uses the frame
  allocator's own count.
- **A reserve for the kernel.** The frame allocator keeps 1/64 of RAM (at least 1 MiB, at most
  16 MiB) that only kernel allocations may use: stacks, page tables, the heap. Requests on
  behalf of programs fail with `ENOMEM` before that. Per-process quotas would be fairer but
  need accounting that does not exist yet; the reserve only guarantees that the kernel
  survives and that the user can still open the Task Manager.
- **`mem_unmap` removes a whole mapping**, named by the address given to `mem_map`. The M20
  work added the same call (number 14, with `mem_protect`) while this was in review; the two
  were merged into that one and number 44 stays unused. Page tables that become empty are
  kept; the display server therefore reuses the address ranges of closed windows instead of
  taking new ones.
- **Ending a process and threads.** M20 step 1 (threads) marks the threads of an ending
  process in the scheduler; `proc_kill` uses the same mark, so there is one way out of the
  kernel for a thread whose process ends, whatever the reason. The first thread through it
  records the exit code.
- **Power through ACPI without an interpreter.** Power off writes SLP_TYP and SLP_EN to the PM1
  control registers from the FADT, with the S5 values read from the `_S5_` package of the DSDT
  by pattern (it is a constant package in every firmware examined; the usual approach of small
  kernels). Restart tries the FADT reset register, the keyboard controller, port 0xCF9, then a
  triple fault. A full AML interpreter is a large component and is not needed for this.
- **Priorities for the input path.** The display server, the PS/2 driver and the GPU driver
  run at high priority (set by init and `devmgr` with `proc_priority`). They wait most of the
  time, so they cannot starve anything, and input no longer queues behind busy programs.
  A general answer (priority boost for threads that wait, or priority inheritance over IPC) is
  left for the scheduler work that comes with SMP.

## Consequences
- The Task Manager can end any process except init, the display server and the shell (its own
  rule; the kernel only protects init). Ending a service that init keeps alive restarts it.
- Programs that are ended do not run any clean-up of their own: servers must cope with clients
  that vanish (they already had to, for crashes).
- Power off does not tell services first. That is safe today because the filesystem writes
  through; once it has a cache, shutting down must go through init ("stop services, then
  power off").
- Machines with hardware-reduced ACPI cannot be powered off yet (the Start menu button logs
  an error and nothing happens).
