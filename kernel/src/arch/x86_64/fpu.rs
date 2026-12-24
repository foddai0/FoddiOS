//! x87/SSE/AVX state: enabled at boot and saved per thread.
//!
//! The kernel and the native user programs are built without SSE, but the
//! Windows subsystem runs programs compiled for any x86-64 CPU, which use
//! SSE2 freely, and the local model engine has SSE and AVX2 loops in
//! assembly. Each thread therefore keeps a save area that the scheduler
//! saves and restores on every switch (eagerly: simple, and the kernel
//! itself never touches these registers).
//!
//! With XSAVE and AVX in the processor the area also holds the upper
//! halves of the YMM registers and XCR0 lets programs use them; otherwise
//! FXSAVE is used and AVX stays off, so a program that checks (CPUID
//! OSXSAVE, then XGETBV) sees that it has to do without. Larger states
//! (AVX-512, AMX) stay off. (Intel SDM vol. 1, chapter 13; AMD64 APM vol.
//! 2, 11.5.)
//!
//! Two processor faults leak register contents between programs through
//! AVX instructions, so [`init`] looks for them before turning AVX on:
//!
//! - Gather Data Sampling (Intel INTEL-SA-00828, CVE-2022-40982): on the
//!   affected models AVX is turned on only when the microcode reports the
//!   fix or that the model is not affected.
//! - Zenbleed (AMD-SB-7008, CVE-2023-20593): on Zen 2 the workaround bit
//!   of DE_CFG is set, whatever the microcode.

use super::cpu::{cpuid, in_virtual_machine};
use alloc::boxed::Box;
use core::arch::asm;
use core::sync::atomic::{AtomicU8, Ordering};

/// x87, SSE and AVX (the three low bits of XCR0).
const COMPONENTS: u32 = 0b111;
/// Legacy area, header and the upper YMM halves, in the standard format.
const AREA: usize = 512 + 64 + 256;

/// What the processor offers and [`init`] turned on.
static MODE: AtomicU8 = AtomicU8::new(MODE_FXSAVE);
const MODE_FXSAVE: u8 = 0;
const MODE_XSAVE: u8 = 1;
/// The processor has AVX, but a fault without its fix keeps it off.
const MODE_AVX_UNSAFE: u8 = 2;

/// The FXSAVE or XSAVE memory image.
#[repr(C, align(64))]
pub struct FpuState([u8; AREA]);

impl FpuState {
    /// The state a new thread starts with: all registers zero, x87 control
    /// word 0x037f (all exceptions masked, extended precision) and MXCSR
    /// 0x1f80 (all SIMD exceptions masked, round to nearest). As an XSAVE
    /// image its header is zero, which means the same initial values for
    /// every component (MXCSR is read from the image).
    pub fn new() -> Box<FpuState> {
        let mut s = Box::new(FpuState([0; AREA]));
        s.0[0..2].copy_from_slice(&0x037fu16.to_le_bytes());
        s.0[24..28].copy_from_slice(&0x1f80u32.to_le_bytes());
        s
    }

    /// Saves the current registers here.
    pub fn save(&mut self) {
        let area = self.0.as_mut_ptr();
        // SAFETY: the area is 64-byte aligned and large enough for the
        // three components (`init` checked their size and place before
        // choosing XSAVE), or for FXSAVE's 512 bytes; `init` enabled the
        // instruction used. XSAVE leaves the header's reserved bytes zero.
        unsafe {
            if MODE.load(Ordering::Relaxed) == MODE_XSAVE {
                asm!("xsave64 [{}]", in(reg) area, in("eax") COMPONENTS, in("edx") 0, options(nostack));
            } else {
                asm!("fxsave64 [{}]", in(reg) area, options(nostack));
            }
        }
    }

    /// Loads the registers from here.
    pub fn restore(&self) {
        let area = self.0.as_ptr();
        // SAFETY: as for `save`; the area holds a valid image (from `new`
        // or a previous `save`), so the restore cannot fault on reserved
        // MXCSR or header bits.
        unsafe {
            if MODE.load(Ordering::Relaxed) == MODE_XSAVE {
                asm!("xrstor64 [{}]", in(reg) area, in("eax") COMPONENTS, in("edx") 0, options(nostack));
            } else {
                asm!("fxrstor64 [{}]", in(reg) area, options(nostack));
            }
        }
    }
}

/// What programs may use, for the boot log.
pub fn describe() -> &'static str {
    match MODE.load(Ordering::Relaxed) {
        MODE_XSAVE => "x87, SSE and AVX",
        MODE_AVX_UNSAFE => "x87 and SSE (AVX off: this processor needs a microcode update for it)",
        _ => "x87 and SSE",
    }
}

/// Family and model, with the extended fields.
fn family_model() -> (u32, u32) {
    let a = cpuid(1, 0).0;
    let family = (a >> 8) & 0xf;
    let model = (a >> 4) & 0xf | (a >> 12) & 0xf0;
    (if family == 0xf { family + ((a >> 20) & 0xff) } else { family }, model)
}

