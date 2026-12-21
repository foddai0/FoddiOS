//! Reader for Windows PE32+ (x86-64) and PE32 (x86) executables and DLLs,
//! without a heap.
//!
//! Written from Microsoft's published "PE Format" specification. It only
//! reads structures; the Windows subsystem (`userland/win/winrun`) decides
//! where the image goes and what its imports resolve to.
//!
//! Two views are used:
//! - the **file** (`&[u8]` as stored on disk), for the headers and the
//!   section table, see [`Image::parse`];
//! - the **loaded image** (`&[u8]` of `size_of_image` bytes, sections copied
//!   to their relative virtual addresses), for imports, exports and
//!   relocations, which are addressed by RVA.
//!
//! Every offset read from the file is bounds-checked: a damaged or hostile
//! file yields an [`Error`], never a panic.

#![no_std]

/// Why a file could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// No "MZ" header or no "PE\0\0" signature.
    NotPe,
    /// A PE file for another CPU, or a 32-bit (PE32) image.
    NotX64,
    /// A structure points outside the file or the image.
    Truncated,
    /// A field has a value the format does not allow.
    Malformed,
}

/// Machine type of x86-64 images.
pub const MACHINE_AMD64: u16 = 0x8664;
/// Machine type of 32-bit x86 images.
pub const MACHINE_I386: u16 = 0x14c;
/// Optional header magic of PE32+ images.
pub const MAGIC_PE32_PLUS: u16 = 0x20b;
/// Optional header magic of PE32 images.
pub const MAGIC_PE32: u16 = 0x10b;

/// COFF characteristics.
pub const FILE_EXECUTABLE_IMAGE: u16 = 0x0002;
pub const FILE_LARGE_ADDRESS_AWARE: u16 = 0x0020;
pub const FILE_DLL: u16 = 0x2000;

/// DLL characteristics.
pub const DLLCHAR_DYNAMIC_BASE: u16 = 0x0040;

/// Subsystems.
pub const SUBSYSTEM_WINDOWS_GUI: u16 = 2;
pub const SUBSYSTEM_WINDOWS_CUI: u16 = 3;

/// Section characteristics.
pub const SCN_CNT_UNINITIALIZED_DATA: u32 = 0x0000_0080;
pub const SCN_MEM_EXECUTE: u32 = 0x2000_0000;
pub const SCN_MEM_READ: u32 = 0x4000_0000;
pub const SCN_MEM_WRITE: u32 = 0x8000_0000;

/// Data directory indexes.
pub const DIR_EXPORT: usize = 0;
pub const DIR_IMPORT: usize = 1;
pub const DIR_EXCEPTION: usize = 3;
pub const DIR_BASERELOC: usize = 5;
pub const DIR_TLS: usize = 9;
pub const DIR_DELAY_IMPORT: usize = 13;

/// Base relocation types.
pub const REL_ABSOLUTE: u8 = 0;
pub const REL_HIGHLOW: u8 = 3;
pub const REL_DIR64: u8 = 10;

const MAX_SECTIONS: u16 = 96;
const MAX_DIRECTORIES: u32 = 16;

fn u16_at(b: &[u8], off: usize) -> Result<u16, Error> {
    let s = b.get(off..off.checked_add(2).ok_or(Error::Truncated)?).ok_or(Error::Truncated)?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn u32_at(b: &[u8], off: usize) -> Result<u32, Error> {
    let s = b.get(off..off.checked_add(4).ok_or(Error::Truncated)?).ok_or(Error::Truncated)?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn u64_at(b: &[u8], off: usize) -> Result<u64, Error> {
    let lo = u32_at(b, off)? as u64;
    let hi = u32_at(b, off.checked_add(4).ok_or(Error::Truncated)?)? as u64;
    Ok(lo | hi << 32)
}

/// The NUL-terminated byte string at `off` (at most 256 bytes long).
fn cstr_at(b: &[u8], off: usize) -> Result<&[u8], Error> {
    let rest = b.get(off..).ok_or(Error::Truncated)?;
    let rest = &rest[..rest.len().min(257)];
    let end = rest.iter().position(|&c| c == 0).ok_or(Error::Malformed)?;
    Ok(&rest[..end])
}

/// One data directory entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Directory {
    pub rva: u32,
    pub size: u32,
}

/// One entry of the section table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Section {
    pub name: [u8; 8],
    pub virtual_size: u32,
    pub virtual_address: u32,
    pub raw_size: u32,
    pub raw_offset: u32,
    pub characteristics: u32,
}

impl Section {
    /// The section name without its NUL padding.
    pub fn name(&self) -> &str {
        let end = self.name.iter().position(|&c| c == 0).unwrap_or(8);
        core::str::from_utf8(&self.name[..end]).unwrap_or("?")
    }

