//! Power off and restart.
//!
//! Power off uses the ACPI S5 state: the SLP_TYP values of the `_S5_`
//! package are written with SLP_EN to the PM1 control registers named by
//! the FADT (ACPI specification 6.5, sections 4.8.3.2 and 7.4.2). Restart
//! tries the FADT reset register, then the keyboard controller's reset
//! line, then the chipset reset port 0xCF9, and finally a triple fault.
//! On hardware-reduced ACPI machines power off writes the sleep control
//! register instead (section 4.8.3.7).
//!
//! The power button: when the FADT describes it as a fixed feature, the
//! kernel switches the chipset to ACPI mode, sets PWRBTN_EN in the PM1
//! enable register and routes the System Control Interrupt (SCI). A press
//! sets PWRBTN_STS; the SCI handler clears it and signals the notification
//! bound with `power_button` (system call 57), so the desktop can shut down
//! in its usual way (ADR-0071). Only one notification is bound: the last
//! caller wins (init binds at boot, the shell when its desktop starts).

use crate::acpi::{Fadt, Register};
use crate::arch::cpu;
use crate::arch::port::{inb, inw, outb, outw};
use crate::ipc::Notification;
use crate::sync::SpinLock;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU32, Ordering};

static FADT: SpinLock<Option<Fadt>> = SpinLock::new(None);

/// GSI of the SCI once the power button is armed; `u32::MAX` before.
static SCI_GSI: AtomicU32 = AtomicU32::new(u32::MAX);
/// Notification and bits signalled on a power button press.
static BUTTON: SpinLock<Option<(Arc<Notification>, u64)>> = SpinLock::new(None);
/// SCIs in a row that had nothing for us (a stuck line is masked).
static IDLE_SCIS: AtomicU32 = AtomicU32::new(0);

/// PWRBTN_STS / PWRBTN_EN: bit 8 of the PM1 status and enable registers.
const PWRBTN: u16 = 1 << 8;
/// SLP_EN in the hardware-reduced sleep control register.
const HW_SLP_EN: u8 = 1 << 5;

const SCI_EN: u16 = 1 << 0;
const SLP_TYP_MASK: u16 = 7 << 10;
const SLP_EN: u16 = 1 << 13;

/// Reads the ACPI power tables. Returns what was found, for the boot log.
pub fn init() -> Option<Fadt> {
    let fadt = crate::acpi::fadt();
    *FADT.lock() = fadt;
    fadt
}

/// Arms the fixed power button: ACPI mode on, PWRBTN_EN set, the SCI
/// routed. Needs the I/O APICs. Returns whether the button is armed.
pub fn init_button() -> bool {
    let Some(fadt) = *FADT.lock() else { return false };
    if !fadt.fixed_power_button || fadt.pm1a_event == 0 || fadt.pm1_event_len < 4 {
        return false;
    }
    let half = (fadt.pm1_event_len / 2) as u16;
    // SAFETY: the ports come from the firmware's FADT. Writing PWRBTN to a
    // status register clears that bit only (write-one-to-clear); the
    // enable register keeps its other bits.
    unsafe {
        enable_acpi(&fadt);
        for block in [fadt.pm1a_event, fadt.pm1b_event] {
            if block != 0 {
                outw(block, PWRBTN);
                let enable = inw(block + half);
                outw(block + half, enable | PWRBTN);
            }
        }
    }
    // The SCI is level-triggered and active low unless the MADT overrides
    // it (section 5.2.9: "sharable, level, active low").
    let (gsi, flags) = crate::arch::ioapic::isa_to_gsi(fadt.sci_int.min(255) as u8);
    if gsi >= crate::arch::ioapic::MAX_GSI {
        return false;
    }
    let polarity = if flags & 0b11 == 0 { 0b11 } else { flags & 0b11 };
    let trigger = if (flags >> 2) & 0b11 == 0 { 0b11 } else { (flags >> 2) & 0b11 };
    crate::arch::ioapic::route(gsi, trigger << 2 | polarity, crate::arch::apic::id());
    SCI_GSI.store(gsi, Ordering::Release);
    crate::arch::ioapic::set_masked(gsi, false);
    true
}

/// Whether `gsi` carries the SCI.
pub fn is_sci(gsi: u32) -> bool {
    SCI_GSI.load(Ordering::Acquire) == gsi
}

/// Handles an SCI (interrupt context). Returns whether it was a power
/// button press; other sources on a shared line are left to their driver.
pub fn sci() -> bool {
    let Some(fadt) = *FADT.lock() else { return false };
    let mut pressed = false;
    for block in [fadt.pm1a_event, fadt.pm1b_event] {
        if block == 0 {
            continue;
        }
        // SAFETY: the port was checked when the button was armed; writing
        // the bit back clears only PWRBTN_STS.
        unsafe {
            if inw(block) & PWRBTN != 0 {
                outw(block, PWRBTN);
                pressed = true;
            }
        }
    }
    if pressed {
        IDLE_SCIS.store(0, Ordering::Relaxed);
        crate::serial_println!("[kernel] power button pressed");
        let target = BUTTON.lock().as_ref().map(|(n, bits)| (n.clone(), *bits));
        if let Some((n, bits)) = target {
            n.signal(bits);
        }
    } else if IDLE_SCIS.fetch_add(1, Ordering::Relaxed) == 1000 {
        // A source we never enabled keeps the line asserted.
        crate::serial_println!("[kernel] warning: SCI keeps firing with no power button event");
        crate::arch::ioapic::set_masked(SCI_GSI.load(Ordering::Acquire), true);
    }
    pressed
}

/// Binds the notification that a power button press signals. Returns
/// whether the machine has an armed power button.
pub fn bind_button(notification: Arc<Notification>, bits: u64) -> bool {
    *BUTTON.lock() = Some((notification, bits));
    SCI_GSI.load(Ordering::Acquire) != u32::MAX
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
    if let Some(fadt) = fadt
        && let Some((a, _)) = fadt.s5
        && let Some(register) = fadt.sleep_control
        && fadt.hardware_reduced
    {
        crate::serial_println!("[kernel] powering off (ACPI sleep control register)");
        let value = (a & 7) << 2 | HW_SLP_EN;
        // SAFETY: the register comes from the firmware's FADT; SLP_TYP with
        // SLP_EN is the documented way to enter S5 on these machines.
        unsafe {
            match register {
                Register::Io(port) => outb(port, value),
                Register::Memory(phys) => {
                    if let Ok(virt) = crate::mm::paging::map_mmio(phys, 1) {
                        (virt as *mut u8).write_volatile(value);
                    }
                }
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
    crate::hv::off();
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
