//! Kernel panic handler.

use crate::console::{CONSOLE, Rgb};
use crate::serial::SERIAL;
use core::fmt::Write;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

static PANICKING: AtomicBool = AtomicBool::new(false);

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    // A panic inside the panic handler: give up immediately.
    if PANICKING.swap(true, Ordering::SeqCst) {
        crate::arch::halt_forever();
    }

    // The panicking code may hold the output locks; it will never run again,
    // so it is safe to break them.
    // SAFETY: no other code runs after this point (single CPU for now).
    unsafe {
        SERIAL.force_unlock();
        CONSOLE.force_unlock();
    }

    let location = info.location();
    let _ = writeln!(SERIAL.lock(), "\n*** KERNEL PANIC ***");
    let _ = writeln!(SERIAL.lock(), "{}", info.message());
    if let Some(loc) = location {
        let _ = writeln!(
            SERIAL.lock(),
            "at {}:{}:{}",
            loc.file(),
            loc.line(),
            loc.column()
        );
    }

    crate::console::with(|c| {
        c.set_colors(Rgb::WHITE, Rgb::PANIC_BG);
        c.clear();
        let _ = writeln!(c, "\n  *** KERNEL PANIC ***");
        let _ = writeln!(c, "  {}", info.message());
        if let Some(loc) = location {
            let _ = writeln!(c, "  at {}:{}:{}", loc.file(), loc.line(), loc.column());
        }
        let _ = writeln!(c, "  The system has been halted.");
    });

    if crate::test_mode() {
        crate::qemu::exit(crate::qemu::ExitCode::Failure);
    }
    crate::arch::halt_forever();
}