    /// Bytes the section occupies in memory.
    pub fn memory_size(&self) -> u32 {
        if self.virtual_size == 0 { self.raw_size } else { self.virtual_size }
    }

    /// Bytes copied from the file (the rest of the section is zero).
    pub fn file_size(&self) -> u32 {
        self.raw_size.min(self.memory_size())
    }

    pub fn executable(&self) -> bool {
        self.characteristics & SCN_MEM_EXECUTE != 0
    }

    pub fn writable(&self) -> bool {
        self.characteristics & SCN_MEM_WRITE != 0
    }
}

/// The headers of a PE32+ (or, from [`Image::parse_any`], PE32) file.
#[derive(Clone, Copy, Debug)]
pub struct Image<'a> {
    file: &'a [u8],
    /// A 32-bit x86 image (PE32): 4-byte import entries, `HIGHLOW`
    /// relocations, an image base below 4 GiB.
    pub pe32: bool,
    pub characteristics: u16,
    pub entry_point: u32,
    pub image_base: u64,
    pub section_alignment: u32,
    pub size_of_image: u32,
    pub size_of_headers: u32,
    pub subsystem: u16,
    pub dll_characteristics: u16,
    pub stack_reserve: u64,
    pub stack_commit: u64,
    pub directories: [Directory; MAX_DIRECTORIES as usize],
    section_table: usize,
    pub section_count: u16,
}

impl<'a> Image<'a> {
    /// Reads and checks the headers of a PE32+ (x86-64) `file`; a 32-bit
    /// image is [`Error::NotX64`].
    pub fn parse(file: &'a [u8]) -> Result<Image<'a>, Error> {
        let img = Self::parse_any(file)?;
        if img.pe32 {
            return Err(Error::NotX64);
        }
        Ok(img)
    }

    /// Reads and checks the headers of a PE32+ or PE32 `file`.
    pub fn parse_any(file: &'a [u8]) -> Result<Image<'a>, Error> {
        if file.get(..2) != Some(b"MZ") {
            return Err(Error::NotPe);
        }
        let pe = u32_at(file, 0x3c)? as usize;
        if file.get(pe..pe.checked_add(4).ok_or(Error::NotPe)?) != Some(b"PE\0\0") {
            return Err(Error::NotPe);
        }
        let coff = pe + 4;
        let machine = u16_at(file, coff)?;
        let section_count = u16_at(file, coff + 2)?;
        let optional_size = u16_at(file, coff + 16)? as usize;
        let characteristics = u16_at(file, coff + 18)?;
        let opt = coff + 20;
        let pe32 = match (machine, u16_at(file, opt)?) {
            (MACHINE_AMD64, MAGIC_PE32_PLUS) => false,
            (MACHINE_I386, MAGIC_PE32) => true,
            _ => return Err(Error::NotX64),
        };
        // PE32 has BaseOfData and 32-bit sizes: its data directories start
        // at 96 instead of 112.
        let dirs = if pe32 { 96 } else { 112 };
        if section_count == 0 || section_count > MAX_SECTIONS || optional_size < dirs {
            return Err(Error::Malformed);
        }
        let dir_count = u32_at(file, opt + dirs - 4)?;
        if dir_count > MAX_DIRECTORIES || dirs + dir_count as usize * 8 > optional_size {
            return Err(Error::Malformed);
        }
        let mut directories = [Directory::default(); MAX_DIRECTORIES as usize];
        for (i, d) in directories.iter_mut().enumerate().take(dir_count as usize) {
            let at = opt + dirs + i * 8;
            *d = Directory { rva: u32_at(file, at)?, size: u32_at(file, at + 4)? };
        }
        let (image_base, stack_reserve, stack_commit) = if pe32 {
            (
                u32_at(file, opt + 28)? as u64,
                u32_at(file, opt + 72)? as u64,
                u32_at(file, opt + 76)? as u64,
            )
        } else {
            (u64_at(file, opt + 24)?, u64_at(file, opt + 72)?, u64_at(file, opt + 80)?)
        };
        let image = Image {
            file,
            pe32,
            characteristics,
            entry_point: u32_at(file, opt + 16)?,
            image_base,
            section_alignment: u32_at(file, opt + 32)?,
            size_of_image: u32_at(file, opt + 56)?,
            size_of_headers: u32_at(file, opt + 60)?,
            subsystem: u16_at(file, opt + 68)?,
            dll_characteristics: u16_at(file, opt + 70)?,
            stack_reserve,
            stack_commit,
            directories,
            section_table: opt + optional_size,
            section_count,
        };
        if image.section_alignment == 0
            || !image.section_alignment.is_power_of_two()
            || (pe32 && image.image_base + image.size_of_image as u64 > 1 << 32)
            || image.size_of_image == 0
            || image.size_of_headers > image.size_of_image
            || image.size_of_headers as usize > file.len()
            || image.entry_point >= image.size_of_image
        {
            return Err(Error::Malformed);
        }
        // Every section must lie inside the image and its file bytes inside
        // the file.
        for i in 0..section_count {
            let s = image.section(i)?;
            let end = (s.virtual_address as u64) + s.memory_size() as u64;
            if end > image.size_of_image as u64 || s.virtual_address < image.size_of_headers {
                return Err(Error::Malformed);
            }
            if s.file_size() > 0
                && (s.raw_offset as u64) + (s.file_size() as u64) > file.len() as u64
            {
                return Err(Error::Truncated);
            }
        }
        Ok(image)
    }

    /// Section `index` (0-based) of the section table.
    pub fn section(&self, index: u16) -> Result<Section, Error> {
        if index >= self.section_count {
            return Err(Error::Malformed);
        }
        let at = self.section_table + index as usize * 40;
        let raw = self.file.get(at..at + 40).ok_or(Error::Truncated)?;
        let mut name = [0u8; 8];
        name.copy_from_slice(&raw[..8]);
        Ok(Section {
            name,
            virtual_size: u32_at(raw, 8)?,
            virtual_address: u32_at(raw, 12)?,
            raw_size: u32_at(raw, 16)?,
            raw_offset: u32_at(raw, 20)?,
            characteristics: u32_at(raw, 36)?,
        })
    }

    /// The sections, in table order.
    pub fn sections(&self) -> impl Iterator<Item = Section> + '_ {
        (0..self.section_count).filter_map(|i| self.section(i).ok())
    }

    /// The header bytes to place at RVA 0.
    pub fn headers(&self) -> &'a [u8] {
        &self.file[..self.size_of_headers as usize]
    }

