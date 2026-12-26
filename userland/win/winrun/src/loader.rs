//! Loads a PE image: maps its sections with their own protection, applies
//! base relocations and fills the import address table.

use crate::api;
use crate::layout::*;
use crate::memory::{ImagePages, map_fresh};
use crate::process;
use alloc::string::String;
use core::fmt;
use core::sync::atomic::{AtomicBool, Ordering};
use foddi_pe::{self as pe, Image, ImportName};
use libfoddi::ipc::{MAP_EXECUTE, MAP_READ_ONLY};
use libfoddi::{println, syscall};

pub enum LoadError {
    Format(pe::Error),
    Dll,
    NotDll,
    SmallAlignment(u32),
    TooBig,
    AddressInUse(u64),
    Memory(i64),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            LoadError::Format(pe::Error::NotPe) => write!(f, "not a Windows program"),
            LoadError::Format(pe::Error::NotX64) => {
                write!(f, "not an x86 program (ARM programs are not supported)")
            }
            LoadError::Format(e) => write!(f, "damaged file ({e:?})"),
            LoadError::Dll => write!(f, "a DLL, not a program"),
            LoadError::NotDll => write!(f, "a program, not a DLL"),
            LoadError::SmallAlignment(a) => {
                write!(f, "sections aligned to {a} bytes, less than a page (not supported yet)")
            }
            LoadError::TooBig => write!(f, "image too large"),
            LoadError::AddressInUse(a) => {
                write!(f, "needs the address {a:#x}, which is in use, and cannot be moved")
            }
            LoadError::Memory(e) => write!(f, "out of memory ({e})"),
        }
    }
}

impl From<pe::Error> for LoadError {
    fn from(e: pe::Error) -> LoadError {
        LoadError::Format(e)
    }
}

pub struct Loaded {
    pub entry: u64,
    /// A 32-bit program (see `win32`).
    pub pe32: bool,
    pub stack_size: u64,
    pub gui: bool,
    /// TLS callbacks to call before the entry point.
    pub tls_callbacks: alloc::vec::Vec<u64>,
}

const MAX_IMAGE: u64 = 1 << 30;
/// Stubs for imports FoddiOS does not provide.
const STUB_SIZE: u64 = 32;
const STUB_AREA: u64 = 128 << 10;
/// Whether the stub area of missing imports is mapped.
static STUBS_MAPPED: AtomicBool = AtomicBool::new(false);

fn random_slot() -> u64 {
    let mut b = [0u8; 8];
    syscall::random(&mut b);
    u64::from_le_bytes(b) % IMAGE_SLOTS
}

/// Picks the load address.
fn choose_base(img: &Image) -> u64 {
    if !img.relocatable() {
        return img.image_base;
    }
    image_range(img) + random_slot() * 0x1_0000
}

/// Where relocatable images go: above 4 GiB for a 64-bit image that is
/// large address aware, else low. A 32-bit (PE32) image always goes low,
/// even with LARGE_ADDRESS_AWARE set (it means up to 4 GiB there), since
/// all of it must be reachable with 32-bit pointers.
fn image_range(img: &Image) -> u64 {
    if img.large_address_aware() && !img.pe32 { IMAGE_HIGH } else { IMAGE_LOW }
}

/// An image mapped at its base, relocated, before its imports are
/// resolved.
struct Placed {
    base: u64,
    end: u64,
    /// The writable view of the image.
    image: &'static mut [u8],
    pages: ImagePages,
    exceptions: (u32, u32),
}

/// Whether [base, base + size) overlaps the program or a loaded DLL.
fn overlaps(base: u64, size: u64) -> bool {
    let p = process::get();
    let clash = |b: u64, s: u64| s != 0 && base < b + s && b < base + size;
    clash(p.image_base, p.image_size) || p.dlls.iter().any(|m| clash(m.base, m.size))
}

/// Maps the regions of an image at `base`, and writable at `alias`.
fn map_regions(base: u64, alias: u64, regions: &[(u64, u64, u64)]) -> Result<(), i64> {
    for (i, &(start, stop, flags)) in regions.iter().enumerate() {
        if stop > start
            && let Err(e) = map_fresh(base + start, stop - start, flags, Some(alias + start))
        {
            // `map_fresh` undid its own part; undo the regions before it.
            for &(s, t, _) in &regions[..i] {
                crate::memory::unmap_fresh(base + s, t - s, Some(alias + s));
            }
            return Err(e);
        }
    }
    Ok(())
}

