//! Physical frame allocator.
//!
//! A bitmap with one bit per 4 KiB frame (1 = used) covering physical memory
//! up to the end of the highest usable region. The bitmap itself lives in
//! the first usable region large enough to hold it.
//!
//! Only `Usable` memory is handed out. Bootloader-reclaimable memory still
//! holds Limine's page tables and data and can be reclaimed once the kernel
//! runs on its own page tables (later milestone).

use super::{PAGE_SIZE, align_down, align_up, phys_to_virt};
use crate::boot::{MemoryKind, MemoryMapEntry};
use crate::sync::SpinLock;

struct Bitmap {
    bits: &'static mut [u64],
    frames: usize,
    free: usize,
    /// Search hints: index of a word that may contain a free bit, above
    /// and below 4 GiB.
    next: usize,
    next_low: usize,
    /// Bitmap words that cover the first 4 GiB (memory that 32-bit DMA
    /// can reach), at most all of them.
    low_words: usize,
    /// Frames of usable RAM (free or not).
    usable: usize,
    /// Frames kept back for the kernel: user requests fail below this.
    reserve: usize,
}

static ALLOCATOR: SpinLock<Option<Bitmap>> = SpinLock::new(None);

impl Bitmap {
    fn set_used(&mut self, frame: usize) {
        let (w, b) = (frame / 64, frame % 64);
        if self.bits[w] & (1 << b) == 0 {
            self.bits[w] |= 1 << b;
            self.free -= 1;
        }
    }

    fn set_free(&mut self, frame: usize) {
        let (w, b) = (frame / 64, frame % 64);
        if self.bits[w] & (1 << b) != 0 {
            self.bits[w] &= !(1 << b);
            self.free += 1;
            if w < self.low_words {
                self.next_low = self.next_low.min(w);
            } else {
                self.next = self.next.min(w);
            }
        }
    }

    fn is_used(&self, frame: usize) -> bool {
        self.bits[frame / 64] & (1 << (frame % 64)) != 0
    }

    /// First-fit search for `count` consecutive free frames.
    fn alloc_run(&mut self, count: usize) -> Option<usize> {
        let mut start = 0;
        while start + count <= self.frames {
            match (start..start + count).rev().find(|&f| self.is_used(f)) {
                Some(used) => start = used + 1,
                None => {
                    for f in start..start + count {
                        self.set_used(f);
                    }
                    return Some(start);
                }
            }
        }
        None
    }

    /// One frame, from above 4 GiB while there is memory there: the
    /// memory below is kept for devices that can only reach 32-bit
    /// addresses (and for contiguous DMA buffers, see `alloc_run`). On a
    /// server with hundreds of GiB, ordinary allocations would otherwise
    /// use up the low memory first.
    fn alloc(&mut self) -> Option<usize> {
        let words = self.bits.len();
        if let Some(f) = self.alloc_in(self.next.max(self.low_words), words) {
            self.next = f / 64;
            return Some(f);
        }
        self.next = words;
        let f = self.alloc_in(self.next_low, self.low_words)?;
        self.next_low = f / 64;
        Some(f)
    }

    /// The first free frame in bitmap words `from..to`.
    fn alloc_in(&mut self, from: usize, to: usize) -> Option<usize> {
        for w in from..to {
            if self.bits[w] != u64::MAX {
                let b = (!self.bits[w]).trailing_zeros() as usize;
                let frame = w * 64 + b;
                if frame >= self.frames {
                    return None;
                }
                self.set_used(frame);
                return Some(frame);
            }
        }
        None
    }
}

