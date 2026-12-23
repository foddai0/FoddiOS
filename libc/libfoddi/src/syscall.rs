//! Raw system calls.
//!
//! Calling convention: number in `rax`, arguments in `rdi`, `rsi`, `rdx`,
//! `r10`, `r8`, `r9`, result in `rax`. `rcx` and `r11` are clobbered by the
//! `syscall` instruction.

use core::arch::asm;

pub const DEBUG_WRITE: u64 = 0;
pub const EXIT: u64 = 1;
pub const YIELD: u64 = 2;
pub const SLEEP_MS: u64 = 3;
pub const GETPID: u64 = 4;
pub const UPTIME_MS: u64 = 5;
pub const TIME_NOW: u64 = 6;
pub const TIME_SET: u64 = 53;
pub const TIME_ZONE: u64 = 54;
pub const TIME_ZONE_SET: u64 = 55;
pub const PROC_SPAWN_IMAGE: u64 = 56;
pub const RANDOM: u64 = 7;
pub const SET_GS_BASE: u64 = 8;
pub const SET_FS_BASE: u64 = 70;
pub const SET_FAULT_HANDLER: u64 = 9;
pub const THREAD_CREATE: u64 = 10;
pub const THREAD_EXIT: u64 = 11;
pub const FUTEX_WAIT: u64 = 12;
pub const FUTEX_WAKE: u64 = 13;
pub const MEM_UNMAP: u64 = 14;
pub const MEM_PROTECT: u64 = 15;

/// Generic error returned in `rax` (as a negative number).
pub const EINVAL: i64 = -22;
pub const EFAULT: i64 = -14;
pub const ENOSYS: i64 = -38;
pub const ETIMEDOUT: i64 = -110;

#[inline]
pub fn syscall0(n: u64) -> i64 {
    let ret: i64;
    // SAFETY: the kernel only reads the documented registers.
    unsafe {
        asm!("syscall", inlateout("rax") n as i64 => ret, out("rcx") _, out("r11") _, options(nostack))
    };
    ret
}

#[inline]
pub fn syscall1(n: u64, a: u64) -> i64 {
    let ret: i64;
    // SAFETY: the kernel only reads the documented registers.
    unsafe {
        asm!("syscall", inlateout("rax") n as i64 => ret, in("rdi") a, out("rcx") _, out("r11") _,
            options(nostack))
    };
    ret
}

#[inline]
pub fn syscall2(n: u64, a: u64, b: u64) -> i64 {
    let ret: i64;
    // SAFETY: the kernel only reads the documented registers.
    unsafe {
        asm!("syscall", inlateout("rax") n as i64 => ret, in("rdi") a, in("rsi") b,
            out("rcx") _, out("r11") _, options(nostack))
    };
    ret
}

#[inline]
pub fn syscall3(n: u64, a: u64, b: u64, c: u64) -> i64 {
    let ret: i64;
    // SAFETY: the kernel only reads the documented registers.
    unsafe {
        asm!("syscall", inlateout("rax") n as i64 => ret, in("rdi") a, in("rsi") b, in("rdx") c,
            out("rcx") _, out("r11") _, options(nostack))
    };
    ret
}

/// Writes bytes to the kernel debug output (serial port and console).
pub fn debug_write(bytes: &[u8]) -> i64 {
    syscall2(DEBUG_WRITE, bytes.as_ptr() as u64, bytes.len() as u64)
}

/// Terminates the calling process.
pub fn exit(code: i32) -> ! {
    syscall1(EXIT, code as u64);
    unreachable!("exit returned")
}

pub fn yield_now() {
    syscall0(YIELD);
}

pub fn sleep_ms(ms: u64) {
    syscall1(SLEEP_MS, ms);
}

pub fn getpid() -> u64 {
    syscall0(GETPID) as u64
}

pub fn uptime_ms() -> u64 {
    syscall0(UPTIME_MS) as u64
}

