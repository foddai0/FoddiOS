//! User processes.
//!
//! A process is an isolated address space plus the threads running in it
//! (one thread per process for now). Its user half is private; the kernel
//! half is shared by every address space but only accessible in ring 0.

pub mod elf;

use crate::mm::paging::{self, Flags};
use crate::mm::{PAGE_SIZE, frame};
use crate::sched::{self, Priority, ThreadId};
use alloc::string::String;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};

pub type Pid = u64;

/// Top of the user stack (exclusive) and its size.
pub const USER_STACK_TOP: u64 = 0x0000_7fff_ffff_0000;
pub const USER_STACK_SIZE: u64 = 64 * 1024;

static NEXT_PID: AtomicU64 = AtomicU64::new(1);

pub struct Process {
    pub pid: Pid,
    pub name: String,
    /// Physical address of the PML4.
    pub root: u64,
}

impl Drop for Process {
    fn drop(&mut self) {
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
pub fn spawn(name: &str, image: &[u8]) -> Result<(Pid, ThreadId), SpawnError> {
    let root = paging::new_root().ok_or(SpawnError::OutOfMemory)?;
    let process = Arc::new(Process {
        pid: NEXT_PID.fetch_add(1, Ordering::Relaxed),
        name: String::from(name),
        root,
    });

    let entry = elf::load(root, image).map_err(SpawnError::BadExecutable)?;
    let stack_flags = Flags::PRESENT
        .union(Flags::USER)
        .union(Flags::WRITABLE)
        .union(Flags::NO_EXECUTE);
    let mut page = USER_STACK_TOP - USER_STACK_SIZE;
    while page < USER_STACK_TOP {
        let phys = frame::alloc_zeroed().ok_or(SpawnError::OutOfMemory)?;
        paging::map_in(root, page, phys, stack_flags).map_err(|_| SpawnError::OutOfMemory)?;
        page += PAGE_SIZE;
    }

    let pid = process.pid;
    let tid = sched::spawn_user(process, entry, USER_STACK_TOP - 16, Priority::Normal);
    Ok((pid, tid))
}

/// Starts a program from the initrd.
pub fn spawn_from_initrd(name: &str) -> Result<(Pid, ThreadId), SpawnError> {
    let image = crate::initrd::find(name).ok_or(SpawnError::NotFound)?;
    spawn(name, image)
}
