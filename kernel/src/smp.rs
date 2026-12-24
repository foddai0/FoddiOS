//! The other processors (ADR-0141).
//!
//! The bootloader starts every application processor (AP) and parks it.
//! [`start`] releases them: each one loads a GDT and a TSS of its own, the
//! shared IDT, the `syscall` MSRs, its per-CPU block
//! ([`arch::percpu`]), the same SSE and protection settings as the
//! bootstrap processor (BSP) and its Local APIC. Then, with the `smp`
//! flag on the kernel command line, it starts its timer and takes threads
//! like the BSP (step 3); without it, it waits with interrupts off.
//!
//! Processors that take threads must drop stale translations when a
//! mapping goes away: [`flush_others`] asks every other one with an NMI,
//! which arrives even while it spins with interrupts off on a lock that
//! the asking processor holds, and waits until all have done it.

use crate::arch;
use crate::boot;
use crate::sync::SpinLock;
use core::arch::global_asm;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// Application processors that finished their set-up.
static ONLINE: AtomicU32 = AtomicU32::new(0);
/// The next CPU index to hand out (0 is the bootstrap processor).
static NEXT_INDEX: AtomicU32 = AtomicU32::new(1);
/// Application processors take threads (the `smp` flag).
static SCHEDULING: AtomicBool = AtomicBool::new(false);

const MAX: usize = crate::sched::MAX_CPUS;
/// Local APIC id of each online processor, by index.
static LAPIC: [AtomicU32; MAX] = [const { AtomicU32::new(u32::MAX) }; MAX];
/// Number of the last flush request, and the last one each processor did.
static FLUSH_ASKED: AtomicU64 = AtomicU64::new(0);
static FLUSH_DONE: [AtomicU64; MAX] = [const { AtomicU64::new(0) }; MAX];
/// One flush request at a time.
static FLUSH_LOCK: SpinLock<()> = SpinLock::new(());
/// A panic stops every processor.
static STOPPING: AtomicBool = AtomicBool::new(false);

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

extern "C" fn ap_entry(info: &'static boot::MpInfo) -> ! {
    let tss = arch::gdt::init_ap();
    arch::idt::load();
    arch::syscall::init();
    let index = NEXT_INDEX.fetch_add(1, Ordering::Relaxed);
    arch::percpu::install(index, tss);
    arch::fpu::init_ap();
    arch::cpu::enable_protections();
    arch::apic::init_ap();
    if (index as usize) < MAX {
        LAPIC[index as usize].store(info.lapic_id, Ordering::SeqCst);
    }
    ONLINE.fetch_add(1, Ordering::SeqCst);
    if SCHEDULING.load(Ordering::SeqCst) && (index as usize) < MAX {
        arch::apic::start_ap_timer();
        crate::sched::run_application_processor();
    }
    // Parked: `hlt` with interrupts off wakes only for an NMI, INIT or SMI.
    arch::halt_forever();
}

/// Releases the application processors and waits up to a second for them.
/// With `scheduling`, they take threads. Returns (processors that are
/// online, processors in all), both counting the bootstrap processor.
/// Must run on the BSP after the heap, its Local APIC and the scheduler
/// are set up.
pub fn start(scheduling: bool) -> (u32, u32) {
    let Some(mp) = boot::MP.response() else { return (1, 1) };
    LAPIC[0].store(mp.bsp_lapic_id, Ordering::SeqCst);
    SCHEDULING.store(scheduling, Ordering::SeqCst);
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

/// Sends processor `index` the reschedule interrupt.
pub fn kick(index: usize) {
    if index < MAX {
        let lapic = LAPIC[index].load(Ordering::Relaxed);
        if lapic != u32::MAX {
            arch::apic::send_reschedule(lapic);
        }
    }
}

/// Processors that take threads: 1, or all online ones with `smp`.
pub fn scheduling_cpus() -> u32 {
    if SCHEDULING.load(Ordering::Relaxed) { 1 + ONLINE.load(Ordering::Relaxed) } else { 1 }
}

/// True if other processors may hold translations of this address space
/// or of the kernel's: they take threads.
fn others_active() -> bool {
    SCHEDULING.load(Ordering::Relaxed) && ONLINE.load(Ordering::Relaxed) > 0
}

/// Makes every other processor drop its TLB (CR3 reload; the kernel maps
/// nothing global) and waits until they have. Call after removing or
/// narrowing mappings and before reusing what they pointed to.
pub fn flush_others() {
    if !others_active() {
        return;
    }
    let _one = FLUSH_LOCK.lock();
    let me = arch::percpu::this().index as usize;
    let asked = FLUSH_ASKED.fetch_add(1, Ordering::SeqCst) + 1;
    let online = 1 + ONLINE.load(Ordering::SeqCst) as usize;
    for i in (0..online.min(MAX)).filter(|&i| i != me) {
        let lapic = LAPIC[i].load(Ordering::SeqCst);
        if lapic != u32::MAX {
            arch::apic::send_nmi(lapic);
        }
    }
    for i in (0..online.min(MAX)).filter(|&i| i != me) {
        if LAPIC[i].load(Ordering::SeqCst) == u32::MAX {
            continue;
        }
        while FLUSH_DONE[i].load(Ordering::SeqCst) < asked {
            // Another processor's request reaching this one meanwhile is
            // answered here too (NMIs come in with interrupts off).
            core::hint::spin_loop();
        }
    }
}

/// Called first by the NMI handler. Returns true if the NMI was a flush
/// request (or a stop) and is fully handled.
pub fn on_nmi() -> bool {
    if STOPPING.load(Ordering::SeqCst) {
        arch::halt_forever();
    }
    let me = arch::percpu::this().index as usize;
    if me >= MAX {
        return false;
    }
    let asked = FLUSH_ASKED.load(Ordering::SeqCst);
    if FLUSH_DONE[me].load(Ordering::SeqCst) >= asked {
        return false;
    }
    crate::mm::paging::flush_local();
    FLUSH_DONE[me].store(asked, Ordering::SeqCst);
    true
}

/// Stops every other processor, for a panic.
pub fn stop_others() {
    if ONLINE.load(Ordering::Relaxed) == 0 || STOPPING.swap(true, Ordering::SeqCst) {
        return;
    }
    let me = arch::percpu::this().index as usize;
    for (i, lapic) in LAPIC.iter().enumerate() {
        let lapic = lapic.load(Ordering::SeqCst);
        if i != me && lapic != u32::MAX {
            arch::apic::send_nmi(lapic);
        }
    }
}
