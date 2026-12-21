//! Memory management: physical frames, page tables and the kernel heap.
//!
//! Address space layout (kernel half):
//!
//! | Range | Use |
//! |-------|-----|
//! | `HHDM offset ..` (from Limine, usually `0xffff_8000_0000_0000`) | Direct map of physical memory |
//! | `0xffff_c000_0000_0000 ..` | Kernel heap (grows on demand) |
//! | `0xffff_d000_0000_0000 ..` | Device memory (MMIO) mappings |
//! | `0xffff_ffff_8000_0000 ..` | Kernel image |

pub mod frame;
pub mod heap;
pub mod memobj;
pub mod paging;
pub mod stack;

use core::sync::atomic::{AtomicU64, Ordering};

pub const PAGE_SIZE: u64 = 4096;

static HHDM_OFFSET: AtomicU64 = AtomicU64::new(0);

/// Converts a physical address to its virtual address in the direct map.
pub fn phys_to_virt(phys: u64) -> u64 {
    phys + HHDM_OFFSET.load(Ordering::Relaxed)
}

/// Converts a direct-map virtual address back to its physical address.
pub fn virt_to_phys(virt: u64) -> u64 {
    virt - HHDM_OFFSET.load(Ordering::Relaxed)
}

pub const fn align_down(value: u64, align: u64) -> u64 {
    value & !(align - 1)
}

pub const fn align_up(value: u64, align: u64) -> u64 {
    (value + align - 1) & !(align - 1)
}

/// Summary returned by [`init`] for the boot log.
pub struct MemoryInfo {
    pub usable_bytes: u64,
    pub free_frames: usize,
    /// The last start ended in a panic and left a record.
    pub panic_record: bool,
}

/// Initializes the frame allocator, the kernel page-table helpers and the heap.
pub fn init() -> MemoryInfo {
    let hhdm = crate::boot::HHDM.response().expect("bootloader did not provide the HHDM").offset;
    HHDM_OFFSET.store(hhdm, Ordering::Relaxed);

    let map = crate::boot::MEMORY_MAP.response().expect("bootloader did not provide a memory map");
    let usable_bytes = frame::init(map.entries());
    let panic_record = crate::panic_record::init(map.entries());
    paging::init();
    heap::init();
    MemoryInfo { usable_bytes, free_frames: frame::free_count(), panic_record }
}
