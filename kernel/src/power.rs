//! Power off and restart.
//!
//! Power off uses the ACPI S5 state: the SLP_TYP values of the `_S5_`
//! package are written with SLP_EN to the PM1 control registers named by
//! the FADT (ACPI specification 6.5, sections 4.8.3.2 and 7.4.2). Restart
//! tries the FADT reset register, then the keyboard controller's reset
//! line, then the chipset reset port 0xCF9, and finally a triple fault.

use crate::acpi::{Fadt, Register};
use crate::arch::cpu;
use crate::arch::port::{inb, inw, outb, outw};
use crate::sync::SpinLock;

static FADT: SpinLock<Option<Fadt>> = SpinLock::new(None);

const SCI_EN: u16 = 1 << 0;
const SLP_TYP_MASK: u16 = 7 << 10;
const SLP_EN: u16 = 1 << 13;

/// Reads the ACPI power tables. Returns what was found, for the boot log.
pub fn init() -> Option<Fadt> {
    let fadt = crate::acpi::fadt();
    *FADT.lock() = fadt;
    fadt
}

/// Busy-waits about `ms` milliseconds (interrupts may be off).
fn delay_ms(ms: u64) {
    let ticks = cpu::tsc_hz().max(1_000_000) / 1000 * ms;
    let start = cpu::rdtsc();
    while cpu::rdtsc().wrapping_sub(start) < ticks {
        core::hint::spin_loop();
    }
}

/// Switches the chipset to ACPI mode if the firmware still owns power
/// management (SCI_EN clear), as section 16.3.1 asks before using PM1.
///
/// # Safety
/// `fadt` must describe this machine's registers.
unsafe fn enable_acpi(fadt: &Fadt) {
    // SAFETY: the ports come from the firmware's FADT.
    unsafe {
        if inw(fadt.pm1a_control) & SCI_EN != 0 || fadt.smi_command == 0 || fadt.acpi_enable == 0 {
            return;
        }
        outb(fadt.smi_command, fadt.acpi_enable);
        for _ in 0..300 {
            if inw(fadt.pm1a_control) & SCI_EN != 0 {
                return;
            }
            delay_ms(10);
        }
    }
}

/// Turns the machine off. Returns only if that was not possible.
pub fn power_off() {
    let fadt = *FADT.lock();
    crate::arch::context::disable_interrupts();
    if let Some(fadt) = fadt
        && let Some((a, b)) = fadt.s5
        && fadt.pm1a_control != 0
        && !fadt.hardware_reduced
    {
        crate::serial_println!("[kernel] powering off (ACPI S5)");
        // SAFETY: the registers and values come from the firmware's ACPI
        // tables; writing SLP_TYP with SLP_EN is the documented way to
        // enter the soft-off state.
        unsafe {
            enable_acpi(&fadt);
            let keep = inw(fadt.pm1a_control) & !(SLP_TYP_MASK | SLP_EN);
            outw(fadt.pm1a_control, keep | ((a as u16) << 10) | SLP_EN);
            if fadt.pm1b_control != 0 {
                let keep = inw(fadt.pm1b_control) & !(SLP_TYP_MASK | SLP_EN);
                outw(fadt.pm1b_control, keep | ((b as u16) << 10) | SLP_EN);
            }
        }
        delay_ms(1000);
    }
    if cpu::in_virtual_machine() {
        // Virtual machines whose tables we could not use: the well-known
        // power-off ports of QEMU (new and old) and VirtualBox. Only tried
        // under a hypervisor, where a stray port write is harmless.
        crate::serial_println!("[kernel] powering off (virtual machine ports)");
        // SAFETY: see above; these ports are ignored when not implemented.
        unsafe {
            outw(0x604, 0x2000);
            outw(0xb004, 0x2000);
            outw(0x4004, 0x3400);
        }
        delay_ms(500);
    }
    crate::serial_println!("[kernel] power off is not available on this machine");
}

/// Restarts the machine. Never returns.
pub fn reboot() -> ! {
    let fadt = *FADT.lock();
    crate::arch::context::disable_interrupts();
    // SAFETY: each step is a documented way to reset a PC; a step that does
    // nothing on this machine is followed by the next one.
    unsafe {
        if let Some((register, value)) = fadt.and_then(|f| f.reset) {
            crate::serial_println!("[kernel] restarting (ACPI reset register)");
            match register {
                Register::Io(port) => outb(port, value),
                Register::Memory(phys) => {
                    if let Ok(virt) = crate::mm::paging::map_mmio(phys, 1) {
                        (virt as *mut u8).write_volatile(value);
                    }
                }
            }
            delay_ms(200);
        }
        crate::serial_println!("[kernel] restarting (keyboard controller)");
        // Wait for the controller's input buffer to empty, then pulse the
        // reset line (command 0xFE).
        for _ in 0..1000 {
            if inb(0x64) & 2 == 0 {
                break;
            }
            delay_ms(1);
        }
        outb(0x64, 0xfe);
        delay_ms(200);
        crate::serial_println!("[kernel] restarting (port 0xCF9)");
        outb(0xcf9, 0x02);
        delay_ms(10);
        outb(0xcf9, 0x06);
        delay_ms(200);
        crate::serial_println!("[kernel] restarting (triple fault)");
        // An empty IDT turns the next exception into a triple fault, which
        // resets the processor.
        let null_idt = [0u8; 10];
        core::arch::asm!("lidt [{}]", "int3", in(reg) null_idt.as_ptr(), options(noreturn));
    }
}
