//! Forwarding of device interrupts to userspace drivers.
//!
//! A driver holding an IRQ capability binds the line to one of its
//! notifications. When the interrupt fires, the kernel signals the
//! notification and acknowledges the CPU; a level-triggered line is also
//! masked. The driver services the device and calls `irq_ack`, which
//! unmasks the line again. Edge-triggered lines are never masked: each
//! event raises one interrupt, and one that arrives while the driver works
//! just sets the notification again.

use crate::arch::ioapic::{self, MAX_GSI};
use crate::ipc::Notification;
use crate::sync::SpinLock;
use alloc::sync::Arc;

struct Binding {
    notification: Arc<Notification>,
    bits: u64,
}

const NONE: Option<Binding> = None;
static BINDINGS: SpinLock<[Option<Binding>; MAX_GSI as usize]> =
    SpinLock::new([NONE; MAX_GSI as usize]);

/// Binds `gsi` to `notification` (setting `bits` on each interrupt) and unmasks it.
pub fn bind(gsi: u32, notification: Arc<Notification>, bits: u64) -> bool {
    if gsi >= MAX_GSI {
        return false;
    }
    BINDINGS.lock()[gsi as usize] = Some(Binding { notification, bits });
    ioapic::set_masked(gsi, false);
    true
}

/// ISA IRQs a PCI device may not claim: the timer, the keyboard, the
/// cascade, the real-time clock, the mouse, the FPU and the IDE channels.
const RESERVED_ISA: [u64; 8] = [0, 1, 2, 8, 12, 13, 14, 15];
/// Lines handed out for PCI INTx so far.
static PCI_LINES: SpinLock<u64> = SpinLock::new(0);

/// Routes the line a PCI device's INTx pin reaches, given the ISA IRQ the
/// firmware wrote in the device's Interrupt Line register, and returns its
/// GSI. The line is level-triggered; its polarity comes from the MADT
/// override when there is one, otherwise it is active high: the virtual
/// I/O APICs of VirtualBox and QEMU (TCG) ignore polarity, and QEMU's ACPI
/// tables describe these lines as active high for KVM. On a real chipset
/// where this guess is wrong, the driver notices interrupts that are not
/// its own and falls back to polling. `None` for reserved or already
/// claimed lines.
pub fn claim_pci_line(irq: u64) -> Option<u32> {
    if irq >= 16 || RESERVED_ISA.contains(&irq) {
        return None;
    }
    let mut claimed = PCI_LINES.lock();
    if *claimed & 1 << irq != 0 {
        return None;
    }
    let (gsi, flags) = ioapic::isa_to_gsi(irq as u8);
    if gsi >= MAX_GSI || BINDINGS.lock()[gsi as usize].is_some() {
        return None;
    }
    // MPS INTI flags: polarity in bits 0-1 (3 = low), trigger in bits 2-3
    // (3 = level). Without an override: level, active high.
    let polarity = if flags & 0b11 == 0 { 0b01 } else { flags & 0b11 };
    ioapic::route(gsi, 0b11 << 2 | polarity, crate::arch::apic::id());
    *claimed |= 1 << irq;
    Some(gsi)
}

/// Re-enables `gsi` after the driver has serviced the device.
pub fn ack(gsi: u32) {
    if gsi < MAX_GSI {
        ioapic::set_masked(gsi, false);
    }
}

/// Called from the interrupt dispatcher for device vectors.
pub fn handle(gsi: u32) {
    // The SCI is serviced by the kernel itself (power button). A driver
    // may share its line; the driver still gets the interrupt.
    if crate::power::is_sci(gsi) {
        crate::power::sci();
        if BINDINGS.lock()[gsi as usize].is_none() {
            return;
        }
    }
    ioapic::mask_for_service(gsi);
    let target = BINDINGS.lock()[gsi as usize].as_ref().map(|b| (b.notification.clone(), b.bits));
    if let Some((n, bits)) = target {
        n.signal(bits);
    }
}

/// First interrupt vector used for message-signalled interrupts (MSI/MSI-X).
pub const MSI_BASE: u8 = 128;
/// Number of MSI vectors.
pub const MSI_COUNT: usize = 64;

static MSI: SpinLock<[(bool, Option<Binding>); MSI_COUNT]> =
    SpinLock::new([const { (false, None) }; MSI_COUNT]);

/// Reserves a free MSI vector. Returns the CPU vector number.
pub fn alloc_msi() -> Option<u8> {
    let mut table = MSI.lock();
    let i = table.iter().position(|e| !e.0)?;
    table[i].0 = true;
    Some(MSI_BASE + i as u8)
}

/// Binds an MSI vector to a notification.
pub fn bind_msi(vector: u8, notification: Arc<Notification>, bits: u64) -> bool {
    let Some(i) = (vector as usize).checked_sub(MSI_BASE as usize).filter(|&i| i < MSI_COUNT)
    else {
        return false;
    };
    MSI.lock()[i].1 = Some(Binding { notification, bits });
    true
}

/// Called from the interrupt dispatcher for MSI vectors. MSIs are edge
/// events with nothing to mask: the notification is simply signalled.
pub fn handle_msi(vector: u8) {
    let i = (vector - MSI_BASE) as usize;
    let target = MSI.lock()[i].1.as_ref().map(|b| (b.notification.clone(), b.bits));
    if let Some((n, bits)) = target {
        n.signal(bits);
    }
}
