//! A heap for programs that use `alloc`: `libfoddi::heap!();` in the
//! program makes it the global allocator.
//!
//! Small blocks (up to 16 MiB) come from size classes of powers of two,
//! each with its own free list, carved from a region that grows by mapping
//! fresh memory objects; freed blocks go back to their class and are
//! reused (never split or merged, so at most half a block is wasted).
//! Larger blocks, such as a language model's weights or caches, are
//! mapped on their own from a second region, one memory object per 16 MiB,
//! and unmapped when freed, so their memory goes back to the system.
//! A spin lock makes the heap safe for programs with several threads.

use crate::ipc;
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

/// Where the small blocks live (64 GiB of address space at 2 TiB).
const SMALL_BASE: u64 = 0x200_0000_0000;
const SMALL_LIMIT: u64 = 64 << 30;
/// Where large blocks are mapped (up to 1 TiB of address space at 4 TiB;
/// addresses are not reused).
const LARGE_BASE: u64 = 0x400_0000_0000;
const LARGE_LIMIT: u64 = 1 << 40;
/// The kernel's largest memory object.
const OBJECT: u64 = 16 << 20;
/// The small region grows by at least this much at a time.
const GROW: u64 = 1 << 20;
/// Classes: 2^5 .. 2^24 bytes.
const MIN_SHIFT: u32 = 5;
const CLASSES: usize = 20;

struct State {
    free: [usize; CLASSES],
    /// End of the carved part of the small region, and of its mapped part.
    top: u64,
    end: u64,
    /// Next free address of the large region.
    large: u64,
}

/// The heap; programs declare it with [`heap!`](crate::heap!).
pub struct Heap {
    lock: AtomicBool,
    state: UnsafeCell<State>,
}

// SAFETY: the state is only reached with the lock held.
unsafe impl Sync for Heap {}

impl Heap {
    pub const fn new() -> Heap {
        Heap {
            lock: AtomicBool::new(false),
            state: UnsafeCell::new(State {
                free: [0; CLASSES],
                top: SMALL_BASE,
                end: SMALL_BASE,
                large: LARGE_BASE,
            }),
        }
    }

    fn with<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        while self
            .lock
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
        // SAFETY: the lock gives this thread the only access to the state.
        let r = f(unsafe { &mut *self.state.get() });
        self.lock.store(false, Ordering::Release);
        r
    }
}

impl Default for Heap {
    fn default() -> Heap {
        Heap::new()
    }
}

fn class_of(size: usize, align: usize) -> Option<usize> {
    let need = size.max(align).max(1 << MIN_SHIFT).checked_next_power_of_two()?;
    let c = (need.trailing_zeros() - MIN_SHIFT) as usize;
    (c < CLASSES).then_some(c)
}

/// Maps `size` bytes (a multiple of 16 MiB or of 1 MiB) at `at`, one
/// memory object per 16 MiB; on failure unmaps what it mapped.
fn map(at: u64, size: u64) -> bool {
    let mut done = 0;
    while done < size {
        let n = (size - done).min(OBJECT);
        let ok = match ipc::mem_create(n) {
            Ok(mem) => {
                let r = ipc::mem_map(mem, at + done).is_ok();
                let _ = ipc::cap_close(mem);
                r
            }
            Err(_) => false,
        };
        if !ok {
            unmap(at, done);
            return false;
        }
        done += n;
    }
    true
}

fn unmap(at: u64, size: u64) {
    let mut done = 0;
    while done < size {
        let _ = ipc::mem_unmap(at + done);
        done += OBJECT.min(size - done);
    }
}

impl State {
    fn alloc_small(&mut self, class: usize) -> *mut u8 {
        let head = self.free[class];
        if head != 0 {
            // SAFETY: free blocks hold the address of the next one.
            self.free[class] = unsafe { *(head as *const usize) };
            return head as *mut u8;
        }
        let size = 1u64 << (class as u32 + MIN_SHIFT);
        // Blocks are aligned to their size, up to a page.
        let at = self.top.next_multiple_of(size.min(4096));
        if at + size > self.end {
            let grow = (at + size - self.end).max(GROW).next_multiple_of(GROW);
            if self.end + grow > SMALL_BASE + SMALL_LIMIT || !map(self.end, grow) {
                return core::ptr::null_mut();
            }
            self.end += grow;
        }
        self.top = at + size;
        at as *mut u8
    }

    fn free_small(&mut self, p: *mut u8, class: usize) {
        // SAFETY: the block is at least 32 bytes and no longer in use.
        unsafe { *(p as *mut usize) = self.free[class] };
        self.free[class] = p as usize;
    }

    fn alloc_large(&mut self, size: usize) -> *mut u8 {
        let size = (size as u64).next_multiple_of(OBJECT);
        if self.large + size > LARGE_BASE + LARGE_LIMIT {
            return core::ptr::null_mut();
        }
        let at = self.large;
        if !map(at, size) {
            return core::ptr::null_mut();
        }
        self.large += size;
        at as *mut u8
    }
}

// SAFETY: blocks come from mapped, otherwise unused memory; a block is
// handed out once until it is freed; small blocks honour size and
// alignment through their class (powers of two aligned to their size, up
// to a page); large blocks start on a 16 MiB boundary of their own mapping.
unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.align() > 4096 {
            return core::ptr::null_mut();
        }
        match class_of(layout.size(), layout.align()) {
            Some(c) => self.with(|s| s.alloc_small(c)),
            None => self.with(|s| s.alloc_large(layout.size())),
        }
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        match class_of(layout.size(), layout.align()) {
            Some(c) => self.with(|s| s.free_small(p, c)),
            None => unmap(p as u64, (layout.size() as u64).next_multiple_of(OBJECT)),
        }
    }

    unsafe fn realloc(&self, p: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let old = class_of(layout.size(), layout.align());
        let new = class_of(new_size, layout.align());
        // Within the same class, or the same number of large objects, the
        // block already fits.
        if old.is_some() && old == new {
            return p;
        }
        if old.is_none()
            && new.is_none()
            && (layout.size() as u64).next_multiple_of(OBJECT)
                == (new_size as u64).next_multiple_of(OBJECT)
        {
            return p;
        }
        // SAFETY: the new layout is valid (same alignment, non-zero size).
        let q = unsafe { self.alloc(Layout::from_size_align_unchecked(new_size, layout.align())) };
        if !q.is_null() {
            // SAFETY: both blocks are valid for the smaller size and do not
            // overlap (a block is handed out once).
            unsafe {
                core::ptr::copy_nonoverlapping(p, q, layout.size().min(new_size));
                self.dealloc(p, layout);
            }
        }
        q
    }
}

/// Makes [`Heap`] the program's global allocator.
#[macro_export]
macro_rules! heap {
    () => {
        #[global_allocator]
        static HEAP: $crate::heap::Heap = $crate::heap::Heap::new();
    };
}
