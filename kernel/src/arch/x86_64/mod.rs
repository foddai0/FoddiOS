//! x86_64 support code.

pub mod port;

use core::arch::asm;

/// Disables interrupts and stops this CPU forever.
pub fn halt_forever() -> ! {
    loop {
        // SAFETY: `cli; hlt` only stops the current CPU; it touches no memory.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
    }
}
