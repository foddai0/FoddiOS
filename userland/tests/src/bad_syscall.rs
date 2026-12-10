//! Passes invalid arguments to system calls: the kernel must refuse them.

#![no_std]
#![no_main]

use libfoddi::syscall;

libfoddi::entry!(main);

fn main() -> i32 {
    // A kernel address as buffer: must be rejected with EFAULT.
    let r1 = syscall::syscall2(syscall::DEBUG_WRITE, 0xffff_ffff_8000_0000, 16);
    // An unmapped user address.
    let r2 = syscall::syscall2(syscall::DEBUG_WRITE, 0x7000_0000, 16);
    // An unknown system call number.
    let r3 = syscall::syscall0(9999);
    let ok = r1 == syscall::EFAULT && r2 == syscall::EFAULT && r3 == syscall::ENOSYS;
    libfoddi::println!(
        "bad-syscall: results {r1} {r2} {r3} -> {}",
        if ok { "rejected as expected" } else { "WRONG" }
    );
    if ok { 0 } else { 1 }
}
