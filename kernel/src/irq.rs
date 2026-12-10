//! Forwarding of device interrupts to userspace drivers.
//!
//! A driver holding an IRQ capability binds the line to one of its
//! notifications. When the interrupt fires, the kernel masks the line,
//! signals the notification and acknowledges the CPU. The driver services
//! the device and calls `irq_ack`, which unmasks the line again. Masking
//! until the ack makes this work for edge- and level-triggered lines.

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
    ioapic::set_masked(gsi, true);
    let target = BINDINGS.lock()[gsi as usize].as_ref().map(|b| (b.notification.clone(), b.bits));
    if let Some((n, bits)) = target {
        n.signal(bits);
    }
}
