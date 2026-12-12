//! Loader for static ELF64 executables (ELF specification, System V ABI
//! AMD64 supplement).

use crate::mm::paging::{self, Flags, MapError};
use crate::mm::{PAGE_SIZE, align_down, align_up, frame, phys_to_virt};

/// Highest user-space address (exclusive): the canonical lower half
/// without its last page. Keeping that page unmapped means no `syscall`
/// instruction can sit at the very end of the lower half, where its return
/// address would be non-canonical and `sysret` would fault in ring 0 on a
/// stack chosen by the program.
pub const USER_END: u64 = 0x0000_7fff_ffff_f000;

#[derive(Debug)]
pub enum ElfError {
    NotElf,
    Unsupported(&'static str),
    BadSegment,
    OutOfMemory,
}

impl core::fmt::Display for ElfError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ElfError::NotElf => write!(f, "not an ELF file"),
            ElfError::Unsupported(why) => write!(f, "unsupported ELF: {why}"),
            ElfError::BadSegment => write!(f, "invalid program segment"),
            ElfError::OutOfMemory => write!(f, "out of memory"),
        }
    }
}

impl From<MapError> for ElfError {
    fn from(e: MapError) -> Self {
        match e {
            MapError::OutOfMemory => ElfError::OutOfMemory,
            _ => ElfError::BadSegment,
        }
    }
}

fn u16_at(d: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([d[o], d[o + 1]])
}
fn u32_at(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(d[o..o + 4].try_into().unwrap())
}
fn u64_at(d: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(d[o..o + 8].try_into().unwrap())
}

const PT_LOAD: u32 = 1;
const PF_X: u32 = 1;
const PF_W: u32 = 2;

/// Maps every `PT_LOAD` segment of `image` into the address space `root`
/// and returns the entry point and the number of pages allocated.
pub fn load(root: u64, image: &[u8]) -> Result<(u64, u64), ElfError> {
    let mut pages = 0;
    if image.len() < 64 || &image[0..4] != b"\x7fELF" {
        return Err(ElfError::NotElf);
    }
    if image[4] != 2 || image[5] != 1 {
        return Err(ElfError::Unsupported("not a 64-bit little-endian ELF"));
    }
    if u16_at(image, 16) != 2 {
        return Err(ElfError::Unsupported("not a static executable (ET_EXEC)"));
    }
    if u16_at(image, 18) != 0x3e {
        return Err(ElfError::Unsupported("not an x86_64 executable"));
    }
    let entry = u64_at(image, 24);
    let ph_offset = u64_at(image, 32) as usize;
    let ph_size = u16_at(image, 54) as usize;
    let ph_count = u16_at(image, 56) as usize;
    if ph_size < 56 || ph_offset.checked_add(ph_size * ph_count).is_none_or(|end| end > image.len())
    {
        return Err(ElfError::BadSegment);
    }

    for i in 0..ph_count {
        let ph = &image[ph_offset + i * ph_size..];
        if u32_at(ph, 0) != PT_LOAD {
            continue;
        }
        let flags = u32_at(ph, 4);
        let offset = u64_at(ph, 8) as usize;
        let vaddr = u64_at(ph, 16);
        let file_size = u64_at(ph, 32) as usize;
        let mem_size = u64_at(ph, 40);
        let end = vaddr.checked_add(mem_size).ok_or(ElfError::BadSegment)?;
        if end > USER_END
            || file_size as u64 > mem_size
            || offset.checked_add(file_size).is_none_or(|e| e > image.len())
        {
            return Err(ElfError::BadSegment);
        }
        let file = &image[offset..offset + file_size];

        let mut page_flags = Flags::PRESENT.union(Flags::USER);
        if flags & PF_W != 0 {
            page_flags = page_flags.union(Flags::WRITABLE);
        }
        if flags & PF_X == 0 {
            page_flags = page_flags.union(Flags::NO_EXECUTE);
        }

        let mut page = align_down(vaddr, PAGE_SIZE);
        while page < align_up(end, PAGE_SIZE) {
            let phys = frame::alloc_user_zeroed().ok_or(ElfError::OutOfMemory)?;
            pages += 1;
            if let Err(e) = paging::map_in(root, page, phys, page_flags) {
                // SAFETY: the frame was never mapped.
                unsafe { frame::free(phys) };
                return Err(e.into());
            }
            // Copy the part of the file that falls into this page.
            let copy_start = page.max(vaddr);
            let copy_end = (page + PAGE_SIZE).min(vaddr + file_size as u64);
            if copy_start < copy_end {
                let src = &file[(copy_start - vaddr) as usize..(copy_end - vaddr) as usize];
                let dst = phys_to_virt(phys) + (copy_start - page);
                // SAFETY: `dst` lies within the freshly allocated frame.
                unsafe { core::ptr::copy_nonoverlapping(src.as_ptr(), dst as *mut u8, src.len()) };
            }
            page += PAGE_SIZE;
        }
    }
    if entry == 0 || entry >= USER_END {
        return Err(ElfError::BadSegment);
    }
    Ok((entry, pages))
}
