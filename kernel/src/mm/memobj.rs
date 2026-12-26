//! Memory objects: sets of physical frames that processes can map, used to
//! share memory between processes (for example a framebuffer or I/O buffers).

use super::paging::{self, Flags, MapError};
use super::{PAGE_SIZE, align_up, frame};
use alloc::vec::Vec;

/// Largest memory object a process can create (1 GiB: Windows programs
/// map whole files, such as a 350 MB DLL or a 25 MB resource pack).
pub const MAX_SIZE: u64 = 1 << 30;
/// Largest physically contiguous memory object (1 MiB).
pub const MAX_CONTIGUOUS: u64 = 1 << 20;

pub struct MemoryObject {
    frames: Vec<u64>,
    /// False for device memory (for example the framebuffer), which is never freed.
    owned: bool,
    /// Device registers: mapped with caching disabled.
    uncached: bool,
    /// Mapped write-combining (framebuffers).
    write_combining: bool,
}

impl MemoryObject {
    /// Allocates a zero-filled object of at least `size` bytes.
    pub fn new(size: u64) -> Option<MemoryObject> {
        if size == 0 || size > MAX_SIZE {
            return None;
        }
        let pages = align_up(size, PAGE_SIZE) / PAGE_SIZE;
        if !frame::user_may_take(pages as usize) {
            return None;
        }
        let mut frames = Vec::new();
        frames.try_reserve_exact(pages as usize).ok()?;
        for _ in 0..pages {
            match frame::alloc_zeroed() {
                Some(f) => frames.push(f),
                None => {
                    // Dropping the partial object frees what was allocated.
                    drop(MemoryObject {
                        frames,
                        owned: true,
                        uncached: false,
                        write_combining: false,
                    });
                    return None;
                }
            }
        }
        Some(MemoryObject { frames, owned: true, uncached: false, write_combining: false })
    }

    /// Allocates a zero-filled object backed by physically consecutive frames,
    /// for devices that need one DMA region (at most 1 MiB).
    pub fn new_contiguous(size: u64) -> Option<MemoryObject> {
        if size == 0 || size > MAX_CONTIGUOUS {
            return None;
        }
        let pages = align_up(size, PAGE_SIZE) / PAGE_SIZE;
        if !frame::user_may_take(pages as usize) {
            return None;
        }
        let base = frame::alloc_contiguous_zeroed(pages as usize)?;
        Some(MemoryObject {
            frames: (0..pages).map(|i| base + i * PAGE_SIZE).collect(),
            owned: true,
            uncached: false,
            write_combining: false,
        })
    }

    /// Physical address of the byte at `offset`, for programming device DMA.
    pub fn phys_at(&self, offset: u64) -> Option<u64> {
        let frame = self.frames.get((offset / PAGE_SIZE) as usize)?;
        Some(frame + offset % PAGE_SIZE)
    }

    /// Wraps existing physical memory (device memory) without owning it.
    pub fn physical(phys: u64, size: u64) -> MemoryObject {
        let start = super::align_down(phys, PAGE_SIZE);
        let pages = (align_up(phys + size, PAGE_SIZE) - start) / PAGE_SIZE;
        MemoryObject {
            frames: (0..pages).map(|i| start + i * PAGE_SIZE).collect(),
            owned: false,
            uncached: false,
            write_combining: false,
        }
    }

    /// Wraps a framebuffer, mapped write-combining: writes are merged into
    /// bursts, which is much faster than uncached access to video memory.
    pub fn framebuffer(phys: u64, size: u64) -> MemoryObject {
        let mut obj = Self::physical(phys, size);
        obj.write_combining = true;
        obj
    }

    /// Wraps device registers (MMIO), mapped uncached.
    pub fn device(phys: u64, size: u64) -> MemoryObject {
        let mut obj = Self::physical(phys, size);
        obj.uncached = true;
        obj
    }

    /// Copies the first `len` bytes of an object of RAM (not device
    /// memory) into a new vector; `None` when it is device memory, shorter
    /// than `len`, or the kernel heap is out of memory.
    pub fn read_all(&self, len: u64) -> Option<Vec<u8>> {
        if !self.owned || len > self.size() {
            return None;
        }
        let mut out = Vec::new();
        out.try_reserve_exact(len as usize).ok()?;
        let mut left = len as usize;
        for &f in &self.frames {
            if left == 0 {
                break;
            }
            let n = left.min(PAGE_SIZE as usize);
            // SAFETY: `f` is a frame of RAM owned by this object; the direct
            // map covers all RAM, and we only read `n <= PAGE_SIZE` bytes.
            let page =
                unsafe { core::slice::from_raw_parts(super::phys_to_virt(f) as *const u8, n) };
            out.extend_from_slice(page);
            left -= n;
        }
        Some(out)
    }

    pub fn size(&self) -> u64 {
        self.frames.len() as u64 * PAGE_SIZE
    }

    /// Bytes of RAM this object holds (0 for device memory).
    pub fn ram_bytes(&self) -> u64 {
        if self.owned { self.size() } else { 0 }
    }

    /// Maps the whole object at `virt` in the address space `root`. The
    /// pages are marked shared, so freeing the address space leaves the
    /// frames to the object.
    pub fn map_into(&self, root: u64, virt: u64, flags: Flags) -> Result<(), MapError> {
        let flags = if self.uncached {
            flags.union(Flags::NO_CACHE).union(Flags::WRITE_THROUGH)
        } else if self.write_combining {
            flags.union(Flags::WRITE_COMBINING)
        } else {
            flags
        };
        for (i, &f) in self.frames.iter().enumerate() {
            let page = virt + i as u64 * PAGE_SIZE;
            if let Err(e) = paging::map_in(root, page, f, flags.union(Flags::SHARED)) {
                // Leave nothing behind: a half-mapped object would outlive
                // the reference that keeps its frames alive.
                self.unmap_from(root, virt, i);
                return Err(e);
            }
        }
        Ok(())
    }

    /// Removes the first `pages` pages of a mapping made by [`map_into`] at
    /// `virt` in the address space `root`.
    pub fn unmap_from(&self, root: u64, virt: u64, pages: usize) {
        for i in 0..pages.min(self.frames.len()) {
            paging::unmap_in(root, virt + i as u64 * PAGE_SIZE);
        }
        crate::smp::flush_others();
    }

    /// Number of pages of the object.
    pub fn pages(&self) -> usize {
        self.frames.len()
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
