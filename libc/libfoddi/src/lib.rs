//! libfoddi: the FoddiOS system library for user programs.
//!
//! It provides the program entry point, the raw system call interface and
//! small helpers on top of it. The system call ABI is documented in
//! `docs/abi/syscalls.md`.

#![no_std]

pub mod device;
pub mod fs;
pub mod ipc;
pub mod net;
pub mod process;
pub mod syscall;

static mut START_ARGS: [u64; 4] = [0; 4];

/// The four start arguments the kernel (or the parent) gave this program.
pub fn start_args() -> [u64; 4] {
    // SAFETY: written once by `_start` before `main` runs; single-threaded.
    unsafe { START_ARGS }
}

#[doc(hidden)]
pub fn set_start_args(args: [u64; 4]) {
    // SAFETY: called once by `_start` before anything reads it.
    unsafe { START_ARGS = args };
}

use core::fmt;

/// Writes formatted text to the kernel debug output.
pub struct DebugOut;

impl fmt::Write for DebugOut {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        syscall::debug_write(s.as_bytes());
        Ok(())
    }
}

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {{
        use core::fmt::Write;
        let _ = write!($crate::DebugOut, $($arg)*);
    }};
}

#[macro_export]
macro_rules! println {
    () => { $crate::print!("\n") };
    ($($arg:tt)*) => {{
        use core::fmt::Write;
        let _ = writeln!($crate::DebugOut, $($arg)*);
    }};
}

/// Declares the program's `main` function and sets up the entry point.
///
/// ```ignore
/// libfoddi::entry!(main);
/// fn main() -> i32 { 0 }
/// ```
#[macro_export]
macro_rules! entry {
    ($main:path) => {
        #[unsafe(no_mangle)]
        #[unsafe(link_section = ".text._start")]
        pub extern "C" fn _start(a0: u64, a1: u64, a2: u64, a3: u64) -> ! {
            $crate::set_start_args([a0, a1, a2, a3]);
            let code: i32 = $main();
            $crate::syscall::exit(code)
        }

        #[panic_handler]
        fn panic(info: &core::panic::PanicInfo) -> ! {
            $crate::println!("user panic: {}", info);
            $crate::syscall::exit(101)
        }
    };
}
