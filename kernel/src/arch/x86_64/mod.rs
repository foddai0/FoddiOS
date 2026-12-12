//! x86_64 support code.

pub mod apic;
pub mod context;
pub mod fpu;
pub mod gdt;
pub mod idt;
pub mod interrupts;
pub mod ioapic;
mod isr;
pub mod pic;
pub mod port;
pub mod syscall;

use core::arch::asm;

/// Disables interrupts and stops this CPU forever.
pub fn halt_forever() -> ! {
    loop {
        // SAFETY: `cli; hlt` only stops the current CPU; it touches no memory.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
    }
}

/// Restarts the machine: the reset control register of PC chipsets
/// (port 0xCF9), then the keyboard controller's reset line, then a triple
/// fault (an empty interrupt table and an exception).
pub fn reset() -> ! {
    // SAFETY: interrupts off; these writes only ask the hardware to reset.
    unsafe {
        asm!("cli", options(nomem, nostack));
        port::outb(0xcf9, 0x02);
        port::outb(0xcf9, 0x06);
        for _ in 0..100_000 {
            core::hint::spin_loop();
        }
        // Wait for the 8042 input buffer to empty, then pulse reset.
        for _ in 0..100_000 {
            if port::inb(0x64) & 2 == 0 {
                break;
            }
        }
        port::outb(0x64, 0xfe);
        for _ in 0..100_000 {
            core::hint::spin_loop();
        }
        let empty: [u64; 2] = [0, 0];
        asm!("lidt [{}]", "int3", in(reg) empty.as_ptr(), options(nostack));
    }
    halt_forever()
}

/// Sets up the CPU tables (GDT, TSS, IDT). Interrupts stay disabled.
pub fn init_cpu() {
    gdt::init();
    idt::init();
    syscall::init();
    fpu::init();
}
