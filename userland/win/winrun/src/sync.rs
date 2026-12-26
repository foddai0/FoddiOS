//! Objects a thread can wait for: events, mutexes, semaphores, threads and
//! processes; and the job objects and I/O completion ports that live with
//! them (`jobs`).
//!
//! All of them change only under the winrun lock. A waiting thread checks
//! its objects, and if none is ready sleeps (without the lock) on one
//! futex word that every change bumps; it then checks again. Simple and
//! correct; a wake-up may find nothing to take and go back to sleep.
//! Other processes end without bumping that word, so a wait that includes
//! a running process looks again every `PROCESS_POLL_MS` milliseconds.

use crate::threads;
use alloc::sync::Arc;
use alloc::sync::Weak;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, Ordering};
use libfoddi::ipc::{self, Handle};
use libfoddi::{process, syscall, winobj};

pub enum Kind {
    Event {
        manual: bool,
        set: bool,
    },
    /// `owner` is a thread id, 0 when free; `count` the recursion depth;
    /// `abandoned` when its owner ended holding it, until a wait takes it.
    Mutex {
        owner: u32,
        count: u32,
        abandoned: bool,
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
    /// A named object kept by `winobj` (`named`): its id there and its
    /// kind (`winobj::KIND_*`).
    Named {
        id: u64,
        kind: u64,
        /// The private name an anonymous object got when it was passed to
        /// another process ([`publish`]); `None` for objects the program
        /// named itself.
        public: Option<alloc::string::String>,
    },
    /// A job object (`jobs`). Never signaled: winrun has no end-of-job
    /// time limit, the only thing that signals one.
    Job(alloc::boxed::Box<crate::jobs::Job>),
    /// An I/O completion port: its packets, oldest first. Taken with
    /// `wait_port`, not by the wait functions.
    Port(alloc::collections::VecDeque<crate::jobs::Packet>),
    /// An access token (`security`).
    Token(alloc::boxed::Box<crate::security::Token>),
    /// A window station or a desktop (`api::winsta`), by name.
    Station {
        name: alloc::string::String,
        desktop: bool,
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
pub fn changed() {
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
        if !has_kernel_handle(*process) {
            return None;
        }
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
            // Asked of the server, in `wait`.
            Kind::Process { .. }
            | Kind::Named { .. }
            | Kind::Job(_)
            | Kind::Port(_)
            | Kind::Token(_)
            | Kind::Station { .. } => false,
        }
    }

    /// Takes the object for thread `me` (it is ready); true when it was an
    /// abandoned mutex.
    fn take(&self, me: u32) -> bool {
        match self.kind() {
            Kind::Event { manual, set } => {
                if !*manual {
                    *set = false;
                }
            }
            Kind::Mutex { owner, count, abandoned } => {
                *owner = me;
                *count += 1;
                return core::mem::take(abandoned);
            }
            Kind::Semaphore { count, .. } => *count -= 1,
            Kind::Thread { .. }
            | Kind::Process { .. }
            | Kind::Named { .. }
            | Kind::Job(_)
            | Kind::Port(_)
            | Kind::Token(_)
            | Kind::Station { .. } => {}
        }
        false
    }

    /// The `winobj` id of a named object of `kind`.
    pub fn named(&self, kind: u64) -> Option<u64> {
        match *self.kind() {
            Kind::Named { id, kind: k, .. } if k == kind => Some(id),
            _ => None,
        }
    }

    pub fn set_event(&self, on: bool) -> bool {
        if let Some(id) = self.named(winobj::KIND_EVENT) {
            return crate::named::set_event(id, on as u64);
        }
        let Kind::Event { set, .. } = self.kind() else { return false };
        *set = on;
        if on {
            changed();
        }
        true
    }

    /// Releases a mutex held by thread `me`; false if it does not hold it.
    pub fn release_mutex(&self, me: u32) -> bool {
        if let Some(id) = self.named(winobj::KIND_MUTEX) {
            return crate::named::release_mutex(id, me);
        }
        let Kind::Mutex { owner, count, .. } = self.kind() else { return false };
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
        if let Some(id) = self.named(winobj::KIND_SEMAPHORE) {
            return crate::named::release_semaphore(id, n);
        }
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

/// The kernel handle of the process object that stands for this process
/// itself (`OpenProcess` of its own id, `DuplicateHandle` of
/// `GetCurrentProcess()`): there is none, and it never ends while seen.
pub const SELF_PROCESS: Handle = Handle::MAX;

/// The kernel handle of a process object for another process that this
/// one has no kernel handle for: an inherited handle to the parent
/// (`OP_PROCESS`). It names the process (`GetProcessId`) and is never
/// signaled.
pub const OTHER_PROCESS: Handle = Handle::MAX - 1;

/// Whether a process object's kernel handle is a real one.
pub fn has_kernel_handle(process: Handle) -> bool {
    process != SELF_PROCESS && process != OTHER_PROCESS
}

/// The object of this process itself.
pub fn self_process() -> Arc<Waitable> {
    static mut SELF: Option<Arc<Waitable>> = None;
    // SAFETY: only used under the winrun lock.
    let slot = unsafe { &mut *core::ptr::addr_of_mut!(SELF) };
    slot.get_or_insert_with(|| {
        Arc::new(Waitable::new(Kind::Process {
            process: SELF_PROCESS,
            pid: syscall::getpid() as u32,
            code: None,
        }))
    })
    .clone()
}

impl Drop for Waitable {
    fn drop(&mut self) {
        match self.0.get_mut() {
            Kind::Process { process, .. } if has_kernel_handle(*process) => {
                let _ = ipc::cap_close(*process);
            }
            Kind::Named { id, .. } => crate::named::close(*id),
            Kind::Job(job) => job.closed(),
            _ => {}
        }
    }
}

/// No time limit (`INFINITE`).
pub const INFINITE: u32 = u32::MAX;

/// Named objects are asked again after this many milliseconds at first,
/// then less often, up to `NAMED_POLL_MAX_MS`.
const NAMED_POLL_MS: u64 = 1;
/// How often a wait looks at the network while sockets have events
/// selected (`WSAEventSelect`).
const SOCKET_POLL_MS: u64 = 20;
const NAMED_POLL_MAX_MS: u64 = 16;

/// The wait ended on object `index`; `abandoned` when that was a mutex
/// whose owner ended while holding it (`WAIT_ABANDONED`).
pub struct Woken {
    pub index: usize,
    pub abandoned: bool,
}

/// Waits for one (`all` false) or all of `objects`, at most `timeout_ms`
/// milliseconds. Returns the object that ended the wait (index 0 for
/// `all`), or `None` after the time. Called with the winrun lock held;
/// sleeps without it.
///
/// Named objects live in `winobj`: they are tried there (all of them at
/// once for `all`, after the others are ready) and the wait sleeps a few
/// milliseconds between tries, as nothing wakes it when another process
/// signals one.
pub fn wait(objects: &[Arc<Waitable>], all: bool, timeout_ms: u32) -> Option<Woken> {
    let me = threads::current_id();
    let start = syscall::uptime_ms();
    let named: Vec<(usize, u64)> = objects
        .iter()
        .enumerate()
        .filter_map(|(i, o)| match *o.kind() {
            Kind::Named { id, .. } => Some((i, id)),
            _ => None,
        })
        .collect();
    let ids: Vec<u64> = named.iter().map(|n| n.1).collect();
    let mut poll = NAMED_POLL_MS;
    loop {
        // Sockets with `WSAEventSelect` set their events from here.
        crate::api::winsock::poll_events();
        // Overlapped I/O finishes from here too (ADR-0132).
        crate::aio::poll();
        if all {
            let local_ready =
                objects.iter().all(|o| matches!(o.kind(), Kind::Named { .. }) || o.ready(me));
            if local_ready {
                let mut abandoned = false;
                let taken = if ids.is_empty() {
                    true
                } else {
                    match crate::named::try_wait(&ids, true, me) {
                        Ok(Some((_, a))) => {
                            abandoned = a;
                            true
                        }
                        _ => false,
                    }
                };
                if taken {
                    for o in objects.iter().filter(|o| !matches!(o.kind(), Kind::Named { .. })) {
                        abandoned |= o.take(me);
                    }
                    return Some(Woken { index: 0, abandoned });
                }
            }
        } else {
            if let Some(i) = objects.iter().position(|o| o.ready(me)) {
                let abandoned = objects[i].take(me);
                if let Kind::Process { pid, .. } = *objects[i].kind() {
                    crate::api::procapi::drain_console(Some(pid));
                }
                return Some(Woken { index: i, abandoned });
            }
            if !ids.is_empty()
                && let Ok(Some((k, abandoned))) = crate::named::try_wait(&ids, false, me)
            {
                return Some(Woken { index: named[k].0, abandoned });
            }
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
        let left = if crate::api::winsock::selecting() { left.min(SOCKET_POLL_MS) } else { left };
        let left = if crate::aio::pending() { left.min(crate::aio::POLL_MS) } else { left };
        let left = if ids.is_empty() {
            left
        } else {
            let l = left.min(poll);
            poll = (poll * 2).min(NAMED_POLL_MAX_MS);
            l
        };
        let seen = CHANGES.load(Ordering::Acquire);
        threads::call_out(|| syscall::futex_wait(CHANGES.as_ptr(), seen, left));
    }
}

/// Takes the oldest packet of completion port `port`, waiting at most
/// `timeout_ms` milliseconds for one. Job objects post their events from
/// here (`jobs::poll`): their processes end without waking anybody, so
/// while a job has running processes the wait looks again every
/// `PROCESS_POLL_MS` milliseconds. Called with the winrun lock held.
pub fn wait_port(port: &Waitable, timeout_ms: u32) -> Option<crate::jobs::Packet> {
    let start = syscall::uptime_ms();
    loop {
        crate::jobs::poll();
        crate::aio::poll();
        let Kind::Port(packets) = port.kind() else { return None };
        if let Some(p) = packets.pop_front() {
            return Some(p);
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
        let left = if crate::jobs::watching() { left.min(PROCESS_POLL_MS) } else { left };
        let left = if crate::aio::pending() { left.min(crate::aio::POLL_MS) } else { left };
        let seen = CHANGES.load(Ordering::Acquire);
        threads::call_out(|| syscall::futex_wait(CHANGES.as_ptr(), seen, left));
    }
}

/// The mutexes of this process, to abandon those a thread holds when it
/// ends.
struct Mutexes(UnsafeCell<Vec<Weak<Waitable>>>);

// SAFETY: only used under the winrun lock.
unsafe impl Sync for Mutexes {}

static MUTEXES: Mutexes = Mutexes(UnsafeCell::new(Vec::new()));

/// A new mutex of this process, owned by thread `owner` (0: free).
pub fn new_mutex(owner: u32) -> Arc<Waitable> {
    let m = Arc::new(Waitable::new(Kind::Mutex {
        owner,
        count: (owner != 0) as u32,
        abandoned: false,
    }));
    // SAFETY: under the winrun lock; no reference is kept.
    let all = unsafe { &mut *MUTEXES.0.get() };
    all.retain(|w| w.strong_count() > 0);
    all.push(Arc::downgrade(&m));
    m
}

/// Thread `thread` ends: the mutexes it holds are abandoned (the next wait
/// on one gets `WAIT_ABANDONED`), here and in `winobj`.
pub fn thread_exited(thread: u32) {
    // SAFETY: under the winrun lock; no reference is kept.
    let all = unsafe { &mut *MUTEXES.0.get() };
    let mut freed = false;
    for m in all.iter().filter_map(Weak::upgrade) {
        if let Kind::Mutex { owner, count, abandoned } = m.kind()
            && *owner == thread
        {
            *owner = 0;
            *count = 0;
            *abandoned = true;
            freed = true;
        }
    }
    if freed {
        changed();
    }
    crate::named::thread_ended(thread);
}

/// Makes an anonymous event or semaphore (or one already published) known
/// to `winobj` under a private name, so that another process can open it:
/// a handle inherited by a child or duplicated into one. The object keeps
/// its state and becomes a named one in this process too. Returns the
/// name and the `winobj` kind.
pub fn publish(w: &Waitable) -> Result<(alloc::string::String, u64), u32> {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let (kind, args) = match *w.kind() {
        Kind::Named { kind, public: Some(ref name), .. } => return Ok((name.clone(), kind)),
        Kind::Event { manual, set } => (winobj::KIND_EVENT, [manual as u64, set as u64, 0]),
        Kind::Semaphore { count, max } => (winobj::KIND_SEMAPHORE, [count as u64, max as u64, 0]),
        _ => return Err(crate::api::error::NOT_SUPPORTED),
    };
    let name = alloc::format!(
        "\\FoddiOS\\Passed\\{}-{}",
        syscall::getpid(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let found = crate::named::create(kind, &name, args, None)
        .map_err(|_| crate::api::error::NOT_ENOUGH_MEMORY)?;
    *w.kind() = Kind::Named { id: found.id, kind, public: Some(name.clone()) };
    // Threads waiting on it look again, now at the named object.
    changed();
    Ok((name, kind))
}
