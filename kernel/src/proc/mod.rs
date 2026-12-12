//! User processes.
//!
//! A process is an isolated address space plus the threads running in it
//! (see `thread_create`). Its user half is private; the kernel
//! half is shared by every address space but only accessible in ring 0.

pub mod elf;

use crate::cap::{CapTable, Capability};
use crate::mm::memobj::MemoryObject;
use crate::mm::paging::{self, Flags};
use crate::mm::{PAGE_SIZE, frame};
use crate::sched::{self, Priority, ThreadId};
use crate::sync::SpinLock;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

pub type Pid = u64;

/// Top of the user stack (exclusive) and its size.
pub const USER_STACK_TOP: u64 = 0x0000_7fff_ffff_0000;
pub const USER_STACK_SIZE: u64 = 64 * 1024;

static NEXT_PID: AtomicU64 = AtomicU64::new(1);

/// Exit code reported for a process killed by the kernel (CPU exception).
pub const KILLED: i64 = -1;

/// The part of a process that outlives it: whether and how it ended, and
/// who wants to know. Process capabilities point here.
pub struct ProcessStatus {
    pub pid: Pid,
    state: SpinLock<StatusState>,
}

#[derive(Default)]
struct StatusState {
    exit_code: Option<i64>,
    watch: Option<(Arc<crate::ipc::Notification>, u64)>,
}

impl ProcessStatus {
    /// The exit code, or `None` while the process runs.
    pub fn exit_code(&self) -> Option<i64> {
        self.state.lock().exit_code
    }

    /// Signals `bits` on `n` when the process ends (immediately if it already has).
    pub fn watch(&self, n: Arc<crate::ipc::Notification>, bits: u64) {
        let ended = {
            let mut st = self.state.lock();
            st.watch = Some((n.clone(), bits));
            st.exit_code.is_some()
        };
        if ended {
            n.signal(bits);
        }
    }

    /// Records the exit code (the first one counts) and notifies the
    /// watcher.
    pub(crate) fn ended(&self, code: i64) {
        let watch = {
            let mut st = self.state.lock();
            if st.exit_code.is_some() {
                return;
            }
            st.exit_code = Some(code);
            st.watch.clone()
        };
        if let Some((n, bits)) = watch {
            n.signal(bits);
        }
    }
}

/// Records that the current process ends with `code` and notifies its
/// watcher. The caller then exits the thread.
pub fn record_exit(code: i64) {
    if let Some(p) = sched::current_process() {
        p.status.ended(code);
    }
}

pub struct Process {
    pub pid: Pid,
    pub name: String,
    pub status: Arc<ProcessStatus>,
    /// Physical address of the PML4.
    pub root: u64,
    pub caps: SpinLock<CapTable>,
    /// Memory objects mapped into this address space (kept alive while mapped).
    pub mappings: SpinLock<Vec<Mapping>>,
}

/// A memory object mapped by `mem_map`.
pub struct Mapping {
    pub virt: u64,
    pub object: Arc<MemoryObject>,
    /// The capability it was mapped through allowed writing.
    pub may_write: bool,
}

impl Drop for Process {
    fn drop(&mut self) {
        // Shared frames are skipped by `free_root` (SHARED bit); the objects
        // in `mappings` are released after the page tables are gone.
        // SAFETY: the last reference is gone, so no thread runs in this
        // address space and it is not loaded in CR3 (the scheduler switches
        // CR3 before a dead thread is reaped).
        unsafe { paging::free_root(self.root) };
    }
}

#[derive(Debug)]
pub enum SpawnError {
    NotFound,
    BadExecutable(elf::ElfError),
    OutOfMemory,
}

impl core::fmt::Display for SpawnError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            SpawnError::NotFound => write!(f, "program not found"),
            SpawnError::BadExecutable(e) => write!(f, "{e}"),
            SpawnError::OutOfMemory => write!(f, "out of memory"),
        }
    }
}

/// Creates a process from an ELF image and starts its main thread.
/// `caps` become the process's first capabilities, at handles 0, 1, 2...
pub fn spawn(
    name: &str,
    image: &[u8],
    caps: Vec<Capability>,
    args: [u64; 4],
) -> Result<(Pid, ThreadId), SpawnError> {
    spawn_with_status(name, image, caps, args).map(|(pid, tid, _)| (pid, tid))
}

/// Like [`spawn`], also returning the process status object.
pub fn spawn_with_status(
    name: &str,
    image: &[u8],
    caps: Vec<Capability>,
    args: [u64; 4],
) -> Result<(Pid, ThreadId, Arc<ProcessStatus>), SpawnError> {
    let root = paging::new_root().ok_or(SpawnError::OutOfMemory)?;
    let mut table = CapTable::default();
    for cap in caps {
        table.insert(cap).ok_or(SpawnError::OutOfMemory)?;
    }
    let pid = NEXT_PID.fetch_add(1, Ordering::Relaxed);
    let process = Arc::new(Process {
        pid,
        status: Arc::new(ProcessStatus { pid, state: SpinLock::new(StatusState::default()) }),
        name: String::from(name),
        root,
        caps: SpinLock::new(table),
        mappings: SpinLock::new(Vec::new()),
    });

    let entry = elf::load(root, image).map_err(SpawnError::BadExecutable)?;
    let stack_flags =
        Flags::PRESENT.union(Flags::USER).union(Flags::WRITABLE).union(Flags::NO_EXECUTE);
    let mut page = USER_STACK_TOP - USER_STACK_SIZE;
    while page < USER_STACK_TOP {
        let phys = frame::alloc_zeroed().ok_or(SpawnError::OutOfMemory)?;
        paging::map_in(root, page, phys, stack_flags).map_err(|_| SpawnError::OutOfMemory)?;
        page += PAGE_SIZE;
    }

    let status = process.status.clone();
    let tid = sched::spawn_user(process, entry, USER_STACK_TOP - 16, args, Priority::Normal, 0);
    Ok((pid, tid, status))
}

/// Starts a program from the initrd.
pub fn spawn_from_initrd(name: &str) -> Result<(Pid, ThreadId), SpawnError> {
    spawn_from_initrd_with(name, Vec::new(), [0; 4])
}

/// Starts a program from the initrd with initial capabilities.
pub fn spawn_from_initrd_with(
    name: &str,
    caps: Vec<Capability>,
    args: [u64; 4],
) -> Result<(Pid, ThreadId), SpawnError> {
    let image = crate::initrd::find(name).ok_or(SpawnError::NotFound)?;
    spawn(name, image, caps, args)
}