    /// The file bytes of `section` (shorter than its memory size when the
    /// rest is zero-filled).
    pub fn section_data(&self, section: &Section) -> &'a [u8] {
        let start = section.raw_offset as usize;
        // Checked in `parse`.
        &self.file[start..start + section.file_size() as usize]
    }

    pub fn directory(&self, index: usize) -> Directory {
        self.directories.get(index).copied().unwrap_or_default()
    }

    pub fn is_dll(&self) -> bool {
        self.characteristics & FILE_DLL != 0
    }

    /// Whether the image may be loaded at another address than its
    /// preferred base (it has relocations and was not linked as fixed).
    pub fn relocatable(&self) -> bool {
        self.directory(DIR_BASERELOC).size > 0
    }

    pub fn large_address_aware(&self) -> bool {
        self.characteristics & FILE_LARGE_ADDRESS_AWARE != 0
    }
}

/// How an import is named.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportName<'a> {
    /// By name, with the hint (an index into the DLL's name table).
    Name {
        hint: u16,
        name: &'a [u8],
    },
    Ordinal(u16),
}

/// One imported function: the IAT slot to fill and what to fill it with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Import<'a> {
    pub iat_rva: u32,
    pub name: ImportName<'a>,
}

/// Imports from one DLL.
#[derive(Clone, Copy, Debug)]
pub struct ImportedDll<'a> {
    image: &'a [u8],
    pub dll: &'a [u8],
    lookup_rva: u32,
    iat_rva: u32,
    /// 4-byte entries (PE32) instead of 8.
    pe32: bool,
}

const MAX_IMPORTS_PER_DLL: u32 = 1 << 16;

impl<'a> ImportedDll<'a> {
    /// The imported functions, in table order. Stops at the first
    /// unreadable entry.
    pub fn functions(&self) -> impl Iterator<Item = Result<Import<'a>, Error>> + 'a {
        let image = self.image;
        let lookup = self.lookup_rva;
        let iat = self.iat_rva;
        let pe32 = self.pe32;
        let size = if pe32 { 4 } else { 8 };
        let mut done = false;
        (0..MAX_IMPORTS_PER_DLL).map_while(move |i| {
            if done {
                return None;
            }
            let at = lookup as usize + i as usize * size;
            let read = if pe32 {
                // The ordinal flag moves from bit 63 to bit 31.
                u32_at(image, at).map(|e| {
                    let e = e as u64;
                    if e & 1 << 31 != 0 { (e & 0x7fff_ffff) | 1 << 63 } else { e }
                })
            } else {
                u64_at(image, at)
            };
            let entry = match read {
                Ok(0) => return None,
                Ok(e) => e,
                Err(e) => {
                    done = true;
                    return Some(Err(e));
                }
            };
            let iat_rva = iat + i * size as u32;
            let name = if entry & (1 << 63) != 0 {
                Ok(ImportName::Ordinal(entry as u16))
            } else {
                let at = (entry & 0x7fff_ffff) as usize;
                u16_at(image, at)
                    .and_then(|hint| Ok(ImportName::Name { hint, name: cstr_at(image, at + 2)? }))
            };
            Some(match name {
                Ok(name) => Ok(Import { iat_rva, name }),
                Err(e) => {
                    done = true;
                    Err(e)
                }
            })
        })
    }
}

