//! Local APIC and its timer.
//!
//! The Local APIC registers are memory-mapped (xAPIC mode): their physical
//! address comes from the IA32_APIC_BASE MSR and is mapped uncached into the
//! kernel's MMIO window. Firmware of large machines, and some hypervisors,
//! hand over in x2APIC mode, where the same registers are MSRs (0x800 plus
//! the offset divided by 16; Intel SDM vol. 3, 11.12) and the memory window
//! no longer answers: the driver then uses those. The timer is calibrated against the legacy PIT
//! (channel 2, polled, no interrupts needed) and then runs in periodic mode.

use super::port::{inb, outb};
use crate::mm::paging;
use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const IA32_APIC_BASE: u32 = 0x1b;

// Register offsets (Intel SDM vol. 3, table 11-1).
const REG_ID: u64 = 0x20;
const REG_TPR: u64 = 0x80;
const REG_EOI: u64 = 0xb0;
const REG_SVR: u64 = 0xf0;
const REG_LVT_TIMER: u64 = 0x320;
const REG_LVT_LINT1: u64 = 0x360;
/// LVT delivery mode NMI (bits 8-10 = 100b), unmasked, edge triggered.
const LVT_NMI: u32 = 0b100 << 8;
const REG_TIMER_INITIAL: u64 = 0x380;
const REG_TIMER_CURRENT: u64 = 0x390;
const REG_TIMER_DIVIDE: u64 = 0x3e0;

/// Vector of the APIC timer interrupt.
pub const TIMER_VECTOR: u8 = 48;
/// Vector for spurious APIC interrupts (low 4 bits must be 1 on old CPUs).
pub const SPURIOUS_VECTOR: u8 = 0xff;
/// Asks another processor to look for a thread to run (ADR-0141).
pub const RESCHEDULE_VECTOR: u8 = 0xf0;

static BASE: AtomicU64 = AtomicU64::new(0);
/// The Local APIC is in x2APIC mode (registers are MSRs).
static X2APIC: AtomicBool = AtomicBool::new(false);

/// IA32_APIC_BASE bits: x2APIC mode, global enable.
const APIC_EXTD: u64 = 1 << 10;
const APIC_ENABLE: u64 = 1 << 11;
/// First x2APIC register MSR.
const X2APIC_MSR: u32 = 0x800;

fn read_msr(msr: u32) -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: IA32_APIC_BASE exists on every x86_64 CPU.
    unsafe { asm!("rdmsr", in("ecx") msr, out("eax") lo, out("edx") hi, options(nomem, nostack)) };
    ((hi as u64) << 32) | lo as u64
}

fn write_msr(msr: u32, value: u64) {
    // SAFETY: only called for IA32_APIC_BASE and the x2APIC registers,
    // which exist in the mode the driver is in.
    unsafe {
        asm!("wrmsr", in("ecx") msr, in("eax") value as u32, in("edx") (value >> 32) as u32,
            options(nomem, nostack))
    };
}

fn read(reg: u64) -> u32 {
    if X2APIC.load(Ordering::Relaxed) {
        return read_msr(X2APIC_MSR + (reg >> 4) as u32) as u32;
    }
    // SAFETY: BASE maps the APIC register page; registers are 32-bit.
    unsafe { ((BASE.load(Ordering::Relaxed) + reg) as *const u32).read_volatile() }
}

fn write(reg: u64, value: u32) {
    if X2APIC.load(Ordering::Relaxed) {
        write_msr(X2APIC_MSR + (reg >> 4) as u32, value as u64);
        return;
    }
    // SAFETY: BASE maps the APIC register page; registers are 32-bit.
    unsafe { ((BASE.load(Ordering::Relaxed) + reg) as *mut u32).write_volatile(value) };
}

/// True if the Local APIC runs in x2APIC mode.
pub fn x2apic() -> bool {
    X2APIC.load(Ordering::Relaxed)
}

/// Signals end of interrupt to the Local APIC.
pub fn end_of_interrupt() {
    write(REG_EOI, 0);
}

/// Local APIC ID of this CPU.
pub fn id() -> u32 {
    // 32 bits in x2APIC mode, the top 8 bits of the register otherwise.
    if x2apic() { read(REG_ID) } else { read(REG_ID) >> 24 }
}

/// Polls of port 0x61 after which the PIT is taken to be missing. A poll
/// takes about a microsecond on real hardware and 10 ms are waited for, so
/// this is hundreds of times more than a working PIT needs.
const PIT_POLL_LIMIT: u32 = 20_000_000;