/// Builds the bitmap from the memory map. Returns the usable memory in bytes.
pub fn init(entries: impl Iterator<Item = &'static MemoryMapEntry> + Clone) -> u64 {
    let usable = entries.clone().filter(|e| e.kind == MemoryKind::Usable);
    let top = usable.clone().map(|e| e.base + e.length).max().expect("no usable memory");
    let usable_bytes: u64 = usable.clone().map(|e| e.length).sum();

    let frames = (top / PAGE_SIZE) as usize;
    let words = frames.div_ceil(64);
    let bitmap_bytes = align_up((words * 8) as u64, PAGE_SIZE);

    let home = usable
        .clone()
        .find(|e| {
            align_down(e.base + e.length, PAGE_SIZE) >= align_up(e.base, PAGE_SIZE) + bitmap_bytes
        })
        .expect("no usable region can hold the frame bitmap");
    let bitmap_phys = align_up(home.base, PAGE_SIZE);

    // SAFETY: the region is usable RAM reported by the bootloader, mapped in
    // the direct map, and from now on owned exclusively by the allocator.
    let bits =
        unsafe { core::slice::from_raw_parts_mut(phys_to_virt(bitmap_phys) as *mut u64, words) };
    bits.fill(u64::MAX);
    let low_words = words.min(((1u64 << 32) / PAGE_SIZE / 64) as usize);
    let mut bitmap =
        Bitmap { bits, frames, free: 0, next: 0, next_low: 0, low_words, usable: 0, reserve: 0 };

    for e in usable {
        let start = align_up(e.base, PAGE_SIZE) / PAGE_SIZE;
        let end = align_down(e.base + e.length, PAGE_SIZE) / PAGE_SIZE;
        for f in start..end {
            bitmap.set_free(f as usize);
        }
    }
    for f in 0..bitmap_bytes / PAGE_SIZE {
        bitmap.set_used((bitmap_phys / PAGE_SIZE + f) as usize);
    }
    // Never hand out physical page 0: a null physical address is too useful
    // as a sentinel.
    bitmap.set_used(0);
    bitmap.next = low_words;
    bitmap.next_low = 0;
    bitmap.usable = (usable_bytes / PAGE_SIZE) as usize;
    bitmap.reserve = (bitmap.usable / 64).clamp(MIN_RESERVE, MAX_RESERVE);

    *ALLOCATOR.lock() = Some(bitmap);
    usable_bytes
}

/// Takes the free frame at `phys` out of the allocator for good. Returns
/// false when it is in use or not usable memory.
pub fn reserve(phys: u64) -> bool {
    let frame = (phys / PAGE_SIZE) as usize;
    let mut guard = ALLOCATOR.lock();
    let Some(b) = guard.as_mut() else { return false };
    if frame >= b.frames || b.is_used(frame) {
        return false;
    }
    b.set_used(frame);
    true
}

/// Bounds of the kernel's reserve (1 MiB to 16 MiB; 1/64 of RAM between).
const MIN_RESERVE: usize = 256;
const MAX_RESERVE: usize = 4096;

/// True while a request for `count` frames on behalf of a user program may
/// be served. The last frames are kept for the kernel (stacks, heap, page
/// tables), so a program that eats all memory gets "out of memory" errors
/// instead of bringing the kernel down.
pub fn user_may_take(count: usize) -> bool {
    ALLOCATOR.lock().as_ref().is_some_and(|b| b.free >= b.reserve.saturating_add(count))
}

/// Allocates one zero-filled frame for a user program (see [`user_may_take`]).
pub fn alloc_user_zeroed() -> Option<u64> {
    if !user_may_take(1) {
        return None;
    }
    alloc_zeroed()
}

/// Frames of usable RAM in the machine.
pub fn usable_count() -> usize {
    ALLOCATOR.lock().as_ref().map_or(0, |b| b.usable)
}

/// Allocates one 4 KiB physical frame. The contents are not cleared.
pub fn alloc() -> Option<u64> {
    ALLOCATOR.lock().as_mut()?.alloc().map(|f| f as u64 * PAGE_SIZE)
}

/// Allocates `count` physically consecutive frames filled with zeros (for
/// device DMA rings). Returns the address of the first one. The search
/// starts at the bottom of memory, so the frames are below 4 GiB whenever
/// a run fits there (drivers of 32-bit controllers need that).
pub fn alloc_contiguous_zeroed(count: usize) -> Option<u64> {
    let phys = ALLOCATOR.lock().as_mut()?.alloc_run(count)? as u64 * PAGE_SIZE;
    // SAFETY: the frames were just allocated and are mapped in the direct map.
    unsafe { core::ptr::write_bytes(phys_to_virt(phys) as *mut u8, 0, count * PAGE_SIZE as usize) };
    Some(phys)
}

/// Allocates one 4 KiB physical frame filled with zeros.
pub fn alloc_zeroed() -> Option<u64> {
    let phys = alloc()?;
    // SAFETY: the frame was just allocated and is mapped in the direct map.
    unsafe { core::ptr::write_bytes(phys_to_virt(phys) as *mut u8, 0, PAGE_SIZE as usize) };
    Some(phys)
}

/// Returns a frame to the allocator.
///
/// # Safety
/// `phys` must come from [`alloc`] and must no longer be used or mapped.
pub unsafe fn free(phys: u64) {
    if let Some(bitmap) = ALLOCATOR.lock().as_mut() {
        bitmap.set_free((phys / PAGE_SIZE) as usize);
    }
}

/// Number of free frames.
pub fn free_count() -> usize {
    ALLOCATOR.lock().as_ref().map_or(0, |b| b.free)
}
