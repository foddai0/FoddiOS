//! Driver for the 16550 UART on COM1, the kernel's debug output.
//!
//! In the microkernel design this is the only "driver" that stays inside
//! the kernel, and only for debugging and panics.

use crate::arch::port::{inb, outb};
use crate::sync::SpinLock;
use core::fmt;

const COM1: u16 = 0x3f8;

/// Size of the log ring: the last 64 KiB written to the serial port.
pub const RING_SIZE: usize = 64 * 1024;

pub struct Serial {
    base: u16,
    /// Everything written to the port, kept for `eventd` (ADR-0032).
    ring: [u8; RING_SIZE],
    /// Bytes written since boot; byte `n` is at `ring[n % RING_SIZE]`
    /// while `n + RING_SIZE > written`.
    written: u64,
}

impl Serial {
    const fn new(base: u16) -> Self {
        Self { base, ring: [0; RING_SIZE], written: 0 }
    }

    /// Copies log bytes starting at position `from` (or at the oldest
    /// byte still kept, if `from` is older) into `out`. Returns the
    /// position of the first byte copied and the number of bytes.
    pub fn read_log(&self, from: u64, out: &mut [u8]) -> (u64, usize) {
        let oldest = self.written.saturating_sub(RING_SIZE as u64);
        let start = from.clamp(oldest, self.written);
        let n = ((self.written - start) as usize).min(out.len());
        for (i, b) in out[..n].iter_mut().enumerate() {
            *b = self.ring[((start + i as u64) % RING_SIZE as u64) as usize];
        }
        (start, n)
    }

    fn keep(&mut self, byte: u8) {
        self.ring[(self.written % RING_SIZE as u64) as usize] = byte;
        self.written += 1;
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
            self.keep(byte);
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
