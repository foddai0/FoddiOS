//! Interrupt and exception dispatch.

use super::pic;
use core::arch::asm;
use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};

pub const NMI: u64 = 2;
pub const BREAKPOINT: u64 = 3;
pub const DOUBLE_FAULT: u64 = 8;
pub const PAGE_FAULT: u64 = 14;
pub const PIC_BASE: u64 = pic::IRQ_BASE as u64;
pub const APIC_TIMER: u64 = super::apic::TIMER_VECTOR as u64;
pub const APIC_SPURIOUS: u64 = super::apic::SPURIOUS_VECTOR as u64;
pub const APIC_RESCHEDULE: u64 = super::apic::RESCHEDULE_VECTOR as u64;
pub const DEVICE_BASE: u64 = super::ioapic::IRQ_VECTOR_BASE as u64;

/// System timer frequency in Hz.
pub const TICK_HZ: u32 = 100;

static TICKS: AtomicU64 = AtomicU64::new(0);
static BREAKPOINTS: AtomicU64 = AtomicU64::new(0);

/// Number of timer ticks since the timer was started.
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

/// Number of `int3` breakpoints handled (used by self tests).
pub fn breakpoints() -> u64 {
    BREAKPOINTS.load(Ordering::Relaxed)
}

/// Register state saved by `isr_common`, in stack order.
#[repr(C)]
pub struct InterruptFrame {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub vector: u64,
    pub error_code: u64,
    // Pushed by the CPU.
    pub rip: u64,
    pub cs: u64,
    pub rflags: u64,
    pub rsp: u64,
    pub ss: u64,
}

impl fmt::Display for InterruptFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "RIP {:#018x}  CS {:#06x}  RFLAGS {:#018x}", self.rip, self.cs, self.rflags)?;
        writeln!(f, "RSP {:#018x}  SS {:#06x}  ERR {:#x}", self.rsp, self.ss, self.error_code)?;
        writeln!(f, "RAX {:#018x}  RBX {:#018x}  RCX {:#018x}", self.rax, self.rbx, self.rcx)?;
        writeln!(f, "RDX {:#018x}  RSI {:#018x}  RDI {:#018x}", self.rdx, self.rsi, self.rdi)?;
        writeln!(f, "RBP {:#018x}  R8  {:#018x}  R9  {:#018x}", self.rbp, self.r8, self.r9)?;
        writeln!(f, "R10 {:#018x}  R11 {:#018x}  R12 {:#018x}", self.r10, self.r11, self.r12)?;
        write!(f, "R13 {:#018x}  R14 {:#018x}  R15 {:#018x}", self.r13, self.r14, self.r15)
    }
}

const EXCEPTION_NAMES: [&str; 32] = [
    "Divide error",
    "Debug",
    "Non-maskable interrupt",
    "Breakpoint",
    "Overflow",
    "Bound range exceeded",
    "Invalid opcode",
    "Device not available",
    "Double fault",
    "Coprocessor segment overrun",
    "Invalid TSS",
    "Segment not present",
    "Stack-segment fault",
    "General protection fault",
    "Page fault",
    "Reserved",
    "x87 floating-point exception",
    "Alignment check",
    "Machine check",
    "SIMD floating-point exception",
    "Virtualization exception",
    "Control protection exception",
    "Reserved",
    "Reserved",
    "Reserved",
    "Reserved",
    "Reserved",
    "Reserved",
    "Hypervisor injection exception",
    "VMM communication exception",
    "Security exception",
    "Reserved",
];

