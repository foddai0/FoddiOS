//! libfoddi: the FoddiOS system library for user programs.
//!
//! It provides the program entry point, the raw system call interface and
//! small helpers on top of it. The system call ABI is documented in
//! `docs/abi/syscalls.md`.

#![no_std]

pub mod ipc;
pub mod syscall;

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
        pub extern "C" fn _start() -> ! {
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
