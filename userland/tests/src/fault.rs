//! Dereferences a null pointer: the kernel must kill this process and keep running.

#![no_std]
#![no_main]

libfoddi::entry!(main);

fn main() -> i32 {
    libfoddi::println!("fault: about to read address 0");
    // SAFETY: deliberately invalid; the kernel must kill the process.
    let value = unsafe { core::ptr::read_volatile(core::ptr::null::<u64>()) };
    libfoddi::println!("fault: read {value}, this must not happen");
    1
}