fn read_cr2() -> u64 {
    let value: u64;
    // SAFETY: reading CR2 has no side effects.
    unsafe { asm!("mov {}, cr2", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value
}

/// Common Rust entry point for every interrupt, called from `isr_common`.
pub extern "C" fn dispatch(frame: &mut InterruptFrame) {
    if frame.vector == NMI {
        // Another processor's TLB flush request, or a panic stopping all
        // processors (ADR-0141).
        if crate::smp::on_nmi() {
            return;
        }
        // A request for the thread dump (QEMU's monitor command `nmi`).
        // On its own stack (IST) and possibly inside a critical section:
        // only a flag is set, and the interrupted code resumes as it was.
        crate::diag::request();
        return;
    }
    if frame.vector >= 32 {
        crate::stats::bump(&crate::stats::INTERRUPTS);
    }
    handle(frame);
    if frame.cs & 3 == 3 && crate::sched::current_killed() {
        // The process ended, or was asked to end (`proc_kill`), while this
        // thread was preempted in user mode. Interrupts are re-enabled by
        // the next thread's saved RFLAGS.
        crate::syscall::end_killed_process();
    }
}

fn handle(frame: &mut InterruptFrame) {
    // An exception raised by user code goes to the thread's fault handler
    // if it has one; otherwise it kills the process, not the kernel.
    if frame.vector < 32 && frame.cs & 3 == 3 {
        if deliver_user_fault(frame) {
            return;
        }
        if frame.vector != BREAKPOINT {
            kill_user_process(frame);
        }
    }
    // An exception inside a call to the machine's UEFI firmware ends that
    // call with an error instead of stopping the system.
    if frame.vector < 32 && crate::efi::recover(frame) {
        return;
    }
    match frame.vector {
        BREAKPOINT => {
            BREAKPOINTS.fetch_add(1, Ordering::Relaxed);
        }
        PAGE_FAULT => {
            let address = read_cr2();
            if crate::mm::stack::is_guard_page(address) {
                panic!("Kernel stack overflow (page fault at {address:#018x})\n{frame}");
            }
            panic!(
                "Page fault at {address:#018x} ({}, {}, {})\n{frame}",
                if frame.error_code & 1 != 0 { "protection violation" } else { "page not present" },
                if frame.error_code & 2 != 0 { "write" } else { "read" },
                if frame.error_code & 4 != 0 { "user mode" } else { "kernel mode" },
            );
        }
        v @ 0..=31 => {
            panic!("CPU exception: {} (vector {v})\n{frame}", EXCEPTION_NAMES[v as usize])
        }
        APIC_TIMER => {
            // Every processor's timer drives its own time slices; only the
            // bootstrap processor's counts the time.
            let bsp = super::percpu::this().index == 0;
            let now = if bsp {
                TICKS.fetch_add(1, Ordering::Relaxed) + 1
            } else {
                TICKS.load(Ordering::Relaxed)
            };
            crate::random::add_interrupt(frame.vector);
            super::apic::end_of_interrupt();
            if bsp {
                crate::timer::tick(now);
            }
            crate::sched::tick(now, bsp);
            // May switch to another thread; this one resumes here later and
            // returns from the interrupt normally.
            crate::sched::preempt_if_needed();
        }
        APIC_SPURIOUS => {} // No EOI for spurious APIC interrupts.
        APIC_RESCHEDULE => {
            // Another processor made a thread ready for this idle one.
            super::apic::end_of_interrupt();
            crate::sched::reschedule_here();
            crate::sched::preempt_if_needed();
        }
        v if (DEVICE_BASE..DEVICE_BASE + super::ioapic::MAX_GSI as u64).contains(&v) => {
            crate::random::add_interrupt(v);
            crate::irq::handle((v - DEVICE_BASE) as u32);
            super::apic::end_of_interrupt();
            crate::sched::preempt_if_needed();
        }
        v if (crate::irq::MSI_BASE as u64
            ..crate::irq::MSI_BASE as u64 + crate::irq::MSI_COUNT as u64)
            .contains(&v) =>
        {
            crate::random::add_interrupt(v);
            crate::irq::handle_msi(v as u8);
            super::apic::end_of_interrupt();
            crate::sched::preempt_if_needed();
        }
        v @ 32..=47 => {
            let irq = (v - PIC_BASE) as u8;
            // IRQ 7 and 15 can be spurious: no EOI for those (only the master
            // needs one for a spurious IRQ 15).
            if (irq == 7 || irq == 15) && !pic::is_in_service(irq) {
                if irq == 15 {
                    pic::end_of_interrupt(0);
                }
                return;
            }
            crate::serial_println!("unexpected IRQ {irq}");
            pic::end_of_interrupt(irq);
        }
        v => crate::serial_println!("unexpected interrupt vector {v}"),
    }
}

/// Size of the fault record written on the user stack: vector, error
/// code, fault address, RIP, RFLAGS, RSP, then RAX, RBX, RCX, RDX, RSI,
/// RDI, RBP, R8..R15, and the code segment (22 words, documented in
/// `docs/abi/syscalls.md`).
const FAULT_RECORD: u64 = 22 * 8;
/// Bytes below the interrupted RSP left alone (the System V red zone).
const RED_ZONE: u64 = 128;

/// Passes a user CPU exception to the thread's fault handler: writes a
/// fault record below the interrupted stack pointer and resumes the thread
/// in the handler, with RCX and RDI pointing at the record and a zero
/// return address. The x87/SSE state is left as it was. Returns false (the
/// caller then kills the process) without a handler, for exceptions that
/// are not the program's (NMI, double fault, machine check), or when the
/// record does not fit on the stack.
fn deliver_user_fault(frame: &mut InterruptFrame) -> bool {
    if matches!(frame.vector, 2 | 8 | 18) {
        return false;
    }
    let handler = crate::sched::current_fault_handler();
    if handler == 0 {
        return false;
    }
    let address = if frame.vector == PAGE_FAULT { read_cr2() } else { 0 };
    let words = [
        frame.vector,
        frame.error_code,
        address,
        frame.rip,
        frame.rflags,
        frame.rsp,
        frame.rax,
        frame.rbx,
        frame.rcx,
        frame.rdx,
        frame.rsi,
        frame.rdi,
        frame.rbp,
        frame.r8,
        frame.r9,
        frame.r10,
        frame.r11,
        frame.r12,
        frame.r13,
        frame.r14,
        frame.r15,
        frame.cs,
    ];
    let mut bytes = [0u8; FAULT_RECORD as usize + 8];
    for (i, w) in words.iter().enumerate() {
        bytes[8 + i * 8..16 + i * 8].copy_from_slice(&w.to_le_bytes());
    }
    // The record 16-byte aligned, with a zero return address below it: the
    // handler starts as if called.
    let Some(record) = frame.rsp.checked_sub(RED_ZONE + FAULT_RECORD).map(|r| r & !15) else {
        return false;
    };
    let Some(start) = record.checked_sub(8) else { return false };
    if crate::syscall::copy_to_user(start, &bytes).is_err() {
        return false;
    }
    frame.rip = handler;
    frame.rsp = start;
    // The handler is 64-bit code, also for a fault in 32-bit code.
    frame.cs = super::gdt::USER_CODE as u64;
    frame.ss = super::gdt::USER_DATA as u64;
    frame.rcx = record;
    frame.rdi = record;
    // Clear the trap, direction and alignment-check flags.
    frame.rflags &= !(0x100 | 0x400 | 0x4_0000);
    true
}

fn kill_user_process(frame: &InterruptFrame) -> ! {
    let pid = crate::sched::current_pid().unwrap_or(0);
    {
        // In a block: `sched::exit` never returns, so the name must be
        // dropped before it.
        let name = crate::sched::current_name();
        let what = EXCEPTION_NAMES[frame.vector as usize];
        if frame.vector == PAGE_FAULT {
            crate::kprintln!(
                "[kernel] process {pid} ({name}) killed: {what} at address {:#x}, rip {:#x}",
                read_cr2(),
                frame.rip
            );
        } else {
            crate::kprintln!(
                "[kernel] process {pid} ({name}) killed: {what}, rip {:#x}",
                frame.rip
            );
        }
    }
    crate::proc::record_exit(crate::proc::KILLED);
    crate::sched::kill_process_threads();
    // Interrupts are re-enabled by the next thread's saved RFLAGS.
    crate::sched::exit();
}

/// Enables maskable interrupts on this CPU.
pub fn enable() {
    // SAFETY: the IDT is loaded before this is called.
    unsafe { asm!("sti", options(nomem, nostack)) };
}

/// Waits for the next interrupt.
pub fn wait() {
    // SAFETY: `hlt` just pauses the CPU until an interrupt arrives.
    unsafe { asm!("hlt", options(nomem, nostack, preserves_flags)) };
}

/// Silences the legacy PIC and enables interrupts.
///
/// Limine (base revision 6) masks the Local APIC LINT0 line, so legacy PIC
/// interrupts never reach the CPU; the system timer is the Local APIC timer
/// (see [`start_timer`]). The PIC is still remapped so that a stray IRQ
/// cannot be mistaken for a CPU exception.
pub fn init() {
    pic::init();
    enable();
}

/// Starts the Local APIC timer at [`TICK_HZ`]. Needs the memory manager.
/// Returns the measured APIC timer base frequency in Hz.
pub fn start_timer(no_pit: bool, force_x2apic: bool) -> u64 {
    super::apic::init(TICK_HZ, no_pit, force_x2apic)
}
