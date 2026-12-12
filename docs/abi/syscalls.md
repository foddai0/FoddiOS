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
| 6 | `time_now` | – | milliseconds since 1970-01-01 00:00 UTC (CMOS clock read at boot) |
| 7 | `random` | buffer, length (at most 256) | length; fills the buffer with random bytes (ChaCha20 key stream, key from hardware random instructions, timing jitter and interrupt timings; see `kernel/src/random.rs`) |
| 8 | `set_gs_base` | `addr` (a user address) | 0; sets the running thread's GS base, kept across thread switches (the Windows subsystem points it at the TEB). `EINVAL` for kernel addresses |
| 9 | `set_fault_handler` | `handler` (a user address, or 0) | 0; makes the process's processor exceptions run `handler` in the faulting thread instead of ending the process (see "Processor exceptions"); 0 restores the default. `EINVAL` for kernel addresses |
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
| 27 | `mem_create` | `size` (≤ 16 MiB), `flags` | handle (all rights); flag bit 0 asks for physically contiguous memory (≤ 1 MiB) |
| 28 | `mem_map` | `handle`, `addr` (page aligned), `flags` | the object size; writable only with `WRITE` (needs `READ`). Flags: bit 0 `MAP_EXECUTE` (executable and never writable), bit 1 `MAP_READ_ONLY`; other bits give `EINVAL`. Without `MAP_EXECUTE` the mapping is not executable |
| 29 | `mem_phys` | `handle`, `offset` | physical address of that byte, for device DMA (needs `READ` and `WRITE`) |
| 30 | `irq_bind` | `irq`, `notification`, `bits` | 0; the line is unmasked and each interrupt sets `bits` |
| 31 | `irq_ack` | `irq` | 0; unmasks the line after the device was serviced |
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
| 44 | `power` | `power`, `action` (0 = restart) | does not return on success; needs the power capability (held by init; `EPERM` otherwise) |

| Error | Value | Meaning |
|-------|-------|---------|
| `EPERM` | -1 | The capability lacks the required right |
| `EAGAIN` | -11 | Not ready yet (the process is still running) |
| `EBADF` | -9 | Invalid handle, or a handle of the wrong object type |
| `ENOMEM` | -12 | Out of memory or capability slots |
| `EEXIST` | -17 | The mapping would overlap existing memory |
| `EPIPE` | -32 | The server exited before replying |
| `EFAULT` | -14 | A pointer argument is not mapped user memory |
| `EINVAL` | -22 | An argument is out of range |
| `ENOSYS` | -38 | Unknown system call number |

## Port width

For `port_in` and `port_out`, bits 0–15 of `port` are the port number and
bits 16–23 the access width in bytes: 0 or 1 for a byte, 2 for a word, 4 for
a double word. The whole access must lie inside the capability's range.

## Spawning a process

`proc_spawn` reads an 8-word request: program name pointer and length (a
file in the initrd), capability list pointer and length (at most 8), and the
four start arguments. Each capability entry is `handle | rights << 32`; the
caller needs `GRANT` on each handle and the child receives a copy with
`rights ∩ original`, at handles 0, 1, 2, ... in list order. The result is a
process capability, used with calls 41–43.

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

Every thread has its own x87/SSE registers (saved with FXSAVE on each
switch; new threads start with all registers zero, x87 control word 0x037f
and MXCSR 0x1f80) and its own GS base. Native FoddiOS programs are built
without SSE; Windows programs run by `winrun` use it.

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
RDI, RBP, R8–R15 and a zero word. The handler never returns; to resume it
loads the registers itself. A fault while the handler cannot be entered
(the stack is not writable) ends the process as before. The Windows
subsystem uses this to deliver access violations, divisions by zero and
breakpoints to structured exception handlers.

## Program layout

User programs are static ELF64 executables linked at `0x400000`
(`userland/user.ld`). The kernel maps a 64 KiB stack ending at
`0x7fff_ffff_0000` and starts the program at its ELF entry point with all
general-purpose registers cleared. `libfoddi` provides the `_start` entry
point (`libfoddi::entry!(main)`), the system call wrappers and
`print!`/`println!`.
