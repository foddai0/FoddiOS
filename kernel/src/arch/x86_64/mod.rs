//! x86_64 support code.

pub mod apic;
pub mod context;
pub mod cpu;
pub mod fpu;
pub mod gdt;
pub mod idt;
pub mod interrupts;
pub mod ioapic;
mod isr;
pub mod percpu;
pub mod pic;
pub mod port;
pub mod sensors;
pub mod syscall;

use core::arch::asm;

/// Disables interrupts and stops this CPU forever.
pub fn halt_forever() -> ! {
    loop {
        // SAFETY: `cli; hlt` only stops the current CPU; it touches no memory.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
    }
}

/// Sets up the CPU tables (GDT, TSS, IDT). Interrupts stay disabled.
pub fn init_cpu() {
    let tss = gdt::init();
    idt::init();
    syscall::init();
    percpu::install_bsp(tss);
    fpu::init();
    cpu::enable_protections();
}
