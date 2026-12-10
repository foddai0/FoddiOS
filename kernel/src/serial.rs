//! Driver for the 16550 UART on COM1, the kernel's debug output.
//!
//! In the microkernel design this is the only "driver" that stays inside
//! the kernel, and only for debugging and panics.

use crate::arch::port::{inb, outb};
use crate::sync::SpinLock;
use core::fmt;

const COM1: u16 = 0x3f8;

pub struct Serial {
    base: u16,
}

impl Serial {
    const fn new(base: u16) -> Self {
        Self { base }
    }

    /// Configures the port for 115200 baud, 8 data bits, no parity, 1 stop bit.
    fn init(&mut self) {
        let b = self.base;
        // SAFETY: COM1 is a standard PC device owned by the kernel.
        unsafe {
            outb(b + 1, 0x00); // Disable UART interrupts.
            outb(b + 3, 0x80); // Enable DLAB to program the divisor.
            outb(b, 0x01); // Divisor low byte: 115200 baud.
            outb(b + 1, 0x00); // Divisor high byte.
            outb(b + 3, 0x03); // 8N1, DLAB off.
            outb(b + 2, 0xc7); // Enable and clear FIFOs, 14-byte threshold.
            outb(b + 4, 0x03); // DTR + RTS.
        }
    }

    fn write_byte(&mut self, byte: u8) {
        // SAFETY: COM1 is a standard PC device owned by the kernel.
        unsafe {
            // Wait for the transmit holding register to be empty.
            while inb(self.base + 5) & 0x20 == 0 {
                core::hint::spin_loop();
            }
            outb(self.base, byte);
        }
    }
}

impl fmt::Write for Serial {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            if byte == b'\n' {
                self.write_byte(b'\r');
            }
            self.write_byte(byte);
        }
        Ok(())
    }
}

pub static SERIAL: SpinLock<Serial> = SpinLock::new(Serial::new(COM1));

pub fn init() {
    SERIAL.lock().init();
}
