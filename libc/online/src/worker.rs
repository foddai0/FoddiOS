//! A second thread for the network, so an app's window keeps answering
//! while a server takes its time: a queue of jobs in, a queue of results
//! out.

use alloc::collections::VecDeque;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, Ordering};

use libfoddi::{ipc, syscall};

/// The thread's stack: 512 KiB with nothing mapped below it.
const STACK: u64 = 0x7000_0000_0000;
const STACK_SIZE: u64 = 512 * 1024;

/// A queue between two threads.
pub struct Queue<T> {
    /// 0 free, 1 held, 2 held with a thread waiting.
    lock: AtomicU32,
    /// Counts the pushes: what [`Queue::wait`] sleeps on.
    pushed: AtomicU32,
    items: UnsafeCell<VecDeque<T>>,
}

// SAFETY: the items are only reached with the lock held, and move from one
// thread to the other whole.
unsafe impl<T: Send> Sync for Queue<T> {}

impl<T> Queue<T> {
    pub const fn new() -> Queue<T> {
        Queue {
            lock: AtomicU32::new(0),
            pushed: AtomicU32::new(0),
            items: UnsafeCell::new(VecDeque::new()),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut VecDeque<T>) -> R) -> R {
        if self.lock.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
            while self.lock.swap(2, Ordering::Acquire) != 0 {
                syscall::futex_wait(self.lock.as_ptr(), 2, syscall::FOREVER);
            }
        }
        // SAFETY: the lock is held.
        let r = f(unsafe { &mut *self.items.get() });
        if self.lock.swap(0, Ordering::Release) == 2 {
            syscall::futex_wake(self.lock.as_ptr(), 1);
        }
        r
    }

    pub fn push(&self, item: T) {
        self.with(|q| q.push_back(item));
        self.pushed.fetch_add(1, Ordering::Release);
        syscall::futex_wake(self.pushed.as_ptr(), 1);
    }

    pub fn pop(&self) -> Option<T> {
        self.with(|q| q.pop_front())
    }

    /// The next item, waiting for one.
    pub fn wait(&self) -> T {
        loop {
            let seen = self.pushed.load(Ordering::Acquire);
            if let Some(i) = self.pop() {
                return i;
            }
            syscall::futex_wait(self.pushed.as_ptr(), seen, syscall::FOREVER);
        }
    }

    /// Sleeps for `ms`, or until something is pushed.
    pub fn nap(&self, ms: u64) {
        let seen = self.pushed.load(Ordering::Acquire);
        if self.with(|q| q.is_empty()) {
            syscall::futex_wait(self.pushed.as_ptr(), seen, ms);
        }
    }
}

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Queue::new()
    }
}

/// Starts the thread at `entry`. Once per program.
pub fn start(entry: extern "C" fn(u64) -> !) -> Result<(), i64> {
    let mem = ipc::mem_create(STACK_SIZE)?;
    ipc::mem_map(mem, STACK)?;
    let _ = ipc::cap_close(mem);
    // As after a call: the stack pointer is 8 below a multiple of 16.
    let top = STACK + STACK_SIZE - 8;
    let r = syscall::thread_create(entry as *const () as u64, top, 0);
    if r > 0 { Ok(()) } else { Err(r) }
}
