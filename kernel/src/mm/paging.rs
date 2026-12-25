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
    /// Write-combining (only in level-1 entries): PAT bit + PWT select
    /// PAT entry 5, which `init` sets to WC. For framebuffers.
    pub const WRITE_COMBINING: Flags = Flags(1 << 7 | 1 << 3);
    pub const HUGE: Flags = Flags(1 << 7);
    /// Software bit (ignored by the CPU): the frame belongs to a shared
    /// memory object and must not be freed with the address space.
    pub const SHARED: Flags = Flags(1 << 9);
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

pub fn read_cr3() -> u64 {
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
/// IA32_PAT: WB, WT, UC-, UC (the power-on values of entries 0-3, which
/// the PCD/PWT bits alone select), then WB, WC, UC-, UC. Entry 5 is the
/// one Limine also uses for write-combining.
const PAT_VALUE: u64 = u64::from_le_bytes([0x06, 0x04, 0x07, 0x00, 0x06, 0x01, 0x07, 0x00]);
const IA32_PAT: u32 = 0x277;

/// Loads the page attribute table (Intel SDM vol. 3, section 13.12).
fn init_pat() {
    let (lo, hi) = (PAT_VALUE as u32, (PAT_VALUE >> 32) as u32);
    // SAFETY: IA32_PAT exists on every x86_64 CPU. Entries 0-3 keep their
    // power-on values, so existing mappings keep their memory types; the
    // caches and TLB are flushed afterwards as the SDM asks.
    unsafe {
        asm!("wrmsr", in("ecx") IA32_PAT, in("eax") lo, in("edx") hi, options(nostack));
        asm!("wbinvd", options(nostack));
        asm!("mov {0}, cr3", "mov cr3, {0}", out(reg) _, options(nostack));
    }
}

pub fn init() {
    init_pat();
    let _guard = LOCK.lock();
    KERNEL_ROOT.store(read_cr3(), core::sync::atomic::Ordering::Relaxed);
    // SAFETY: CR3 points to the active PML4.
    let pml4 = unsafe { table(read_cr3()) };
    for entry in pml4.iter_mut().skip(256) {
        if *entry & Flags::PRESENT.bits() == 0 {
            let phys = frame::alloc_zeroed().expect("out of memory for kernel page tables");
            *entry = phys | Flags::PRESENT.bits() | Flags::WRITABLE.bits();
        }
    }
}

/// Physical address of the kernel's own PML4 (the one Limine built).
static KERNEL_ROOT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

pub fn kernel_root() -> u64 {
    KERNEL_ROOT.load(core::sync::atomic::Ordering::Relaxed)
}

/// Maps the 4 KiB page at `virt` to the frame at `phys` in the active address
/// space. Use it for kernel-half addresses, which all address spaces share.
pub fn map(virt: u64, phys: u64, flags: Flags) -> Result<(), MapError> {
    map_in(read_cr3(), virt, phys, flags)
}

/// Maps the 4 KiB page at `virt` to `phys` in the hierarchy rooted at `root`.
pub fn map_in(root: u64, virt: u64, phys: u64, flags: Flags) -> Result<(), MapError> {
    let _guard = LOCK.lock();
    let idx = indices(virt);
    let mut table_phys = root;
    // Intermediate tables are permissive; the leaf entry decides access.
    let parent_flags =
        Flags::PRESENT.union(Flags::WRITABLE).union(Flags(flags.bits() & Flags::USER.bits()));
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
    unmap_in(read_cr3(), virt)
}

/// Removes the mapping of the 4 KiB page at `virt` in the hierarchy rooted
/// at `root` and returns its frame. Intermediate tables are kept.
pub fn unmap_in(root: u64, virt: u64) -> Option<u64> {
    let _guard = LOCK.lock();
    let idx = indices(virt);
    let mut table_phys = root;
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

/// Changes the access rights of the mapped 4 KiB page at `virt` in the
/// hierarchy rooted at `root`: `flags` gives the new WRITABLE, USER and
/// NO_EXECUTE bits; the frame and the other bits stay. Returns false if
/// the page is not mapped.
pub fn protect_in(root: u64, virt: u64, flags: Flags) -> bool {
    let _guard = LOCK.lock();
    let idx = indices(virt);
    let mut table_phys = root;
    for &i in &idx[..3] {
        // SAFETY: `table_phys` is a page table of this hierarchy.
        let entry = unsafe { table(table_phys) }[i];
        if entry & Flags::PRESENT.bits() == 0 || entry & Flags::HUGE.bits() != 0 {
            return false;
        }
        table_phys = entry & ADDRESS_MASK;
    }
    // SAFETY: `table_phys` is the level-1 table for `virt`.
    let pt = unsafe { table(table_phys) };
    let entry = pt[idx[3]];
    if entry & Flags::PRESENT.bits() == 0 {
        return false;
    }
    let changed = Flags::WRITABLE.union(Flags::USER).union(Flags::NO_EXECUTE).bits();
    pt[idx[3]] = (entry & !changed) | (flags.bits() & changed);
    invalidate(virt);
    true
}

/// Translates a virtual address of the active address space.
pub fn translate(virt: u64) -> Option<u64> {
    translate_in(read_cr3(), virt).map(|(phys, _)| phys)
}

/// Translates `virt` in the hierarchy rooted at `root`, following huge pages.
/// Also returns the effective flags (USER and WRITABLE must be set at every
/// level to apply).
pub fn translate_in(root: u64, virt: u64) -> Option<(u64, Flags)> {
    let idx = indices(virt);
    let mut table_phys = root;
    let mut effective = Flags::USER.union(Flags::WRITABLE).bits();
    for (level, &i) in idx.iter().enumerate() {
        // SAFETY: `table_phys` is a page table of the active hierarchy.
        let entry = unsafe { table(table_phys) }[i];
        if entry & Flags::PRESENT.bits() == 0 {
            return None;
        }
        effective &= entry | !(Flags::USER.union(Flags::WRITABLE).bits());
        let is_leaf = level == 3 || (level > 0 && entry & Flags::HUGE.bits() != 0);
        if is_leaf {
            // Page size: 1 GiB at level 1 (PDPT), 2 MiB at level 2, 4 KiB at level 3.
            let page_size = match level {
                1 => 1 << 30,
                2 => 1 << 21,
                _ => PAGE_SIZE,
            };
            let base = entry & ADDRESS_MASK & !(page_size - 1);
            let flags = Flags(
                (effective & Flags::USER.union(Flags::WRITABLE).bits()) | Flags::PRESENT.bits(),
            );
            return Some((base + (virt & (page_size - 1)), flags));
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

/// Loads a new page-table root into CR3 (switches address space).
///
/// # Safety
/// `root` must be a valid PML4 that maps the kernel half like the kernel's own.
pub unsafe fn switch_root(root: u64) {
    if read_cr3() != root {
        // SAFETY: guaranteed by the caller.
        unsafe { asm!("mov cr3, {}", in(reg) root, options(nostack, preserves_flags)) };
    }
}

/// Drops this processor's cached translations of the address space in use
/// (the kernel maps nothing global), by loading CR3 again.
pub fn flush_local() {
    let root = read_cr3();
    // SAFETY: CR3 gets the root it already holds.
    unsafe { asm!("mov cr3, {}", in(reg) root, options(nostack, preserves_flags)) };
}

/// Physical address of the PML4 in use.
pub fn active_root() -> u64 {
    read_cr3()
}

/// Creates a new PML4 with an empty user half and the shared kernel half.
pub fn new_root() -> Option<u64> {
    let root = frame::alloc_zeroed()?;
    // SAFETY: both are valid PML4 tables; only the kernel half is copied.
    unsafe {
        let src = table(kernel_root());
        let dst = table(root);
        dst[256..].copy_from_slice(&src[256..]);
    }
    Some(root)
}

/// Frees the user half of a hierarchy (all user frames and page tables) and
/// the PML4 itself. The kernel half is shared and left untouched.
///
/// # Safety
/// `root` must not be loaded in CR3 and must not be used afterwards.
pub unsafe fn free_root(root: u64) {
    // SAFETY: walks tables owned exclusively by this address space.
    unsafe fn free_level(table_phys: u64, level: usize) {
        // SAFETY: `table_phys` is a page table of the hierarchy being freed.
        let t = unsafe { table(table_phys) };
        for &entry in t.iter() {
            if entry & Flags::PRESENT.bits() == 0 {
                continue;
            }
            let phys = entry & ADDRESS_MASK;
            if level > 1 && entry & Flags::HUGE.bits() == 0 {
                // SAFETY: lower-level table of the same hierarchy.
                unsafe { free_level(phys, level - 1) };
            } else if entry & Flags::SHARED.bits() == 0 {
                // SAFETY: leaf frame owned by this address space.
                unsafe { frame::free(phys) };
            }
        }
        // SAFETY: the table itself is no longer referenced.
        unsafe { frame::free(table_phys) };
    }
    let _guard = LOCK.lock();
    // SAFETY: guaranteed by the caller.
    let pml4 = unsafe { table(root) };
    for &entry in pml4[..256].iter() {
        if entry & Flags::PRESENT.bits() != 0 {
            // SAFETY: user-half PDPT owned by this address space.
            unsafe { free_level(entry & ADDRESS_MASK, 3) };
        }
    }
    // SAFETY: the PML4 is no longer used.
    unsafe { frame::free(root) };
}