/// Wall-clock time: milliseconds since 1970-01-01 00:00 UTC.
pub fn time_now_ms() -> u64 {
    syscall0(TIME_NOW) as u64
}

/// Sets the wall clock (and the CMOS clock) to `unix_ms`. Needs the
/// system control capability `system`; `EINVAL` outside 2020-2199.
pub fn time_set(system: crate::ipc::Handle, unix_ms: u64) -> Result<(), i64> {
    let r = syscall2(TIME_SET, system as u64, unix_ms);
    if r < 0 { Err(r) } else { Ok(()) }
}

/// The system's time zone id (0: not set); see `foddi_locale::time::Zone`.
pub fn time_zone() -> u64 {
    syscall0(TIME_ZONE) as u64
}

/// Sets the system's time zone id. Needs the system control capability.
pub fn time_zone_set(system: crate::ipc::Handle, zone: u64) -> Result<(), i64> {
    let r = syscall2(TIME_ZONE_SET, system as u64, zone);
    if r < 0 { Err(r) } else { Ok(()) }
}

/// Fills `out` with random bytes from the kernel (any length; the kernel
/// serves up to 256 bytes per call).
pub fn random(out: &mut [u8]) {
    for chunk in out.chunks_mut(256) {
        let r = syscall2(RANDOM, chunk.as_ptr() as u64, chunk.len() as u64);
        assert!(r >= 0, "random: kernel refused ({r})");
    }
}

/// Sets this thread's GS base (a user address), kept across thread
/// switches. Used by the Windows subsystem for the TEB.
pub fn set_gs_base(base: u64) -> i64 {
    syscall1(SET_GS_BASE, base)
}

/// Sets the running thread's FS base (and loads the user data selector
/// into FS), kept across thread switches.
pub fn set_fs_base(base: u64) -> i64 {
    syscall1(SET_FS_BASE, base)
}

/// Asks for this thread's CPU exceptions to go to `handler` instead of
/// ending the process (0 removes it). The kernel writes a fault record
/// below the interrupted stack pointer (see `docs/abi/syscalls.md`) and
/// resumes the thread in `handler` with RCX and RDI pointing at it.
pub fn set_fault_handler(handler: u64) -> i64 {
    syscall1(SET_FAULT_HANDLER, handler)
}

/// Starts another thread of this process at `entry` (a function that
/// takes `arg` and never returns), with the stack pointer `stack`. Returns
/// the thread id. The thread shares the address space and capabilities and
/// inherits the caller's fault handler; its GS base starts at zero.
pub fn thread_create(entry: u64, stack: u64, arg: u64) -> i64 {
    syscall3(THREAD_CREATE, entry, stack, arg)
}

/// Ends the calling thread. `unmap` is zero or the address of a `mem_map`
/// mapping to remove first, usually the thread's own stack. When the last
/// thread ends this way the process exits with code 0.
pub fn thread_exit(unmap: u64) -> ! {
    syscall1(THREAD_EXIT, unmap);
    unreachable!("thread_exit returned")
}

/// No time limit for [`futex_wait`].
pub const FOREVER: u64 = u64::MAX;

/// Sleeps while the 32-bit word at `word` holds `expected`, until
/// [`futex_wake`] or for `timeout_ms` milliseconds. Returns 0 when woken,
/// `EAGAIN` when the word held another value, `ETIMEDOUT` after the time.
pub fn futex_wait(word: *const u32, expected: u32, timeout_ms: u64) -> i64 {
    syscall3(FUTEX_WAIT, word as u64, expected as u64, timeout_ms)
}

/// Wakes up to `count` threads of this process sleeping on `word`.
/// Returns how many it woke.
pub fn futex_wake(word: *const u32, count: u64) -> i64 {
    syscall2(FUTEX_WAKE, word as u64, count)
}

/// Removes the `mem_map` mapping that starts at `addr`.
pub fn mem_unmap(addr: u64) -> i64 {
    syscall1(MEM_UNMAP, addr)
}

