//! `linux-rt`: just enough to write static x86-64 Linux programs in Rust
//! without a C library, for the container host (ADR-0056): the system
//! calls they use (from the Linux system call table and man pages), a
//! memory allocator over `mmap`, the start-up code that finds the
//! arguments and the environment on the initial stack, and printing.

#![no_std]

extern crate alloc;

pub mod sys;

use alloc::string::String;
use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::fmt;

/// Allocations of at least this size get their own mapping; smaller ones
/// come from 1 MiB arenas that are never given back (these programs are
/// short-lived and allocate little that is small).
const BIG: usize = 4096;
const ARENA: usize = 1 << 20;

pub struct Allocator;

struct Arena {
    next: usize,
    end: usize,
}

static mut ARENA_STATE: Arena = Arena { next: 0, end: 0 };

fn pages(size: usize) -> usize {
    size.div_ceil(4096) * 4096
}

// SAFETY: the programs using this allocator have one thread (the agent
// forks with `clone` but each process has its own copy of the state), so
// the arena state is never touched concurrently; big blocks come from
// `mmap`, which hands out fresh zeroed pages aligned to 4 KiB.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.size() >= BIG || layout.align() > 4096 {
            return sys::mmap_anon(pages(layout.size().max(layout.align())))
                .unwrap_or(core::ptr::null_mut());
        }
        // SAFETY: single-threaded, see above.
        let a = unsafe { &mut *core::ptr::addr_of_mut!(ARENA_STATE) };
        let mut at = a.next.next_multiple_of(layout.align());
        if a.next == 0 || at + layout.size() > a.end {
            let Ok(p) = sys::mmap_anon(ARENA) else { return core::ptr::null_mut() };
            a.next = p as usize;
            a.end = a.next + ARENA;
            at = a.next.next_multiple_of(layout.align());
        }
        a.next = at + layout.size();
        at as *mut u8
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if layout.size() >= BIG || layout.align() > 4096 {
            sys::munmap(ptr, pages(layout.size().max(layout.align())));
        }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if layout.size() >= BIG && new_size >= BIG && layout.align() <= 4096 {
            return sys::mremap(ptr, pages(layout.size()), pages(new_size))
                .unwrap_or(core::ptr::null_mut());
        }
        // SAFETY: the layout is the caller's, with the new size.
        let new =
            unsafe { self.alloc(Layout::from_size_align_unchecked(new_size, layout.align())) };
        if !new.is_null() {
            // SAFETY: both blocks are valid for the smaller of the sizes and
            // do not overlap (the new one is fresh).
            unsafe {
                core::ptr::copy_nonoverlapping(ptr, new, layout.size().min(new_size));
                self.dealloc(ptr, layout);
            }
        }
        new
    }
}

/// Writes all of `data` to `fd`.
pub fn write_all(fd: i32, mut data: &[u8]) -> sys::Result<()> {
    while !data.is_empty() {
        match sys::write(fd, data) {
            Ok(0) => return Err(5),
            Ok(n) => data = &data[n..],
            Err(sys::EINTR) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Writes to a file descriptor, all of it.
pub struct Fd(pub i32);

impl fmt::Write for Fd {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let mut b = s.as_bytes();
        while !b.is_empty() {
            match sys::write(self.0, b) {
                Ok(0) | Err(_) => return Err(fmt::Error),
                Ok(n) => b = &b[n..],
            }
        }
        Ok(())
    }
}

#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => {{
        use core::fmt::Write as _;
        let _ = writeln!($crate::Fd(1), $($arg)*);
    }};
}

/// The program's arguments and environment, from the initial stack.
pub struct Start {
    pub args: Vec<String>,
    pub env: Vec<String>,
}

/// Reads `argc`, `argv` and `envp` from the stack the kernel set up
/// (System V x86-64 ABI, "Process Initialization").
///
/// # Safety
/// `sp` must be the stack pointer at the program's entry point.
pub unsafe fn start_from(sp: *const usize) -> Start {
    // SAFETY: the caller passes the entry stack: argc, then argc pointers
    // and a null, then the environment pointers and a null, all valid
    // NUL-terminated strings.
    unsafe {
        let argc = *sp;
        let argv = sp.add(1) as *const *const u8;
        let mut args = Vec::new();
        for i in 0..argc {
            args.push(cstr(*argv.add(i)));
        }
        let mut envp = argv.add(argc + 1);
        let mut env = Vec::new();
        while !(*envp).is_null() {
            env.push(cstr(*envp));
            envp = envp.add(1);
        }
        Start { args, env }
    }
}

/// # Safety
/// `p` must point to a NUL-terminated string.
unsafe fn cstr(p: *const u8) -> String {
    let mut n = 0;
    // SAFETY: the string ends with a NUL (caller's promise).
    unsafe {
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf8_lossy(core::slice::from_raw_parts(p, n)).into_owned()
    }
}

/// The entry point: `linux_rt::entry!(main)` with `fn main(Start) -> i32`.
#[macro_export]
macro_rules! entry {
    ($main:path) => {
        #[global_allocator]
        static ALLOCATOR: $crate::Allocator = $crate::Allocator;

        core::arch::global_asm!(
            ".globl _start",
            "_start:",
            "mov rdi, rsp",
            "and rsp, -16",
            "call {rust_start}",
            "ud2",
            rust_start = sym rust_start,
        );

        extern "C" fn rust_start(sp: *const usize) -> ! {
            // SAFETY: `_start` passes the stack pointer the kernel gave it.
            let start = unsafe { $crate::start_from(sp) };
            let code = $main(start);
            $crate::sys::exit(code)
        }

        #[panic_handler]
        fn panic(info: &core::panic::PanicInfo) -> ! {
            use core::fmt::Write as _;
            let _ = writeln!($crate::Fd(2), "panic: {info}");
            $crate::sys::exit(127)
        }
    };
}
