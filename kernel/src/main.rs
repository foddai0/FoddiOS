//! FoddiOS microkernel — milestone M0 skeleton.
//!
//! At this stage the kernel only proves that the whole toolchain works:
//! Limine loads it, it prints a line on the first serial port (COM1) and
//! then halts. Milestone M1 replaces this with a structured kernel
//! (serial driver, framebuffer console, panic handler).

#![no_std]
#![no_main]

use core::arch::asm;
use core::panic::PanicInfo;

/// Limine boot protocol markers and base revision.
///
/// The bootloader scans the `.limine_requests*` sections for these magic
/// values. We ask for base revision 6, the latest one documented by the
/// Limine version we ship (see `tools/limine.sh`).
mod limine {
    #[used]
    #[unsafe(link_section = ".limine_requests_start")]
    static REQUESTS_START: [u64; 4] = [
        0xf6b8f4b39de7d1ae,
        0xfab91a6940fcb9cf,
        0x785c6ed015d3e316,
        0x181e920a7852b9d9,
    ];

    #[used]
    #[unsafe(link_section = ".limine_requests")]
    pub static BASE_REVISION: [u64; 3] = [0xf9562b2d5c95a6c8, 0x6a7b384944536bdc, 6];

    #[used]
    #[unsafe(link_section = ".limine_requests_end")]
    static REQUESTS_END: [u64; 2] = [0xadc0e0531bb10d03, 0x9572709f31764c62];
}

/// I/O port of the first serial port (COM1).
const COM1: u16 = 0x3f8;

/// I/O port of QEMU's `isa-debug-exit` device, used only by `make test`.
/// On a machine without that device, writes to this port are ignored.
const QEMU_DEBUG_EXIT: u16 = 0xf4;

/// Writes one byte to an I/O port.
///
/// # Safety
/// Writing to arbitrary I/O ports can reconfigure hardware; callers must
/// only use ports they own.
unsafe fn outb(port: u16, value: u8) {
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags))
    };
}

/// Reads one byte from an I/O port.
///
/// # Safety
/// See [`outb`].
unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    unsafe {
        asm!("in al, dx", out("al") value, in("dx") port, options(nomem, nostack, preserves_flags))
    };
    value
}

/// Minimal COM1 setup: 115200 baud, 8 data bits, no parity, 1 stop bit.
fn serial_init() {
    // SAFETY: COM1 is a standard PC device owned by the kernel.
    unsafe {
        outb(COM1 + 1, 0x00); // Disable interrupts.
        outb(COM1 + 3, 0x80); // Enable DLAB to set the baud rate divisor.
        outb(COM1, 0x01); // Divisor low byte (115200 baud).
        outb(COM1 + 1, 0x00); // Divisor high byte.
        outb(COM1 + 3, 0x03); // 8N1, DLAB off.
        outb(COM1 + 2, 0xc7); // Enable and clear FIFOs.
        outb(COM1 + 4, 0x03); // DTR + RTS.
    }
}

fn serial_write(text: &str) {
    for byte in text.bytes() {
        // SAFETY: COM1 is a standard PC device owned by the kernel.
        unsafe {
            // Wait until the transmit holding register is empty.
            while inb(COM1 + 5) & 0x20 == 0 {}
            outb(COM1, byte);
        }
    }
}

/// Stops the CPU forever.
fn halt() -> ! {
    loop {
        // SAFETY: `cli; hlt` only stops this CPU.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
    }
}

/// Kernel entry point, called by Limine in 64-bit long mode.
#[unsafe(no_mangle)]
extern "C" fn kmain() -> ! {
    serial_init();

    // The bootloader sets the last element to 0 if it supports our revision.
    // SAFETY: the bootloader may have written to this static before we ran.
    let revision = unsafe { core::ptr::read_volatile(&limine::BASE_REVISION[2]) };
    if revision != 0 {
        serial_write("FoddiOS: unsupported Limine base revision\n");
        halt();
    }

    serial_write("FoddiOS M0: kernel reached, toolchain OK\n");

    // Tell QEMU (when running `make test`) that the boot succeeded.
    // SAFETY: harmless on machines without the debug-exit device.
    unsafe { outb(QEMU_DEBUG_EXIT, 0x10) };

    halt();
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    serial_write("FoddiOS: kernel panic\n");
    halt();
}
