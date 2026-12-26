//! Job objects and the events they post to I/O completion ports, from
//! Microsoft's public documentation of the job object functions
//! (ADR-0130).
//!
//! A job is kept by the process that created it. Its members are the
//! children it was given (`AssignProcessToJobObject`), or the process
//! itself. What a job limits is carried out where it can be:
//!
//! - the active process limit by the job, when a process is assigned;
//! - kill on job close by the job, when its last handle closes;
//! - the committed memory limit and the clipboard restrictions by the
//!   member itself: a child still waiting at its set-up gate gets them
//!   through the set-up channel (`control::limit`), the process itself
//!   directly.
//!
//! The other limits (time, working set, affinity, priority, the other
//! user-interface restrictions) are kept and reported but not carried out.
//! Processes that members start are not members themselves yet.

use crate::sync::{Kind, Waitable};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use libfoddi::{println, syscall};

/// `JOB_OBJECT_LIMIT_*`.
pub const LIMIT_ACTIVE_PROCESS: u32 = 0x8;
pub const LIMIT_PROCESS_MEMORY: u32 = 0x100;
pub const LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;

/// `JOB_OBJECT_UILIMIT_*` that winrun carries out.
pub const UI_READ_CLIPBOARD: u32 = 0x2;
pub const UI_WRITE_CLIPBOARD: u32 = 0x4;

/// `JOB_OBJECT_MSG_*`: what a job posts to its completion port, as the
/// packet's byte count.
pub const MSG_ACTIVE_PROCESS_LIMIT: u32 = 3;
pub const MSG_ACTIVE_PROCESS_ZERO: u32 = 4;
pub const MSG_NEW_PROCESS: u32 = 6;
pub const MSG_EXIT_PROCESS: u32 = 7;
pub const MSG_ABNORMAL_EXIT_PROCESS: u32 = 8;

/// One completion packet: the byte count, the completion key and the
/// `OVERLAPPED` pointer (for job events: the process id).
#[derive(Clone, Copy)]
pub struct Packet {
    pub bytes: u32,
    pub key: u64,
    pub overlapped: u64,
    /// The Win32 error the I/O ended with (0: success).
    pub error: u32,
}

struct Member {
    /// The child's process object; `None` for this process itself.
    object: Option<Arc<Waitable>>,
    pid: u32,
    ended: bool,
}

/// The limits set with `SetInformationJobObject`, as the program gave
/// them.
#[derive(Clone, Copy, Default)]
pub struct Limits {
    pub flags: u32,
    pub active: u32,
    pub process_time: i64,
    pub job_time: i64,
    pub min_working_set: u64,
    pub max_working_set: u64,
    pub affinity: u64,
    pub priority: u32,
    pub scheduling: u32,
    pub process_memory: u64,
    pub job_memory: u64,
    pub ui: u32,
}

pub struct Job {
    pub limits: Limits,
    members: Vec<Member>,
    /// The completion port and the key its packets carry.
    port: Option<(Weak<Waitable>, u64)>,
    /// Processes ever assigned, and those ended by `TerminateJobObject`.
    pub total: u32,
    pub terminated: u32,
    /// `ACTIVE_PROCESS_ZERO` was posted since the last process joined.
    zero_posted: bool,
}

/// Every job of this process, to look at their members from `poll`.
struct Jobs(UnsafeCell<Vec<Weak<Waitable>>>);

// SAFETY: only used under the winrun lock.
unsafe impl Sync for Jobs {}

static JOBS: Jobs = Jobs(UnsafeCell::new(Vec::new()));

fn jobs() -> &'static mut Vec<Weak<Waitable>> {
    // SAFETY: under the winrun lock; callers keep the reference only
    // while they hold it.
    unsafe { &mut *JOBS.0.get() }
}

