//! Anonymous pipes (`CreatePipe`), within a process and between the
//! processes that `CreateProcess` starts.
//!
//! A pipe is one memory object of `PIPE_SIZE` bytes that every process
//! holding an end maps: a header with the total number of bytes written
//! and read, the number of open read and write ends, and a change counter,
//! then a ring buffer. Only the writers move the write position and only
//! the readers move the read position. A blocked end sleeps on the change
//! counter: a futex wakes threads of the same process at once; another
//! process notices the change within `POLL_MS` (futexes do not cross
//! processes).
//!
//! The open-end counts tell a reader that all writers are gone (end of
//! file) and a writer that nobody reads (broken pipe). A process that ends
//! normally closes its ends (`close_all`); one that crashes leaves its
//! ends counted, like a handle leak.

use crate::layout::{PIPE_SLOTS, PIPES};
use crate::threads;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use libfoddi::ipc::{self, Handle};
use libfoddi::syscall;

/// Size of a pipe's memory object: header and buffer.
pub const PIPE_SIZE: u64 = 0x1_0000;
const HEADER: u64 = 64;
const CAPACITY: u64 = PIPE_SIZE - HEADER;
/// How often a blocked end looks again for changes made by another process.
const POLL_MS: u64 = 10;

#[repr(C)]
struct Header {
    written: AtomicU64,
    read: AtomicU64,
    readers: AtomicU32,
    writers: AtomicU32,
    changes: AtomicU32,
}

/// One mapping of a pipe in this process. Unmapped when the last handle
/// (and any read or write in progress) lets go of it.
pub struct Mapping {
    pub mem: Handle,
    base: u64,
    slot: usize,
}

/// One end of a pipe, behind a handle.
pub struct End {
    pub map: Arc<Mapping>,
    pub write: bool,
}

/// Mapping slots in use (`PIPES + slot * PIPE_SIZE`).
static mut SLOTS: Vec<bool> = Vec::new();

fn slots() -> &'static mut Vec<bool> {
    // SAFETY: only touched under the winrun lock.
    unsafe { &mut *core::ptr::addr_of_mut!(SLOTS) }
}

impl Mapping {
    /// Maps the pipe memory object `mem` (this mapping owns it).
    fn new(mem: Handle) -> Option<Arc<Mapping>> {
        let s = slots();
        let slot = match s.iter().position(|used| !used) {
            Some(i) => i,
            None if (s.len() as u64) < PIPE_SLOTS => {
                s.push(false);
                s.len() - 1
            }
            None => return None,
        };
        let base = PIPES + slot as u64 * PIPE_SIZE;
        ipc::mem_map(mem, base).ok()?;
        s[slot] = true;
        Some(Arc::new(Mapping { mem, base, slot }))
    }

    fn header(&self) -> &Header {
        // SAFETY: the object is mapped at `base` while the mapping lives,
        // and its first bytes are the header.
        unsafe { &*(self.base as *const Header) }
    }

    fn changed(&self) {
        let h = self.header();
        h.changes.fetch_add(1, Ordering::Release);
        syscall::futex_wake(h.changes.as_ptr(), u64::MAX);
    }

    /// Sleeps until the pipe may have changed since `seen`.
    fn sleep(&self, seen: u32) {
        let w = self.header().changes.as_ptr();
        threads::call_out(|| syscall::futex_wait(w, seen, POLL_MS));
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        syscall::mem_unmap(self.base);
        let _ = ipc::cap_close(self.mem);
        slots()[self.slot] = false;
    }
}

/// Why a pipe operation failed.
pub enum Error {
    /// Reading: every write end is closed and the pipe is empty.
    Ended,
    /// Writing: every read end is closed.
    NoReader,
}

/// Creates a pipe: (read end, write end).
pub fn create() -> Option<(End, End)> {
    let mem = ipc::mem_create(PIPE_SIZE).ok()?;
    let Some(map) = Mapping::new(mem) else {
        let _ = ipc::cap_close(mem);
        return None;
    };
    let h = map.header();
    h.readers.store(1, Ordering::Relaxed);
    h.writers.store(1, Ordering::Relaxed);
    Some((End { map: map.clone(), write: false }, End { map, write: true }))
}

/// Opens an end another process passed on with `pass_on` (the memory
/// object `mem`, now this process's): its count already includes it.
pub fn adopt(mem: Handle, write: bool) -> Option<End> {
    Some(End { map: Mapping::new(mem)?, write })
}

impl End {
    fn count(&self) -> &AtomicU32 {
        let h = self.map.header();
        if self.write { &h.writers } else { &h.readers }
    }

    /// Counts one more open end of this kind, for a process this end is
    /// passed on to; returns a capability to grant it. `undo` takes the
    /// count back if the process does not start.
    pub fn pass_on(&self) -> Handle {
        self.count().fetch_add(1, Ordering::AcqRel);
        self.map.mem
    }

    pub fn undo_pass_on(&self) {
        self.count().fetch_sub(1, Ordering::AcqRel);
        self.map.changed();
    }

    /// Bytes waiting to be read.
    pub fn available(&self) -> u64 {
        let h = self.map.header();
        h.written.load(Ordering::Acquire) - h.read.load(Ordering::Acquire)
    }

    /// Reads what is there, at most `out.len()` bytes; waits while the
    /// pipe is empty and a writer is open. Called with the winrun lock.
    pub fn read(&self, out: &mut [u8]) -> Result<usize, Error> {
        let map = self.map.clone();
        let h = map.header();
        loop {
            let seen = h.changes.load(Ordering::Acquire);
            let (written, read) =
                (h.written.load(Ordering::Acquire), h.read.load(Ordering::Relaxed));
            let available = written - read;
            if available > 0 {
                let n = (available as usize).min(out.len());
                for (i, b) in out[..n].iter_mut().enumerate() {
                    let at = map.base + HEADER + (read + i as u64) % CAPACITY;
                    // SAFETY: inside the mapped ring buffer.
                    *b = unsafe { (at as *const u8).read_volatile() };
                }
                h.read.store(read + n as u64, Ordering::Release);
                map.changed();
                return Ok(n);
            }
            if h.writers.load(Ordering::Acquire) == 0 {
                return Err(Error::Ended);
            }
            if out.is_empty() {
                return Ok(0);
            }
            map.sleep(seen);
        }
    }

    /// Writes all of `data`, waiting while the pipe is full.
    pub fn write(&self, data: &[u8]) -> Result<usize, Error> {
        let map = self.map.clone();
        let h = map.header();
        let mut done = 0;
        while done < data.len() {
            if h.readers.load(Ordering::Acquire) == 0 {
                return Err(Error::NoReader);
            }
            let seen = h.changes.load(Ordering::Acquire);
            let (written, read) =
                (h.written.load(Ordering::Relaxed), h.read.load(Ordering::Acquire));
            let space = CAPACITY - (written - read);
            if space == 0 {
                map.sleep(seen);
                continue;
            }
            let n = (space as usize).min(data.len() - done);
            for (i, &b) in data[done..done + n].iter().enumerate() {
                let at = map.base + HEADER + (written + i as u64) % CAPACITY;
                // SAFETY: inside the mapped ring buffer.
                unsafe { (at as *mut u8).write_volatile(b) };
            }
            h.written.store(written + n as u64, Ordering::Release);
            map.changed();
            done += n;
        }
        Ok(done)
    }
}

impl Drop for End {
    fn drop(&mut self) {
        self.count().fetch_sub(1, Ordering::AcqRel);
        self.map.changed();
    }
}
