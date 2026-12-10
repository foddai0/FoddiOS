//! Port-mapped I/O (`in` / `out` instructions).

use core::arch::asm;

/// Writes one byte to an I/O port.
///
/// # Safety
/// Writing to an I/O port can reconfigure hardware. The caller must own the
/// device behind `port` and know the write is valid for it.
#[inline]
pub unsafe fn outb(port: u16, value: u8) {
    // SAFETY: guaranteed by the caller (see the function contract).
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags))
    };
}

/// Reads one byte from an I/O port.
///
/// # Safety
/// Reading some I/O ports has side effects. The caller must own the device
/// behind `port`.
#[inline]
pub unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: guaranteed by the caller (see the function contract).
    unsafe {
        asm!("in al, dx", out("al") value, in("dx") port, options(nomem, nostack, preserves_flags))
    };
    value
}

/// Writes a 16-bit word to an I/O port. Same contract as [`outb`].
#[inline]
pub unsafe fn outw(port: u16, value: u16) {
    // SAFETY: guaranteed by the caller.
    unsafe {
        asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack, preserves_flags))
    };
}

/// Writes a 32-bit word to an I/O port. Same contract as [`outb`].
#[inline]
pub unsafe fn outl(port: u16, value: u32) {
    // SAFETY: guaranteed by the caller.
    unsafe {
        asm!("out dx, eax", in("dx") port, in("eax") value, options(nomem, nostack, preserves_flags))
    };
}

/// Reads a 16-bit word from an I/O port. Same contract as [`inb`].
#[inline]
pub unsafe fn inw(port: u16) -> u16 {
    let value: u16;
    // SAFETY: guaranteed by the caller.
    unsafe {
        asm!("in ax, dx", out("ax") value, in("dx") port, options(nomem, nostack, preserves_flags))
    };
    value
}

/// Reads a 32-bit word from an I/O port. Same contract as [`inb`].
#[inline]
pub unsafe fn inl(port: u16) -> u32 {
    let value: u32;
    // SAFETY: guaranteed by the caller.
    unsafe {
        asm!("in eax, dx", out("eax") value, in("dx") port, options(nomem, nostack, preserves_flags))
    };
    value
}
