//! Tries to read kernel memory: user pages must not expose the kernel half.

#![no_std]
#![no_main]

libfoddi::entry!(main);

fn main() -> i32 {
    libfoddi::println!("peek-kernel: trying to read the kernel image");
    // SAFETY: deliberately invalid; the kernel must kill the process.
    let value = unsafe { core::ptr::read_volatile(0xffff_ffff_8000_0000 as *const u64) };
    libfoddi::println!("peek-kernel: read {value:#x}, isolation is BROKEN");
    1
}
