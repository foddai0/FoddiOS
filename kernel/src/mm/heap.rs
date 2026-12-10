//! Kernel heap: a first-fit free-list allocator.
//!
//! Free blocks form a singly linked list sorted by address, so adjacent
//! blocks can be merged on free. The heap starts small and grows by mapping
//! new pages at its end when no block is large enough.

use super::paging::{self, Flags};
use super::{PAGE_SIZE, align_up, frame};
use crate::sync::SpinLock;
use core::alloc::{GlobalAlloc, Layout};
use core::ptr::{self, NonNull};

const HEAP_START: u64 = 0xffff_c000_0000_0000;
const HEAP_MAX: u64 = 1 << 30; // 1 GiB of address space reserved for the heap.
const INITIAL_SIZE: u64 = 1 << 20;
const MIN_GROWTH: u64 = 64 * 1024;

/// Header of a free block, stored inside the block itself.
struct FreeBlock {
    size: usize,
    next: Option<NonNull<FreeBlock>>,
}

const MIN_BLOCK: usize = core::mem::size_of::<FreeBlock>();
const BLOCK_ALIGN: usize = core::mem::align_of::<FreeBlock>();

struct Heap {
    head: Option<NonNull<FreeBlock>>,
    /// End of the mapped heap area.
    end: u64,
}

// SAFETY: the heap is only accessed through a `SpinLock`.
unsafe impl Send for Heap {}

impl Heap {
    /// Adds the free region `[addr, addr + size)` to the list, merging it
    /// with its neighbours.
    ///
    /// # Safety
    /// The region must be mapped, unused, and aligned to `BLOCK_ALIGN`, with
    /// `size >= MIN_BLOCK`.
    unsafe fn add_free(&mut self, addr: usize, size: usize) {
        let mut prev: Option<NonNull<FreeBlock>> = None;
        let mut cur = self.head;
        while let Some(c) = cur {
            if c.as_ptr() as usize > addr {
                break;
            }
            prev = cur;
            // SAFETY: list nodes are valid free blocks.
            cur = unsafe { c.as_ref().next };
        }

        let block = addr as *mut FreeBlock;
        // SAFETY: the caller guarantees the region is ours.
        unsafe { block.write(FreeBlock { size, next: cur }) };
        let mut node = NonNull::new(block).unwrap();

        // SAFETY (whole block): every pointer dereferenced below is a node of
        // the free list or the block just written.
        unsafe {
            // Merge with the following block.
            if let Some(next) = cur
                && addr + size == next.as_ptr() as usize
            {
                node.as_mut().size += next.as_ref().size;
                node.as_mut().next = next.as_ref().next;
            }
            // Link from (and maybe merge into) the previous block.
            match prev {
                Some(mut p) => {
                    if p.as_ptr() as usize + p.as_ref().size == addr {
                        p.as_mut().size += node.as_ref().size;
                        p.as_mut().next = node.as_ref().next;
                    } else {
                        p.as_mut().next = Some(node);
                    }
                }
                None => self.head = Some(node),
            }
        }
    }

    /// Finds a block for `size` bytes aligned to `align` and removes it from
    /// the list, giving back any unused head or tail.
    fn take(&mut self, size: usize, align: usize) -> Option<*mut u8> {
        let mut prev: Option<NonNull<FreeBlock>> = None;
        let mut cur = self.head;
        while let Some(c) = cur {
            // SAFETY: list nodes are valid free blocks.
            let (start, block_size, next) =
                unsafe { (c.as_ptr() as usize, c.as_ref().size, c.as_ref().next) };
            let end = start + block_size;
            let mut alloc_start = align_up(start as u64, align as u64) as usize;
            // A leftover head must be big enough to hold a free block.
            if alloc_start != start && alloc_start - start < MIN_BLOCK {
                alloc_start = align_up((start + MIN_BLOCK) as u64, align as u64) as usize;
            }
            let alloc_end = alloc_start.checked_add(size)?;
            if alloc_end <= end {
                // Unlink the block.
                match prev {
                    // SAFETY: `p` is a valid list node.
                    Some(mut p) => unsafe { p.as_mut().next = next },
                    None => self.head = next,
                }
                // SAFETY: head and tail pieces are inside the block we own.
                unsafe {
                    if alloc_start > start {
                        self.add_free(start, alloc_start - start);
                    }
                    let tail = end - alloc_end;
                    if tail >= MIN_BLOCK {
                        self.add_free(alloc_end, tail);
                    }
                    // A tail smaller than MIN_BLOCK (at most 8 bytes) cannot be
                    // tracked and is lost until a smarter allocator replaces this one.
                }
                return Some(alloc_start as *mut u8);
            }
            prev = cur;
            cur = next;
        }
        None
    }

    /// Maps at least `bytes` more memory at the end of the heap.
    fn grow(&mut self, bytes: u64) -> bool {
        let bytes = align_up(bytes.max(MIN_GROWTH), PAGE_SIZE);
        if self.end + bytes > HEAP_START + HEAP_MAX {
            return false;
        }
        let start = self.end;
        let mut mapped = 0;
        while mapped < bytes {
            let Some(phys) = frame::alloc() else { break };
            if paging::map(start + mapped, phys, Flags::KERNEL_DATA).is_err() {
                // SAFETY: the frame was never mapped.
                unsafe { frame::free(phys) };
                break;
            }
            mapped += PAGE_SIZE;
        }
        if mapped == 0 {
            return false;
        }
        self.end += mapped;
        // SAFETY: the new pages are mapped and unused.
        unsafe { self.add_free(start as usize, mapped as usize) };
        true
    }
}

/// Rounds a request up so that every block can later hold a `FreeBlock`.
fn block_size(layout: &Layout) -> (usize, usize) {
    let size = align_up(layout.size().max(MIN_BLOCK) as u64, BLOCK_ALIGN as u64) as usize;
    (size, layout.align().max(BLOCK_ALIGN))
}

pub struct KernelHeap(SpinLock<Heap>);

// SAFETY: allocation state is protected by the spin lock; blocks handed out
// never overlap.
unsafe impl GlobalAlloc for KernelHeap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let (size, align) = block_size(&layout);
        let mut heap = self.0.lock();
        loop {
            if let Some(ptr) = heap.take(size, align) {
                return ptr;
            }
            if !heap.grow((size + align) as u64) {
                return ptr::null_mut();
            }
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let (size, _) = block_size(&layout);
        // SAFETY: `ptr` came from `alloc` with the same layout.
        unsafe { self.0.lock().add_free(ptr as usize, size) };
    }
}

#[global_allocator]
static HEAP: KernelHeap = KernelHeap(SpinLock::new(Heap {
    head: None,
    end: HEAP_START,
}));

/// Maps the initial heap area.
pub fn init() {
    assert!(
        HEAP.0.lock().grow(INITIAL_SIZE),
        "cannot map the initial kernel heap"
    );
}

/// Bytes of address space currently mapped for the heap.
pub fn mapped_bytes() -> u64 {
    HEAP.0.lock().end - HEAP_START
}

/// Total free bytes in the heap's free list.
pub fn free_bytes() -> usize {
    let heap = HEAP.0.lock();
    let mut total = 0;
    let mut cur = heap.head;
    while let Some(c) = cur {
        // SAFETY: list nodes are valid free blocks.
        unsafe {
            total += c.as_ref().size;
            cur = c.as_ref().next;
        }
    }
    total
}
