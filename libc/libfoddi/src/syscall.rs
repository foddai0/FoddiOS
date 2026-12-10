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

/// Generic error returned in `rax` (as a negative number).
pub const EINVAL: i64 = -22;
pub const EFAULT: i64 = -14;
pub const ENOSYS: i64 = -38;

#[inline]
pub fn syscall0(n: u64) -> i64 {
    let ret: i64;
    // SAFETY: the kernel only reads the documented registers.
    unsafe { asm!("syscall", inlateout("rax") n as i64 => ret, out("rcx") _, out("r11") _, options(nostack)) };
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
