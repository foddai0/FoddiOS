//! Kernel output: everything printed goes to the serial port and, when
//! available, to the framebuffer console.

use core::fmt::{self, Write};

#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    let _ = crate::serial::SERIAL.lock().write_fmt(args);
    crate::console::with(|c| {
        let _ = c.write_fmt(args);
    });
}

/// Prints to the serial port only (for verbose diagnostics).
#[doc(hidden)]
pub fn _serial_print(args: fmt::Arguments) {
    let _ = crate::serial::SERIAL.lock().write_fmt(args);
}

#[macro_export]
macro_rules! kprint {
    ($($arg:tt)*) => { $crate::log::_print(format_args!($($arg)*)) };
}

#[macro_export]
macro_rules! kprintln {
    () => { $crate::kprint!("\n") };
    ($($arg:tt)*) => { $crate::log::_print(format_args!("{}\n", format_args!($($arg)*))) };
}

#[macro_export]
macro_rules! serial_println {
    ($($arg:tt)*) => { $crate::log::_serial_print(format_args!("{}\n", format_args!($($arg)*))) };
}

/// Prints `[ ok ] message` with a green tag on the console.
pub fn ok(args: fmt::Arguments) {
    tagged("  ok  ", crate::console::Rgb::GREEN, args);
}

pub fn warn(args: fmt::Arguments) {
    tagged(" warn ", crate::console::Rgb::YELLOW, args);
}

fn tagged(tag: &str, color: crate::console::Rgb, args: fmt::Arguments) {
    crate::kprint!("[");
    crate::console::with(|c| c.set_fg(color));
    crate::kprint!("{tag}");
    crate::console::with(|c| c.set_fg(crate::console::Rgb::WHITE));
    crate::kprintln!("] {args}");
}