/// The DLLs named in the import directory of a loaded PE32+ `image`.
pub fn imports<'a>(
    image: &'a [u8],
    dir: Directory,
) -> impl Iterator<Item = Result<ImportedDll<'a>, Error>> + 'a {
    imports_of(image, dir, false)
}

/// The DLLs named in the import directory of a loaded image, PE32
/// (`pe32`) or PE32+.
pub fn imports_of<'a>(
    image: &'a [u8],
    dir: Directory,
    pe32: bool,
) -> impl Iterator<Item = Result<ImportedDll<'a>, Error>> + 'a {
    let mut done = dir.size == 0;
    (0..4096usize).map_while(move |i| {
        if done {
            return None;
        }
        let at = dir.rva as usize + i * 20;
        let read = || -> Result<Option<ImportedDll<'a>>, Error> {
            let lookup = u32_at(image, at)?;
            let name = u32_at(image, at + 12)?;
            let iat = u32_at(image, at + 16)?;
            if lookup == 0 && name == 0 && iat == 0 {
                return Ok(None);
            }
            // Old linkers leave the lookup table out: the IAT then holds the
            // names before it is filled.
            let lookup = if lookup == 0 { iat } else { lookup };
            Ok(Some(ImportedDll {
                image,
                dll: cstr_at(image, name as usize)?,
                lookup_rva: lookup,
                iat_rva: iat,
                pe32,
            }))
        };
        match read() {
            Ok(Some(d)) => Some(Ok(d)),
            Ok(None) => None,
            Err(e) => {
                done = true;
                Some(Err(e))
            }
        }
    })
}

/// One base relocation: patch the value at `rva` by the load delta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Relocation {
    pub kind: u8,
    pub rva: u32,
}

/// The base relocations of a loaded `image`.
pub fn relocations(
    image: &[u8],
    dir: Directory,
) -> impl Iterator<Item = Result<Relocation, Error>> + '_ {
    let end = dir.rva as usize + dir.size as usize;
    let mut block = dir.rva as usize;
    let mut page = 0u32;
    let mut entry = block;
    let mut block_end = block;
    let mut failed = false;
    core::iter::from_fn(move || {
        loop {
            if failed {
                return None;
            }
            if entry + 2 <= block_end {
                let e = match u16_at(image, entry) {
                    Ok(e) => e,
                    Err(err) => {
                        failed = true;
                        return Some(Err(err));
                    }
                };
                entry += 2;
                let kind = (e >> 12) as u8;
                if kind == REL_ABSOLUTE {
                    continue;
                }
                return Some(Ok(Relocation { kind, rva: page + (e & 0xfff) as u32 }));
            }
            if block + 8 > end {
                return None;
            }
            let header = u32_at(image, block).and_then(|p| Ok((p, u32_at(image, block + 4)?)));
            let (p, size) = match header {
                Ok(h) => h,
                Err(err) => {
                    failed = true;
                    return Some(Err(err));
                }
            };
            if size < 8 || block + size as usize > end {
                failed = true;
                return Some(Err(Error::Malformed));
            }
            page = p;
            entry = block + 8;
            block_end = block + size as usize;
            block = block_end;
        }
    })
}

/// Applies the base relocations of a loaded `image` for a load `delta`
/// (actual base minus preferred base). Returns how many were applied.
pub fn relocate(image: &mut [u8], dir: Directory, delta: u64) -> Result<usize, Error> {
    let end = (dir.rva as usize).checked_add(dir.size as usize).ok_or(Error::Malformed)?;
    let mut block = dir.rva as usize;
    let mut count = 0;
    while block + 8 <= end {
        let page = u32_at(image, block)? as usize;
        let size = u32_at(image, block + 4)? as usize;
        if size < 8 || block + size > end {
            return Err(Error::Malformed);
        }
        for entry in (block + 8..block + size - 1).step_by(2) {
            let e = u16_at(image, entry)?;
            let at = page + (e & 0xfff) as usize;
            match (e >> 12) as u8 {
                REL_ABSOLUTE => continue,
                REL_DIR64 => {
                    let v = u64_at(image, at)?.wrapping_add(delta);
                    image[at..at + 8].copy_from_slice(&v.to_le_bytes());
                }
                REL_HIGHLOW => {
                    let v = u32_at(image, at)?.wrapping_add(delta as u32);
                    image[at..at + 4].copy_from_slice(&v.to_le_bytes());
                }
                _ => return Err(Error::Malformed),
            }
            count += 1;
        }
        block += size;
    }
    Ok(count)
}

