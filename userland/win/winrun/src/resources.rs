//! Resources of loaded images (the `.rsrc` section), from the PE format
//! specification: a three-level directory (type, name, language) leading
//! to data entries. Read straight from the mapped image, so a resource's
//! address is where the program finds its bytes.

use alloc::string::String;

/// A resource type or name: a number or a string (compared without regard
/// to case, as resource compilers store names in upper case).
pub enum Id {
    Num(u16),
    Name(String),
}

impl Id {
    /// A name as programs pass it: `MAKEINTRESOURCE(n)` (below 0x10000), a
    /// string, or "#123" meaning the number 123.
    pub fn from_arg(p: u64, unicode: bool) -> Id {
        if p < 0x1_0000 {
            return Id::Num(p as u16);
        }
        let s = crate::user::read_text(p, unicode);
        match s.strip_prefix('#').and_then(|n| n.parse::<u16>().ok()) {
            Some(n) => Id::Num(n),
            None => Id::Name(s),
        }
    }
}

pub const RT_DIALOG: u16 = 5;
pub const RT_STRING: u16 = 6;

fn rd16(a: u64) -> u16 {
    // SAFETY: inside the mapped resource section, whose bounds the callers
    // check against the directory size.
    unsafe { (a as *const u16).read_unaligned() }
}

fn rd32(a: u64) -> u32 {
    // SAFETY: as for `rd16`.
    unsafe { (a as *const u32).read_unaligned() }
}

/// The module a handle names: 0 is the program itself.
pub fn module_base(handle: u64) -> Option<u64> {
    if handle == 0 {
        return Some(crate::process::get().image_base);
    }
    let p = crate::process::get();
    if handle == p.image_base {
        return Some(handle);
    }
    crate::modules::by_handle(handle).map(|m| m.base)
}

/// The resource directory of the image at `base`: its address and size.
fn directory(base: u64) -> Option<(u64, u32)> {
    let pe = base + rd32(base + 0x3c) as u64;
    if rd32(pe) != 0x4550 {
        return None;
    }
    let opt = pe + 24;
    // The data directories: at offset 112 in PE32+ (magic 0x20b), 96 in
    // PE32 (0x10b, 32-bit programs); the count just before.
    let dirs = match rd16(opt) {
        0x20b => 112,
        0x10b => 96,
        _ => return None,
    };
    if rd32(opt + dirs - 4) < 3 {
        return None;
    }
    let (rva, size) = (rd32(opt + dirs + 16), rd32(opt + dirs + 20));
    (rva != 0 && size != 0).then(|| (base + rva as u64, size))
}

/// The entry of the directory at `dir` (an offset in the section) that
/// matches `id`, or the first one for `None`. Returns its target offset
/// and whether it is a subdirectory.
fn entry(root: u64, size: u32, dir: u32, id: Option<&Id>) -> Option<(u32, bool)> {
    if dir as u64 + 16 > size as u64 {
        return None;
    }
    let d = root + dir as u64;
    let count = rd16(d + 12) as u32 + rd16(d + 14) as u32;
    for i in 0..count {
        let e = d + 16 + i as u64 * 8;
        if e + 8 > root + size as u64 {
            return None;
        }
        let (name, target) = (rd32(e), rd32(e + 4));
        let matches = match id {
            None => true,
            Some(Id::Num(n)) => name & 0x8000_0000 == 0 && name == *n as u32,
            Some(Id::Name(s)) => {
                name & 0x8000_0000 != 0 && {
                    let at = root + (name & 0x7fff_ffff) as u64;
                    let len = rd16(at) as usize;
                    // SAFETY: the counted UTF-16 name in the section.
                    let units = unsafe { core::slice::from_raw_parts((at + 2) as *const u16, len) };
                    let found = crate::api::utf16_to_string(units);
                    found.eq_ignore_ascii_case(s)
                }
            }
        };
        if matches {
            return Some((target & 0x7fff_ffff, target & 0x8000_0000 != 0));
        }
    }
    None
}

