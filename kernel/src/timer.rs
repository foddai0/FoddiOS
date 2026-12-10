//! One-shot timers for userspace: after a delay the kernel signals bits on
//! a notification. Servers use them for timeouts and retransmissions.

use crate::ipc::Notification;
use crate::sync::SpinLock;
use alloc::sync::Arc;
use alloc::vec::Vec;

struct Timer {
    deadline: u64,
    notification: Arc<Notification>,
    bits: u64,
}

static TIMERS: SpinLock<Vec<Timer>> = SpinLock::new(Vec::new());

/// Most timers pending at once (all processes together).
const MAX_TIMERS: usize = 4096;

/// Signals `bits` on `notification` after `ms` milliseconds.
pub fn set(notification: Arc<Notification>, bits: u64, ms: u64) -> bool {
    let hz = crate::arch::interrupts::TICK_HZ as u64;
    let now = crate::arch::interrupts::ticks();
    let deadline = now + (ms * hz).div_ceil(1000).max(1);
    let mut timers = TIMERS.lock();
    if timers.len() >= MAX_TIMERS {
        return false;
    }
    timers.push(Timer { deadline, notification, bits });
    true
}

/// Called on every timer tick: fires the timers that are due.
pub fn tick(now: u64) {
    let mut due = Vec::new();
    {
        let mut timers = TIMERS.lock();
        let mut i = 0;
        while i < timers.len() {
            if timers[i].deadline <= now {
                due.push(timers.swap_remove(i));
            } else {
                i += 1;
            }
        }
    }
    for t in due {
        t.notification.signal(t.bits);
    }
}
