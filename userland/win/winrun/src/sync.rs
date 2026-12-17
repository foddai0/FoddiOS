//! Objects a thread can wait for: events, mutexes, semaphores, threads and
//! processes.
//!
//! All of them change only under the winrun lock. A waiting thread checks
//! its objects, and if none is ready sleeps (without the lock) on one
//! futex word that every change bumps; it then checks again. Simple and
//! correct; a wake-up may find nothing to take and go back to sleep.
//! Other processes end without bumping that word, so a wait that includes
//! a running process looks again every `PROCESS_POLL_MS` milliseconds.

use crate::threads;
use alloc::sync::Arc;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, Ordering};
use libfoddi::ipc::{self, Handle};
use libfoddi::{process, syscall};

pub enum Kind {
    Event {
        manual: bool,
        set: bool,
    },
    /// `owner` is a thread id, 0 when free; `count` the recursion depth.
    Mutex {
        owner: u32,
        count: u32,
    },
    Semaphore {
        count: u32,
        max: u32,
    },
    Thread {
        id: u32,
        ended: bool,
        code: u32,
    },
    /// Another winrun process: `process` is the kernel's process handle,
    /// `code` its exit code once it ended.
    Process {
        process: Handle,
        pid: u32,
        code: Option<u32>,
    },
}

/// How often a wait that includes a running process looks again.
const PROCESS_POLL_MS: u64 = 10;

pub struct Waitable(UnsafeCell<Kind>);

// SAFETY: only touched while holding the winrun lock.
unsafe impl Sync for Waitable {}
// SAFETY: as above.
unsafe impl Send for Waitable {}

/// Bumped by every change that can make an object ready.
static CHANGES: AtomicU32 = AtomicU32::new(0);

/// Something became ready: wakes every waiting thread to look again.
fn changed() {
    CHANGES.fetch_add(1, Ordering::Release);
    syscall::futex_wake(CHANGES.as_ptr(), u64::MAX);
}

/// `GetExitCodeThread` for a thread that still runs.
pub const STILL_ACTIVE: u32 = 259;

impl Waitable {
    pub fn new(kind: Kind) -> Waitable {
        Waitable(UnsafeCell::new(kind))
    }

    pub fn thread() -> Waitable {
        Waitable::new(Kind::Thread { id: 0, ended: false, code: STILL_ACTIVE })
    }

    #[allow(clippy::mut_from_ref)]
    pub fn kind(&self) -> &mut Kind {
        // SAFETY: the caller holds the winrun lock and keeps the reference
        // only while it does.
        unsafe { &mut *self.0.get() }
    }

    pub fn set_thread_id(&self, thread: u32) {
        if let Kind::Thread { id, .. } = self.kind() {
            *id = thread;
        }
    }

    pub fn thread_ended(&self, exit_code: u32) {
        if let Kind::Thread { ended, code, .. } = self.kind() {
            *ended = true;
            *code = exit_code;
        }
        changed();
    }

    /// The exit code of a process object, once the process ended.
    pub fn process_code(&self) -> Option<u32> {
        let Kind::Process { process, code, .. } = self.kind() else { return None };
        if code.is_none() {
            // Windows exit codes are 32-bit; the kernel keeps them signed.
            *code = process::exit_code(*process).map(|c| c as u32);
        }
        *code
    }

    /// Whether the object is a process that still runs.
    fn running_process(&self) -> bool {
        matches!(self.kind(), Kind::Process { .. }) && self.process_code().is_none()
    }

    /// Whether a wait on the object by thread `me` would succeed now.
    fn ready(&self, me: u32) -> bool {
        if let Kind::Process { .. } = self.kind() {
            return self.process_code().is_some();
        }
        match self.kind() {
            Kind::Event { set, .. } => *set,
            Kind::Mutex { owner, .. } => *owner == 0 || *owner == me,
            Kind::Semaphore { count, .. } => *count > 0,
            Kind::Thread { ended, .. } => *ended,
            Kind::Process { .. } => false,
        }
    }

    /// Takes the object for thread `me` (it is ready).
    fn take(&self, me: u32) {
        match self.kind() {
            Kind::Event { manual, set } => {
                if !*manual {
                    *set = false;
                }
            }
            Kind::Mutex { owner, count } => {
                *owner = me;
                *count += 1;
            }
            Kind::Semaphore { count, .. } => *count -= 1,
            Kind::Thread { .. } | Kind::Process { .. } => {}
        }
    }

    pub fn set_event(&self, on: bool) -> bool {
        let Kind::Event { set, .. } = self.kind() else { return false };
        *set = on;
        if on {
            changed();
        }
        true
    }

    /// Releases a mutex held by thread `me`; false if it does not hold it.
    pub fn release_mutex(&self, me: u32) -> bool {
        let Kind::Mutex { owner, count } = self.kind() else { return false };
        if *owner != me || *count == 0 {
            return false;
        }
        *count -= 1;
        if *count == 0 {
            *owner = 0;
            changed();
        }
        true
    }

    /// Adds `n` to a semaphore; the count before, or `None` past its
    /// maximum (or for another kind of object).
    pub fn release_semaphore(&self, n: u32) -> Option<u32> {
        let Kind::Semaphore { count, max } = self.kind() else { return None };
        let before = *count;
        if n == 0 || n > *max - before {
            return None;
        }
        *count += n;
        changed();
        Some(before)
    }
}

impl Drop for Waitable {
    fn drop(&mut self) {
        if let Kind::Process { process, .. } = self.0.get_mut() {
            let _ = ipc::cap_close(*process);
        }
    }
}

/// No time limit (`INFINITE`).
pub const INFINITE: u32 = u32::MAX;

/// Waits for one (`all` false) or all of `objects`, at most `timeout_ms`
/// milliseconds. Returns the index of the object that ended the wait (0
/// for `all`), or `None` after the time. Called with the winrun lock held;
/// sleeps without it.
pub fn wait(objects: &[Arc<Waitable>], all: bool, timeout_ms: u32) -> Option<usize> {
    let me = threads::current_id();
    let start = syscall::uptime_ms();
    loop {
        if all {
            if objects.iter().all(|o| o.ready(me)) {
                objects.iter().for_each(|o| o.take(me));
                return Some(0);
            }
        } else if let Some(i) = objects.iter().position(|o| o.ready(me)) {
            objects[i].take(me);
            if let Kind::Process { pid, .. } = *objects[i].kind() {
                crate::api::procapi::drain_console(Some(pid));
            }
            return Some(i);
        }
        let left = if timeout_ms == INFINITE {
            syscall::FOREVER
        } else {
            let passed = syscall::uptime_ms() - start;
            if passed >= timeout_ms as u64 {
                return None;
            }
            timeout_ms as u64 - passed
        };
        let left = if objects.iter().any(|o| o.running_process()) {
            left.min(PROCESS_POLL_MS)
        } else {
            left
        };
        let seen = CHANGES.load(Ordering::Acquire);
        threads::call_out(|| syscall::futex_wait(CHANGES.as_ptr(), seen, left));
    }
}
