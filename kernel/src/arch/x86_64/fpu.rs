//! x87/SSE state: enabled at boot and saved per thread.
//!
//! The kernel and the native user programs are built without SSE, but the
//! Windows subsystem runs programs compiled for any x86-64 CPU, which use
//! SSE2 freely. Each thread therefore keeps a 512-byte FXSAVE area that the
//! scheduler saves and restores on every switch (eagerly: simple, and the
//! kernel itself never touches these registers).

use alloc::boxed::Box;
use core::arch::asm;

/// The FXSAVE/FXRSTOR memory image.
#[repr(C, align(16))]
pub struct FpuState([u8; 512]);

impl FpuState {
    /// The state a new thread starts with: all registers zero, x87 control
    /// word 0x037f (all exceptions masked, extended precision) and MXCSR
    /// 0x1f80 (all SIMD exceptions masked, round to nearest).
    pub fn new() -> Box<FpuState> {
        let mut s = Box::new(FpuState([0; 512]));
        s.0[0..2].copy_from_slice(&0x037fu16.to_le_bytes());
        s.0[24..28].copy_from_slice(&0x1f80u32.to_le_bytes());
        s
    }

    /// Saves the current registers here.
    pub fn save(&mut self) {
        // SAFETY: the area is 512 bytes and 16-byte aligned, as FXSAVE needs;
        // `init` enabled the instruction.
        unsafe { asm!("fxsave64 [{}]", in(reg) self.0.as_mut_ptr(), options(nostack)) };
    }

    /// Loads the registers from here.
    pub fn restore(&self) {
        // SAFETY: as for `save`; the area holds a valid image (from `new` or
        // a previous `save`), so FXRSTOR cannot fault on reserved MXCSR bits.
        unsafe { asm!("fxrstor64 [{}]", in(reg) self.0.as_ptr(), options(nostack)) };
    }
}

/// Enables SSE: CR0.EM off, CR0.MP on, CR4.OSFXSR and CR4.OSXMMEXCPT on.
pub fn init() {
    // SAFETY: setting these bits only enables instructions; every x86-64 CPU
    // has SSE2 and FXSAVE.
    unsafe {
        let mut cr0: u64;
        asm!("mov {}, cr0", out(reg) cr0, options(nomem, nostack));
        cr0 = (cr0 & !(1 << 2)) | (1 << 1);
        asm!("mov cr0, {}", in(reg) cr0, options(nomem, nostack));
        let mut cr4: u64;
        asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack));
        cr4 |= (1 << 9) | (1 << 10);
        asm!("mov cr4, {}", in(reg) cr4, options(nomem, nostack));
        asm!("fninit", options(nomem, nostack));
    }
}
