//! Driver for the 16550 UART on COM1, the kernel's debug output. With
//! `com2` on the command line the output also goes to COM2, where the
//! remote consoles of servers listen (Dell iDRAC's serial over LAN).
//!
//! In the microkernel design this is the only "driver" that stays inside
//! the kernel, and only for debugging and panics.

use crate::arch::port::{inb, outb};
use crate::sync::SpinLock;
use core::fmt;

const COM1: u16 = 0x3f8;
const COM2: u16 = 0x2f8;

/// Size of the log ring: the last 256 KiB written to the serial port, so
/// that eventd misses nothing while it waits for a slow disk at boot.
pub const RING_SIZE: usize = 256 * 1024;

pub struct Serial {
    base: u16,
    /// Everything written to the port, kept for `eventd` (ADR-0032).
    ring: [u8; RING_SIZE],
    /// Bytes written since boot; byte `n` is at `ring[n % RING_SIZE]`
    /// while `n + RING_SIZE > written`.
    written: u64,
    /// A second port that gets the same output (0: none).
    mirror: u16,
}

impl Serial {
    const fn new(base: u16) -> Self {
        Self { base, ring: [0; RING_SIZE], written: 0, mirror: 0 }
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

    /// Bytes written since boot.
    pub fn written(&self) -> u64 {
        self.written
    }

    fn keep(&mut self, byte: u8) {
        self.ring[(self.written % RING_SIZE as u64) as usize] = byte;
        self.written += 1;
    }

    /// Configures a port for 115200 baud, 8 data bits, no parity, 1 stop bit.
    fn init_port(b: u16) {
        // SAFETY: COM1 and COM2 are standard PC devices owned by the kernel.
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
        Self::put(self.base, byte);
        if self.mirror != 0 {
            Self::put(self.mirror, byte);
        }
    }

    fn put(base: u16, byte: u8) {
        // SAFETY: COM ports are standard PC devices owned by the kernel.
        unsafe {
            // Wait for the transmit holding register to be empty.
            while inb(base + 5) & 0x20 == 0 {
                core::hint::spin_loop();
            }
            outb(base, byte);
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
    Serial::init_port(COM1);
}

/// Sends the output to COM2 as well, if there is a UART there (its
/// scratch register keeps what is written to it). Returns whether it
/// does.
pub fn mirror_to_com2() -> bool {
    // SAFETY: probing the scratch register of the standard COM2 address
    // has no side effects on any other device.
    let present = unsafe {
        outb(COM2 + 7, 0x5a);
        let a = inb(COM2 + 7);
        outb(COM2 + 7, 0xa5);
        a == 0x5a && inb(COM2 + 7) == 0xa5
    };
    if present {
        Serial::init_port(COM2);
        SERIAL.lock().mirror = COM2;
    }
    present
}
