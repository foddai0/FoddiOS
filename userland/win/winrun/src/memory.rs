//! Memory: mapping fresh objects, the heap, and `VirtualAlloc` ranges.

use crate::layout::*;
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use libfoddi::{ipc, syscall};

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
        let mem = match ipc::mem_create(n) {
            Ok(m) => m,
            Err(e) => {
                unmap_fresh(addr, done, alias);
                return Err(e);
            }
        };
        let at_alias = alias.map_or(Ok(()), |a| ipc::mem_map(mem, a + done).map(|_| ()));
        let mapped = at_alias.and_then(|()| {
            ipc::mem_map_with(mem, addr + done, flags).map(|_| ()).inspect_err(|_| {
                if let Some(a) = alias {
                    let _ = ipc::mem_unmap(a + done);
                }
            })
        });
        let _ = ipc::cap_close(mem);
        if let Err(e) = mapped {
            // Only the pieces mapped here are undone, never what was there.
            unmap_fresh(addr, done, alias);
            return Err(e);
        }
        done += n;
    }
    Ok(())
}

/// Unmaps what [`map_fresh`] mapped at `[addr, + size)` (and at its alias).
pub fn unmap_fresh(addr: u64, size: u64, alias: Option<u64>) {
    let size = page_up(size);
    let mut done = 0;
    while done < size {
        let _ = ipc::mem_unmap(addr + done);
        if let Some(a) = alias {
            let _ = ipc::mem_unmap(a + done);
        }
        done += (size - done).min(MAX_OBJECT);
    }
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
/// The largest block (header included) kept on a per-size list.
const SMALL_MAX: u64 = 1024;
const SMALL_LISTS: usize = (SMALL_MAX / 16) as usize + 1;

/// Small blocks (up to `SMALL_MAX` bytes with their header) are kept, once
/// freed, on one list per size and reused first: programs such as
/// interpreters allocate and free hundreds of thousands of small objects,
/// and walking one address-ordered list for each would take quadratic
/// time. Larger blocks use a first-fit allocator with an address-ordered
/// free list that merges neighbours, over a region that grows by mapping
/// new objects. Single-threaded: winrun runs one thread.
pub struct Heap {
    state: UnsafeCell<HeapState>,
}

struct HeapState {
    free: u64,
    /// Freed small blocks, by size / 16: singly linked through their
    /// headers, not merged.
    small: [u64; SMALL_LISTS],
    /// The region allocations come from: `[base, end)` mapped, growing up
    /// to `limit`.
    base: u64,
    end: u64,
    limit: u64,
    /// The end of the first region, once the heap moved below 4 GiB for a
    /// 32-bit program ([`Heap::move_low`]); its blocks stay valid but are
    /// not reused when freed.
    old_end: u64,
}

// SAFETY: winrun has a single thread; nothing runs concurrently.
unsafe impl Sync for Heap {}

#[global_allocator]
pub static HEAP: Heap = Heap {
    state: UnsafeCell::new(HeapState {
        free: 0,
        small: [0; SMALL_LISTS],
        base: HEAP_BASE,
        end: HEAP_BASE,
        limit: HEAP_LIMIT,
        old_end: HEAP_BASE,
    }),
};

fn header(at: u64) -> *mut Header {
    at as *mut Header
}

impl HeapState {
    /// Adds the block at `at` to the free list, merging with neighbours.
    ///
    /// # Safety
    /// `at` is a block of the heap, `size` bytes, not on the free list.
    unsafe fn insert(&mut self, at: u64, size: u64) {
        if at < self.base || at >= self.end {
            // A block of the first region after the move: left unused.
            return;
        }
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
        if self.end + size > self.limit || map_fresh(self.end, size, 0, None).is_err() {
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
        if need <= SMALL_MAX {
            let list = &mut self.small[(need / 16) as usize];
            if *list != 0 {
                let cur = *list;
                // SAFETY: entries of the small lists are free mapped headers.
                unsafe {
                    *list = (*header(cur)).next_or_tag;
                    (*header(cur)).next_or_tag = TAG | request;
                }
                return (cur + HEADER) as *mut u8;
            }
        }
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
        let inside = |base: u64, end: u64| p >= base + HEADER && p < end;
        if !(inside(self.base, self.end) || inside(HEAP_BASE, self.old_end))
            || !p.is_multiple_of(16)
        {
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
            if size <= SMALL_MAX {
                // Blocks of the first region after the move stay unused.
                if at >= self.base && at < self.end {
                    let list = &mut self.small[(size / 16) as usize];
                    (*header(at)).next_or_tag = *list;
                    *list = at;
                }
            } else {
                self.insert(at, size);
            }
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

    /// Makes every later allocation come from `[base, limit)`, below 4 GiB
    /// for a 32-bit program, which can only reach memory there. Blocks
    /// allocated before stay valid; freed, their memory is not reused.
    pub fn move_low(&self, base: u64, limit: u64) {
        let s = self.state();
        if s.base == HEAP_BASE {
            s.old_end = s.end;
            s.free = 0;
            s.small = [0; SMALL_LISTS];
            s.base = base;
            s.end = base;
            s.limit = limit;
        }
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

    /// Resizes an allocation, in place when its block has room and would
    /// not waste more than half, else by moving it.
    pub fn realloc(&self, ptr: *mut u8, size: u64) -> *mut u8 {
        let Some(old) = self.size(ptr) else { return core::ptr::null_mut() };
        if let Some(at) = self.state().block(ptr) {
            // SAFETY: `at` is an allocated block of this heap.
            unsafe {
                let room = (*header(at)).size - HEADER;
                if size <= room && size <= 0xffff_ffff && size >= room / 2 {
                    (*header(at)).next_or_tag = TAG | size;
                    return ptr;
                }
            }
        }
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

// ---- Page protection -------------------------------------------------------

/// Windows page protection values (`PAGE_*`).
pub const PAGE_NOACCESS: u32 = 0x01;
pub const PAGE_READONLY: u32 = 0x02;
pub const PAGE_READWRITE: u32 = 0x04;
pub const PAGE_EXECUTE_READ: u32 = 0x20;
pub const PAGE_EXECUTE_READWRITE: u32 = 0x40;

/// The base protection of a `PAGE_*` value (modifiers such as PAGE_GUARD
/// removed), or `None` if it is not one.
pub fn protection(value: u32) -> Option<u32> {
    match value & 0xff {
        0x01 => Some(PAGE_NOACCESS),
        0x02 => Some(PAGE_READONLY),
        0x04 | 0x08 => Some(PAGE_READWRITE),
        0x10 | 0x20 => Some(PAGE_EXECUTE_READ),
        0x40 | 0x80 => Some(PAGE_EXECUTE_READWRITE),
        _ => None,
    }
}

/// The kernel never maps a page writable and executable at once. A page
/// the program wants both ways (code it generates and runs) is writable
/// *or* executable at any moment: it starts writable, and the page fault
/// of the first instruction run from it (or, later, of a write to it)
/// switches it over; see [`fault`].
fn kernel_flags(protect: u32, executing: bool) -> u64 {
    match protect {
        PAGE_NOACCESS => syscall::PROTECT_NO_ACCESS,
        PAGE_READONLY => syscall::PROTECT_READ_ONLY,
        PAGE_EXECUTE_READ => syscall::PROTECT_EXECUTE,
        PAGE_EXECUTE_READWRITE if executing => syscall::PROTECT_EXECUTE,
        _ => 0,
    }
}

/// Changes the kernel protection of `[addr, addr + size)` (whole pages),
/// which may span several mappings.
fn protect_range(addr: u64, size: u64, flags: u64) -> bool {
    if syscall::mem_protect(addr, size, flags) == 0 {
        return true;
    }
    let mut ok = true;
    let mut at = addr;
    while at < addr + size {
        ok &= syscall::mem_protect(at, PAGE, flags) == 0;
        at += PAGE;
    }
    ok
}

/// The state of one page the program controls.
#[derive(Clone, Copy, PartialEq)]
pub struct PageState {
    pub committed: bool,
    /// Its `PAGE_*` protection (base value).
    pub protect: u32,
    /// For PAGE_EXECUTE_READWRITE: currently executable (else writable).
    executing: bool,
}

const UNCOMMITTED: PageState = PageState { committed: false, protect: 0, executing: false };

/// `VirtualAlloc` ranges: reserved address space, committed page by page.
/// Memory is mapped in 64 KiB granules, one object each, so a granule
/// with no committed page left can be given back; the uncommitted pages of
/// a mapped granule are inaccessible.
pub struct Virtual {
    next: u64,
    /// Where address space for new regions ends.
    limit: u64,
    regions: alloc::vec::Vec<Region>,
    /// Released ranges (base, size), for reuse.
    free: alloc::vec::Vec<(u64, u64)>,
}

pub struct Region {
    pub base: u64,
    pub size: u64,
    /// The granules with memory mapped, by index, and their page states.
    /// The pages of every other granule are uncommitted. Kept sparse:
    /// programs reserve many GiB and commit little of it (Chromium's
    /// allocator reserves 16 GiB pools at start-up).
    granules: alloc::collections::BTreeMap<usize, alloc::boxed::Box<Granule>>,
}

type Granule = [PageState; GRANULE_PAGES];

const GRANULE_PAGES: usize = (GRANULE / PAGE) as usize;

impl Region {
    /// The state of page `i`.
    fn page(&self, i: usize) -> PageState {
        self.granules.get(&(i / GRANULE_PAGES)).map_or(UNCOMMITTED, |g| g[i % GRANULE_PAGES])
    }

    fn page_mut(&mut self, i: usize) -> Option<&mut PageState> {
        self.granules.get_mut(&(i / GRANULE_PAGES)).map(|g| &mut g[i % GRANULE_PAGES])
    }

    /// Pages from `i` on (to the end of the region) in the same state.
    fn same_from(&self, i: usize) -> usize {
        let state = self.page(i);
        let pages = (self.size / PAGE) as usize;
        let mut j = i;
        while j < pages {
            let g = j / GRANULE_PAGES;
            match self.granules.get(&g) {
                Some(granule) => {
                    if granule[j % GRANULE_PAGES] != state {
                        break;
                    }
                    j += 1;
                }
                None if state == UNCOMMITTED => {
                    // Skip to the next mapped granule.
                    j = self
                        .granules
                        .range(g + 1..)
                        .next()
                        .map_or(pages, |(&n, _)| n * GRANULE_PAGES);
                }
                None => break,
            }
        }
        j.min(pages) - i
    }

    fn page_index(&self, addr: u64) -> usize {
        ((addr - self.base) / PAGE) as usize
    }

    /// The pages `[addr, addr + size)` as an index range, if inside.
    fn range(&self, addr: u64, size: u64) -> Option<core::ops::Range<usize>> {
        let end = addr.checked_add(size.max(1))?;
        if addr < self.base || end > self.base + self.size {
            return None;
        }
        Some(self.page_index(addr)..((page_up(end) - self.base) / PAGE) as usize)
    }

    /// Makes the kernel protection of granule `g` match the page states.
    /// `fresh`: just mapped, so readable and writable everywhere.
    fn apply(&self, g: usize, fresh: bool) -> bool {
        let Some(pages) = self.granules.get(&g) else { return true };
        let first = 0;
        let flags = |p: &PageState| {
            if p.committed {
                kernel_flags(p.protect, p.executing)
            } else {
                syscall::PROTECT_NO_ACCESS
            }
        };
        let mut ok = true;
        let mut i = first;
        while i < first + GRANULE_PAGES {
            let f = flags(&pages[i]);
            let mut j = i + 1;
            while j < first + GRANULE_PAGES && flags(&pages[j]) == f {
                j += 1;
            }
            if !(fresh && f == 0) {
                let at = self.base + (g * GRANULE_PAGES + i) as u64 * PAGE;
                ok &= syscall::mem_protect(at, (j - i) as u64 * PAGE, f) == 0;
            }
            i = j;
        }
        ok
    }

    fn unmap_all(&mut self) {
        for g in core::mem::take(&mut self.granules).into_keys() {
            syscall::mem_unmap(self.base + g as u64 * GRANULE);
        }
    }
}

impl Virtual {
    pub const fn new() -> Virtual {
        Virtual {
            next: VIRTUAL_BASE,
            limit: VIRTUAL_LIMIT,
            regions: alloc::vec::Vec::new(),
            free: alloc::vec::Vec::new(),
        }
    }

    /// Makes later regions come from `[base, limit)` (below 4 GiB for a
    /// 32-bit program). Called before any region exists.
    pub fn move_low(&mut self, base: u64, limit: u64) {
        if self.regions.is_empty() && self.free.is_empty() {
            self.next = base;
            self.limit = limit;
        }
    }

    /// Bytes of address space reserved by `VirtualAlloc`.
    pub fn reserved(&self) -> u64 {
        self.regions.iter().map(|r| r.size).sum()
    }

    /// Bytes committed with `VirtualAlloc`.
    pub fn committed(&self) -> u64 {
        self.regions
            .iter()
            .flat_map(|r| r.granules.values())
            .map(|g| g.iter().filter(|p| p.committed).count() as u64 * PAGE)
            .sum()
    }

    /// Reserves `size` bytes of address space.
    pub fn reserve(&mut self, size: u64) -> Option<u64> {
        let size = size.checked_add(GRANULE - 1)? & !(GRANULE - 1);
        if size == 0 {
            return None;
        }
        let base = match self.free.iter().position(|&(_, s)| s >= size) {
            Some(i) => {
                let (base, s) = self.free[i];
                if s == size {
                    self.free.remove(i);
                } else {
                    self.free[i] = (base + size, s - size);
                }
                base
            }
            None => {
                if self.next.checked_add(size)? > self.limit {
                    return None;
                }
                let base = self.next;
                self.next += size;
                base
            }
        };
        self.regions.push(Region { base, size, granules: alloc::collections::BTreeMap::new() });
        Some(base)
    }

    /// Reserves `size` bytes at `addr` (rounded down to a granule), if
    /// that address space is still free: VirtualAlloc with a chosen
    /// address, which allocators use to align a reservation.
    pub fn reserve_at(&mut self, addr: u64, size: u64) -> Option<u64> {
        let base = addr & !(GRANULE - 1);
        let end = addr.checked_add(size)?.checked_add(GRANULE - 1)? & !(GRANULE - 1);
        if size == 0 || base < VIRTUAL_BASE.min(self.next) {
            return None;
        }
        if base >= self.next {
            if end > self.limit {
                return None;
            }
            if base > self.next {
                self.free.push((self.next, base - self.next));
            }
            self.next = end;
        } else {
            let i = self.free.iter().position(|&(b, s)| b <= base && end <= b + s)?;
            let (b, s) = self.free.remove(i);
            if end < b + s {
                self.free.insert(i, (end, b + s - end));
            }
            if b < base {
                self.free.insert(i, (b, base - b));
            }
        }
        self.regions.push(Region {
            base,
            size: end - base,
            granules: alloc::collections::BTreeMap::new(),
        });
        Some(base)
    }

    pub fn region(&self, addr: u64) -> Option<&Region> {
        self.regions.iter().find(|r| addr >= r.base && addr < r.base + r.size)
    }

    fn region_mut(&mut self, addr: u64) -> Option<&mut Region> {
        self.regions.iter_mut().find(|r| addr >= r.base && addr < r.base + r.size)
    }

    /// The state of the page at `addr` and the number of bytes from that
    /// page on with the same state, if `addr` is in a reserved region.
    pub fn query(&self, addr: u64) -> Option<(PageState, u64)> {
        let r = self.region(addr)?;
        let i = r.page_index(addr);
        Some((r.page(i), r.same_from(i) as u64 * PAGE))
    }

    /// Commits the pages covering `[addr, addr + size)`, which must lie in
    /// one reserved region, with protection `protect` (a base value).
    pub fn commit(&mut self, addr: u64, size: u64, protect: u32) -> bool {
        let Some(r) = self.region_mut(addr) else { return false };
        let Some(range) = r.range(addr, size) else { return false };
        let (first, last) = (range.start / GRANULE_PAGES, (range.end - 1) / GRANULE_PAGES);
        for g in first..=last {
            let fresh = !r.granules.contains_key(&g);
            if fresh {
                let at = r.base + g as u64 * GRANULE;
                if map_fresh(at, GRANULE, 0, None).is_err() {
                    return false;
                }
                r.granules.insert(g, alloc::boxed::Box::new([UNCOMMITTED; GRANULE_PAGES]));
            }
            let pages = r.granules.get_mut(&g).expect("mapped above");
            let lo = range.start.max(g * GRANULE_PAGES) - g * GRANULE_PAGES;
            let hi = range.end.min((g + 1) * GRANULE_PAGES) - g * GRANULE_PAGES;
            for p in &mut pages[lo..hi] {
                *p = PageState { committed: true, protect, executing: false };
            }
            if !r.apply(g, fresh) {
                return false;
            }
        }
        true
    }

    /// Decommits the pages covering `[addr, addr + size)`: their contents
    /// are gone and their memory, where a whole granule is free, returned.
    pub fn decommit(&mut self, addr: u64, size: u64) -> bool {
        let Some(r) = self.region_mut(addr) else { return false };
        let Some(range) = r.range(addr, size) else { return false };
        let (first, last) = (range.start / GRANULE_PAGES, (range.end - 1) / GRANULE_PAGES);
        // Only the mapped granules in the range; the rest has nothing.
        let mapped: alloc::vec::Vec<usize> =
            r.granules.range(first..=last).map(|(&g, _)| g).collect();
        for g in mapped {
            let pages = r.granules.get_mut(&g).expect("listed above");
            let lo = range.start.max(g * GRANULE_PAGES);
            let hi = range.end.min((g + 1) * GRANULE_PAGES);
            let (a, b) = (lo - g * GRANULE_PAGES, hi - g * GRANULE_PAGES);
            let was = pages[a..b].to_vec();
            pages[a..b].fill(UNCOMMITTED);
            if pages.iter().all(|p| !p.committed) {
                syscall::mem_unmap(r.base + g as u64 * GRANULE);
                r.granules.remove(&g);
                continue;
            }
            // The granule stays: clear the pages (a later commit must find
            // zeros), then make them inaccessible.
            for (i, p) in was.iter().enumerate() {
                if p.committed {
                    let at = r.base + (lo + i) as u64 * PAGE;
                    syscall::mem_protect(at, PAGE, 0);
                    // SAFETY: the page is mapped and now writable; the
                    // program gave it up.
                    unsafe { core::ptr::write_bytes(at as *mut u8, 0, PAGE as usize) };
                }
            }
            r.apply(g, false);
        }
        true
    }

    /// Releases the region that starts at `base`.
    pub fn release(&mut self, base: u64) -> bool {
        let Some(i) = self.regions.iter().position(|r| r.base == base) else { return false };
        let mut r = self.regions.swap_remove(i);
        r.unmap_all();
        // Keep the free list sorted and merge neighbours.
        let at = self.free.partition_point(|&(b, _)| b < r.base);
        self.free.insert(at, (r.base, r.size));
        let mut i = at.saturating_sub(1);
        while i + 1 < self.free.len() {
            let (b, s) = self.free[i];
            if b + s == self.free[i + 1].0 {
                self.free[i].1 += self.free[i + 1].1;
                self.free.remove(i + 1);
            } else {
                i += 1;
                if i > at {
                    break;
                }
            }
        }
        true
    }

    /// Changes the protection of committed pages; the old protection of
    /// the first one, or `None` if a page is not committed.
    pub fn protect(&mut self, addr: u64, size: u64, protect: u32) -> Option<u32> {
        let r = self.region_mut(addr)?;
        let range = r.range(addr, size)?;
        if !r.page(range.start).committed || range.clone().any(|i| !r.page(i).committed) {
            return None;
        }
        let old = r.page(range.start).protect;
        for i in range.clone() {
            let p = r.page_mut(i)?;
            p.protect = protect;
            p.executing = false;
        }
        for g in range.start / GRANULE_PAGES..=(range.end - 1) / GRANULE_PAGES {
            r.apply(g, false);
        }
        Some(old)
    }
}

/// The pages of the program's image: their protection, for
/// `VirtualProtect`, `VirtualQuery` and writable code.
pub struct ImagePages {
    pub pages: alloc::vec::Vec<PageState>,
}

impl ImagePages {
    pub const fn new() -> ImagePages {
        ImagePages { pages: alloc::vec::Vec::new() }
    }

    /// Records the protection the loader gave `[rva, rva + size)`.
    pub fn loaded(&mut self, rva: u64, size: u64, protect: u32) {
        let end = ((rva + page_up(size)) / PAGE) as usize;
        if self.pages.len() < end {
            self.pages.resize(end, UNCOMMITTED);
        }
        // Writable code starts executable: the loader maps it that way.
        let state = PageState { committed: true, protect, executing: true };
        self.pages[(rva / PAGE) as usize..end].fill(state);
    }

    /// The state of the page at image offset `rva` and the bytes from it
    /// on with the same protection.
    pub fn query(&self, rva: u64) -> Option<(PageState, u64)> {
        let i = (rva / PAGE) as usize;
        let p = *self.pages.get(i)?;
        let same = self.pages[i..].iter().take_while(|q| q.protect == p.protect).count();
        Some((p, same as u64 * PAGE))
    }

    /// Changes the protection of image pages; the old one of the first.
    pub fn protect(&mut self, base: u64, addr: u64, size: u64, protect: u32) -> Option<u32> {
        let first = ((addr - base) / PAGE) as usize;
        let end = ((page_up(addr + size.max(1)) - base) / PAGE) as usize;
        let pages = self.pages.get_mut(first..end)?;
        let old = pages.first()?.protect;
        for p in pages.iter_mut() {
            p.protect = protect;
            p.executing = false;
        }
        let start = base + first as u64 * PAGE;
        protect_range(start, (end - first) as u64 * PAGE, kernel_flags(protect, false))
            .then_some(old)
    }
}

/// A page fault at `addr`: `execute` for an instruction fetch, else a
/// write. If the page is one the program made writable and executable,
/// switches it to the side now needed and returns true: the instruction
/// can run again.
pub fn fault(addr: u64, execute: bool) -> bool {
    let p = crate::process::get();
    let page = addr & !(PAGE - 1);
    let state = if let Some(image) = crate::modules::image_at(addr) {
        image.pages.pages.get_mut(((addr - image.base) / PAGE) as usize)
    } else {
        p.virt.region_mut(addr).and_then(|r| {
            let i = r.page_index(addr);
            r.page_mut(i)
        })
    };
    match state {
        Some(s) if s.committed && s.protect == PAGE_EXECUTE_READWRITE => {
            if s.executing == execute {
                // Another thread faulted on the same page the same way and
                // switched it first: the access works now.
                return true;
            }
            s.executing = execute;
            syscall::mem_protect(page, PAGE, kernel_flags(s.protect, execute)) == 0
        }
        _ => false,
    }
}
