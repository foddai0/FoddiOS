# System call ABI (provisional)

FoddiOS user programs enter the kernel with the `syscall` instruction.

| Register | Use |
|----------|-----|
| `rax` | System call number on entry, result on return |
| `rdi`, `rsi`, `rdx`, `r10`, `r8`, `r9` | Arguments 1–6 |
| `rcx`, `r11` | Clobbered by the CPU (return address and RFLAGS) |

All other registers are preserved. Errors are returned as negative numbers.

| # | Name | Arguments | Result |
|---|------|-----------|--------|
| 0 | `debug_write` | `ptr`, `len` (≤ 4096) | bytes written, or `EFAULT`/`EINVAL` |
| 1 | `exit` | `code` | does not return |
| 2 | `yield` | – | 0 |
| 3 | `sleep_ms` | `milliseconds` | 0 |
| 4 | `getpid` | – | process id |
| 5 | `uptime_ms` | – | milliseconds since boot |
| 6 | `time_now` | – | milliseconds since 1970-01-01 00:00 UTC (CMOS clock read at boot, corrected from the network by `timed`) |
| 7 | `random` | buffer, length (at most 256) | length; fills the buffer with random bytes (ChaCha20 key stream, key from hardware random instructions, timing jitter and interrupt timings; see `kernel/src/random.rs`) |
| 8 | `set_gs_base` | `addr` (a user address) | 0; sets the running thread's GS base, kept across thread switches (the Windows subsystem points it at the TEB). `EINVAL` for kernel addresses |
| 9 | `set_fault_handler` | `handler` (a user address, or 0) | 0; makes the process's processor exceptions run `handler` in the faulting thread instead of ending the process (see "Processor exceptions"); 0 restores the default. `EINVAL` for kernel addresses |
| 10 | `thread_create` | `entry`, `stack`, `arg` (user addresses) | thread id; starts another thread of the process (see "Threads"). `EAGAIN` beyond 256 threads, `EINVAL` for kernel addresses |
| 11 | `thread_exit` | `unmap` (0, or the start of a `mem_map` mapping) | does not return; removes that mapping (the thread's stack), then ends the thread. The last thread ending this way ends the process with code 0 |
| 12 | `futex_wait` | `addr` (4-byte aligned), `expected`, `timeout_ms` (`u64::MAX`: none) | 0 when woken; `EAGAIN` if the 32-bit word at `addr` did not hold `expected`; `ETIMEDOUT` (-110); `EFAULT` |
| 13 | `futex_wake` | `addr`, `count` | number of threads of this process woken from `futex_wait` on `addr` (longest waiter first) |
| 14 | `mem_unmap` | `addr` | 0; removes the `mem_map` mapping that starts at `addr` (the object is freed with its last reference). `EINVAL` otherwise |
| 15 | `mem_protect` | `addr`, `size` (whole pages), `flags` | 0; changes the access of pages inside one `mem_map` mapping: 0 read/write, bit 0 execute (never writable), bit 1 read-only, bit 2 no access. `EPERM` for write access to an object mapped without the `WRITE` right, `EINVAL` outside a mapping |
| 16 | `cap_close` | `handle` | 0 |
| 17 | `cap_dup` | `handle`, `rights` | new handle with `rights ∩ original` (needs `GRANT`) |
| 18 | `cap_mint` | `endpoint`, `rights`, `badge` | new handle for the same endpoint carrying `badge` (≠ 0); the original must be unbadged (needs `GRANT`) |
| 20 | `endpoint_create` | – | handle (all rights) |
| 21 | `ipc_call` | `endpoint`, `msg_ptr` | 0; the reply overwrites the message (needs `SEND`) |
| 22 | `ipc_recv` | `endpoint`, `msg_ptr`, `badge_ptr` | reply token (needs `RECV`); if `badge_ptr` ≠ 0 the caller's badge is stored there |
| 23 | `ipc_reply` | `token`, `msg_ptr` | 0 |
| 24 | `notify_create` | – | handle (all rights) |
| 25 | `notify_signal` | `handle`, `bits` | 0 (needs `SEND`) |
| 26 | `notify_wait` | `handle` | bits that were set, now cleared (needs `RECV`) |
| 27 | `mem_create` | `size` (≤ 16 MiB), `flags` | handle (all rights), or `ENOMEM` when only the kernel's reserve of memory is left; flag bit 0 asks for physically contiguous memory (≤ 1 MiB) |
| 28 | `mem_map` | `handle`, `addr` (page aligned, the mapping must end at or below `0x7fff_ffff_f000`), `flags` | the object size; writable only with `WRITE` (needs `READ`). Flags: bit 0 `MAP_EXECUTE` (executable and never writable), bit 1 `MAP_READ_ONLY`; other bits give `EINVAL`. Without `MAP_EXECUTE` the mapping is not executable |
| 29 | `mem_phys` | `handle`, `offset` | physical address of that byte, for device DMA (needs `READ` and `WRITE`) |
| 30 | `irq_bind` | `irq`, `notification`, `bits` | 0; the line is unmasked and each interrupt sets `bits` |
| 31 | `irq_ack` | `irq` | 0; unmasks the line after the device was serviced. Only level-triggered lines are masked while the driver works; edge-triggered ones (the ISA devices) stay open, and an interrupt that arrives meanwhile sets the notification again |
| 32 | `port_in` | `ports`, `port` | the value read (needs `READ`, port inside the capability's range) |
| 33 | `port_out` | `ports`, `port`, `value` | 0 (needs `WRITE`) |
| 34 | `ports_narrow` | `ports`, `base`, `count` | new I/O port capability for a sub-range (needs `GRANT`) |
| 35 | `msi_alloc` | `irq_control` | new MSI capability for a free vector (128–191); bind it with `irq_bind` like an IRQ line |
| 36 | `msi_info` | `msi` | `apic_id << 32 \| vector`, to build the device's MSI address and data |
| 37 | `mem_device` | `device_memory`, `phys`, `size` (≤ 256 MiB) | uncached memory object over device registers; refused if the range overlaps RAM, ACPI tables or boot modules |
| 38 | `notify_timer` | `notification`, `bits`, `ms` (≤ 3,600,000) | 0; `bits` are signalled once after `ms` milliseconds (needs `SEND`) |
| 39 | `notify_bind` | `endpoint`, `notification` | 0; signals on the notification wake `ipc_recv` on the endpoint (needs `RECV` on both) |
| 40 | `proc_spawn` | `request_ptr` | process handle (see below) |
| 41 | `proc_watch` | `process`, `notification`, `bits` | 0; `bits` are signalled when the process exits (at once if it already has) |
| 42 | `proc_status` | `process` | exit code, or `EAGAIN` while it runs (`-1` means killed by the kernel) |
| 43 | `proc_pid` | `process` | the process id |
| 44 | — | | unused (`mem_unmap` is call 14) |
| 45 | `sys_info` | buffer, length | 144 (the size of the record); writes up to `length` bytes of the system record (see "System information") |
| 46 | `proc_list` | `system`, buffer, `max` | number of entries written (at most `max`, at most 256); one 64-byte entry per process (see "System information") |
| 47 | `proc_kill` | `system`, `pid` | 0; the process ends with exit code -1 as soon as it would return to user mode, and is woken if it waits. `EPERM` for init (pid 1), `ESRCH` (-3) for an unknown pid |
| 48 | `proc_priority` | `system`, `pid`, `priority` (1 low, 2 normal, 3 high) | 0; `ESRCH` for an unknown pid |
| 49 | `power` | `system`, `action` (0 power off, 1 restart) | does not return when it works; `ENOSYS` if the machine cannot be powered off |
| 50 | `proc_terminate` | `process`, `code` | 0; ends the process behind the process capability (needs `WRITE` on it) with exit code `code` (the low 32 bits, sign-extended), as `proc_kill` does; `EINVAL` for the caller's own process |
| 51 | `irq_line` | `irq_control`, `line` | new IRQ capability for the legacy INTx line of a PCI device whose Interrupt Line register holds ISA IRQ `line` (devices without MSI, as on VirtualBox's PIIX3 chipset). The line is routed level-triggered, active high unless the MADT overrides it; `EBUSY` for reserved ISA lines (0, 1, 2, 8, 12-15) and lines already claimed. `irq_ack` after each interrupt |
| 52 | `log_read` | `system`, buffer, `length` (16 to 16384) | number of log bytes copied. The kernel keeps the last 256 KiB written to the serial port (its own lines and every `debug_write`) in a ring; positions count bytes since boot. The buffer's first 8 bytes hold the position to read from on entry and, on exit, the position of the first byte returned (later than asked when older bytes were overwritten); the bytes follow. Needs the system control capability (ADR-0032) |
| 53 | `time_set` | `system`, Unix time in ms | 0; sets the wall clock (`time_now`) and writes the same second into the CMOS clock as UTC. `EINVAL` outside 2020-01-01 to 2200-01-01. Used by the time service `timed` (ADR-0045) |
| 54 | `time_zone` | – | the system's time zone id (0: not set, which programs show as Europe/Rome); the ids are the indices + 1 of `foddi_locale::time::ZONES` |
| 55 | `time_zone_set` | `system`, zone id | 0; `EINVAL` above 65535. The kernel only keeps the number; `timed` sets it at start and when Settings changes it |
| 56 | `proc_spawn_image` | `request_ptr` | process handle. Like `proc_spawn`, but the program's ELF image is in a memory object: the request is `proc_spawn`'s 8 words followed by the memory object's handle (needs READ; device memory is refused) and the image's length in bytes; the name only names the process. Used by the shell for bundled apps installed on the boot partition (ADR-0052) |
| 57 | `power_button` | `system`, notification, bits | 1 if the machine has a power button the kernel armed (ACPI fixed power button), 0 if not; from then on each press sets `bits` on the notification (needs `SEND` on it and the system control capability). Only the last binding is kept (ADR-0071) |
| 58 | `mem_refs` | `handle` of a memory object | how many references keep the object alive: every capability to it (in any process, or on its way in a message) and every mapping. A server that holds one capability and one mapping of a buffer a client shared with it reads 2 once the client has ended or unmapped it (ADR-0090) |
| 60 | `sys_perf` | buffer, length, system control handle | 368 (the size of the record); writes up to `length` bytes of the performance record (see "Performance record"). Every program may call it; without a system control capability (any other handle, or `u64::MAX`) the record is coarse (ADR-0072, SEC7) |
| 61 | `firmware_get` | `system`, `id`, buffer (8 + 4096 bytes) | length of the value; the buffer gets the length (8 bytes), then the value. Reads a boot variable of the UEFI firmware (ADR-0098): `id` 0 to 0xffff is `Boot####`, 0x10000 `BootOrder`, 0x10001 `BootCurrent`. `ENODEV` on a machine started by a BIOS, `ENOSYS` when the firmware's runtime services cannot be used, `ENOENT` when the variable does not exist |
| 62 | `firmware_set` | `system`, `id`, buffer (length, then the value) | 0; writes a boot variable. A `Boot####` entry changes only if it is new or FoddiOS's own (description "FoddiOS"), an empty value deletes it; `BootOrder` must keep every entry of the old order except FoddiOS's own; otherwise `EPERM` |

| Error | Value | Meaning |
|-------|-------|---------|
| `EPERM` | -1 | The capability lacks the required right |
| `EAGAIN` | -11 | Not ready yet (the process is still running) |
| `EBADF` | -9 | Invalid handle, or a handle of the wrong object type |
| `ENOMEM` | -12 | Out of memory or capability slots |
| `EEXIST` | -17 | The mapping would overlap existing memory |
| `EPIPE` | -32 | The server exited before replying, or no capability that can receive on the endpoint remains (ADR-0028) |
| `EFAULT` | -14 | A pointer argument is not mapped user memory |
| `EINVAL` | -22 | An argument is out of range |
| `ENOSYS` | -38 | Unknown system call number |

## System information

`system` is the system control capability (ADR-0017): init holds it and passes it to the shell
and the Task Manager. `sys_info` needs no capability.

The `sys_info` record is 18 little-endian 64-bit words: total RAM in bytes, free RAM, kernel
heap size, processors detected (ACPI MADT), processors in use, time since boot in
microseconds, idle time in microseconds, time-stamp counter frequency in Hz, number of
processes, number of threads; then the CPUID vendor string (12 bytes, zero padded to 16) and
the processor name (48 bytes, zero padded).

A `proc_list` entry is 64 bytes: process id; a flags word (byte 0: state, 0 running, 1 ready,
2 waiting, 3 sleeping, 4 ending; byte 1: priority); CPU time used in microseconds; memory in
bytes (its own pages plus the memory objects it maps, shared ones counted in full); the
program name (32 bytes, zero padded). A program's share of the processor is the growth of its
CPU time divided by the growth of the time since boot between two readings.

A process that is ended while it waits in `ipc_call` or `ipc_recv` leaves that call with
`EPIPE` inside the kernel; it never sees the result, because it ends before returning to user
mode.

## Performance record

`sys_perf` (ADR-0072) feeds the Task Manager's Performance view. Its record is little-endian
64-bit words: the record's length in words (46); flags (bit 0 core temperature present, bit 1
package temperature present, bit 2 APERF/MPERF present, bit 3 the processor throttles because
of heat, bit 4 running under a hypervisor, bit 5 the record is coarse); thread switches, hardware interrupts and system
calls since boot; core temperature, package temperature and throttling point in thousandths of
a degree Celsius (0 when not reported); APERF and MPERF of the processor that answered; base and
highest frequency from CPUID leaf 16H in MHz (0 when not given); time since boot in
microseconds; the number of processors that follow (1 until SMP); then two words per processor,
16 at most: idle time and time in kernel threads, in microseconds.

A caller without system control gets the coarse record (SEC7): APERF and MPERF are 0 and flag
bit 2 is clear, temperatures are rounded down to whole degrees, and the time since boot and the
per-processor times are rounded down to whole milliseconds. Fine-grained frequency counters,
temperatures and times are a known class of side channels; the Task Manager, which holds
system control, still gets the exact values. The event counters (thread switches, interrupts,
system calls) stay exact: this reduces, but does not remove, what the record can leak.

Temperatures come from the Intel digital thermal sensors (`IA32_THERM_STATUS`,
`IA32_PACKAGE_THERM_STATUS`, `MSR_TEMPERATURE_TARGET`) or from AMD's `Tctl` (SMN 0x59800 on
families 17h and later, D18F3xA4 before), read only when CPUID reports them and never under a
hypervisor. The effective frequency is the base frequency (or the time-stamp counter's) times
the growth of APERF over the growth of MPERF between two readings.

## Port width

For `port_in` and `port_out`, bits 0–15 of `port` are the port number and
bits 16–23 the access width in bytes: 0 or 1 for a byte, 2 for a word, 4 for
a double word. The whole access must lie inside the capability's range.

## Spawning a process

`proc_spawn` reads an 8-word request: program name pointer and length (a
file in the initrd), capability list pointer and length (at most 32), and the
four start arguments. Each capability entry is `handle | rights << 32`; the
caller needs `GRANT` on each handle and the child receives a copy with
`rights ∩ original`, at handles 0, 1, 2, ... in list order. The result is a
process capability, used with calls 41–44.

## Messages

A message in user memory is 64 bytes: `label: u64`, `data: [u64; 6]`,
`cap: u64` (a handle to transfer, or `u64::MAX` for none). A received
capability is installed in the receiver's table and its new handle is
written in `cap`. See ADR-0005 for the model.

## Bound notifications

After `notify_bind`, `ipc_recv` on the endpoint also returns when the
notification has pending bits. The message then has label `u64::MAX`
(`libfoddi::ipc::NOTIFICATION`), `data[0]` holds the bits (now cleared) and
the returned reply token is 0 (nothing to reply to). Servers use this to wait
for clients, device interrupts and timers in one place.

## Start arguments

A new process receives four 64-bit start arguments in `rdi`, `rsi`, `rdx`,
`rcx`; `libfoddi::start_args()` returns them. The console server, for
example, receives the framebuffer width, height, pitch and colour layout.

Calls 0–5 are early conveniences; `debug_write` will move to a console
server reached over IPC.

## CPU state

Every thread has its own x87, SSE and, where the processor has them, AVX
registers (saved with XSAVE on each switch, or with FXSAVE without AVX; new
threads start with all registers zero, x87 control word 0x037f and MXCSR
0x1f80) and its own GS base. A program may use AVX when CPUID reports AVX and
OSXSAVE and XGETBV shows bits 1 and 2 set. AVX-512 is never enabled. AVX stays
off on Intel processors open to Gather Data Sampling whose microcode lacks the
fix; `kernel/src/arch/x86_64/fpu.rs` has the list. Native FoddiOS programs are built
without SSE; Windows programs run by `winrun` use it.

## Threads

A process starts with one thread. `thread_create` adds one that shares the
address space and the capabilities: it starts at `entry` in user mode with
`arg` in `rdi`, the stack pointer `stack` (the caller maps the stack; give
a value 8 below a multiple of 16, as after a call), every other register
zero, a GS base of zero and the creator's fault handler. `entry` must not
return. Thread ids are unique in the system.

`exit` ends the whole process: its other threads stop the next time they
would run in user mode, and those waiting in the kernel are woken to do
so. The same happens when a thread is killed by a processor exception.

Threads wait for each other with futexes: a lock or event is a 32-bit word
in user memory changed with atomic instructions, and only a thread that
must wait calls `futex_wait(addr, expected)`, which sleeps if the word
still holds `expected` (checked without a gap, so a wake-up between the
check and the sleep is not lost). The thread that changes the word calls
`futex_wake`. Waiters are matched by process and address.

System calls check user buffers and copy them without being interrupted,
so one thread cannot unmap or protect a buffer while another thread's
system call uses it.

## Processor exceptions

When a user thread causes a processor exception (vector below 32, other
than NMI, double fault and machine check) and its thread has a fault
handler (call 9), the kernel does not end the process. It writes a fault
record of 22 words below the thread's stack pointer (past a 128-byte red
zone, 16-byte aligned), pushes a zero return address and enters `handler`
with `rsp` pointing at that return address and both `rdi` and `rcx`
holding the record's address, so it works with the System V and the
Windows calling conventions. TF, DF and AC are cleared; every other
register, including the x87/SSE state, keeps the value it had at the
fault. The record holds, in order: the vector, the error code, CR2 for a
page fault (0 otherwise), RIP, RFLAGS, RSP, then RAX, RBX, RCX, RDX, RSI,
RDI, RBP, R8–R15 and the code segment selector of the faulting code
(`0x23` for 64-bit code, `0x3b` for 32-bit code). The handler always runs
as 64-bit code, also after a fault in 32-bit code. The handler never returns; to resume it
loads the registers itself. A fault while the handler cannot be entered
(the stack is not writable) ends the process as before. The Windows
subsystem uses this to deliver access violations, divisions by zero and
breakpoints to structured exception handlers.

## 32-bit code

The GDT has a ring-3 32-bit code segment, selector `0x3b`, next to the
64-bit one (`0x23`); both use the data selector `0x1b`. A user thread
enters 32-bit (compatibility) mode with a far jump, call or return to
`0x3b` and comes back with one to `0x23`; the kernel needs no call for
it, and interrupts, faults and thread switches keep the mode. 32-bit code
has no system calls: `syscall` from it ends the process (on Intel
processors it is an invalid-opcode fault instead), and `int` and
`sysenter` raise a general-protection fault. The Windows subsystem runs
32-bit programs this way (ADR-0081).

## Virtual machines

Calls 64–69 drive the hypervisor (ADR-0015). All need hardware support
(`hv_info` bit 2); otherwise they fail with `ENODEV` (-19).

| # | Name | Arguments | Result |
|---|------|-----------|--------|
| 64 | `hv_info` | — | bits: 0 AMD-V present, 1 Intel VT-x present, 2 usable, 3 next-RIP saving, 4 decode assists |
| 65 | `vm_create` | hypervisor capability | VM handle |
| 66 | `vm_map` | VM, memory object, guest-physical address \| flags | 0. The address is page-aligned; flag bit 0 maps read-only (needs READ; otherwise READ and WRITE). The whole object is mapped; the VM keeps it alive |
| 67 | `vcpu_create` | VM | vCPU handle; the vCPU starts in the reset state (real mode, CS base FFFF0000, IP FFF0) |
| 68 | `vcpu_run` | vCPU, run record pointer, notification or -1 | 0, with the record updated; `EBUSY` (-16) if the vCPU is already running |
| 69 | `vcpu_state` | vCPU, state record pointer, 0 get / 1 set | 0; `EINVAL` for EFER bits other than SCE, LME, LMA, NXE and, on Intel, for a state with 32-bit PAE paging already on |
| 70 | `set_fs_base` | `addr` (a user address) | 0; loads the user data selector into FS and sets the running thread's FS base, both kept across thread switches (the Windows subsystem points it at the TEB of a 32-bit program). `EINVAL` for kernel addresses |

Each vCPU may be run by its own thread. While a VM has several, a vCPU that
executes PAUSE (it waits for another one) gives its CPU time to other
ready threads; this is not an exit.

The **run record** is 32 words: RAX, RCX, RDX, RBX, RSP, RBP, RSI, RDI,
R8–R15 (0–15), RIP (16), RFLAGS (17), exit reason (18), three details
(19–21), the hardware exit code (22), the next instruction's address when
the hardware gives it, else 0 (23), up to 16 instruction bytes (24–25),
an event to inject on entry (26: bit 31 valid, bits 0–7 vector, 8–10
type, bit 11 error code valid, error code in 32–63), requests (27: bit 0
exit once the guest can take an interrupt), host interrupts taken during
the call (28) and the guest's interrupt state (29: bit 0 IF, bit 1
interrupt shadow, bit 2 an event is still waiting to be delivered).