/// True when Gather Data Sampling would leak registers (INTEL-SA-00828,
/// <https://downfall.page>: Intel's 6th to 11th generation, Skylake to
/// Rocket Lake) and IA32_ARCH_CAPABILITIES reports neither the microcode's
/// fix (GDS_CTRL, bit 25; on by default) nor GDS_NO (26). Those generations
/// are told by their instructions, from Intel's manual: CLFLUSHOPT came
/// with the first of them, SERIALIZE with the one after the last.
fn gather_leaks() -> bool {
    if super::cpu::vendor() != *b"GenuineIntel" || cpuid(0, 0).0 < 7 {
        return false;
    }
    let features = cpuid(7, 0);
    if features.1 & (1 << 23) == 0 || features.3 & (1 << 14) != 0 {
        return false;
    }
    // CPUID.7:EDX bit 29: the MSR exists.
    if features.3 & (1 << 29) == 0 {
        return true;
    }
    let lo: u32;
    // SAFETY: CPUID reports IA32_ARCH_CAPABILITIES (0x10a); reading it has
    // no effect.
    unsafe {
        asm!("rdmsr", in("ecx") 0x10au32, out("eax") lo, out("edx") _, options(nomem, nostack));
    }
    lo & (1 << 25 | 1 << 26) == 0
}

/// Zen 2 on the bare machine: sets the bit of DE_CFG (0xc0011029, bit 9)
/// that stops Zenbleed (AMD-SB-7008; the bit is in the discoverer's public
/// write-up, <https://lock.cmpxchg8b.com/zenbleed.html>). In family 17h the
/// models from 30h up are Zen 2, the ones below Zen and Zen+. In a virtual
/// machine this is the host's job.
fn stop_zenbleed() {
    let (family, model) = family_model();
    let zen2 = super::cpu::vendor() == *b"AuthenticAMD" && family == 0x17 && model >= 0x30;
    if !zen2 || in_virtual_machine() {
        return;
    }
    // SAFETY: DE_CFG exists on every Zen 2 processor; bit 9 only turns off
    // the optimization that leaks registers.
    unsafe {
        let (lo, hi): (u32, u32);
        asm!("rdmsr", in("ecx") 0xc001_1029u32, out("eax") lo, out("edx") hi, options(nomem, nostack));
        asm!("wrmsr", in("ecx") 0xc001_1029u32, in("eax") lo | 1 << 9, in("edx") hi, options(nomem, nostack));
    }
}

/// Sets up an application processor (ADR-0141) as [`init`] set up the
/// bootstrap one: SSE always, the wide registers only if the bootstrap
/// processor chose them, so every thread finds the same registers on
/// every CPU.
pub fn init_ap() {
    // SAFETY: as in `init`: these bits only enable instructions.
    unsafe {
        let mut cr0: u64;
        asm!("mov {}, cr0", out(reg) cr0, options(nomem, nostack));
        cr0 = (cr0 & !(1 << 2)) | (1 << 1);
        asm!("mov cr0, {}", in(reg) cr0, options(nomem, nostack));
        let mut cr4: u64;
        asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack));
        cr4 = (cr4 | (1 << 9) | (1 << 10)) & !(1 << 18);
        asm!("mov cr4, {}", in(reg) cr4, options(nomem, nostack));
        asm!("fninit", options(nomem, nostack));
    }
    if MODE.load(Ordering::Relaxed) != MODE_XSAVE {
        return;
    }
    stop_zenbleed();
    // SAFETY: the bootstrap processor found XSAVE and the three components;
    // the processors of one machine are of one model.
    unsafe {
        let mut cr4: u64;
        asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack));
        cr4 |= 1 << 18;
        asm!("mov cr4, {}", in(reg) cr4, options(nomem, nostack));
        asm!("xsetbv", in("ecx") 0, in("eax") COMPONENTS, in("edx") 0, options(nomem, nostack));
    }
}

/// Enables SSE (CR0.EM off, CR0.MP on, CR4.OSFXSR and CR4.OSXMMEXCPT on)
/// and, where it is there and safe, AVX (CR4.OSXSAVE and XCR0).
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
        // OSXSAVE off: the firmware may have left it on, and programs
        // would then believe that the wide registers are kept.
        cr4 = (cr4 | (1 << 9) | (1 << 10)) & !(1 << 18);
        asm!("mov cr4, {}", in(reg) cr4, options(nomem, nostack));
        asm!("fninit", options(nomem, nostack));
    }
    let c = cpuid(1, 0).2;
    // XSAVE (bit 26) and AVX (bit 28); leaf 13, subleaf 2: size and place
    // of the upper YMM halves.
    let avx = c & (1 << 26) != 0 && c & (1 << 28) != 0 && cpuid(0, 0).0 >= 0xd && {
        let (size, offset, _, _) = cpuid(0xd, 2);
        size == 256 && offset == 576 && cpuid(0xd, 0).0 & COMPONENTS == COMPONENTS
    };
    if !avx {
        return;
    }
    if gather_leaks() {
        MODE.store(MODE_AVX_UNSAFE, Ordering::Relaxed);
        return;
    }
    stop_zenbleed();
    // SAFETY: CPUID reports XSAVE and the three components, so CR4.OSXSAVE
    // can be set and XCR0 takes this value.
    unsafe {
        let mut cr4: u64;
        asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack));
        cr4 |= 1 << 18;
        asm!("mov cr4, {}", in(reg) cr4, options(nomem, nostack));
        asm!("xsetbv", in("ecx") 0, in("eax") COMPONENTS, in("edx") 0, options(nomem, nostack));
    }
    MODE.store(MODE_XSAVE, Ordering::Relaxed);
}
