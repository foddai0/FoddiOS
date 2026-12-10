//! x86_64 4-level page tables.
//!
//! The kernel currently runs on the page tables built by Limine. This module
//! edits them through the direct map: it can map, unmap and translate 4 KiB
//! pages, allocating intermediate tables from the frame allocator.

use super::{PAGE_SIZE, frame, phys_to_virt};
use crate::sync::SpinLock;
use core::arch::asm;

/// Page table entry flags (Intel SDM vol. 3, section 4.5).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Flags(u64);

impl Flags {
    pub const PRESENT: Flags = Flags(1 << 0);
    pub const WRITABLE: Flags = Flags(1 << 1);
    pub const USER: Flags = Flags(1 << 2);
    pub const WRITE_THROUGH: Flags = Flags(1 << 3);
    pub const NO_CACHE: Flags = Flags(1 << 4);
    pub const HUGE: Flags = Flags(1 << 7);
    pub const NO_EXECUTE: Flags = Flags(1 << 63);

    /// Kernel read/write data, not executable.
    pub const KERNEL_DATA: Flags = Flags(Self::PRESENT.0 | Self::WRITABLE.0 | Self::NO_EXECUTE.0);
    /// Device registers: uncached, not executable.
    pub const MMIO: Flags = Flags(Self::KERNEL_DATA.0 | Self::NO_CACHE.0 | Self::WRITE_THROUGH.0);

    pub const fn bits(self) -> u64 {
        self.0
    }

    pub const fn union(self, other: Flags) -> Flags {
        Flags(self.0 | other.0)
    }

    pub const fn contains(self, other: Flags) -> bool {
        self.0 & other.0 == other.0
    }
}

const ADDRESS_MASK: u64 = 0x000f_ffff_ffff_f000;
const ENTRIES: usize = 512;

#[derive(Debug, PartialEq, Eq)]
pub enum MapError {
    AlreadyMapped,
    /// A huge page already covers this address.
    HugePage,
    OutOfMemory,
}

fn read_cr3() -> u64 {
    let value: u64;
    // SAFETY: reading CR3 has no side effects.
    unsafe { asm!("mov {}, cr3", out(reg) value, options(nomem, nostack, preserves_flags)) };
    value & ADDRESS_MASK
}

fn invalidate(virt: u64) {
    // SAFETY: `invlpg` only flushes a TLB entry.
    unsafe { asm!("invlpg [{}]", in(reg) virt, options(nostack, preserves_flags)) };
}

/// Returns the page table at physical address `phys` through the direct map.
///
/// # Safety
/// `phys` must be the address of a page table.
unsafe fn table(phys: u64) -> &'static mut [u64; ENTRIES] {
    // SAFETY: guaranteed by the caller; page tables are 4 KiB aligned frames.
    unsafe { &mut *(phys_to_virt(phys) as *mut [u64; ENTRIES]) }
}

fn indices(virt: u64) -> [usize; 4] {
    [
        ((virt >> 39) & 0x1ff) as usize,
        ((virt >> 30) & 0x1ff) as usize,
        ((virt >> 21) & 0x1ff) as usize,
        ((virt >> 12) & 0x1ff) as usize,
    ]
}

/// Serializes all page-table edits.
static LOCK: SpinLock<()> = SpinLock::new(());

/// Makes sure every kernel-half PML4 entry points to a table, so that the
/// kernel half can later be shared by all address spaces by copying entries
/// 256..512 of the PML4.
pub fn init() {
    let _guard = LOCK.lock();
    // SAFETY: CR3 points to the active PML4.
    let pml4 = unsafe { table(read_cr3()) };
    for entry in pml4.iter_mut().skip(256) {
        if *entry & Flags::PRESENT.bits() == 0 {
            let phys = frame::alloc_zeroed().expect("out of memory for kernel page tables");
            *entry = phys | Flags::PRESENT.bits() | Flags::WRITABLE.bits();
        }
    }
}