/// Where an exported name leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Export<'a> {
    /// The RVA of the function or data.
    Rva(u32),
    /// A forwarder such as `NTDLL.RtlAllocateHeap`.
    Forward(&'a [u8]),
}

/// The export directory of a loaded image.
#[derive(Clone, Copy, Debug)]
pub struct Exports<'a> {
    image: &'a [u8],
    dir: Directory,
    pub ordinal_base: u32,
    function_count: u32,
    name_count: u32,
    functions: u32,
    names: u32,
    name_ordinals: u32,
}

impl<'a> Exports<'a> {
    pub fn parse(image: &'a [u8], dir: Directory) -> Result<Exports<'a>, Error> {
        let at = dir.rva as usize;
        Ok(Exports {
            image,
            dir,
            ordinal_base: u32_at(image, at + 16)?,
            function_count: u32_at(image, at + 20)?,
            name_count: u32_at(image, at + 24)?,
            functions: u32_at(image, at + 28)?,
            names: u32_at(image, at + 32)?,
            name_ordinals: u32_at(image, at + 36)?,
        })
    }

    fn function(&self, index: u32) -> Result<Option<Export<'a>>, Error> {
        if index >= self.function_count {
            return Ok(None);
        }
        let rva = u32_at(self.image, self.functions as usize + index as usize * 4)?;
        if rva == 0 {
            return Ok(None);
        }
        // An RVA inside the export directory is a forwarder string.
        if rva >= self.dir.rva && rva < self.dir.rva + self.dir.size {
            return Ok(Some(Export::Forward(cstr_at(self.image, rva as usize)?)));
        }
        Ok(Some(Export::Rva(rva)))
    }

