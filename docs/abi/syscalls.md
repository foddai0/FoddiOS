# System call ABI (M5, provisional)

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

| Error | Value | Meaning |
|-------|-------|---------|
| `EFAULT` | -14 | A pointer argument is not mapped user memory |
| `EINVAL` | -22 | An argument is out of range |
| `ENOSYS` | -38 | Unknown system call number |

This set is temporary. From M6 the kernel interface becomes the microkernel
primitives (IPC endpoints, messages, capabilities, memory objects), and
services such as console output move to userspace servers.

## Program layout

User programs are static ELF64 executables linked at `0x400000`
(`userland/user.ld`). The kernel maps a 64 KiB stack ending at
`0x7fff_ffff_0000` and starts the program at its ELF entry point with all
general-purpose registers cleared. `libfoddi` provides the `_start` entry
point (`libfoddi::entry!(main)`), the system call wrappers and
`print!`/`println!`.
