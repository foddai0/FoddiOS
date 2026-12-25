//! Anonymous pipes (`CreatePipe`), within a process and between the
//! processes that `CreateProcess` starts.
//!
//! A pipe is one memory object of `PIPE_SIZE` bytes that every process
//! holding an end maps: a header with the total number of bytes written
//! and read, the number of open read and write ends, and a change counter,
//! then a ring buffer. A named pipe instance (`npipe`) is one object of
//! two such rings, one for each direction. Only the writers move the write position and only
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
pub struct Header {
    pub written: AtomicU64,
    pub read: AtomicU64,
    pub readers: AtomicU32,
    pub writers: AtomicU32,
    pub changes: AtomicU32,
    /// Named pipes: 1 once a client has taken the instance (ring 0 only).
    pub connects: AtomicU32,
}

/// One mapping of a pipe in this process: `rings` consecutive slots.
/// Unmapped when the last handle (and any read or write in progress) lets
/// go of it.
pub struct Mapping {
    pub mem: Handle,
    base: u64,
    slot: usize,
    rings: usize,
}

/// One end of a pipe, behind a handle: the reading or the writing side of
/// ring `ring` of the mapping.
pub struct End {
    pub map: Arc<Mapping>,
    pub write: bool,
    pub ring: u64,
}

/// What a read or write that must not wait found.
pub enum Try {
    Done(usize),
    /// Nothing could be read, or no byte written: the pipe is empty (or
    /// full) and the other side is still open.
    WouldBlock,
}

/// Mapping slots in use (`PIPES + slot * PIPE_SIZE`).
static mut SLOTS: Vec<bool> = Vec::new();

fn slots() -> &'static mut Vec<bool> {
    // SAFETY: only touched under the winrun lock.
    unsafe { &mut *core::ptr::addr_of_mut!(SLOTS) }
}

impl Mapping {
    /// Maps the pipe memory object `mem` of `rings` rings (this mapping
    /// owns it).
    pub fn new(mem: Handle, rings: usize) -> Option<Arc<Mapping>> {
        let s = slots();
        let free = |s: &Vec<bool>, i: usize| (i..i + rings).all(|j| j >= s.len() || !s[j]);
        let slot = (0..).find(|&i| free(s, i))?;
        if (slot + rings) as u64 > PIPE_SLOTS {
            return None;
        }
        if s.len() < slot + rings {
            s.resize(slot + rings, false);
        }
        let base = PIPES + slot as u64 * PIPE_SIZE;
        ipc::mem_map(mem, base).ok()?;
        s[slot..slot + rings].iter_mut().for_each(|u| *u = true);
        Some(Arc::new(Mapping { mem, base, slot, rings }))
    }

    fn base(&self, ring: u64) -> u64 {
        self.base + ring * PIPE_SIZE
    }

    /// The header of ring `ring`.
    pub fn header(&self, ring: u64) -> &Header {
        // SAFETY: the object is mapped at `base` while the mapping lives,
        // `rings` rings long, and each ring starts with its header.
        unsafe { &*(self.base(ring) as *const Header) }
    }

    pub fn changed(&self, ring: u64) {
        let h = self.header(ring);
        h.changes.fetch_add(1, Ordering::Release);
        syscall::futex_wake(h.changes.as_ptr(), u64::MAX);
    }

    /// Sleeps until ring `ring` may have changed since `seen`.
    pub fn sleep(&self, ring: u64, seen: u32) {
        let w = self.header(ring).changes.as_ptr();
        threads::call_out(|| syscall::futex_wait(w, seen, POLL_MS));
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        syscall::mem_unmap(self.base);
        let _ = ipc::cap_close(self.mem);
        slots()[self.slot..self.slot + self.rings].iter_mut().for_each(|u| *u = false);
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
    let Some(map) = Mapping::new(mem, 1) else {
        let _ = ipc::cap_close(mem);
        return None;
    };
    let h = map.header(0);
    h.readers.store(1, Ordering::Relaxed);
    h.writers.store(1, Ordering::Relaxed);
    Some((End { map: map.clone(), write: false, ring: 0 }, End { map, write: true, ring: 0 }))
}

/// Opens an end another process passed on with `pass_on` (the memory
/// object `mem`, now this process's): its count already includes it.
pub fn adopt(mem: Handle, write: bool) -> Option<End> {
    Some(End { map: Mapping::new(mem, 1)?, write, ring: 0 })
}

/// A new end of ring `ring` of `map`, counted.
pub fn attach(map: &Arc<Mapping>, ring: u64, write: bool) -> End {
    let end = End { map: map.clone(), write, ring };
    end.count().fetch_add(1, Ordering::AcqRel);
    map.changed(ring);
    end
}

impl End {
    fn count(&self) -> &AtomicU32 {
        let h = self.map.header(self.ring);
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
        self.map.changed(self.ring);
    }

