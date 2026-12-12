//! Test program that never ends by itself: with start argument 0 it uses
//! the processor without pause, with 1 it waits on a notification nobody
//! signals. `sys-check` and the kernel self tests end it with `proc_kill`.

#![no_std]
#![no_main]

libfoddi::entry!(main);

fn main() -> i32 {
    if libfoddi::start_args()[0] == 1 {
        let n = libfoddi::ipc::notify_create().unwrap_or(0);
        loop {
            let _ = libfoddi::ipc::notify_wait(n);
        }
    }
    let mut x = 0u64;
    loop {
        x = core::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1));
    }
}
