//! System-wide event counters for the Task Manager's performance view
//! (`sys_perf`, ADR-0072).

use core::sync::atomic::{AtomicU64, Ordering};

/// Thread switches done by the scheduler.
pub static SWITCHES: AtomicU64 = AtomicU64::new(0);
/// Hardware interrupts taken (vectors 32 and up).
pub static INTERRUPTS: AtomicU64 = AtomicU64::new(0);
/// System calls made.
pub static SYSCALLS: AtomicU64 = AtomicU64::new(0);

/// Adds one to `counter`.
#[inline]
pub fn bump(counter: &AtomicU64) {
    counter.fetch_add(1, Ordering::Relaxed);
}

/// Reads `counter`.
pub fn get(counter: &AtomicU64) -> u64 {
    counter.load(Ordering::Relaxed)
}
