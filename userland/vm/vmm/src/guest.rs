//! Guest memory: bounds-checked access to the guest's RAM as the monitor
//! sees it, the boot page tables and the ELF loader. Every address comes
//! from the guest, which is untrusted, so every access is checked.

/// Boot page tables: PML4, PDPT and one page directory of 2 MiB pages.
pub const PML4: u64 = 0x1000;
const PDPT: u64 = 0x2000;
const PD: u64 = 0x3000;
/// The page directory of the test guest's screen (`map_screen`).
const SCREEN_PD: u64 = 0x4000;

pub struct Memory {
    base: *mut u8,
    len: usize,
}

impl Memory {
    /// # Safety
    /// `base` must point to `len` bytes of writable memory that stay mapped
    /// and are only touched through this object and by the guest. The
    /// guest's other processors may run while this program reads or writes,
    /// so nothing read may be trusted to stay the same.
    pub unsafe fn new(base: *mut u8, len: usize) -> Memory {
        Memory { base, len }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn slice_mut(&mut self, gpa: usize, n: usize) -> Option<&mut [u8]> {
        if gpa.checked_add(n)? > self.len {
            return None;
        }
        // SAFETY: the range is inside the guest memory (see `new`).
        Some(unsafe { core::slice::from_raw_parts_mut(self.base.add(gpa), n) })
    }

    pub fn slice(&self, gpa: usize, n: usize) -> Option<&[u8]> {
        if gpa.checked_add(n)? > self.len {
            return None;
        }
        // SAFETY: as for `slice_mut`.
        Some(unsafe { core::slice::from_raw_parts(self.base.add(gpa), n) })
    }

    pub fn read16(&self, gpa: u64) -> Option<u16> {
        let b = self.slice(gpa as usize, 2)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    }

    pub fn read32(&self, gpa: u64) -> Option<u32> {
        let b = self.slice(gpa as usize, 4)?;
        Some(u32::from_le_bytes(b.try_into().ok()?))
    }

    pub fn read64(&self, gpa: u64) -> Option<u64> {
        let b = self.slice(gpa as usize, 8)?;
        Some(u64::from_le_bytes(b.try_into().ok()?))
    }

    pub fn write16(&mut self, gpa: u64, v: u16) -> Option<()> {
        self.slice_mut(gpa as usize, 2)?.copy_from_slice(&v.to_le_bytes());
        Some(())
    }

    pub fn write32(&mut self, gpa: u64, v: u32) -> Option<()> {
        self.slice_mut(gpa as usize, 4)?.copy_from_slice(&v.to_le_bytes());
        Some(())
    }
}

/// Builds page tables that identity-map the first GiB with 2 MiB pages.
pub fn identity_map(mem: &mut Memory) {
    let mut put = |at: u64, v: u64| {
        if let Some(s) = mem.slice_mut(at as usize, 8) {
            s.copy_from_slice(&v.to_le_bytes());
        }
    };
    put(PML4, PDPT | 3);
    put(PDPT, PD | 3);
    for i in 0..512u64 {
        put(PD + 8 * i, (i << 21) | 0x83);
    }
}

/// Adds the GiB that holds `at` to the identity map (2 MiB pages, through
/// a second page directory), so the test guest can draw on its screen
/// there. `at` is above the first GiB.
pub fn map_screen(mem: &mut Memory, at: u64) {
    let gib = at >> 30;
    let mut put = |a: u64, v: u64| {
        if let Some(s) = mem.slice_mut(a as usize, 8) {
            s.copy_from_slice(&v.to_le_bytes());
        }
    };
    put(PDPT + 8 * gib, SCREEN_PD | 3);
    for i in 0..512u64 {
        put(SCREEN_PD + 8 * i, (gib << 30) | (i << 21) | 0x83);
    }
}

/// A loadable segment: file offset, physical address, file size, memory size.
type Segment = (u64, u64, u64, u64);

/// Program headers of the ELF file at `file` (`size` bytes): (offset,
/// guest-physical address, file size, memory size) of each loadable segment.
fn segments(mem: &Memory, file: usize, size: usize) -> Option<([Segment; 8], usize)> {
    let h = mem.slice(file, 64)?;
    if h[0..4] != *b"\x7fELF" || h[4] != 2 || h[5] != 1 || u16::from_le_bytes([h[18], h[19]]) != 62
    {
        return None;
    }
    let phoff = u64::from_le_bytes(h[32..40].try_into().ok()?) as usize;
    let phentsize = u16::from_le_bytes([h[54], h[55]]) as usize;
    let phnum = u16::from_le_bytes([h[56], h[57]]) as usize;
    let mut out = [(0, 0, 0, 0); 8];
    let mut n = 0;
    for i in 0..phnum {
        let at = phoff.checked_add(i.checked_mul(phentsize)?)?;
        if at + 56 > size || phentsize < 56 {
            return None;
        }
        let p = mem.slice(file + at, 56)?;
        let word = |o: usize| u64::from_le_bytes(p[o..o + 8].try_into().unwrap());
        if u32::from_le_bytes(p[0..4].try_into().ok()?) != 1 {
            continue; // not PT_LOAD
        }
        if n == out.len() {
            return None;
        }
        out[n] = (word(8), word(24), word(32), word(40));
        n += 1;
    }
    Some((out, n))
}

/// Copies the loadable segments of the ELF file at `file` to their
/// physical addresses. Returns the entry point.
pub fn load_elf(mem: &mut Memory, file: usize, size: usize) -> Result<u64, &'static str> {
    let (segs, n) = segments(mem, file, size).ok_or("not an x86-64 ELF file")?;
    let entry = mem.read64((file + 24) as u64).ok_or("bad ELF header")?;
    for &(offset, paddr, filesz, memsz) in &segs[..n] {
        let (offset, paddr, filesz, memsz) =
            (offset as usize, paddr as usize, filesz as usize, memsz as usize);
        if filesz > memsz || offset.checked_add(filesz).is_none_or(|e| e > size) {
            return Err("bad ELF segment");
        }
        // Segments must stay clear of the boot page tables and the file itself.
        let end = paddr.checked_add(memsz).ok_or("bad ELF segment")?;
        if paddr < 0x10_0000 || end > file {
            return Err("ELF segment outside the kernel area (1 MiB to the staging copy)");
        }
        let mut chunk = [0u8; 4096];
        let mut done = 0;
        while done < filesz {
            let k = (filesz - done).min(chunk.len());
            chunk[..k].copy_from_slice(mem.slice(file + offset + done, k).ok_or("bad ELF")?);
            mem.slice_mut(paddr + done, k).ok_or("bad ELF")?.copy_from_slice(&chunk[..k]);
            done += k;
        }
        mem.slice_mut(paddr + filesz, memsz - filesz).ok_or("bad ELF")?.fill(0);
    }
    Ok(entry)
}
