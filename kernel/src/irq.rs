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

/// Re-enables `gsi` after the driver has serviced the device.
pub fn ack(gsi: u32) {
    if gsi < MAX_GSI {
        ioapic::set_masked(gsi, false);
    }
}

/// Called from the interrupt dispatcher for device vectors.
pub fn handle(gsi: u32) {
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