Exit reasons: 1 port I/O (detail 0: port, size << 16, in << 24, string
<< 25, rep << 26; the next instruction's address is in word 23), 2 MMIO
(guest-physical address, fault code with bit 1 = write, instruction byte
count), 3 HLT, 4 shutdown (triple fault), 5 CPUID, 6 MSR read, 7 MSR
write (register in RCX), 8 notified (detail 0: the notification bits,
which are taken), 9 VMMCALL (VMCALL on Intel), 10 interrupt window, 254 the processor
refused the guest state, 255 other (details: raw exit information). The
monitor advances RIP itself.

The **state record** is 32 words: CR0, CR2, CR3, CR4, EFER, then eight
segment registers (ES, CS, SS, DS, FS, GS, LDTR, TR) of two words each
(selector \| attributes << 16 \| limit << 32, then the base; attributes
in the packed VMCB format: descriptor bits 40–47 in bits 0–7, bits 52–55
in bits 8–11), GDTR base and limit, IDTR base and limit, DR7, PAT. Intel VT-x is
stricter about attributes than AMD-V, so there the kernel puts the
accessed, busy and granularity bits right; reading the state back shows
them.

## Program layout

User programs are static ELF64 executables linked at `0x400000`
(`userland/user.ld`). The kernel maps a 192 KiB stack ending at
`0x7fff_ffff_0000` and starts the program at its ELF entry point with all
general-purpose registers cleared. `libfoddi` provides the `_start` entry
point (`libfoddi::entry!(main)`), the system call wrappers and
`print!`/`println!`.