    /// Whether an end of the other kind (a writer for a read end) is open.
    pub fn other_open(&self) -> bool {
        let h = self.map.header(self.ring);
        let c = if self.write { &h.readers } else { &h.writers };
        c.load(Ordering::Acquire) > 0
    }

    /// Bytes waiting to be read.
    pub fn available(&self) -> u64 {
        let h = self.map.header(self.ring);
        h.written.load(Ordering::Acquire) - h.read.load(Ordering::Acquire)
    }

    /// Reads what is there, at most `out.len()` bytes; waits while the
    /// pipe is empty and a writer is open. Called with the winrun lock,
    /// which the wait gives up: the handle table may move meanwhile, so
    /// `self` is not touched after it (the mapping is held instead).
    pub fn read(&self, out: &mut [u8]) -> Result<usize, Error> {
        let (map, ring) = (self.map.clone(), self.ring);
        loop {
            let seen = map.header(ring).changes.load(Ordering::Acquire);
            match try_read(&map, ring, out)? {
                Try::Done(n) => return Ok(n),
                Try::WouldBlock => map.sleep(ring, seen),
            }
        }
    }

    /// Reads what is there without waiting.
    pub fn try_read(&self, out: &mut [u8]) -> Result<Try, Error> {
        try_read(&self.map, self.ring, out)
    }

    /// Writes all of `data`, waiting while the pipe is full (giving up the
    /// winrun lock, as `read` does).
    pub fn write(&self, data: &[u8]) -> Result<usize, Error> {
        let (map, ring) = (self.map.clone(), self.ring);
        let mut done = 0;
        while done < data.len() {
            let seen = map.header(ring).changes.load(Ordering::Acquire);
            match try_write(&map, ring, &data[done..])? {
                Try::Done(n) => done += n,
                Try::WouldBlock => map.sleep(ring, seen),
            }
        }
        Ok(done)
    }

    /// Writes what fits now (`WouldBlock` when nothing does).
    pub fn try_write(&self, data: &[u8]) -> Result<Try, Error> {
        try_write(&self.map, self.ring, data)
    }
}

/// Reads what ring `ring` of `map` holds without waiting.
fn try_read(map: &Mapping, ring: u64, out: &mut [u8]) -> Result<Try, Error> {
    let (h, base) = (map.header(ring), map.base(ring));
    let (written, read) = (h.written.load(Ordering::Acquire), h.read.load(Ordering::Relaxed));
    let available = written - read;
    if available > 0 {
        let n = (available as usize).min(out.len());
        for (i, b) in out[..n].iter_mut().enumerate() {
            let at = base + HEADER + (read + i as u64) % CAPACITY;
            // SAFETY: inside the mapped ring buffer.
            *b = unsafe { (at as *const u8).read_volatile() };
        }
        h.read.store(read + n as u64, Ordering::Release);
        map.changed(ring);
        return Ok(Try::Done(n));
    }
    if h.writers.load(Ordering::Acquire) == 0 {
        return Err(Error::Ended);
    }
    Ok(if out.is_empty() { Try::Done(0) } else { Try::WouldBlock })
}

/// Writes what fits now into ring `ring` of `map`.
fn try_write(map: &Mapping, ring: u64, data: &[u8]) -> Result<Try, Error> {
    let (h, base) = (map.header(ring), map.base(ring));
    if h.readers.load(Ordering::Acquire) == 0 {
        return Err(Error::NoReader);
    }
    let (written, read) = (h.written.load(Ordering::Relaxed), h.read.load(Ordering::Acquire));
    let space = CAPACITY - (written - read);
    if data.is_empty() {
        return Ok(Try::Done(0));
    }
    if space == 0 {
        return Ok(Try::WouldBlock);
    }
    let n = (space as usize).min(data.len());
    for (i, &b) in data[..n].iter().enumerate() {
        let at = base + HEADER + (written + i as u64) % CAPACITY;
        // SAFETY: inside the mapped ring buffer.
        unsafe { (at as *mut u8).write_volatile(b) };
    }
    h.written.store(written + n as u64, Ordering::Release);
    map.changed(ring);
    Ok(Try::Done(n))
}

impl Drop for End {
    fn drop(&mut self) {
        self.count().fetch_sub(1, Ordering::AcqRel);
        self.map.changed(self.ring);
    }
}