/// Maps the 4 KiB page at `virt` to the frame at `phys` in the active address space.
pub fn map(virt: u64, phys: u64, flags: Flags) -> Result<(), MapError> {
    let _guard = LOCK.lock();
    let idx = indices(virt);
    let mut table_phys = read_cr3();
    // Intermediate tables are permissive; the leaf entry decides access.
    let parent_flags = Flags::PRESENT
        .union(Flags::WRITABLE)
        .union(Flags(flags.bits() & Flags::USER.bits()));
    for &i in &idx[..3] {
        // SAFETY: `table_phys` is a page table of the active hierarchy.
        let t = unsafe { table(table_phys) };
        let entry = t[i];
        if entry & Flags::PRESENT.bits() == 0 {
            let new = frame::alloc_zeroed().ok_or(MapError::OutOfMemory)?;
            t[i] = new | parent_flags.bits();
            table_phys = new;
        } else if entry & Flags::HUGE.bits() != 0 {
            return Err(MapError::HugePage);
        } else {
            t[i] = entry | parent_flags.bits();
            table_phys = entry & ADDRESS_MASK;
        }
    }
    // SAFETY: `table_phys` is now the level-1 table for `virt`.
    let pt = unsafe { table(table_phys) };
    if pt[idx[3]] & Flags::PRESENT.bits() != 0 {
        return Err(MapError::AlreadyMapped);
    }
    pt[idx[3]] = (phys & ADDRESS_MASK) | flags.union(Flags::PRESENT).bits();
    invalidate(virt);
    Ok(())
}

/// Removes the mapping of the 4 KiB page at `virt` and returns its frame.
/// Intermediate tables are kept.
pub fn unmap(virt: u64) -> Option<u64> {
    let _guard = LOCK.lock();
    let idx = indices(virt);
    let mut table_phys = read_cr3();
    for &i in &idx[..3] {
        // SAFETY: `table_phys` is a page table of the active hierarchy.
        let entry = unsafe { table(table_phys) }[i];
        if entry & Flags::PRESENT.bits() == 0 || entry & Flags::HUGE.bits() != 0 {
            return None;
        }
        table_phys = entry & ADDRESS_MASK;
    }
    // SAFETY: `table_phys` is the level-1 table for `virt`.
    let pt = unsafe { table(table_phys) };
    let entry = pt[idx[3]];
    if entry & Flags::PRESENT.bits() == 0 {
        return None;
    }
    pt[idx[3]] = 0;
    invalidate(virt);
    Some(entry & ADDRESS_MASK)
}

/// Translates a virtual address to a physical one, following huge pages.
pub fn translate(virt: u64) -> Option<u64> {
    let idx = indices(virt);
    let mut table_phys = read_cr3();
    for (level, &i) in idx.iter().enumerate() {
        // SAFETY: `table_phys` is a page table of the active hierarchy.
        let entry = unsafe { table(table_phys) }[i];
        if entry & Flags::PRESENT.bits() == 0 {
            return None;
        }
        let is_leaf = level == 3 || (level > 0 && entry & Flags::HUGE.bits() != 0);
        if is_leaf {
            // Page size: 1 GiB at level 1 (PDPT), 2 MiB at level 2, 4 KiB at level 3.
            let page_size = match level {
                1 => 1 << 30,
                2 => 1 << 21,
                _ => PAGE_SIZE,
            };
            let base = entry & ADDRESS_MASK & !(page_size - 1);
            return Some(base + (virt & (page_size - 1)));
        }
        table_phys = entry & ADDRESS_MASK;
    }
    None
}

/// Next free address in the MMIO window.
static MMIO_NEXT: SpinLock<u64> = SpinLock::new(0xffff_d000_0000_0000);

/// Maps `size` bytes of device memory starting at physical `phys` and
/// returns the virtual address of `phys`.
pub fn map_mmio(phys: u64, size: u64) -> Result<u64, MapError> {
    let start = super::align_down(phys, PAGE_SIZE);
    let end = super::align_up(phys + size, PAGE_SIZE);
    let pages = (end - start) / PAGE_SIZE;
    let base = {
        let mut next = MMIO_NEXT.lock();
        let base = *next;
        *next += pages * PAGE_SIZE;
        base
    };
    for i in 0..pages {
        map(base + i * PAGE_SIZE, start + i * PAGE_SIZE, Flags::MMIO)?;
    }
    Ok(base + (phys - start))
}
