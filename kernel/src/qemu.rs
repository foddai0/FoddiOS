//! Helpers for running under QEMU in automated tests.

use crate::arch::port::outb;

/// Exit codes understood by `tools/qemu-test.sh`.
/// QEMU's `isa-debug-exit` turns a written value `v` into exit status `(v << 1) | 1`.
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum ExitCode {
    /// Status 33.
    Success = 0x10,
    /// Status 35.
    Failure = 0x11,
}

/// Stops QEMU with the given exit code. On machines without the
/// `isa-debug-exit` device this does nothing and the function returns.
pub fn exit(code: ExitCode) {
    // SAFETY: port 0xf4 is free on the PC platforms we target; without the
    // QEMU debug device the write is ignored.
    unsafe { outb(0xf4, code as u8) };
}
