//! A virtqueue with the legacy split layout (virtio 1.2, sections 2.7 and
//! 4.1.5.1.2.1): descriptor table, available ring, then the used ring on
//! the next 4 KiB boundary, all in guest memory at the page the driver
//! names. The driver cannot choose the size on the legacy interface, so
//! the device fixes it.
//!
//! Everything in the queue is written by the guest and is untrusted:
//! indices are reduced modulo the size and every access goes through the
//! bounds-checked [`Memory`].

use crate::guest::Memory;
use core::sync::atomic::{Ordering, fence};

pub const DESC_NEXT: u16 = 1;
pub const DESC_WRITE: u16 = 2;

/// A descriptor: guest-physical address, length, flags, next index.
#[derive(Clone, Copy)]
pub struct Desc {
    pub addr: u64,
    pub len: u32,
    pub flags: u16,
    pub next: u16,
}

#[derive(Clone, Copy)]
pub struct Queue {
    /// Guest page number of the queue (0: not set up).
    pub pfn: u32,
    size: u16,
    /// Next available-ring entry the device will take.
    next_avail: u16,
    /// The device's used-ring index.
    used: u16,
}

impl Queue {
    pub const fn new(size: u16) -> Queue {
        Queue { pfn: 0, size, next_avail: 0, used: 0 }
    }

    /// Sets the queue's page (0 turns the queue off) and starts over.
    pub fn set_pfn(&mut self, pfn: u32) {
        *self = Queue { pfn, ..Queue::new(self.size) };
    }

    fn base(&self) -> u64 {
        (self.pfn as u64) << 12
    }

    fn avail_ring(&self) -> u64 {
        self.base() + 16 * self.size as u64
    }

    fn used_ring(&self) -> u64 {
        let n = self.size as u64;
        self.base() + (16 * n + 6 + 2 * n).next_multiple_of(4096)
    }

    /// The head of the next chain the guest made available.
    pub fn take(&mut self, mem: &Memory) -> Option<u16> {
        if self.pfn == 0 || mem.read16(self.avail_ring() + 2)? == self.next_avail {
            return None;
        }
        // The guest's other processors may be writing: read the entry (and
        // its descriptors) after the index that announced it.
        fence(Ordering::Acquire);
        let slot = (self.next_avail % self.size) as u64;
        let head = mem.read16(self.avail_ring() + 4 + 2 * slot)?;
        self.next_avail = self.next_avail.wrapping_add(1);
        Some(head % self.size)
    }

    /// Descriptor `i`.
    pub fn desc(&self, mem: &Memory, i: u16) -> Option<Desc> {
        let d = self.base() + 16 * (i % self.size) as u64;
        Some(Desc {
            addr: mem.read64(d)?,
            len: mem.read32(d + 8)?,
            flags: mem.read16(d + 12)?,
            next: mem.read16(d + 14)? % self.size,
        })
    }

    /// The descriptors of the chain starting at `head`, at most `out.len()`
    /// (a loop in the chain ends there). Returns how many.
    pub fn chain(&self, mem: &Memory, head: u16, out: &mut [Desc]) -> usize {
        let mut n = 0;
        let mut i = head;
        while n < out.len().min(self.size as usize) {
            let Some(d) = self.desc(mem, i) else { break };
            out[n] = d;
            n += 1;
            if d.flags & DESC_NEXT == 0 {
                break;
            }
            i = d.next;
        }
        n
    }

    /// Returns chain `head` to the guest with `len` bytes written.
    pub fn give_back(&mut self, mem: &mut Memory, head: u16, len: u32) {
        let slot = (self.used % self.size) as u64;
        let e = self.used_ring() + 4 + 8 * slot;
        let _ = mem.write32(e, head as u32);
        let _ = mem.write32(e + 4, len);
        self.used = self.used.wrapping_add(1);
        // The entry and the data before the index that announces them.
        fence(Ordering::Release);
        let _ = mem.write16(self.used_ring() + 2, self.used);
    }
}
