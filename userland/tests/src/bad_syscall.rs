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
    // A kernel address as GS base (non-canonical ones would fault wrmsr).
    let r4 = syscall::set_gs_base(0xffff_8000_0000_0000);
    // Unknown mem_map flags.
    let mem = libfoddi::ipc::mem_create(4096).unwrap_or(0);
    let r5 = syscall::syscall3(syscall::MEM_MAP, mem as u64, 0x6000_0000, 1 << 7);
    // A kernel address as fault handler.
    let r6 = syscall::set_fault_handler(0xffff_8000_0000_0000);
    // The last page of the lower half must stay unmapped (a `syscall`
    // instruction at its end would return to a non-canonical address).
    let r7 = syscall::syscall3(syscall::MEM_MAP, mem as u64, 0x7fff_ffff_f000, 0);
    // Unmapping something that is not mapped.
    let r8 = syscall::syscall1(syscall::MEM_UNMAP, 0x6000_0000);
    let ok = r7 == syscall::EINVAL
        && r8 == syscall::EINVAL
        && r1 == syscall::EFAULT
        && r2 == syscall::EFAULT
        && r3 == syscall::ENOSYS
        && r4 == syscall::EINVAL
        && r5 == syscall::EINVAL
        && r6 == syscall::EINVAL;
    libfoddi::println!(
        "bad-syscall: results {r1} {r2} {r3} {r4} {r5} {r6} {r7} {r8} -> {}",
        if ok { "rejected as expected" } else { "WRONG" }
    );
    if ok { 0 } else { 1 }
}
