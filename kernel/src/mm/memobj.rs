//! Memory objects: sets of physical frames that processes can map, used to
//! share memory between processes (for example a framebuffer or I/O buffers).

use super::paging::{self, Flags, MapError};
use super::{PAGE_SIZE, align_up, frame};
use alloc::vec::Vec;

/// Largest memory object a process can create (16 MiB).
pub const MAX_SIZE: u64 = 16 << 20;

pub struct MemoryObject {
    frames: Vec<u64>,
    /// False for device memory (for example the framebuffer), which is never freed.
    owned: bool,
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
                    drop(MemoryObject { frames, owned: true });
                    return None;
                }
            }
        }
        Some(MemoryObject { frames, owned: true })
    }

    /// Wraps existing physical memory (device memory) without owning it.
    pub fn physical(phys: u64, size: u64) -> MemoryObject {
        let start = super::align_down(phys, PAGE_SIZE);
        let pages = (align_up(phys + size, PAGE_SIZE) - start) / PAGE_SIZE;
        MemoryObject { frames: (0..pages).map(|i| start + i * PAGE_SIZE).collect(), owned: false }
    }

    pub fn size(&self) -> u64 {
        self.frames.len() as u64 * PAGE_SIZE
    }

    /// Maps the whole object at `virt` in the address space `root`. The
    /// pages are marked shared, so freeing the address space leaves the
    /// frames to the object.
    pub fn map_into(&self, root: u64, virt: u64, flags: Flags) -> Result<(), MapError> {
        for (i, &f) in self.frames.iter().enumerate() {
            paging::map_in(root, virt + i as u64 * PAGE_SIZE, f, flags.union(Flags::SHARED))?;
        }
        Ok(())
    }
}

impl Drop for MemoryObject {
    fn drop(&mut self) {
        if !self.owned {
            return;
        }
        for &f in &self.frames {
            // SAFETY: the frames belong to this object; every address space
            // mapping them holds a reference, so none maps them any more.
            unsafe { frame::free(f) };
        }
    }
}
