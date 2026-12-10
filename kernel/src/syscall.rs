//! System call dispatcher. The ABI is documented in `docs/abi/syscalls.md`.
//!
//! This is a temporary, minimal interface for M5. With IPC (M6) most
//! services move to messages and the system call set becomes the
//! microkernel's IPC and capability primitives.

use crate::arch::interrupts;
use crate::arch::syscall::SyscallFrame;
use crate::mm::paging::{self, Flags};
use crate::proc::elf::USER_END;
use crate::sched;
use alloc::vec::Vec;

pub const DEBUG_WRITE: u64 = 0;
pub const EXIT: u64 = 1;
pub const YIELD: u64 = 2;
pub const SLEEP_MS: u64 = 3;
pub const GETPID: u64 = 4;
pub const UPTIME_MS: u64 = 5;

/// Error codes, returned as negative numbers in `rax`.
pub const EFAULT: i64 = -14;
pub const EINVAL: i64 = -22;
pub const ENOSYS: i64 = -38;

/// Largest buffer accepted by `debug_write`.
const MAX_DEBUG_WRITE: u64 = 4096;

/// Copies `len` bytes from user memory at `ptr`, checking that every page is
/// mapped and user-accessible in the current address space.
fn copy_from_user(ptr: u64, len: u64) -> Result<Vec<u8>, i64> {
    let end = ptr.checked_add(len).ok_or(EFAULT)?;
    if end > USER_END {
        return Err(EFAULT);
    }
    let root = sched::current_root();
    let mut page = crate::mm::align_down(ptr, crate::mm::PAGE_SIZE);
    while page < end {
        match paging::translate_in(root, page) {
            Some((_, flags)) if flags.contains(Flags::USER) => {}
            _ => return Err(EFAULT),
        }
        page += crate::mm::PAGE_SIZE;
    }
    let mut buffer = Vec::with_capacity(len as usize);
    // SAFETY: every page of the range is mapped and user-accessible in the
    // active address space; processes are single-threaded, so nothing can
    // unmap them while we copy.
    unsafe {
        core::ptr::copy_nonoverlapping(ptr as *const u8, buffer.as_mut_ptr(), len as usize);
        buffer.set_len(len as usize);
    }
    Ok(buffer)
}

/// Entry point from `syscall_entry` (interrupts disabled on entry).
pub extern "C" fn dispatch(frame: &mut SyscallFrame) {
    interrupts::enable();
    let result = handle(frame.rax, frame.rdi, frame.rsi);
    frame.rax = result as u64;
}

fn handle(number: u64, a0: u64, a1: u64) -> i64 {
    match number {
        DEBUG_WRITE => {
            if a1 > MAX_DEBUG_WRITE {
                return EINVAL;
            }
            match copy_from_user(a0, a1) {
                Ok(bytes) => {
                    crate::kprint!("{}", alloc::string::String::from_utf8_lossy(&bytes));
                    a1 as i64
                }
                Err(e) => e,
            }
        }
        EXIT => {
            let pid = sched::current_pid().unwrap_or(0);
            crate::serial_println!("[kernel] process {pid} exited with code {}", a0 as i32);
            sched::exit();
        }
        YIELD => {
            sched::yield_now();
            0
        }
        SLEEP_MS => {
            sched::sleep_ms(a0.min(24 * 3600 * 1000));
            0
        }
        GETPID => sched::current_pid().unwrap_or(0) as i64,
        UPTIME_MS => (interrupts::ticks() * 1000 / interrupts::TICK_HZ as u64) as i64,
        _ => ENOSYS,
    }
}
