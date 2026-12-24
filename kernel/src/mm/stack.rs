//! Kernel stacks with guard pages.
//!
//! Each kernel stack lives in its own slot of a dedicated virtual region.
//! The lowest page of every slot stays unmapped, so a stack overflow causes
//! a page fault instead of silently corrupting memory.

use super::paging::{self, Flags};
use super::{PAGE_SIZE, frame};
use crate::sync::SpinLock;
use alloc::vec::Vec;

const REGION_START: u64 = 0xffff_e800_0000_0000;
/// Usable stack size per thread.
pub const STACK_SIZE: u64 = 64 * 1024;
const SLOT_SIZE: u64 = STACK_SIZE + PAGE_SIZE;

struct Slots {
    next: u64,
    free: Vec<u64>,
}

static SLOTS: SpinLock<Slots> = SpinLock::new(Slots { next: REGION_START, free: Vec::new() });

/// A mapped kernel stack. Unmapped and freed on drop.
pub struct KernelStack {
    slot: u64,
}

impl KernelStack {
    pub fn new() -> Option<KernelStack> {
        let slot = {
            let mut slots = SLOTS.lock();
            slots.free.pop().unwrap_or_else(|| {
                let s = slots.next;
                slots.next += SLOT_SIZE;
                s
            })
        };
        // The first page of the slot is the guard page. If memory runs out
        // half way, dropping `stack` unmaps what was mapped and frees the slot.
        let stack = KernelStack { slot };
        for i in 0..STACK_SIZE / PAGE_SIZE {
            let phys = frame::alloc()?;
            if paging::map(stack.bottom() + i * PAGE_SIZE, phys, Flags::KERNEL_DATA).is_err() {
                // SAFETY: the frame was never mapped.
                unsafe { frame::free(phys) };
                return None;
            }
        }
        Some(stack)
    }

    /// Highest address of the stack (the initial stack pointer), 16-byte aligned.
    pub fn top(&self) -> u64 {
        self.slot + SLOT_SIZE
    }

    /// Lowest usable address; the guard page is just below.
    pub fn bottom(&self) -> u64 {
        self.slot + PAGE_SIZE
    }
}

/// True if `addr` falls in the guard page of a kernel stack slot.
pub fn is_guard_page(addr: u64) -> bool {
    let end = SLOTS.try_lock().map_or(u64::MAX, |s| s.next);
    addr >= REGION_START && addr < end && (addr - REGION_START) % SLOT_SIZE < PAGE_SIZE
}

impl Drop for KernelStack {
    fn drop(&mut self) {
        let mut frames = [0u64; (STACK_SIZE / PAGE_SIZE) as usize];
        for (i, f) in frames.iter_mut().enumerate() {
            *f = paging::unmap(self.bottom() + i as u64 * PAGE_SIZE).unwrap_or(0);
        }
        // No processor may still reach the pages before they are reused.
        crate::smp::flush_others();
        for phys in frames.into_iter().filter(|&p| p != 0) {
            // SAFETY: the page was unmapped everywhere and belonged to this stack.
            unsafe { frame::free(phys) };
        }
        SLOTS.lock().free.push(self.slot);
    }
}
