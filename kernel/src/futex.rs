//! Futexes: waiting in the kernel for a word of user memory to change.
//!
//! User code builds its locks, events and condition variables on a 32-bit
//! word it changes with atomic instructions; only when a thread has to wait
//! does it call `futex_wait(address, expected)`, which blocks if the word
//! still holds `expected`. Whoever changes the word calls `futex_wake`.
//! Waiters are found by process and address: a futex is private to the
//! threads of one process.
//!
//! The check of the word and the listing of the waiter happen under the
//! waiters' lock, so a wake-up on another processor cannot slip in
//! between (ADR-0141); one that comes before the thread has blocked makes
//! its block return at once (see `sched::wake`).

use crate::arch::context::without_interrupts;
use crate::arch::interrupts;
use crate::proc::Pid;
use crate::sched::{self, ThreadId};
use crate::sync::SpinLock;
use alloc::vec::Vec;

struct Waiter {
    pid: Pid,
    address: u64,
    thread: ThreadId,
}

static WAITERS: SpinLock<Vec<Waiter>> = SpinLock::new(Vec::new());

pub enum WaitResult {
    /// Woken by `futex_wake`.
    Woken,
    /// The word did not hold the expected value.
    Changed,
    /// The timeout passed (or the process is ending).
    TimedOut,
}

/// Blocks the running thread while the word read by `read` equals
/// `expected`, for at most `timeout_ms` milliseconds (`None`: no limit).
/// `read` returns `None` if the address is not readable user memory.
pub fn wait(
    pid: Pid,
    address: u64,
    expected: u32,
    timeout_ms: Option<u64>,
    read: impl FnOnce() -> Option<u32>,
) -> Option<WaitResult> {
    let me = sched::current();
    let deadline = timeout_ms
        .map(|ms| interrupts::ticks() + ms.div_ceil(1000 / interrupts::TICK_HZ as u64).max(1));
    let blocked = without_interrupts(|| {
        // The word is read and the waiter listed under the lock that
        // `wake` takes, so a change and its wake on another processor
        // come either before the read or after the waiter is listed.
        let mut waiters = WAITERS.lock();
        let value = read()?;
        if value != expected {
            return Some(false);
        }
        waiters.push(Waiter { pid, address, thread: me });
        sched::note_wait(sched::Wait::Futex(address));
        sched::prepare_block_until(deadline);
        drop(waiters);
        sched::schedule();
        Some(true)
    })?;
    if !blocked {
        return Some(WaitResult::Changed);
    }
    // `wake` removes the waiters it wakes: still listed means the timer or
    // the end of the process woke us.
    let mut waiters = WAITERS.lock();
    Some(match waiters.iter().position(|w| w.thread == me) {
        Some(i) => {
            waiters.swap_remove(i);
            WaitResult::TimedOut
        }
        None => WaitResult::Woken,
    })
}

/// Wakes up to `count` threads of process `pid` waiting on `address`.
/// Returns how many.
pub fn wake(pid: Pid, address: u64, count: u64) -> u64 {
    let mut woken = Vec::new();
    {
        let mut waiters = WAITERS.lock();
        let mut i = 0;
        while i < waiters.len() && (woken.len() as u64) < count {
            if waiters[i].pid == pid && waiters[i].address == address {
                // Keep the order: the longest waiter goes first.
                woken.push(waiters.remove(i).thread);
            } else {
                i += 1;
            }
        }
    }
    for &t in &woken {
        sched::wake(t);
    }
    woken.len() as u64
}
