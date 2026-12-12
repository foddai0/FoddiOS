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
