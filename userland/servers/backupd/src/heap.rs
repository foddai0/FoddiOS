//! The heap of backupd: size classes of powers of two from 32 bytes to
//! 32 MiB, each with its own free list, over a region that grows by
//! mapping fresh memory objects. Freed blocks go back to their class's
//! list and are reused; blocks are never split or merged, which wastes at
//! most half of a block but keeps the allocator small (the same design as
//! the browser's heap). backupd has a single thread.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use libfoddi::ipc;

/// Where the heap starts in backupd's address space, and its size.
const BASE: u64 = 0x10_0000_0000;
const LIMIT: u64 = 1 << 30;
/// The region grows by at least this much at a time.
const GROW: u64 = 1 << 20;
/// The kernel's largest memory object.
const MAX_OBJECT: u64 = 16 << 20;
/// Classes: 2^5 .. 2^25 bytes.
const MIN_SHIFT: u32 = 5;
const CLASSES: usize = 21;

struct State {
    free: [usize; CLASSES],
    /// End of the carved part of the region, and of the mapped part.
    top: u64,
    end: u64,
}

pub struct Heap(UnsafeCell<State>);

// SAFETY: backupd runs one thread.
unsafe impl Sync for Heap {}

#[global_allocator]
static HEAP: Heap = Heap(UnsafeCell::new(State { free: [0; CLASSES], top: BASE, end: BASE }));

fn class_of(size: usize, align: usize) -> Option<usize> {
    let need = size.max(align).max(1 << MIN_SHIFT).next_power_of_two();
    let shift = need.trailing_zeros();
    let c = (shift - MIN_SHIFT) as usize;
    (c < CLASSES).then_some(c)
}

impl State {
    fn map(&mut self, need: u64) -> bool {
        let size = need.max(GROW).next_multiple_of(GROW);
        if self.end + size > BASE + LIMIT {
            return false;
        }
        let mut done = 0;
        while done < size {
            let n = (size - done).min(MAX_OBJECT);
            let Ok(mem) = ipc::mem_create(n) else { return false };
            if ipc::mem_map(mem, self.end + done).is_err() {
                return false;
            }
            let _ = ipc::cap_close(mem);
            done += n;
        }
        self.end += size;
        true
    }

    fn alloc(&mut self, class: usize) -> *mut u8 {
        let head = self.free[class];
        if head != 0 {
            // SAFETY: free blocks hold the address of the next one.
            self.free[class] = unsafe { *(head as *const usize) };
            return head as *mut u8;
        }
        let size = 1u64 << (class as u32 + MIN_SHIFT);
        // Blocks are aligned to their size (up to a page).
        let align = size.min(4096);
        let at = self.top.next_multiple_of(align);
        if at + size > self.end && !self.map(at + size - self.end) {
            return core::ptr::null_mut();
        }
        self.top = at + size;
        at as *mut u8
    }

    fn free(&mut self, p: *mut u8, class: usize) {
        // SAFETY: the block is at least 32 bytes and no longer in use.
        unsafe { *(p as *mut usize) = self.free[class] };
        self.free[class] = p as usize;
    }
}

// SAFETY: blocks come from mapped, otherwise unused memory; a block is
// handed out once until it is freed; sizes and alignments are honoured by
// the class (powers of two, aligned to their size up to a page).
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.align() > 4096 {
            return core::ptr::null_mut();
        }
        let Some(c) = class_of(layout.size(), layout.align()) else { return core::ptr::null_mut() };
        // SAFETY: single thread; no other reference to the state is live.
        unsafe { (*self.0.get()).alloc(c) }
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        if let Some(c) = class_of(layout.size(), layout.align()) {
            // SAFETY: as in `alloc`.
            unsafe { (*self.0.get()).free(p, c) }
        }
    }

    unsafe fn realloc(&self, p: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // Growing within the same class keeps the block.
        if class_of(layout.size(), layout.align()) == class_of(new_size, layout.align()) {
            return p;
        }
        // SAFETY: the new layout is valid (same alignment, non-zero size).
        let new =
            unsafe { self.alloc(Layout::from_size_align_unchecked(new_size, layout.align())) };
        if !new.is_null() {
            // SAFETY: both blocks are valid for the smaller size.
            unsafe {
                core::ptr::copy_nonoverlapping(p, new, layout.size().min(new_size));
                self.dealloc(p, layout);
            }
        }
        new
    }
}