/// Maps the image's sections at a base address with their own protection
/// (and writable at `alias`), copies them in and applies relocations.
fn place(img: &Image, alias: u64, name: &str) -> Result<Placed, LoadError> {
    if (img.section_alignment as u64) < PAGE {
        return Err(LoadError::SmallAlignment(img.section_alignment));
    }
    // Memory regions: the headers up to the first section, then each
    // section up to the next one (gaps are mapped too, so the writable
    // view is one contiguous range).
    let mut sections: alloc::vec::Vec<pe::Section> = img.sections().collect();
    sections.sort_by_key(|s| s.virtual_address);
    let mut end = page_up(img.size_of_image as u64);
    for s in &sections {
        end = end.max(page_up(s.virtual_address as u64 + s.memory_size() as u64));
    }
    if end > MAX_IMAGE {
        return Err(LoadError::TooBig);
    }
    let mut regions: alloc::vec::Vec<(u64, u64, u64)> = alloc::vec::Vec::new();
    let first = sections.first().map_or(end, |s| s.virtual_address as u64);
    regions.push((0, first, MAP_READ_ONLY));
    for (i, s) in sections.iter().enumerate() {
        let start = s.virtual_address as u64;
        let stop = sections.get(i + 1).map_or(end, |n| n.virtual_address as u64);
        if !start.is_multiple_of(PAGE) || stop < start {
            return Err(LoadError::Format(pe::Error::Malformed));
        }
        // A writable and executable section starts executable; a write to
        // it switches the page over (see `memory::fault`).
        let flags = if s.executable() {
            MAP_EXECUTE
        } else if s.writable() {
            0
        } else {
            MAP_READ_ONLY
        };
        regions.push((start, stop, flags));
    }
    // A relocatable image tries other places when one is taken, by another
    // image or by memory the program reserved there: random ones first,
    // then (for an image too big for the random range to hold it free)
    // one place after another from the start of the range.
    let candidates = (0..32u64)
        .map(|_| choose_base(img))
        .chain((0..4096u64).map(|k| image_range(img) + k * 0x100_0000));
    let mut placed_at = None;
    for base in candidates {
        if img.relocatable() && overlaps(base, end) {
            continue;
        }
        if !base.is_multiple_of(0x1_0000)
            || base < IMAGE_LOW
            || base.checked_add(end).is_none_or(|e| e > 0x7000_0000_0000)
            || overlaps(base, end)
        {
            return Err(LoadError::AddressInUse(base));
        }
        match map_regions(base, alias, &regions) {
            Ok(()) => {
                placed_at = Some(base);
                break;
            }
            Err(e) if e == libfoddi::syscall::EEXIST && img.relocatable() => {}
            Err(e) if e == libfoddi::syscall::EEXIST => return Err(LoadError::AddressInUse(base)),
            Err(e) => return Err(LoadError::Memory(e)),
        }
    }
    let Some(base) = placed_at else { return Err(LoadError::AddressInUse(choose_base(img))) };
    // SAFETY: [alias, + end) was just mapped writable, and only the loader
    // uses it.
    let image = unsafe { core::slice::from_raw_parts_mut(alias as *mut u8, end as usize) };
    let headers = img.headers();
    image[..headers.len()].copy_from_slice(headers);
    for s in &sections {
        let data = img.section_data(s);
        let at = s.virtual_address as usize;
        image[at..at + data.len()].copy_from_slice(data);
    }

    if base != img.image_base {
        let n = pe::relocate(
            image,
            img.directory(pe::DIR_BASERELOC),
            base.wrapping_sub(img.image_base),
        )?;
        println!("winrun: {name} loaded at {base:#x} ({n} relocations)");
    } else {
        println!("winrun: {name} loaded at {base:#x}");
    }
    let mut pages = ImagePages::new();
    pages.loaded(0, first, crate::memory::PAGE_READONLY);
    for (i, s) in sections.iter().enumerate() {
        let start = s.virtual_address as u64;
        let stop = sections.get(i + 1).map_or(end, |n| n.virtual_address as u64);
        let protect = match (s.executable(), s.writable()) {
            (true, true) => crate::memory::PAGE_EXECUTE_READWRITE,
            (true, false) => crate::memory::PAGE_EXECUTE_READ,
            (false, true) => crate::memory::PAGE_READWRITE,
            (false, false) => crate::memory::PAGE_READONLY,
        };
        pages.loaded(start, stop - start, protect);
    }
    let pdata = img.directory(pe::DIR_EXCEPTION);
    Ok(Placed { base, end, image, pages, exceptions: (pdata.rva, pdata.size) })
}

