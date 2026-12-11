//! Memory: mapping fresh objects, the heap, and `VirtualAlloc` ranges.

use crate::layout::*;
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use libfoddi::ipc;

/// The largest memory object the kernel creates.
const MAX_OBJECT: u64 = 16 << 20;

/// Maps fresh zeroed memory at `addr` (page aligned), in objects of at most
/// 16 MiB. With `alias`, each object is also mapped writable there (for
/// code that is written through the alias and run from `addr`).
pub fn map_fresh(addr: u64, size: u64, flags: u64, alias: Option<u64>) -> Result<(), i64> {
    let size = page_up(size);
    let mut done = 0;
    while done < size {
        let n = (size - done).min(MAX_OBJECT);
        let mem = ipc::mem_create(n)?;
        if let Some(a) = alias {
            ipc::mem_map(mem, a + done)?;
        }
        ipc::mem_map_with(mem, addr + done, flags)?;
        let _ = ipc::cap_close(mem);
        done += n;
    }
    Ok(())
}

/// Block header: the block size (header included) and, while allocated,
/// the size asked for and a marker; while free, the next free block.
#[repr(C)]
struct Header {
    size: u64,
    next_or_tag: u64,
}

const HEADER: u64 = core::mem::size_of::<Header>() as u64;
const MIN_BLOCK: u64 = 32;
const TAG: u64 = 0x5748_4541_0000_0000; // "WHEA" in the high half
const GROW: u64 = 1 << 20;

/// First-fit allocator with an address-ordered free list that merges
/// neighbours, over a region that grows by mapping new objects.
/// Single-threaded: winrun runs one thread.
pub struct Heap {
    state: UnsafeCell<HeapState>,
}

struct HeapState {
    free: u64,
    end: u64,
}

// SAFETY: winrun has a single thread; nothing runs concurrently.
unsafe impl Sync for Heap {}

#[global_allocator]
pub static HEAP: Heap = Heap { state: UnsafeCell::new(HeapState { free: 0, end: HEAP_BASE }) };

fn header(at: u64) -> *mut Header {
    at as *mut Header
}

impl HeapState {
    /// Adds the block at `at` to the free list, merging with neighbours.
    ///
    /// # Safety
    /// `at` is a block of the heap, `size` bytes, not on the free list.
    unsafe fn insert(&mut self, at: u64, size: u64) {
        // SAFETY: every address on the list is a mapped header of this heap.
        unsafe {
            let mut prev = 0u64;
            let mut cur = self.free;
            while cur != 0 && cur < at {
                prev = cur;
                cur = (*header(cur)).next_or_tag;
            }
            (*header(at)).size = size;
            (*header(at)).next_or_tag = cur;
            if cur != 0 && at + size == cur {
                (*header(at)).size += (*header(cur)).size;
                (*header(at)).next_or_tag = (*header(cur)).next_or_tag;
            }
            if prev == 0 {
                self.free = at;
            } else if prev + (*header(prev)).size == at {
                (*header(prev)).size += (*header(at)).size;
                (*header(prev)).next_or_tag = (*header(at)).next_or_tag;
            } else {
                (*header(prev)).next_or_tag = at;
            }
        }
    }

    fn grow(&mut self, need: u64) -> bool {
        let size = (need + GROW - 1) & !(GROW - 1);
        if self.end + size > HEAP_LIMIT || map_fresh(self.end, size, 0, None).is_err() {
            return false;
        }
        let at = self.end;
        self.end += size;
        // SAFETY: the range was just mapped and belongs to no block.
        unsafe { self.insert(at, size) };
        true
    }

    fn alloc(&mut self, request: u64) -> *mut u8 {
        let Some(need) = request.checked_add(HEADER + 15).map(|n| (n & !15).max(MIN_BLOCK)) else {
            return core::ptr::null_mut();
        };
        for _ in 0..2 {
            // SAFETY: walks the free list, whose entries are mapped headers.
            unsafe {
                let mut prev = 0u64;
                let mut cur = self.free;
                while cur != 0 {
                    let size = (*header(cur)).size;
                    let next = (*header(cur)).next_or_tag;
                    if size >= need {
                        let rest = size - need;
                        let link = if rest >= MIN_BLOCK {
                            let split = cur + need;
                            (*header(split)).size = rest;
                            (*header(split)).next_or_tag = next;
                            (*header(cur)).size = need;
                            split
                        } else {
                            next
                        };
                        if prev == 0 {
                            self.free = link;
                        } else {
                            (*header(prev)).next_or_tag = link;
                        }
                        (*header(cur)).next_or_tag = TAG | request.min(0xffff_ffff);
                        return (cur + HEADER) as *mut u8;
                    }
                    prev = cur;
                    cur = next;
                }
            }
            if !self.grow(need) {
                break;
            }
        }
        core::ptr::null_mut()
    }