/// Busy-waits about `ms` milliseconds using PIT channel 2 (gate via port
/// 0x61). Returns false if the counter never expired: some recent machines
/// have no working legacy timer.
fn pit_sleep_ms(ms: u32) -> bool {
    let count = (1_193_182 * ms / 1000).min(0xffff) as u16;
    // SAFETY: the PIT and port 0x61 are standard PC devices owned by the kernel.
    unsafe {
        let gate = inb(0x61);
        outb(0x61, (gate & !0x02) | 0x01); // Gate on, speaker off.
        outb(0x43, 0xb0); // Channel 2, lobyte/hibyte, mode 0 (count down once).
        outb(0x42, count as u8);
        outb(0x42, (count >> 8) as u8);
        // Restart the count by toggling the gate.
        let g = inb(0x61);
        outb(0x61, g & !0x01);
        outb(0x61, g | 0x01);
        // Bit 5 of port 0x61 goes high when channel 2 reaches zero.
        let mut polls = 0;
        while inb(0x61) & 0x20 == 0 {
            polls += 1;
            if polls >= PIT_POLL_LIMIT {
                outb(0x61, gate);
                return false;
            }
            core::hint::spin_loop();
        }
        outb(0x61, gate);
    }
    true
}

/// The time-stamp counter frequency as the processor reports it, if it
/// does (CPUID leaves 0x15 and 0x16; Intel SDM vol. 2, CPUID).
fn cpuid_tsc_hz() -> Option<u64> {
    use super::cpu::cpuid;
    let max = cpuid(0, 0).0;
    if max >= 0x15 {
        let (denominator, numerator, crystal_hz, _) = cpuid(0x15, 0);
        if denominator != 0 && numerator != 0 && crystal_hz != 0 {
            return Some(crystal_hz as u64 * numerator as u64 / denominator as u64);
        }
    }
    if max >= 0x16 {
        let base_mhz = cpuid(0x16, 0).0 & 0xffff;
        if base_mhz != 0 {
            return Some(base_mhz as u64 * 1_000_000);
        }
    }
    None
}

/// Busy-waits `ticks` of the time-stamp counter.
fn tsc_wait(ticks: u64) {
    let start = super::cpu::rdtsc();
    while super::cpu::rdtsc().wrapping_sub(start) < ticks {
        core::hint::spin_loop();
    }
}

/// How the timers were calibrated, for the boot log.
static CALIBRATION: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

/// "PIT", "CPUID" or "a guess" (see [`init`]).
pub fn calibration_source() -> &'static str {
    match CALIBRATION.load(Ordering::Relaxed) {
        0 => "the PIT",
        1 => "CPUID (no working PIT)",
        _ => "a guess (no working PIT, no CPUID frequency): the clock may run wrong",
    }
}

/// Maps and enables the Local APIC, then starts the timer at `hz` interrupts
/// per second. Returns the measured APIC timer frequency in Hz.
///
/// The APIC timer and the time-stamp counter are measured against 10 ms of
/// the PIT. Without a working PIT (`no_pit` forces that case, for tests)
/// the 10 ms come from the time-stamp counter at the frequency CPUID
/// reports, and as a last resort from an assumed 2 GHz: the system then
/// still starts, with a clock that may run fast or slow.
///
/// `force_x2apic` switches to x2APIC mode when the processor has it, as
/// some firmware does before the kernel starts (for tests).
/// Enables the Local APIC of an application processor (ADR-0141) in the
/// mode of the bootstrap one, with its timer off. The xAPIC registers sit
/// at the same address on every CPU, each CPU seeing its own, so the
/// mapping made by [`init`] serves them all.
pub fn init_ap() {
    let mut base = read_msr(IA32_APIC_BASE);
    if x2apic() && base & APIC_EXTD == 0 {
        base |= APIC_ENABLE | APIC_EXTD;
        write_msr(IA32_APIC_BASE, base);
    }
    write(REG_TPR, 0);
    write(REG_SVR, 0x100 | SPURIOUS_VECTOR as u32);
    write(REG_LVT_TIMER, 1 << 16);
    write(REG_TIMER_INITIAL, 0);
}

