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

    // The other processors stop (ADR-0141). The panicking code may hold
    // the output locks; it will never run again, so it is safe to break
    // them.
    crate::smp::stop_others();
    // SAFETY: no other code runs after this point: the other processors
    // halt in their NMI handler.
    unsafe {
        SERIAL.force_unlock();
        CONSOLE.force_unlock();
    }

    let location = info.location();
    let log_end = SERIAL.lock().written();
    let _ = writeln!(SERIAL.lock(), "\n*** KERNEL PANIC ***");
    let _ = writeln!(SERIAL.lock(), "{}", info.message());
    if let Some(loc) = location {
        let _ = writeln!(SERIAL.lock(), "at {}:{}:{}", loc.file(), loc.line(), loc.column());
    }

    // For the next start (ADR-0088).
    match location {
        Some(loc) => crate::panic_record::save(
            format_args!("{} at {}:{}", info.message(), loc.file(), loc.line()),
            log_end,
        ),
        None => crate::panic_record::save(format_args!("{}", info.message()), log_end),
    }

    crate::console::with_forced(|c| {
        c.set_colors(Rgb::WHITE, Rgb::PANIC_BG);
        c.clear();
        let _ = writeln!(c, "\n  *** KERNEL PANIC ***");
        let _ = writeln!(c, "  {}", info.message());
        if let Some(loc) = location {
            let _ = writeln!(c, "  at {}:{}:{}", loc.file(), loc.line(), loc.column());
        }
        let _ = writeln!(c, "  The system has been halted.");
        let _ = writeln!(
            c,
            "  Restart it with the reset button: the system journal then keeps this error."
        );
    });

    if crate::test_mode() {
        crate::qemu::exit(crate::qemu::ExitCode::Failure);
    }
    crate::arch::halt_forever();
}
