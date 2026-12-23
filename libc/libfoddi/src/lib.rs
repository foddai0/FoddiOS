//! libfoddi: the FoddiOS system library for user programs.
//!
//! It provides the program entry point, the raw system call interface and
//! small helpers on top of it. The system call ABI is documented in
//! `docs/abi/syscalls.md`.

#![no_std]

/// The FoddiOS version (semantic versioning; the `VERSION` file at the top
/// of the repository, checked by `make lint`).
pub const VERSION: &str = "1.2.0-dev";

pub mod apps;
pub mod audio;
pub mod auth;
pub mod backup;
pub mod claude;
pub mod consent;
pub mod containers;
pub mod device;
pub mod display;
pub mod fs;
pub mod gpu;
pub mod health;
pub mod heap;
pub mod home;
pub mod ipc;
pub mod llm;
pub mod music;
pub mod net;
pub mod openfiles;
pub mod optimize;
pub mod process;
pub mod remote;
pub mod screens;
pub mod security;
pub mod sharing;
pub mod shell;
pub mod storage;
pub mod supervisor;
pub mod syscall;
pub mod system;
pub mod timesvc;
pub mod update;
pub mod vm;
pub mod vmsvc;
pub mod voice;
pub mod volumes;
pub mod wifi;
pub mod winobj;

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

/// Collects formatted text and writes it with as few system calls as
/// possible, so lines from different processes do not interleave.
pub struct LineOut {
    buf: [u8; 256],
    len: usize,
}

impl LineOut {
    pub const fn new() -> LineOut {
        LineOut { buf: [0; 256], len: 0 }
    }

    pub fn flush(&mut self) {
        if self.len > 0 {
            syscall::debug_write(&self.buf[..self.len]);
            self.len = 0;
        }
    }
}

impl Default for LineOut {
    fn default() -> LineOut {
        LineOut::new()
    }
}

impl fmt::Write for LineOut {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for chunk in s.as_bytes().chunks(self.buf.len()) {
            if self.len + chunk.len() > self.buf.len() {
                self.flush();
            }
            self.buf[self.len..self.len + chunk.len()].copy_from_slice(chunk);
            self.len += chunk.len();
        }
        Ok(())
    }
}

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {{
        use core::fmt::Write;
        let mut out = $crate::LineOut::new();
        let _ = write!(out, $($arg)*);
        out.flush();
    }};
}

#[macro_export]
macro_rules! println {
    () => { $crate::print!("\n") };
    ($($arg:tt)*) => {{
        use core::fmt::Write;
        let mut out = $crate::LineOut::new();
        let _ = writeln!(out, $($arg)*);
        out.flush();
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
