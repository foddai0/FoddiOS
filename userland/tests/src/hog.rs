//! Takes memory until the kernel says no. The kernel keeps a reserve for
//! itself, so this must end with "out of memory" for the program and never
//! with a kernel panic; the memory comes back when the program exits.

#![no_std]
#![no_main]

use libfoddi::{ipc, println, syscall};

libfoddi::entry!(main);

fn main() -> i32 {
    let mut taken = 0u64;
    loop {
        match ipc::mem_create(16 << 20) {
            Ok(_) => taken += 16,
            Err(e) => {
                let ok = e == syscall::ENOMEM && taken >= 64;
                println!(
                    "hog: took {taken} MiB, then error {e} -> {}",
                    if ok { "refused as expected" } else { "WRONG" }
                );
                return if ok { 0 } else { 1 };
            }
        }
    }
}
