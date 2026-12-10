//! `init`: the first user program. For now it only proves that userspace
//! works; from M8 it will start and supervise the system servers.

#![no_std]
#![no_main]

use libfoddi::{println, syscall};

libfoddi::entry!(main);

fn main() -> i32 {
    let pid = syscall::getpid();
    println!("Hello from userspace! I am init, pid {pid}.");
    for i in 1..=3 {
        syscall::sleep_ms(100);
        println!(
            "init: still alive after {} ms (tick {i})",
            syscall::uptime_ms()
        );
    }
    println!("init: exiting with code 0");
    0
}