    /// The block of an allocation, if `ptr` is one.
    fn block(&self, ptr: *mut u8) -> Option<u64> {
        let p = ptr as u64;
        if p < HEAP_BASE + HEADER || p >= self.end || !p.is_multiple_of(16) {
            return None;
        }
        let at = p - HEADER;
        // SAFETY: the address is inside the mapped heap.
        let tag = unsafe { (*header(at)).next_or_tag };
        (tag & 0xffff_ffff_0000_0000 == TAG).then_some(at)
    }

    fn free(&mut self, ptr: *mut u8) -> bool {
        let Some(at) = self.block(ptr) else { return false };
        // SAFETY: `at` is an allocated block of this heap.
        unsafe {
            let size = (*header(at)).size;
            self.insert(at, size);
        }
        true
    }
}

impl Heap {
    #[allow(clippy::mut_from_ref)]
    fn state(&self) -> &mut HeapState {
        // SAFETY: single-threaded, and no caller keeps the reference.
        unsafe { &mut *self.state.get() }
    }

    /// Allocates `size` bytes aligned to 16, or null.
    pub fn alloc(&self, size: u64) -> *mut u8 {
        self.state().alloc(size)
    }

    /// Frees an allocation; false if `ptr` is not one.
    pub fn free(&self, ptr: *mut u8) -> bool {
        self.state().free(ptr)
    }

    /// The size asked for when `ptr` was allocated.
    pub fn size(&self, ptr: *mut u8) -> Option<u64> {
        let at = self.state().block(ptr)?;
        // SAFETY: `at` is an allocated block.
        Some(unsafe { (*header(at)).next_or_tag } & 0xffff_ffff)
    }

    /// Resizes an allocation, moving it when it does not fit.
    pub fn realloc(&self, ptr: *mut u8, size: u64) -> *mut u8 {
        let Some(old) = self.size(ptr) else { return core::ptr::null_mut() };
        let new = self.alloc(size);
        if !new.is_null() {
            // SAFETY: both blocks are at least `min(old, size)` bytes.
            unsafe { core::ptr::copy_nonoverlapping(ptr, new, old.min(size) as usize) };
            self.free(ptr);
        }
        new
    }
}

// SAFETY: blocks are 16-byte aligned and never overlap; larger alignments
// are refused with null.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.align() > 16 {
            return core::ptr::null_mut();
        }
        Heap::alloc(self, layout.size() as u64)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        self.free(ptr);
    }
}

/// `VirtualAlloc` ranges: reserved address space, committed (mapped) in
/// 64 KiB granules. Nothing is ever unmapped (the kernel has no unmap yet),
/// so freed ranges are not reused.
pub struct Virtual {
    next: u64,
    regions: alloc::vec::Vec<Region>,
}

pub struct Region {
    pub base: u64,
    pub size: u64,
    committed: alloc::vec::Vec<bool>,
}

pub const GRANULE: u64 = 0x1_0000;

impl Virtual {
    pub const fn new() -> Virtual {
        Virtual { next: VIRTUAL_BASE, regions: alloc::vec::Vec::new() }
    }

    /// Reserves `size` bytes of address space.
    pub fn reserve(&mut self, size: u64) -> Option<u64> {
        let size = size.checked_add(GRANULE - 1)? & !(GRANULE - 1);
        if size == 0 || self.next.checked_add(size)? > VIRTUAL_LIMIT {
            return None;
        }
        let base = self.next;
        self.next += size + GRANULE; // a guard gap
        let granules = (size / GRANULE) as usize;
        self.regions.push(Region { base, size, committed: alloc::vec![false; granules] });
        Some(base)
    }

    /// Whether the granule holding `addr` is committed.
    pub fn committed(&self, addr: u64) -> Option<bool> {
        let r = self.region(addr)?;
        r.committed.get(((addr - r.base) / GRANULE) as usize).copied()
    }

    pub fn region(&self, addr: u64) -> Option<&Region> {
        self.regions.iter().find(|r| addr >= r.base && addr < r.base + r.size)
    }

    /// Commits the granules covering `[addr, addr + size)`, which must lie
    /// in one reserved region.
    pub fn commit(&mut self, addr: u64, size: u64) -> bool {
        let Some(r) = self.regions.iter_mut().find(|r| addr >= r.base && addr < r.base + r.size)
        else {
            return false;
        };
        let end = match addr.checked_add(size.max(1)) {
            Some(e) if e <= r.base + r.size => e,
            _ => return false,
        };
        let first = ((addr - r.base) / GRANULE) as usize;
        let last = ((end - 1 - r.base) / GRANULE) as usize;
        let mut i = first;
        while i <= last {
            if r.committed[i] {
                i += 1;
                continue;
            }
            let mut j = i;
            while j <= last && !r.committed[j] {
                j += 1;
            }
            let at = r.base + i as u64 * GRANULE;
            if map_fresh(at, (j - i) as u64 * GRANULE, 0, None).is_err() {
                return false;
            }
            r.committed[i..j].fill(true);
            i = j;
        }
        true
    }
}