    pub fn by_ordinal(&self, ordinal: u16) -> Result<Option<Export<'a>>, Error> {
        match (ordinal as u32).checked_sub(self.ordinal_base) {
            Some(index) => self.function(index),
            None => Ok(None),
        }
    }

    /// Looks up an exported name (exact, case-sensitive match).
    pub fn by_name(&self, name: &[u8]) -> Result<Option<Export<'a>>, Error> {
        for i in 0..self.name_count as usize {
            let name_rva = u32_at(self.image, self.names as usize + i * 4)?;
            if cstr_at(self.image, name_rva as usize)? == name {
                let index = u16_at(self.image, self.name_ordinals as usize + i * 2)?;
                return self.function(index as u32);
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec;
    use std::vec::Vec;

    fn put16(b: &mut [u8], at: usize, v: u16) {
        b[at..at + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn put32(b: &mut [u8], at: usize, v: u32) {
        b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn put64(b: &mut [u8], at: usize, v: u64) {
        b[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }

    const BASE: u64 = 0x1_4000_0000;

    /// A small image laid out like a linker would: headers, `.text` at
    /// 0x1000, `.data` at 0x2000 (a pointer needing a relocation), `.idata`
    /// at 0x3000 (imports from KERNEL32.dll by name and by ordinal, and an
    /// export table), `.reloc` at 0x4000. File alignment 0x200.
    fn sample() -> Vec<u8> {
        let mut f = vec![0u8; 0x200 * 6];
        f[0..2].copy_from_slice(b"MZ");
        put32(&mut f, 0x3c, 0x80);
        f[0x80..0x84].copy_from_slice(b"PE\0\0");
        let coff = 0x84;
        put16(&mut f, coff, MACHINE_AMD64);
        put16(&mut f, coff + 2, 4);
        put16(&mut f, coff + 16, 240);
        put16(&mut f, coff + 18, FILE_EXECUTABLE_IMAGE | FILE_LARGE_ADDRESS_AWARE);
        let opt = coff + 20;
        put16(&mut f, opt, MAGIC_PE32_PLUS);
        put32(&mut f, opt + 16, 0x1000);
        put64(&mut f, opt + 24, BASE);
        put32(&mut f, opt + 32, 0x1000);
        put32(&mut f, opt + 36, 0x200);
        put32(&mut f, opt + 56, 0x5000);
        put32(&mut f, opt + 60, 0x400);
        put16(&mut f, opt + 68, SUBSYSTEM_WINDOWS_CUI);
        put16(&mut f, opt + 70, DLLCHAR_DYNAMIC_BASE);
        put64(&mut f, opt + 72, 0x10_0000);
        put32(&mut f, opt + 108, 16);
        let dir = |i: usize| opt + 112 + i * 8;
        put32(&mut f, dir(DIR_EXPORT), 0x3100);
        put32(&mut f, dir(DIR_EXPORT) + 4, 0x40);
        put32(&mut f, dir(DIR_IMPORT), 0x3000);
        put32(&mut f, dir(DIR_IMPORT) + 4, 40);
        put32(&mut f, dir(DIR_BASERELOC), 0x4000);
        put32(&mut f, dir(DIR_BASERELOC) + 4, 12);
        let sections: [(&[u8], u32, u32, u32); 4] = [
            (b".text", 0x1000, 0x400, SCN_MEM_EXECUTE | SCN_MEM_READ),
            (b".data", 0x2000, 0x600, SCN_MEM_READ | SCN_MEM_WRITE),
            (b".idata", 0x3000, 0x800, SCN_MEM_READ | SCN_MEM_WRITE),
            (b".reloc", 0x4000, 0xa00, SCN_MEM_READ),
        ];
        for (i, (name, va, raw, ch)) in sections.iter().enumerate() {
            let at = opt + 240 + i * 40;
            f[at..at + name.len()].copy_from_slice(name);
            put32(&mut f, at + 8, 0x180);
            put32(&mut f, at + 12, *va);
            put32(&mut f, at + 16, 0x200);
            put32(&mut f, at + 20, *raw);
            put32(&mut f, at + 36, *ch);
        }
        // .text: ret
        f[0x400] = 0xc3;
        // .data: a pointer to .text + 0x10
        put64(&mut f, 0x600, BASE + 0x1010);
        // .idata (file 0x800 = RVA 0x3000): descriptor, null descriptor,
        // lookup table at 0x3040, IAT at 0x3060, hint/name at 0x3080,
        // DLL name at 0x30a0.
        let rva = |r: u32| 0x800 + (r - 0x3000) as usize;
        put32(&mut f, rva(0x3000), 0x3040);
        put32(&mut f, rva(0x3000) + 12, 0x30a0);
        put32(&mut f, rva(0x3000) + 16, 0x3060);
        put64(&mut f, rva(0x3040), 0x3080);
        put64(&mut f, rva(0x3048), (1 << 63) | 7);
        put64(&mut f, rva(0x3060), 0x3080);
        put64(&mut f, rva(0x3068), (1 << 63) | 7);
        put16(&mut f, rva(0x3080), 3);
        f[rva(0x3082)..rva(0x3082) + 12].copy_from_slice(b"WriteFile\0\0\0");
        f[rva(0x30a0)..rva(0x30a0) + 13].copy_from_slice(b"KERNEL32.dll\0");
        // Export directory at 0x3100: two functions, ordinal base 5;
        // "Run" -> 0x1000, "Other" -> forwarder.
        let e = rva(0x3100);
        put32(&mut f, e + 16, 5);
        put32(&mut f, e + 20, 2);
        put32(&mut f, e + 24, 2);
        put32(&mut f, e + 28, 0x3140);
        put32(&mut f, e + 32, 0x3150);
        put32(&mut f, e + 36, 0x3160);
        put32(&mut f, rva(0x3140), 0x1000);
        put32(&mut f, rva(0x3144), 0x3130);
        f[rva(0x3130)..rva(0x3130) + 10].copy_from_slice(b"NTDLL.Foo\0");
        put32(&mut f, rva(0x3150), 0x3170);
        put32(&mut f, rva(0x3154), 0x3178);
        put16(&mut f, rva(0x3160), 1);
        put16(&mut f, rva(0x3162), 0);
        f[rva(0x3170)..rva(0x3170) + 6].copy_from_slice(b"Other\0");
        f[rva(0x3178)..rva(0x3178) + 4].copy_from_slice(b"Run\0");
        // .reloc: one block for page 0x2000 with a DIR64 entry and padding.
        put32(&mut f, 0xa00, 0x2000);
        put32(&mut f, 0xa04, 12);
        put16(&mut f, 0xa08, (REL_DIR64 as u16) << 12);
        put16(&mut f, 0xa0a, 0);
        f
    }

    /// Lays the file out as the loader does.
    fn load(file: &[u8]) -> Vec<u8> {
        let img = Image::parse_any(file).unwrap();
        let mut mem = vec![0u8; img.size_of_image as usize];
        mem[..img.headers().len()].copy_from_slice(img.headers());
        for s in img.sections() {
            let data = img.section_data(&s);
            let at = s.virtual_address as usize;
            mem[at..at + data.len()].copy_from_slice(data);
        }
        mem
    }

    #[test]
    fn headers_and_sections() {
        let f = sample();
        let img = Image::parse(&f).unwrap();
        assert_eq!(img.entry_point, 0x1000);
        assert_eq!(img.image_base, BASE);
        assert_eq!(img.subsystem, SUBSYSTEM_WINDOWS_CUI);
        assert!(img.relocatable() && img.large_address_aware() && !img.is_dll());
        let names: Vec<[u8; 8]> = img.sections().map(|s| s.name).collect();
        assert_eq!(names, [*b".text\0\0\0", *b".data\0\0\0", *b".idata\0\0", *b".reloc\0\0"]);
        assert_eq!(img.section(2).unwrap().name(), ".idata");
        let text = img.section(0).unwrap();
        assert!(text.executable() && !text.writable());
        assert_eq!(img.section_data(&text)[0], 0xc3);
    }

    #[test]
    fn import_table() {
        let mem = load(&sample());
        let img = Image::parse(&mem).unwrap();
        let dlls: Vec<_> = imports(&mem, img.directory(DIR_IMPORT)).collect();
        assert_eq!(dlls.len(), 1);
        let dll = dlls[0].unwrap();
        assert_eq!(dll.dll, b"KERNEL32.dll");
        let funcs: Vec<_> = dll.functions().map(|f| f.unwrap()).collect();
        assert_eq!(
            funcs,
            [
                Import { iat_rva: 0x3060, name: ImportName::Name { hint: 3, name: b"WriteFile" } },
                Import { iat_rva: 0x3068, name: ImportName::Ordinal(7) },
            ]
        );
    }

    #[test]
    fn base_relocations() {
        let file = sample();
        let mut mem = load(&file);
        let img = Image::parse(&file).unwrap();
        let dir = img.directory(DIR_BASERELOC);
        let all: Vec<_> = relocations(&mem, dir).map(|r| r.unwrap()).collect();
        assert_eq!(all, [Relocation { kind: REL_DIR64, rva: 0x2000 }]);
        let new_base = 0x7_0000_0000u64;
        assert_eq!(relocate(&mut mem, dir, new_base.wrapping_sub(BASE)), Ok(1));
        assert_eq!(u64_at(&mem, 0x2000), Ok(new_base + 0x1010));
    }

    #[test]
    fn export_table() {
        let mem = load(&sample());
        let img = Image::parse(&mem).unwrap();
        let ex = Exports::parse(&mem, img.directory(DIR_EXPORT)).unwrap();
        assert_eq!(ex.by_name(b"Run"), Ok(Some(Export::Rva(0x1000))));
        assert_eq!(ex.by_name(b"Other"), Ok(Some(Export::Forward(b"NTDLL.Foo"))));
        assert_eq!(ex.by_name(b"run"), Ok(None));
        assert_eq!(ex.by_ordinal(5), Ok(Some(Export::Rva(0x1000))));
        assert_eq!(ex.by_ordinal(4), Ok(None));
        assert_eq!(ex.by_ordinal(7), Ok(None));
    }

    /// A PE32 image: `.text` at 0x1000 holding a pointer that needs a
    /// HIGHLOW relocation, imports at 0x2000 (by name and by ordinal),
    /// relocations at 0x3000.
    fn sample32() -> Vec<u8> {
        let mut f = vec![0u8; 0x200 * 4];
        f[0..2].copy_from_slice(b"MZ");
        put32(&mut f, 0x3c, 0x80);
        f[0x80..0x84].copy_from_slice(b"PE\0\0");
        let coff = 0x84;
        put16(&mut f, coff, MACHINE_I386);
        put16(&mut f, coff + 2, 3);
        put16(&mut f, coff + 16, 224);
        put16(&mut f, coff + 18, FILE_EXECUTABLE_IMAGE);
        let opt = coff + 20;
        put16(&mut f, opt, MAGIC_PE32);
        put32(&mut f, opt + 16, 0x1000);
        put32(&mut f, opt + 28, 0x40_0000);
        put32(&mut f, opt + 32, 0x1000);
        put32(&mut f, opt + 36, 0x200);
        put32(&mut f, opt + 56, 0x4000);
        put32(&mut f, opt + 60, 0x200);
        put16(&mut f, opt + 68, SUBSYSTEM_WINDOWS_CUI);
        put32(&mut f, opt + 72, 0x2_0000);
        put32(&mut f, opt + 76, 0x1000);
        put32(&mut f, opt + 92, 16);
        let dir = |i: usize| opt + 96 + i * 8;
        put32(&mut f, dir(DIR_IMPORT), 0x2000);
        put32(&mut f, dir(DIR_IMPORT) + 4, 40);
        put32(&mut f, dir(DIR_BASERELOC), 0x3000);
        put32(&mut f, dir(DIR_BASERELOC) + 4, 12);
        let sections: [(&[u8], u32, u32); 3] =
            [(b".text", 0x1000, 0x200), (b".idata", 0x2000, 0x400), (b".reloc", 0x3000, 0x600)];
        for (i, (name, va, raw)) in sections.iter().enumerate() {
            let at = opt + 224 + i * 40;
            f[at..at + name.len()].copy_from_slice(name);
            put32(&mut f, at + 8, 0x100);
            put32(&mut f, at + 12, *va);
            put32(&mut f, at + 16, 0x200);
            put32(&mut f, at + 20, *raw);
            put32(&mut f, at + 36, SCN_MEM_READ);
        }
        put32(&mut f, 0x200 + 0x10, 0x40_1000);
        let rva = |r: u32| 0x400 + (r - 0x2000) as usize;
        put32(&mut f, rva(0x2000), 0x2040);
        put32(&mut f, rva(0x2000) + 12, 0x20a0);
        put32(&mut f, rva(0x2000) + 16, 0x2060);
        put32(&mut f, rva(0x2040), 0x2080);
        put32(&mut f, rva(0x2044), (1 << 31) | 9);
        put32(&mut f, rva(0x2060), 0x2080);
        put32(&mut f, rva(0x2064), (1 << 31) | 9);
        put16(&mut f, rva(0x2080), 1);
        f[rva(0x2082)..rva(0x2082) + 12].copy_from_slice(b"ExitProcess\0");
        f[rva(0x20a0)..rva(0x20a0) + 13].copy_from_slice(b"KERNEL32.dll\0");
        put32(&mut f, 0x600, 0x1000);
        put32(&mut f, 0x604, 12);
        put16(&mut f, 0x608, (REL_HIGHLOW as u16) << 12 | 0x10);
        f
    }

    #[test]
    fn reads_pe32_images() {
        let f = sample32();
        assert_eq!(Image::parse(&f).err(), Some(Error::NotX64));
        let img = Image::parse_any(&f).unwrap();
        assert!(img.pe32);
        assert_eq!(img.image_base, 0x40_0000);
        assert_eq!((img.stack_reserve, img.stack_commit), (0x2_0000, 0x1000));
        assert_eq!(img.directory(DIR_IMPORT).rva, 0x2000);
        let mut mem = load(&f);
        let dlls: Vec<_> = imports_of(&mem, img.directory(DIR_IMPORT), true).collect();
        assert_eq!(dlls.len(), 1);
        let d = dlls[0].unwrap();
        assert_eq!(d.dll, b"KERNEL32.dll");
        let fns: Vec<_> = d.functions().map(Result::unwrap).collect();
        assert_eq!(
            fns,
            [
                Import {
                    iat_rva: 0x2060,
                    name: ImportName::Name { hint: 1, name: b"ExitProcess" }
                },
                Import { iat_rva: 0x2064, name: ImportName::Ordinal(9) },
            ]
        );
        assert_eq!(relocate(&mut mem, img.directory(DIR_BASERELOC), 0x10_0000), Ok(1));
        assert_eq!(u32_at(&mem, 0x1010), Ok(0x50_1000));
        // A 32-bit image must fit below 4 GiB.
        let mut f = sample32();
        put32(&mut f, 0x84 + 20 + 28, 0xffff_f000);
        assert_eq!(Image::parse_any(&f).err(), Some(Error::Malformed));
    }

    #[test]
    fn rejects_bad_files() {
        assert_eq!(Image::parse(b"").err(), Some(Error::NotPe));
        assert_eq!(Image::parse(b"MZ").err(), Some(Error::Truncated));
        let mut f = sample();
        put16(&mut f, 0x84, 0x14c); // i386
        assert_eq!(Image::parse(&f).err(), Some(Error::NotX64));
        let mut f = sample();
        put32(&mut f, 0x84 + 20 + 240 + 12, 0x4f00); // .text past the image end
        assert_eq!(Image::parse(&f).err(), Some(Error::Malformed));
        let f = sample();
        assert_eq!(Image::parse(&f[..0x900]).err(), Some(Error::Truncated));
        // Every truncation of the file fails cleanly, never panics.
        for len in 0..f.len() {
            let _ = Image::parse(&f[..len]);
        }
        // Corrupt every byte of the loaded image in turn: walking imports,
        // relocations and exports must not panic.
        let mem = load(&f);
        let img = Image::parse(&f).unwrap();
        for i in 0x3000..0x3200 {
            let mut m = mem.clone();
            m[i] ^= 0xff;
            for d in imports(&m, img.directory(DIR_IMPORT)).flatten() {
                for _ in d.functions() {}
            }
            if let Ok(ex) = Exports::parse(&m, img.directory(DIR_EXPORT)) {
                let _ = ex.by_name(b"Run");
                let _ = ex.by_ordinal(6);
            }
        }
        for i in 0x4000..0x400c {
            let mut m = mem.clone();
            m[i] ^= 0xff;
            let _ = relocate(&mut m, img.directory(DIR_BASERELOC), 0x1000);
        }
    }
}