/// Loads the program.
pub fn load(file: &[u8]) -> Result<Loaded, LoadError> {
    let img = Image::parse_any(file)?;
    if img.is_dll() {
        return Err(LoadError::Dll);
    }
    let name = process::get().name.clone();
    if img.pe32 {
        println!("winrun: {name}: a 32-bit x86 program");
        crate::win32::init().map_err(LoadError::Memory)?;
    }
    let placed = place(&img, IMAGE_WRITABLE, &name)?;
    if img.pe32 && placed.base + placed.end > 1 << 32 {
        return Err(LoadError::AddressInUse(placed.base));
    }
    let p = process::get();
    p.image_base = placed.base;
    p.image_size = placed.end;
    p.image_pages = placed.pages;
    p.exception_table = placed.exceptions;
    let stack_size = page_up(img.stack_reserve.clamp(256 << 10, 8 << 20));
    if img.pe32 {
        resolve_imports32(placed.image, &img, &name)?;
        // Kept by `win32`, which runs the callbacks at start.
        static_tls(placed.image, &img, placed.base, &name)?;
        return Ok(Loaded {
            entry: placed.base + img.entry_point as u64,
            pe32: true,
            stack_size,
            gui: img.subsystem == pe::SUBSYSTEM_WINDOWS_GUI,
            tls_callbacks: alloc::vec::Vec::new(),
        });
    }
    resolve_imports(placed.image, &img, &name)?;
    let tls_callbacks = static_tls(placed.image, &img, placed.base, &name)?;
    Ok(Loaded {
        entry: placed.base + img.entry_point as u64,
        pe32: false,
        stack_size,
        gui: img.subsystem == pe::SUBSYSTEM_WINDOWS_GUI,
        tls_callbacks,
    })
}

/// Loads a DLL file (`name` in lower case, `path` its Windows path) and
/// the DLLs it imports. Returns its index in the process's DLL list.
pub fn load_dll(file: &[u8], name: &str, path: &str) -> Result<usize, LoadError> {
    let img = Image::parse(file)?;
    if !img.is_dll() {
        return Err(LoadError::NotDll);
    }
    let index = process::get().dlls.len();
    // Each DLL gets its own writable view, one maximum image size apart.
    let alias = IMAGE_WRITABLE + (index as u64 + 1) * MAX_IMAGE;
    if alias + MAX_IMAGE > STUBS {
        return Err(LoadError::TooBig);
    }
    let placed = place(&img, alias, name)?;
    // Listed before its imports are resolved, so that DLLs importing each
    // other find it.
    process::get().dlls.push(crate::modules::Module {
        name: name.into(),
        path: path.into(),
        base: placed.base,
        size: placed.end,
        exceptions: placed.exceptions,
        pages: placed.pages,
        entry: if img.entry_point != 0 { placed.base + img.entry_point as u64 } else { 0 },
        tls_callbacks: alloc::vec::Vec::new(),
        attached: false,
        no_thread_calls: false,
    });
    resolve_imports(placed.image, &img, name)?;
    let callbacks = static_tls(placed.image, &img, placed.base, name)?;
    let p = process::get();
    p.dlls[index].tls_callbacks = callbacks;
    p.dll_order.push(index);
    Ok(index)
}

/// A pointer-sized value of the image: 4 bytes in a 32-bit one.
fn read_ptr(image: &[u8], at: u64, pe32: bool) -> Result<u64, LoadError> {
    if !pe32 {
        return read_u64(image, at);
    }
    let at = at as usize;
    let b = image.get(at..at + 4).ok_or(LoadError::Format(pe::Error::Truncated))?;
    Ok(u32::from_le_bytes(b.try_into().unwrap()) as u64)
}

fn read_u64(image: &[u8], at: u64) -> Result<u64, LoadError> {
    let at = at as usize;
    let b = image.get(at..at + 8).ok_or(LoadError::Format(pe::Error::Truncated))?;
    Ok(u64::from_le_bytes(b.try_into().unwrap()))
}