/// A new job, kept in the list `poll` walks.
pub fn create() -> Arc<Waitable> {
    let job = Job {
        limits: Limits::default(),
        members: Vec::new(),
        port: None,
        total: 0,
        terminated: 0,
        zero_posted: false,
    };
    let w = Arc::new(Waitable::new(Kind::Job(alloc::boxed::Box::new(job))));
    let all = jobs();
    all.retain(|j| j.strong_count() > 0);
    all.push(Arc::downgrade(&w));
    w
}

/// Adds a packet to completion port `port`.
pub fn post(port: &Waitable, packet: Packet) -> bool {
    let Kind::Port(packets) = port.kind() else { return false };
    packets.push_back(packet);
    crate::sync::changed();
    true
}

/// Whether any job has a child that still runs (so a port wait polls).
pub fn watching() -> bool {
    jobs().iter().filter_map(Weak::upgrade).any(|w| match w.kind() {
        Kind::Job(j) => {
            j.port.is_some() && j.members.iter().any(|m| !m.ended && m.object.is_some())
        }
        _ => false,
    })
}

/// Looks at the members of every job: those that ended since the last
/// look are posted to the job's port, then `ACTIVE_PROCESS_ZERO` once
/// none runs.
pub fn poll() {
    for w in jobs().clone().iter().filter_map(Weak::upgrade) {
        if let Kind::Job(j) = w.kind() {
            j.poll();
        }
    }
}

/// Whether any job of this process has `pid` as a member.
pub fn any_has(pid: u32) -> bool {
    jobs().iter().filter_map(Weak::upgrade).any(|w| matches!(w.kind(), Kind::Job(j) if j.has(pid)))
}

/// Exit codes from the NTSTATUS error range mean the process crashed.
fn abnormal(code: u32) -> bool {
    code >= 0xC000_0000
}

impl Job {
    fn send(&self, bytes: u32, pid: u32) {
        if let Some((port, key)) = &self.port
            && let Some(port) = port.upgrade()
        {
            post(&port, Packet { bytes, key: *key, overlapped: pid as u64, error: 0 });
        }
    }

    /// Posts what changed since the last look (see `poll`).
    pub fn poll_now(&mut self) {
        self.poll();
    }

    fn poll(&mut self) {
        let mut ended = Vec::new();
        for m in self.members.iter_mut().filter(|m| !m.ended) {
            if let Some(code) = m.object.as_ref().and_then(|o| o.process_code()) {
                m.ended = true;
                ended.push((m.pid, code));
            }
        }
        for (pid, code) in ended {
            let msg = if abnormal(code) { MSG_ABNORMAL_EXIT_PROCESS } else { MSG_EXIT_PROCESS };
            self.send(msg, pid);
        }
        if !self.zero_posted && self.total > 0 && self.active() == 0 {
            self.zero_posted = true;
            self.send(MSG_ACTIVE_PROCESS_ZERO, 0);
        }
    }

    /// Members that still run.
    pub fn active(&self) -> u32 {
        self.members.iter().filter(|m| !m.ended).count() as u32
    }

    /// The process ids of the members that still run.
    pub fn pids(&self) -> Vec<u32> {
        self.members.iter().filter(|m| !m.ended).map(|m| m.pid).collect()
    }

    pub fn has(&self, pid: u32) -> bool {
        self.members.iter().any(|m| m.pid == pid)
    }

    pub fn set_port(&mut self, port: &Arc<Waitable>, key: u64) {
        self.port = Some((Arc::downgrade(port), key));
    }

    /// The committed memory a member may have (0: no limit).
    fn memory_limit(&self) -> u64 {
        if self.limits.flags & LIMIT_PROCESS_MEMORY != 0 { self.limits.process_memory } else { 0 }
    }

    /// Adds a process (`object` `None`: this process). Fails with
    /// `ERROR_NOT_ENOUGH_QUOTA` past the active process limit.
    pub fn assign(&mut self, object: Option<Arc<Waitable>>, pid: u32) -> Result<(), u32> {
        self.poll();
        if self.has(pid) {
            return Ok(());
        }
        if self.limits.flags & LIMIT_ACTIVE_PROCESS != 0 && self.active() >= self.limits.active {
            self.send(MSG_ACTIVE_PROCESS_LIMIT, 0);
            return Err(ERROR_NOT_ENOUGH_QUOTA);
        }
        self.members.push(Member { object, pid, ended: false });
        self.total += 1;
        self.zero_posted = false;
        self.apply(pid);
        self.send(MSG_NEW_PROCESS, pid);
        Ok(())
    }