pub fn init(hz: u32, no_pit: bool, force_x2apic: bool) -> u64 {
    let mut base = read_msr(IA32_APIC_BASE);
    let has_x2apic = super::cpu::cpuid(1, 0).2 & (1 << 21) != 0;
    if force_x2apic && has_x2apic && base & APIC_EXTD == 0 {
        // xAPIC to x2APIC is a legal switch with the APIC enabled.
        base |= APIC_ENABLE | APIC_EXTD;
        write_msr(IA32_APIC_BASE, base);
    }
    if base & APIC_EXTD != 0 {
        X2APIC.store(true, Ordering::Relaxed);
    } else {
        let phys = base & 0x000f_ffff_ffff_f000;
        let virt = paging::map_mmio(phys, 4096).expect("cannot map the Local APIC");
        BASE.store(virt, Ordering::Relaxed);
    }

    write(REG_TPR, 0); // Accept all interrupt priorities.
    write(REG_SVR, 0x100 | SPURIOUS_VECTOR as u32); // Software-enable the APIC.
    // LINT1 carries the NMI, as on PCs (the MP specification's virtual
    // wire set-up): QEMU's monitor command `nmi` arrives there, and the
    // kernel answers it with the thread dump (see `diag`).
    write(REG_LVT_LINT1, LVT_NMI);

    // Calibrate: count APIC timer ticks (divide by 16) during 10 ms.
    write(REG_TIMER_DIVIDE, 0b0011);
    write(REG_LVT_TIMER, 1 << 16); // Masked, one-shot.
    write(REG_TIMER_INITIAL, u32::MAX);
    let tsc_before = super::cpu::rdtsc();
    let pit_ok = !no_pit && pit_sleep_ms(10);
    let mut elapsed = u32::MAX - read(REG_TIMER_CURRENT);
    if pit_ok {
        // The same 10 ms also give the time-stamp counter's frequency,
        // used for CPU time accounting.
        super::cpu::set_tsc_hz(super::cpu::rdtsc().wrapping_sub(tsc_before) * 100);
    } else {
        let (tsc_hz, source) = match cpuid_tsc_hz() {
            Some(hz) => (hz, 1),
            None => (2_000_000_000, 2),
        };
        CALIBRATION.store(source, Ordering::Relaxed);
        write(REG_TIMER_INITIAL, u32::MAX);
        tsc_wait(tsc_hz / 100);
        elapsed = u32::MAX - read(REG_TIMER_CURRENT);
        super::cpu::set_tsc_hz(tsc_hz);
    }
    write(REG_TIMER_INITIAL, 0);
    let timer_hz = elapsed as u64 * 100;

    // Periodic mode (bit 17), unmasked.
    let count = (timer_hz / hz as u64).max(1) as u32;
    TIMER_COUNT.store(count, Ordering::Relaxed);
    write(REG_LVT_TIMER, (1 << 17) | TIMER_VECTOR as u32);
    write(REG_TIMER_INITIAL, count);
    timer_hz * 16
}

const REG_ICR_LOW: u64 = 0x300;
const REG_ICR_HIGH: u64 = 0x310;
/// The x2APIC's 64-bit interrupt command register.
const X2APIC_ICR: u32 = 0x830;

/// Sends a non-maskable interrupt to the processor whose Local APIC id is
/// `lapic_id` (an NMI reaches it even with interrupts off, ADR-0141).
pub fn send_nmi(lapic_id: u32) {
    // Delivery mode NMI (100b), level assert, no shorthand.
    let low = 0b100 << 8 | 1 << 14;
    if x2apic() {
        write_msr(X2APIC_ICR, (lapic_id as u64) << 32 | low);
        return;
    }
    write(REG_ICR_HIGH, lapic_id << 24);
    write(REG_ICR_LOW, low as u32);
    // Delivery status (bit 12) clears once the APIC sent it.
    while read(REG_ICR_LOW) & (1 << 12) != 0 {
        core::hint::spin_loop();
    }
}

/// Sends the reschedule interrupt to the processor whose Local APIC id is
/// `lapic_id`.
pub fn send_reschedule(lapic_id: u32) {
    // Delivery mode fixed, level assert, no shorthand.
    let low = RESCHEDULE_VECTOR as u64 | 1 << 14;
    if x2apic() {
        write_msr(X2APIC_ICR, (lapic_id as u64) << 32 | low);
        return;
    }
    write(REG_ICR_HIGH, lapic_id << 24);
    write(REG_ICR_LOW, low as u32);
    while read(REG_ICR_LOW) & (1 << 12) != 0 {
        core::hint::spin_loop();
    }
}

/// The bootstrap processor's timer count per tick, for the others.
static TIMER_COUNT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Starts this application processor's timer at the bootstrap processor's
/// rate (the processors of a machine share the bus clock).
pub fn start_ap_timer() {
    write(REG_TIMER_DIVIDE, 0b0011);
    write(REG_LVT_TIMER, (1 << 17) | TIMER_VECTOR as u32);
    write(REG_TIMER_INITIAL, TIMER_COUNT.load(Ordering::Relaxed));
}