/// Static thread-local storage (the TLS directory): registers the template
/// (every thread gets a copy), writes the module's TLS index and returns
/// the callbacks.
fn static_tls(
    image: &mut [u8],
    img: &Image,
    base: u64,
    name: &str,
) -> Result<alloc::vec::Vec<u64>, LoadError> {
    let dir = img.directory(pe::DIR_TLS);
    let mut callbacks = alloc::vec::Vec::new();
    if dir.size == 0 {
        return Ok(callbacks);
    }
    let bad = LoadError::Format(pe::Error::Malformed);
    let len = image.len() as u64;
    let rva = |va: u64| va.checked_sub(base).filter(|&r| r < len);
    let d = dir.rva as u64;
    // IMAGE_TLS_DIRECTORY: four pointers, then the zero fill size.
    let (pe32, w) = (img.pe32, if img.pe32 { 4 } else { 8 });
    let (start, end) = (read_ptr(image, d, pe32)?, read_ptr(image, d + w, pe32)?);
    let (index, list) = (read_ptr(image, d + 2 * w, pe32)?, read_ptr(image, d + 3 * w, pe32)?);
    let zero_fill = read_ptr(image, d + 4 * w, pe32)? as u32 as u64;
    let template = match (rva(start), end.checked_sub(start)) {
        (Some(r), Some(n)) if start != 0 && r + n <= image.len() as u64 => {
            &image[r as usize..(r + n) as usize]
        }
        _ if start == 0 && end == 0 => &[][..],
        _ => return Err(bad),
    };
    let size = template.len() + zero_fill as usize;
    let mut initial = alloc::vec![0u8; size.max(16)];
    initial[..template.len()].copy_from_slice(template);
    let mut found = alloc::vec::Vec::new();
    if list != 0 {
        let mut at = rva(list).ok_or(LoadError::Format(pe::Error::Malformed))?;
        loop {
            let f = read_ptr(image, at, pe32)?;
            if f == 0 || found.len() >= 64 {
                break;
            }
            found.push(f);
            at += w;
        }
    }
    let slot = if pe32 {
        crate::win32::set_tls(initial, found.iter().map(|&f| f as u32).collect())
    } else {
        crate::threads::add_tls_module(initial).ok_or(LoadError::TooBig)?
    };
    callbacks = found;
    if index != 0 {
        let r = rva(index).ok_or(LoadError::Format(pe::Error::Malformed))? as usize;
        image
            .get_mut(r..r + 4)
            .ok_or(LoadError::Format(pe::Error::Truncated))?
            .copy_from_slice(&slot.to_le_bytes());
    }
    println!("winrun: {name}: {size} bytes of thread-local storage, {} callbacks", callbacks.len());
    Ok(callbacks)
}

fn resolve_imports(image: &mut [u8], img: &Image, name: &str) -> Result<(), LoadError> {
    let dir = img.directory(pe::DIR_IMPORT);
    // Collect first: the import tables live in the image being patched.
    let mut slots: alloc::vec::Vec<(u32, u64)> = alloc::vec::Vec::new();
    let mut provided = 0;
    let missing_before = process::get().missing.len();
    for dll in pe::imports(image, dir) {
        let dll = dll?;
        let dll_name = String::from_utf8_lossy(dll.dll).into_owned();
        for f in dll.functions() {
            let f = f?;
            // FoddiOS's own DLLs first, then DLL files.
            let addr = if api::find(dll.dll).is_some() {
                api::resolve(dll.dll, f.name)
            } else {
                crate::modules::import(dll.dll, f.name)
            };
            let addr = match addr {
                Some(a) => {
                    provided += 1;
                    a
                }
                None => {
                    // One stub area for the process: an earlier image
                    // with missing imports may have mapped it already.
                    if !STUBS_MAPPED.load(Ordering::Relaxed) {
                        map_fresh(STUBS, STUB_AREA, MAP_EXECUTE, Some(STUBS_WRITABLE))
                            .map_err(LoadError::Memory)?;
                        STUBS_MAPPED.store(true, Ordering::Relaxed);
                    }
                    let name = match f.name {
                        ImportName::Name { name, .. } => String::from_utf8_lossy(name).into_owned(),
                        ImportName::Ordinal(n) => alloc::format!("#{n}"),
                    };
                    make_stub(&dll_name, name).ok_or(LoadError::TooBig)?
                }
            };
            slots.push((f.iat_rva, addr));
        }
    }
    for (rva, addr) in slots {
        let at = rva as usize;
        let slot = image.get_mut(at..at + 8).ok_or(LoadError::Format(pe::Error::Truncated))?;
        slot.copy_from_slice(&addr.to_le_bytes());
    }
    let missing = &process::get().missing[missing_before..];
    println!("winrun: {name}: {provided} imported functions provided, {} missing", missing.len());
    let mut names = alloc::vec::Vec::new();
    for (dll, function) in missing {
        println!("winrun: {name}: missing {dll}!{function}");
        names.push(alloc::format!("{dll}!{function}"));
    }
    crate::missing::note_load(name, &names);
    Ok(())
}

