//! Leaks memory on purpose for the health test (A2): maps 1 MiB more every
//! half second up to 40 MiB, then waits, so `healthd` must see its memory
//! only grow and report an incident.

#![no_std]
#![no_main]

use libfoddi::{ipc, println, syscall};

libfoddi::entry!(main);

const BASE: u64 = 0x4000_0000;
const STEP: u64 = 1 << 20;

fn main() -> i32 {
    println!("leak: taking 1 MiB every 500 ms");
    for i in 0..40u64 {
        let Ok(mem) = ipc::mem_create(STEP) else { break };
        let addr = BASE + i * STEP;
        if ipc::mem_map(mem, addr).is_err() {
            break;
        }
        // Touch every page so the memory is really in use.
        for page in 0..STEP / 4096 {
            // SAFETY: the page was just mapped writable at this address.
            unsafe { ((addr + page * 4096) as *mut u8).write_volatile(1) };
        }
        syscall::sleep_ms(500);
    }
    println!("leak: holding 40 MiB");
    loop {
        syscall::sleep_ms(60_000);
    }
}
