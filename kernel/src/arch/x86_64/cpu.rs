//! Processor identification (CPUID) and the time-stamp counter.
//! (Intel SDM vol. 2, CPUID; AMD64 APM vol. 3, appendix E.)

use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};

/// Runs CPUID for `leaf`/`subleaf` and returns (eax, ebx, ecx, edx).
pub fn cpuid(leaf: u32, subleaf: u32) -> (u32, u32, u32, u32) {
    let (a, c, d): (u32, u32, u32);
    let b: u64;
    // SAFETY: CPUID exists on every x86_64 CPU and only writes the four
    // registers. RBX is reserved by the compiler, so it is swapped by hand.
    unsafe {
        asm!(
            "xchg {tmp:r}, rbx",
            "cpuid",
            "xchg {tmp:r}, rbx",
            tmp = inout(reg) 0u64 => b,
            inout("eax") leaf => a,
            inout("ecx") subleaf => c,
            out("edx") d,
            options(nomem, nostack, preserves_flags),
        );
    }
    (a, b as u32, c, d)
}

/// The 12-character vendor string ("GenuineIntel", "AuthenticAMD"...).
pub fn vendor() -> [u8; 12] {
    let (_, b, c, d) = cpuid(0, 0);
    let mut out = [0u8; 12];
    out[0..4].copy_from_slice(&b.to_le_bytes());
    out[4..8].copy_from_slice(&d.to_le_bytes());
    out[8..12].copy_from_slice(&c.to_le_bytes());
    out
}

/// The processor name (up to 48 bytes, zero padded, leading spaces
/// removed), or zeros when the CPU does not report one.
pub fn brand() -> [u8; 48] {
    let mut raw = [0u8; 48];
    if cpuid(0x8000_0000, 0).0 >= 0x8000_0004 {
        for (i, leaf) in (0x8000_0002u32..=0x8000_0004).enumerate() {
            let (a, b, c, d) = cpuid(leaf, 0);
            for (k, r) in [a, b, c, d].iter().enumerate() {
                raw[i * 16 + k * 4..i * 16 + k * 4 + 4].copy_from_slice(&r.to_le_bytes());
            }
        }
    }
    let start = raw.iter().position(|&b| b != b' ').unwrap_or(0);
    let mut out = [0u8; 48];
    for (o, &b) in out.iter_mut().zip(&raw[start..]) {
        if b == 0 {
            break;
        }
        *o = b;
    }
    out
}

/// True when a hypervisor runs the system (CPUID.1:ECX bit 31).
pub fn in_virtual_machine() -> bool {
    cpuid(1, 0).2 & (1 << 31) != 0
}

/// Reads the time-stamp counter.
pub fn rdtsc() -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: RDTSC is available in ring 0 on every x86_64 CPU.
    unsafe { asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack)) };
    ((hi as u64) << 32) | lo as u64
}

static TSC_HZ: AtomicU64 = AtomicU64::new(0);
static BOOT_TSC: AtomicU64 = AtomicU64::new(0);

/// Records the measured TSC frequency (from the timer calibration).
pub fn set_tsc_hz(hz: u64) {
    BOOT_TSC.store(rdtsc(), Ordering::Relaxed);
    TSC_HZ.store(hz.max(1), Ordering::Relaxed);
}

/// TSC ticks per second (0 before the timer is calibrated).
pub fn tsc_hz() -> u64 {
    TSC_HZ.load(Ordering::Relaxed)
}

/// Converts a number of TSC ticks to microseconds.
pub fn tsc_to_us(ticks: u64) -> u64 {
    let hz = TSC_HZ.load(Ordering::Relaxed).max(1);
    (ticks as u128 * 1_000_000 / hz as u128) as u64
}

/// TSC ticks since the timer was calibrated at boot.
pub fn tsc_since_boot() -> u64 {
    rdtsc().wrapping_sub(BOOT_TSC.load(Ordering::Relaxed))
}

/// Supervisor protections turned on by [`enable_protections`].
#[derive(Clone, Copy, Default)]
pub struct Protections {
    /// The kernel cannot execute user pages (CR4.SMEP).
    pub smep: bool,
    /// The kernel cannot touch user pages outside [`user_access`] (CR4.SMAP).
    pub smap: bool,
    /// User code cannot read the descriptor table registers (CR4.UMIP).
    pub umip: bool,
}

static SMAP: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
static ENABLED: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

/// The protections [`enable_protections`] turned on.
pub fn protections() -> Protections {
    let bits = ENABLED.load(Ordering::Relaxed);
    Protections { smep: bits & 1 != 0, smap: bits & 2 != 0, umip: bits & 4 != 0 }
}

const CR4_UMIP: u64 = 1 << 11;
const CR4_SMEP: u64 = 1 << 20;
const CR4_SMAP: u64 = 1 << 21;

/// Turns on SMEP, SMAP and UMIP where the processor has them (CPUID leaf 7:
/// EBX bits 7 and 20, ECX bit 2). With them a kernel bug that jumps to or
/// reads user memory faults at once instead of running code or using data
/// a program placed there.
pub fn enable_protections() -> Protections {
    let mut p = Protections::default();
    if cpuid(0, 0).0 < 7 {
        return p;
    }
    let (_, b, c, _) = cpuid(7, 0);
    p.smep = b & (1 << 7) != 0;
    p.smap = b & (1 << 20) != 0;
    p.umip = c & (1 << 2) != 0;
    let mut bits = 0;
    if p.smep {
        bits |= CR4_SMEP;
    }
    if p.smap {
        bits |= CR4_SMAP;
    }
    if p.umip {
        bits |= CR4_UMIP;
    }
    // SAFETY: the bits are only set when CPUID reports the feature. The
    // kernel never executes user pages, and its only accesses to user
    // memory go through `user_access`, which opens them while SMAP is on.
    unsafe {
        let mut cr4: u64;
        asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags));
        asm!("mov cr4, {}", in(reg) cr4 | bits, options(nomem, nostack, preserves_flags));
    }
    SMAP.store(p.smap, Ordering::Relaxed);
    ENABLED.store(p.smep as u8 | (p.smap as u8) << 1 | (p.umip as u8) << 2, Ordering::Relaxed);
    p
}

/// Runs `f`, which reads or writes user memory that was checked to be
/// mapped and user-accessible, with SMAP lifted for its duration.
/// Interrupts must be disabled, so that no other code runs while user
/// memory is open (the checked pages cannot fault either).
pub fn user_access<R>(f: impl FnOnce() -> R) -> R {
    let smap = SMAP.load(Ordering::Relaxed);
    if smap {
        // SAFETY: STAC only sets RFLAGS.AC; it exists when SMAP does. No
        // `nomem`: the user accesses in `f` must not move above it.
        unsafe { asm!("stac", options(nostack)) };
    }
    let r = f();
    if smap {
        // SAFETY: CLAC only clears RFLAGS.AC. No `nomem`: the user
        // accesses in `f` must not move below it.
        unsafe { asm!("clac", options(nostack)) };
    }
    r
}