/// Fills the import address table of a 32-bit program with 32-bit thunks
/// and stubs (`win32`).
fn resolve_imports32(image: &mut [u8], img: &Image, name: &str) -> Result<(), LoadError> {
    let dir = img.directory(pe::DIR_IMPORT);
    let mut slots: alloc::vec::Vec<(u32, u32)> = alloc::vec::Vec::new();
    let mut missing = alloc::vec::Vec::new();
    for dll in pe::imports_of(image, dir, true) {
        let dll = dll?;
        let dll_name = String::from_utf8_lossy(dll.dll).into_owned();
        for f in dll.functions() {
            let f = f?;
            let function = match f.name {
                ImportName::Name { name, .. } => String::from_utf8_lossy(name).into_owned(),
                ImportName::Ordinal(n) => alloc::format!("#{n}"),
            };
            let (addr, provided) =
                crate::win32::import(&dll_name, &function).ok_or(LoadError::TooBig)?;
            if !provided {
                missing.push(alloc::format!("{dll_name}!{function}"));
            }
            slots.push((f.iat_rva, addr));
        }
    }
    for &(rva, addr) in &slots {
        let at = rva as usize;
        let slot = image.get_mut(at..at + 4).ok_or(LoadError::Format(pe::Error::Truncated))?;
        slot.copy_from_slice(&addr.to_le_bytes());
    }
    let provided = slots.len() - missing.len();
    println!("winrun: {name}: {provided} imported functions provided, {} missing", missing.len());
    for m in &missing {
        println!("winrun: {name}: missing {m}");
    }
    crate::missing::note_load(name, &missing);
    Ok(())
}

/// Writes a stub that reports the call and ends the program:
/// `mov rcx, index; mov rax, handler; jmp rax`.
fn make_stub(dll: &str, name: String) -> Option<u64> {
    let p = process::get();
    let index = p.missing.len() as u64;
    if (index + 1) * STUB_SIZE > STUB_AREA {
        return None;
    }
    p.missing.push((dll.into(), name));
    let mut code = [0xccu8; STUB_SIZE as usize];
    code[0..2].copy_from_slice(&[0x48, 0xb9]);
    code[2..10].copy_from_slice(&index.to_le_bytes());
    code[10..12].copy_from_slice(&[0x48, 0xb8]);
    code[12..20].copy_from_slice(&(missing_function as *const () as u64).to_le_bytes());
    code[20..22].copy_from_slice(&[0xff, 0xe0]);
    // SAFETY: the writable alias of the stub area is mapped and the slot is
    // inside it.
    unsafe {
        core::ptr::copy_nonoverlapping(
            code.as_ptr(),
            (STUBS_WRITABLE + index * STUB_SIZE) as *mut u8,
            code.len(),
        )
    };
    Some(STUBS + index * STUB_SIZE)
}

/// Reached through a stub when the program calls a function FoddiOS does
/// not provide. Windows would not have started such a program; we start it
/// and stop at the first call, which lets many programs run that import
/// functions they never call.
extern "win64" fn missing_function(index: u64) -> ! {
    crate::threads::ensure_locked();
    let p = process::get();
    p.console.finish();
    let (dll, name) = p.missing.get(index as usize).cloned().unwrap_or_default();
    println!("winrun: {} called {dll}!{name}, which FoddiOS does not provide yet", p.name);
    crate::missing::report(&alloc::format!("{dll}!{name}"));
    // STATUS_ENTRYPOINT_NOT_FOUND
    process::exit(0xc000_0139)
}

/// Looks up a function the program itself exports (`GetProcAddress` on its
/// own module handle).
pub fn own_export(name: ImportName) -> Option<u64> {
    let p = process::get();
    crate::modules::export_of(p.image_base, p.image_size, name, 0)
}

/// Lays a PE file out as its image would be in memory, without running or
/// relocating it (`LOAD_LIBRARY_AS_DATAFILE`): headers and sections at
/// their offsets, for reading resources. At most 64 MiB.
pub fn as_data(file: &[u8]) -> Option<alloc::vec::Vec<u8>> {
    let img = Image::parse(file).ok()?;
    let size = img.size_of_image as usize;
    if size > 64 << 20 {
        return None;
    }
    let mut out = alloc::vec![0u8; size];
    let headers = img.headers();
    let n = headers.len().min(size);
    out[..n].copy_from_slice(&headers[..n]);
    for s in img.sections() {
        let data = img.section_data(&s);
        let at = s.virtual_address as usize;
        let n = data.len().min(s.memory_size() as usize).min(size.saturating_sub(at));
        out[at..at + n].copy_from_slice(&data[..n]);
    }
    Some(out)
}
