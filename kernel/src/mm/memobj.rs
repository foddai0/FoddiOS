//! Memory objects: sets of physical frames that processes can map, used to
//! share memory between processes (for example a framebuffer or I/O buffers).

use super::paging::{self, Flags, MapError};
use super::{PAGE_SIZE, align_up, frame};
use alloc::vec::Vec;

/// Largest memory object a process can create (16 MiB).
pub const MAX_SIZE: u64 = 16 << 20;

pub struct MemoryObject {
    frames: Vec<u64>,
}

impl MemoryObject {
    /// Allocates a zero-filled object of at least `size` bytes.
    pub fn new(size: u64) -> Option<MemoryObject> {
        if size == 0 || size > MAX_SIZE {
            return None;
        }
        let pages = align_up(size, PAGE_SIZE) / PAGE_SIZE;
        let mut frames = Vec::with_capacity(pages as usize);
        for _ in 0..pages {
            match frame::alloc_zeroed() {
                Some(f) => frames.push(f),
                None => {
                    // Dropping the partial object frees what was allocated.
                    drop(MemoryObject { frames });
                    return None;
                }
            }
        }
        Some(MemoryObject { frames })
    }

    pub fn size(&self) -> u64 {
        self.frames.len() as u64 * PAGE_SIZE
    }

    /// Maps the whole object at `virt` in the address space `root`. The
    /// pages are marked shared, so freeing the address space leaves the
    /// frames to the object.
    pub fn map_into(&self, root: u64, virt: u64, flags: Flags) -> Result<(), MapError> {
        for (i, &f) in self.frames.iter().enumerate() {
            paging::map_in(
                root,
                virt + i as u64 * PAGE_SIZE,
                f,
                flags.union(Flags::SHARED),
            )?;
        }
        Ok(())
    }
}

impl Drop for MemoryObject {
    fn drop(&mut self) {
        for &f in &self.frames {
            // SAFETY: the frames belong to this object; every address space
            // mapping them holds a reference, so none maps them any more.
            unsafe { frame::free(f) };
        }
    }
}
