//! FoddiOS microkernel.
//!
//! Boot flow (M1): Limine loads the kernel in 64-bit long mode and jumps to
//! [`kmain`]. The kernel brings up its debug outputs (serial port and
//! framebuffer console), prints the boot banner and then either idles or,
//! when started with `selftest`, runs the in-kernel tests.

#![no_std]
#![no_main]

mod arch;
mod boot;
mod console;
mod log;
mod panic;
mod qemu;
mod selftest;
mod serial;
mod sync;

use console::Rgb;
use core::sync::atomic::{AtomicBool, Ordering};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

static TEST_MODE: AtomicBool = AtomicBool::new(false);

/// True when the kernel runs under the automated test harness.
pub fn test_mode() -> bool {
    TEST_MODE.load(Ordering::Relaxed)
}

/// Kernel entry point, called by Limine.
#[unsafe(no_mangle)]
extern "C" fn kmain() -> ! {
    serial::init();

    if !boot::base_revision_supported() {
        serial_println!("FoddiOS: the bootloader does not support Limine base revision 6");
        arch::halt_forever();
    }

    let cmdline = boot::cmdline();
    let has_flag = |flag: &str| cmdline.split_whitespace().any(|w| w == flag);
    TEST_MODE.store(
        has_flag("selftest") || has_flag("panictest"),
        Ordering::Relaxed,
    );

    let fb = console::init();
    print_banner();

    if let Some(info) = boot::BOOTLOADER_INFO.response() {
        log::ok(format_args!("Booted by {} {}", info.name(), info.version()));
    }
    match fb {
        Some((w, h)) => log::ok(format_args!("Framebuffer console {w}x{h}")),
        None => log::warn(format_args!("No usable framebuffer, serial output only")),
    }
    log::ok(format_args!("Command line: \"{cmdline}\""));

    if has_flag("panictest") {
        panic!("panic test requested on the command line");
    }
    if has_flag("selftest") {
        selftest::run_all();
    }

    kprintln!();
    kprintln!("FoddiOS M1: boot complete. Nothing else to do yet, halting.");
    arch::halt_forever();
}

fn print_banner() {
    console::with(|c| c.set_fg(Rgb::ACCENT));
    kprintln!();
    kprintln!("  FoddiOS {VERSION}");
    console::with(|c| c.set_fg(Rgb::GREY));
    kprintln!("  A microkernel operating system written from scratch");
    console::with(|c| c.set_fg(Rgb::WHITE));
    kprintln!();
}