/// `mem_protect` flags; 0 means readable and writable data.
pub const PROTECT_EXECUTE: u64 = 1 << 0;
pub const PROTECT_READ_ONLY: u64 = 1 << 1;
pub const PROTECT_NO_ACCESS: u64 = 1 << 2;

/// Changes the access rights of whole pages inside one `mem_map` mapping.
pub fn mem_protect(addr: u64, size: u64, flags: u64) -> i64 {
    syscall3(MEM_PROTECT, addr, size, flags)
}

pub const CAP_CLOSE: u64 = 16;
pub const CAP_DUP: u64 = 17;
pub const ENDPOINT_CREATE: u64 = 20;
pub const IPC_CALL: u64 = 21;
pub const IPC_RECV: u64 = 22;
pub const IPC_REPLY: u64 = 23;
pub const NOTIFY_CREATE: u64 = 24;
pub const NOTIFY_SIGNAL: u64 = 25;
pub const NOTIFY_WAIT: u64 = 26;
pub const MEM_CREATE: u64 = 27;
pub const MEM_MAP: u64 = 28;

pub const EPERM: i64 = -1;
pub const EBADF: i64 = -9;
pub const ENOMEM: i64 = -12;
pub const EEXIST: i64 = -17;
pub const EPIPE: i64 = -32;

pub const IRQ_BIND: u64 = 30;
pub const IRQ_ACK: u64 = 31;
pub const PORT_IN: u64 = 32;
pub const PORT_OUT: u64 = 33;

pub const PROC_SPAWN: u64 = 40;
pub const PROC_WATCH: u64 = 41;
pub const PROC_STATUS: u64 = 42;
pub const PROC_PID: u64 = 43;
pub const PROC_TERMINATE: u64 = 50;
/// Claim a PCI device's legacy INTx line (see `device::irq_line`).
pub const IRQ_LINE: u64 = 51;
/// Read the kernel log ring (see `system::log_read`).
pub const LOG_READ: u64 = 52;
/// Read and write the firmware's boot entries (see `system::firmware_get`).
pub const FIRMWARE_GET: u64 = 61;
pub const FIRMWARE_SET: u64 = 62;
pub const EAGAIN: i64 = -11;

pub const CAP_MINT: u64 = 18;
pub const MEM_PHYS: u64 = 29;
pub const PORTS_NARROW: u64 = 34;
pub const ENOENT: i64 = -2;
/// The resource is in use (a sharing conflict).
pub const EBUSY: i64 = -16;
pub const ENOTDIR: i64 = -20;
pub const EISDIR: i64 = -21;
pub const EIO: i64 = -5;
pub const ENOSPC: i64 = -28;
pub const EROFS: i64 = -30;
pub const ENOTEMPTY: i64 = -39;
pub const EACCES: i64 = -13;
/// What was asked for exists, but this server cannot do it.
pub const ENOTSUP: i64 = -95;
pub const ENAMETOOLONG: i64 = -36;
/// A budget or quota is used up.
pub const EDQUOT: i64 = -122;
/// No such device (for example no disk attached).
pub const ENODEV: i64 = -19;
pub const MSI_ALLOC: u64 = 35;
pub const MSI_INFO: u64 = 36;
pub const MEM_DEVICE: u64 = 37;
pub const NOTIFY_TIMER: u64 = 38;
pub const NOTIFY_BIND: u64 = 39;
pub const MEM_REFS: u64 = 58;

// 44 is unused (`mem_unmap` is call 14).
pub const SYS_INFO: u64 = 45;
pub const PROC_LIST: u64 = 46;
pub const PROC_KILL: u64 = 47;
pub const PROC_PRIORITY: u64 = 48;
pub const POWER: u64 = 49;
pub const POWER_BUTTON: u64 = 57;
pub const SYS_PERF: u64 = 60;
/// No such process.
pub const ESRCH: i64 = -3;
