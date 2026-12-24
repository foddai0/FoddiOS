//! The other processors (ADR-0141).
//!
//! The bootloader starts every application processor (AP) and parks it.
//! [`start`] releases them: each one loads a GDT and a TSS of its own, the
//! shared IDT, the `syscall` MSRs, its per-CPU block
//! ([`arch::percpu`]), the same SSE and protection settings as the
//! bootstrap processor (BSP) and its Local APIC with the timer off, and then waits
//! with interrupts off. This first step runs no threads on them: the
//! scheduler, the `syscall` path and the TLB still assume one processor.
//! What comes next is in ADR-0141.

use crate::arch;
use crate::boot;
use core::arch::global_asm;
use core::sync::atomic::{AtomicU32, Ordering};

/// Application processors that finished their set-up.
static ONLINE: AtomicU32 = AtomicU32::new(0);
/// The next CPU index to hand out (0 is the bootstrap processor).
static NEXT_INDEX: AtomicU32 = AtomicU32::new(1);

// The bootloader jumps here on the AP's own stack, with the stack pointer
// possibly 16-byte aligned (not 8 past it, as after a `call`): align it,
// then call the Rust entry with the `MpInfo` pointer still in RDI.
global_asm!(
    ".global ap_trampoline",
    "ap_trampoline:",
    "and rsp, -16",
    "xor ebp, ebp",
    "call {entry}",
    "ud2",
    entry = sym ap_entry,
);

unsafe extern "C" {
    fn ap_trampoline();
}

extern "C" fn ap_entry(_info: &'static boot::MpInfo) -> ! {
    let tss = arch::gdt::init_ap();
    arch::idt::load();
    arch::syscall::init();
    arch::percpu::install(NEXT_INDEX.fetch_add(1, Ordering::Relaxed), tss);
    arch::fpu::init_ap();
    arch::cpu::enable_protections();
    arch::apic::init_ap();
    ONLINE.fetch_add(1, Ordering::SeqCst);
    // Parked until the scheduler can use this processor: `hlt` with
    // interrupts off wakes only for an NMI, INIT or SMI.
    arch::halt_forever();
}

/// Releases the application processors and waits up to a second for them.
/// Returns (processors that are online, processors in all), both counting
/// the bootstrap processor. Must run on the BSP after the heap and its
/// Local APIC are set up.
pub fn start() -> (u32, u32) {
    let Some(mp) = boot::MP.response() else { return (1, 1) };
    let mut released = 0;
    for cpu in mp.cpus().filter(|c| c.lapic_id != mp.bsp_lapic_id) {
        cpu.goto_address.store(ap_trampoline as *const () as u64, Ordering::SeqCst);
        released += 1;
    }
    let deadline = arch::cpu::tsc_since_boot() + arch::cpu::tsc_hz();
    while ONLINE.load(Ordering::SeqCst) < released && arch::cpu::tsc_since_boot() < deadline {
        core::hint::spin_loop();
    }
    (1 + ONLINE.load(Ordering::SeqCst), mp.cpu_count.max(1) as u32)
}