/// `FindResource`: the address of the resource's data entry (the
/// `HRSRC`), in any language when `lang` is `None`.
pub fn find(module: u64, kind: &Id, name: &Id, lang: Option<u16>) -> Option<u64> {
    find_in(module_base(module)?, kind, Some(name), lang)
}

/// The first resource of type `kind` in the image at `base` (mapped, or
/// laid out as one by `loader::as_data`), whatever its name.
pub fn find_any(base: u64, kind: &Id) -> Option<u64> {
    find_in(base, kind, None, None)
}

/// The names of the resources of type `kind` in the image at `base`, in
/// directory order: numbers, or names as UTF-16 units.
pub fn names(base: u64, kind: &Id) -> Option<alloc::vec::Vec<Result<u16, alloc::vec::Vec<u16>>>> {
    let (root, size) = directory(base)?;
    let (types, sub) = entry(root, size, 0, Some(kind))?;
    if !sub || types as u64 + 16 > size as u64 {
        return None;
    }
    let d = root + types as u64;
    let count = rd16(d + 12) as u64 + rd16(d + 14) as u64;
    let mut out = alloc::vec::Vec::new();
    for i in 0..count {
        let e = d + 16 + i * 8;
        if e + 8 > root + size as u64 {
            break;
        }
        let name = rd32(e);
        if name & 0x8000_0000 == 0 {
            out.push(Ok(name as u16));
        } else {
            let at = root + (name & 0x7fff_ffff) as u64;
            if at + 2 > root + size as u64 {
                break;
            }
            let len = (rd16(at) as u64).min((root + size as u64 - at - 2) / 2);
            // SAFETY: the counted UTF-16 name, inside the section.
            let units =
                unsafe { core::slice::from_raw_parts((at + 2) as *const u16, len as usize) };
            out.push(Err(units.to_vec()));
        }
    }
    Some(out)
}

fn find_in(base: u64, kind: &Id, name: Option<&Id>, lang: Option<u16>) -> Option<u64> {
    let (root, size) = directory(base)?;
    let (types, sub) = entry(root, size, 0, Some(kind))?;
    if !sub {
        return None;
    }
    let (names, sub) = entry(root, size, types, name)?;
    if !sub {
        return None;
    }
    let lang_id = lang.map(Id::Num);
    let (data, sub) =
        entry(root, size, names, lang_id.as_ref()).or_else(|| entry(root, size, names, None))?;
    if sub || data as u64 + 16 > size as u64 {
        return None;
    }
    Some(root + data as u64)
}

/// The bytes of resource `hrsrc` of the image at `base` (which need not
/// be a loaded module), and their size.
pub fn data_at(hrsrc: u64, base: u64) -> (u64, u32) {
    (base + rd32(hrsrc) as u64, rd32(hrsrc + 4))
}

/// The bytes of a resource (`LoadResource` + `LockResource`), given its
/// data entry, and their size.
pub fn data(hrsrc: u64, module: u64) -> Option<(u64, u32)> {
    let base = module_base(module)?;
    Some((base + rd32(hrsrc) as u64, rd32(hrsrc + 4)))
}

/// The resource holding string `id`: strings come in blocks of 16, each a
/// counted UTF-16 string. Returns the string's address and length.
pub fn string(module: u64, id: u32) -> Option<(u64, usize)> {
    let block = Id::Num(((id >> 4) + 1) as u16);
    let hrsrc = find(module, &Id::Num(RT_STRING), &block, None)?;
    let (mut at, size) = data(hrsrc, module)?;
    let end = at + size as u64;
    for _ in 0..(id & 15) {
        if at + 2 > end {
            return None;
        }
        at += 2 + rd16(at) as u64 * 2;
    }
    if at + 2 > end {
        return None;
    }
    let len = rd16(at) as usize;
    (len > 0).then_some((at + 2, len))
}