    /// Hands the limits to member `pid`, where it can still take them.
    fn apply(&self, pid: u32) {
        let (flags, memory, ui) = (self.limits.flags, self.memory_limit(), self.limits.ui);
        if pid == syscall::getpid() as u32 {
            set_own(flags, memory, ui);
        } else if crate::control::reachable(pid) {
            if let Err(e) = crate::control::limit(pid, flags, memory, ui) {
                println!("winrun: cannot hand process {pid} its job's limits: error {e}");
            }
        } else if flags & LIMIT_PROCESS_MEMORY != 0 || ui != 0 {
            println!(
                "winrun: process {pid} joined a job while running; its limits are not applied"
            );
        }
    }

    /// New limits reach the members that can take them.
    pub fn limits_changed(&self) {
        for m in self.members.iter().filter(|m| !m.ended) {
            self.apply(m.pid);
        }
    }

    /// `TerminateJobObject`: ends every running child with `code`.
    pub fn terminate(&mut self, code: u32) -> u32 {
        let mut n = 0;
        for m in self.members.iter().filter(|m| !m.ended) {
            if let Some(o) = &m.object
                && end(o, code)
            {
                n += 1;
            }
        }
        self.terminated += n;
        self.poll();
        n
    }

    /// The last handle closed: with kill on job close, the running
    /// children end (with exit code 0).
    pub fn closed(&mut self) {
        if self.limits.flags & LIMIT_KILL_ON_JOB_CLOSE == 0 {
            return;
        }
        let mut n = 0;
        for m in self.members.iter().filter(|m| !m.ended) {
            if let Some(o) = &m.object
                && end(o, 0)
            {
                n += 1;
            }
        }
        if n > 0 {
            println!("winrun: job closed, {n} process(es) in it ended");
        }
    }
}

/// Ends a child process.
fn end(o: &Waitable, code: u32) -> bool {
    let Kind::Process { process, .. } = o.kind() else { return false };
    if !crate::sync::has_kernel_handle(*process) {
        return false;
    }
    if libfoddi::process::terminate(*process, code as i32).is_err() {
        return false;
    }
    o.process_code();
    true
}

pub const ERROR_NOT_ENOUGH_QUOTA: u32 = 1816;

// ---- This process as a member -----------------------------------------------

/// The limits of the job this process is in, if any.
struct Own(UnsafeCell<Option<(u32, u64, u32)>>);

// SAFETY: only used under the winrun lock.
unsafe impl Sync for Own {}

static OWN: Own = Own(UnsafeCell::new(None));

fn own() -> &'static mut Option<(u32, u64, u32)> {
    // SAFETY: under the winrun lock (or before other threads exist, at
    // the set-up gate); no reference is kept.
    unsafe { &mut *OWN.0.get() }
}

/// This process is in a job with these limit flags, committed memory
/// limit (0: none) and user-interface restrictions.
pub fn set_own(flags: u32, memory: u64, ui: u32) {
    *own() = Some((flags, memory, ui));
}

/// Whether this process is in a job.
pub fn in_job() -> bool {
    own().is_some()
}

/// The job's limit flags, memory limit and UI restrictions for this
/// process.
pub fn own_limits() -> Option<(u32, u64, u32)> {
    *own()
}

/// Whether committing `more` bytes would pass this process's job limit.
pub fn over_memory(committed: u64, more: u64) -> bool {
    matches!(*own(), Some((_, limit, _)) if limit != 0 && committed.saturating_add(more) > limit)
}

/// Whether the job forbids `restriction` (`UI_*`).
pub fn ui_forbids(restriction: u32) -> bool {
    matches!(*own(), Some((_, _, ui)) if ui & restriction != 0)
}
