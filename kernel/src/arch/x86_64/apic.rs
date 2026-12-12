//! Local APIC and its timer.
//!
//! The Local APIC registers are memory-mapped (xAPIC mode). Their physical
//! address comes from the IA32_APIC_BASE MSR and is mapped uncached into the
//! kernel's MMIO window. The timer is calibrated against the legacy PIT
//! (channel 2, polled, no interrupts needed) and then runs in periodic mode.

use super::port::{inb, outb};
use crate::mm::paging;
use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};

const IA32_APIC_BASE: u32 = 0x1b;

// Register offsets (Intel SDM vol. 3, table 11-1).
const REG_ID: u64 = 0x20;
const REG_TPR: u64 = 0x80;
const REG_EOI: u64 = 0xb0;
const REG_SVR: u64 = 0xf0;
const REG_LVT_TIMER: u64 = 0x320;
const REG_TIMER_INITIAL: u64 = 0x380;
const REG_TIMER_CURRENT: u64 = 0x390;
const REG_TIMER_DIVIDE: u64 = 0x3e0;

/// Vector of the APIC timer interrupt.
pub const TIMER_VECTOR: u8 = 48;
/// Vector for spurious APIC interrupts (low 4 bits must be 1 on old CPUs).
pub const SPURIOUS_VECTOR: u8 = 0xff;

static BASE: AtomicU64 = AtomicU64::new(0);

fn read_msr(msr: u32) -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: IA32_APIC_BASE exists on every x86_64 CPU.
    unsafe { asm!("rdmsr", in("ecx") msr, out("eax") lo, out("edx") hi, options(nomem, nostack)) };
    ((hi as u64) << 32) | lo as u64
}

fn read(reg: u64) -> u32 {
    // SAFETY: BASE maps the APIC register page; registers are 32-bit.
    unsafe { ((BASE.load(Ordering::Relaxed) + reg) as *const u32).read_volatile() }
}

fn write(reg: u64, value: u32) {
    // SAFETY: BASE maps the APIC register page; registers are 32-bit.
    unsafe { ((BASE.load(Ordering::Relaxed) + reg) as *mut u32).write_volatile(value) };
}

/// Signals end of interrupt to the Local APIC.
pub fn end_of_interrupt() {
    write(REG_EOI, 0);
}

/// Local APIC ID of this CPU.
pub fn id() -> u32 {
    read(REG_ID) >> 24
}

/// Busy-waits about `ms` milliseconds using PIT channel 2 (gate via port 0x61).
fn pit_sleep_ms(ms: u32) {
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
        while inb(0x61) & 0x20 == 0 {
            core::hint::spin_loop();
        }
        outb(0x61, gate);
    }
}

/// Maps and enables the Local APIC, then starts the timer at `hz` interrupts
/// per second. Returns the measured APIC timer frequency in Hz.
pub fn init(hz: u32) -> u64 {
    let phys = read_msr(IA32_APIC_BASE) & 0x000f_ffff_ffff_f000;
    let virt = paging::map_mmio(phys, 4096).expect("cannot map the Local APIC");
    BASE.store(virt, Ordering::Relaxed);

    write(REG_TPR, 0); // Accept all interrupt priorities.
    write(REG_SVR, 0x100 | SPURIOUS_VECTOR as u32); // Software-enable the APIC.

    // Calibrate: count APIC timer ticks (divide by 16) during 10 ms.
    write(REG_TIMER_DIVIDE, 0b0011);
    write(REG_LVT_TIMER, 1 << 16); // Masked, one-shot.
    write(REG_TIMER_INITIAL, u32::MAX);
    let tsc_before = super::cpu::rdtsc();
    pit_sleep_ms(10);
    let elapsed = u32::MAX - read(REG_TIMER_CURRENT);
    // The same 10 ms also give the time-stamp counter's frequency, used
    // for CPU time accounting.
    super::cpu::set_tsc_hz(super::cpu::rdtsc().wrapping_sub(tsc_before) * 100);
    write(REG_TIMER_INITIAL, 0);
    let timer_hz = elapsed as u64 * 100;

    // Periodic mode (bit 17), unmasked.
    write(REG_LVT_TIMER, (1 << 17) | TIMER_VECTOR as u32);
    write(REG_TIMER_INITIAL, (timer_hz / hz as u64).max(1) as u32);
    timer_hz * 16
}
