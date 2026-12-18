//! Shell links (`.lnk` files): the ShellLink class with its
//! `IShellLinkW`, `IShellLinkA` and `IPersistFile` interfaces, and the
//! file format of Microsoft's published specification ([MS-SHLLINK]).
//!
//! winrun writes a header, a LinkInfo structure with the target's local
//! path (in the ANSI and Unicode forms) and the Unicode strings; it reads
//! the target from LinkInfo, or from the relative path when there is no
//! LinkInfo. Item ID lists in a link are skipped: winrun's own lists only
//! hold paths, and Windows' shell namespace is not reproduced.
#![allow(non_snake_case)]

use super::com::{
    E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, Guid, HRESULT, IID_IUNKNOWN, S_OK,
    VTable, give_string, guarded, read_guid, wide_arg,
};
use crate::files;
use crate::user;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use libfoddi::println;

const S_FALSE: HRESULT = 1;
const E_FAIL: HRESULT = 0x8000_4005_u32 as i32;
const NOT_FOUND: HRESULT = 0x8007_0002_u32 as i32;

pub const CLSID_SHELLLINK: Guid = Guid::ole(0x21401);
const IID_ISHELLLINKA: Guid = Guid::ole(0x214ee);
const IID_ISHELLLINKW: Guid = Guid::ole(0x214f9);
const IID_IPERSIST: Guid = Guid::ole(0x10c);
const IID_IPERSISTFILE: Guid = Guid::ole(0x10b);

// LinkFlags.
const HAS_LINK_TARGET_ID_LIST: u32 = 0x1;
const HAS_LINK_INFO: u32 = 0x2;
const HAS_NAME: u32 = 0x4;
const HAS_RELATIVE_PATH: u32 = 0x8;
const HAS_WORKING_DIR: u32 = 0x10;
const HAS_ARGUMENTS: u32 = 0x20;
const HAS_ICON_LOCATION: u32 = 0x40;
const IS_UNICODE: u32 = 0x80;

const HEADER_SIZE: u32 = 0x4c;
const SW_SHOWNORMAL: u32 = 1;

/// What a link says.
#[derive(Default, Clone)]
struct Link {
    target: String,
    description: String,
    working_dir: String,
    arguments: String,
    icon: String,
    icon_index: i32,
    show: u32,
    hotkey: u16,
    relative: String,
}

/// The object: three interface pointers (IShellLinkW, IShellLinkA,
/// IPersistFile) side by side, then the count and the link.
#[repr(C)]
struct Object {
    vt_w: *const (),
    vt_a: *const (),
    vt_file: *const (),
    refs: u32,
    link: Link,
    file: Option<String>,
    dirty: bool,
}

const OFF_W: u64 = 0;
const OFF_A: u64 = 8;
const OFF_FILE: u64 = 16;

/// The object behind any of its three interface pointers.
fn object_at(this: u64, offset: u64) -> &'static mut Object {
    // SAFETY: `this` is one of our interface pointers, `offset` bytes
    // into an Object made by `make`; the winrun lock is held.
    unsafe { &mut *((this - offset) as *mut Object) }
}

pub fn make(iid: *const Guid, out: *mut u64) -> HRESULT {
    let o = Box::new(Object {
        vt_w: &LINK_W_VTABLE as *const VTable<21> as *const (),
        vt_a: &LINK_A_VTABLE as *const VTable<21> as *const (),
        vt_file: &FILE_VTABLE as *const VTable<9> as *const (),
        refs: 1,
        link: Link { show: SW_SHOWNORMAL, ..Link::default() },
        file: None,
        dirty: false,
    });
    let base = Box::into_raw(o) as u64;
    if base == 0 {
        return E_OUTOFMEMORY;
    }
    let hr = query(base, 0, iid, out);
    release(base, 0);
    hr
}

fn query(this: u64, offset: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let base = this - offset;
    let at = match read_guid(iid) {
        Some(g) if g == IID_IUNKNOWN || g == IID_ISHELLLINKW => Some(OFF_W),
        Some(g) if g == IID_ISHELLLINKA => Some(OFF_A),
        Some(g) if g == IID_IPERSISTFILE || g == IID_IPERSIST => Some(OFF_FILE),
        _ => None,
    };
    // SAFETY: the program passed a pointer to an interface pointer.
    unsafe { out.write_unaligned(at.map_or(0, |o| base + o)) };
    match at {
        Some(_) => {
            add_ref(this, offset);
            S_OK
        }
        None => E_NOINTERFACE,
    }
}

fn add_ref(this: u64, offset: u64) -> u32 {
    guarded(|| {
        let o = object_at(this, offset);
        o.refs += 1;
        o.refs
    })
}

fn release(this: u64, offset: u64) -> u32 {
    guarded(|| {
        let o = object_at(this, offset);
        o.refs -= 1;
        let left = o.refs;
        if left == 0 {
            // SAFETY: made by Box::into_raw in `make`; nothing refers to
            // it any more.
            drop(unsafe { Box::from_raw((this - offset) as *mut Object) });
        }
        left
    })
}

// ---- The file format ---------------------------------------------------------------

fn put_u16(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_le_bytes());
}

fn put_u32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}

/// A StringData entry: a character count, then UTF-16 without a NUL.
fn put_string(b: &mut Vec<u8>, s: &str) {
    let units: Vec<u16> = s.encode_utf16().collect();
    put_u16(b, units.len() as u16);
    for u in units {
        put_u16(b, u);
    }
}

/// The LinkInfo structure for a local path: a VolumeID for a fixed disk,
/// the path in ANSI form (non-ASCII characters as '?') and in Unicode.
fn link_info(path: &str) -> Vec<u8> {
    let header = 0x24u32;
    let volume: Vec<u8> = {
        let mut v = Vec::new();
        put_u32(&mut v, 17); // VolumeIDSize
        put_u32(&mut v, 3); // DRIVE_FIXED
        put_u32(&mut v, 0xf0dd_1050); // DriveSerialNumber
        put_u32(&mut v, 0x10); // VolumeLabelOffset
        v.push(0); // an empty label
        v
    };
    let ansi: Vec<u8> = path.chars().map(|c| if c.is_ascii() { c as u8 } else { b'?' }).collect();
    let volume_at = header;
    let base_at = volume_at + volume.len() as u32;
    let suffix_at = base_at + ansi.len() as u32 + 1;
    let base_w_at = suffix_at + 1;
    let wide: Vec<u16> = path.encode_utf16().collect();
    let suffix_w_at = base_w_at + (wide.len() as u32 + 1) * 2;
    let size = suffix_w_at + 2;
    let mut b = Vec::new();
    put_u32(&mut b, size);
    put_u32(&mut b, header);
    put_u32(&mut b, 1); // VolumeIDAndLocalBasePath
    put_u32(&mut b, volume_at);
    put_u32(&mut b, base_at);
    put_u32(&mut b, 0); // no network path
    put_u32(&mut b, suffix_at);
    put_u32(&mut b, base_w_at);
    put_u32(&mut b, suffix_w_at);
    b.extend_from_slice(&volume);
    b.extend_from_slice(&ansi);
    b.push(0);
    b.push(0); // an empty CommonPathSuffix
    for u in wide {
        put_u16(&mut b, u);
    }
    put_u16(&mut b, 0);
    put_u16(&mut b, 0);
    b
}

fn encode(link: &Link) -> Vec<u8> {
    let mut flags = IS_UNICODE;
    let local = files::stat(&link.target).ok();
    if !link.target.is_empty() {
        flags |= HAS_LINK_INFO;
    }
    let strings = [
        (HAS_NAME, &link.description),
        (HAS_RELATIVE_PATH, &link.relative),
        (HAS_WORKING_DIR, &link.working_dir),
        (HAS_ARGUMENTS, &link.arguments),
        (HAS_ICON_LOCATION, &link.icon),
    ];
    for (f, s) in strings {
        if !s.is_empty() {
            flags |= f;
        }
    }
    let mut b = Vec::new();
    put_u32(&mut b, HEADER_SIZE);
    b.extend_from_slice(&guid_bytes(&CLSID_SHELLLINK));
    put_u32(&mut b, flags);
    let (dir, size, read_only) = local.map_or((false, 0, false), |(d, s, _, r)| (d, s, r));
    put_u32(&mut b, files::attributes(dir, read_only));
    for _ in 0..3 {
        b.extend_from_slice(&0u64.to_le_bytes()); // the times are not kept
    }
    put_u32(&mut b, size.min(u32::MAX as u64) as u32);
    put_u32(&mut b, link.icon_index as u32);
    put_u32(&mut b, link.show);
    put_u16(&mut b, link.hotkey);
    put_u16(&mut b, 0);
    put_u32(&mut b, 0);
    put_u32(&mut b, 0);
    if flags & HAS_LINK_INFO != 0 {
        b.extend_from_slice(&link_info(&link.target));
    }
    for (f, s) in strings {
        if flags & f != 0 {
            put_string(&mut b, s);
        }
    }
    put_u32(&mut b, 0); // the terminal block of ExtraData
    b
}

fn guid_bytes(g: &Guid) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[..4].copy_from_slice(&g.d1.to_le_bytes());
    b[4..6].copy_from_slice(&g.d2.to_le_bytes());
    b[6..8].copy_from_slice(&g.d3.to_le_bytes());
    b[8..].copy_from_slice(&g.d4);
    b
}

/// Reads a `.lnk` file's bytes; None when they are not a link.
fn decode(b: &[u8], link_path: &str) -> Option<Link> {
    let u16_at = |o: usize| b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]]));
    let u32_at = |o: usize| b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]));
    if u32_at(0)? != HEADER_SIZE || b.get(4..20)? != guid_bytes(&CLSID_SHELLLINK) {
        return None;
    }
    let flags = u32_at(20)?;
    let mut link = Link {
        icon_index: u32_at(56)? as i32,
        show: u32_at(60)?,
        hotkey: u16_at(64)?,
        ..Link::default()
    };
    let mut at = HEADER_SIZE as usize;
    if flags & HAS_LINK_TARGET_ID_LIST != 0 {
        at += 2 + u16_at(at)? as usize;
    }
    if flags & HAS_LINK_INFO != 0 {
        let size = u32_at(at)? as usize;
        let info = b.get(at..at + size)?;
        let i32_at =
            |o: usize| info.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]));
        let header = i32_at(4)?;
        let info_flags = i32_at(8)?;
        let cstr = |o: usize| -> String {
            let s = info.get(o..).unwrap_or(&[]);
            let n = s.iter().position(|&c| c == 0).unwrap_or(s.len());
            s[..n].iter().map(|&c| c as char).collect()
        };
        let wstr = |o: usize| -> String {
            let s = info.get(o..).unwrap_or(&[]);
            let units: Vec<u16> = s
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&u| u != 0)
                .collect();
            String::from_utf16_lossy(&units)
        };
        if info_flags & 1 != 0 {
            let (base, suffix) = if header >= 0x24 && i32_at(28)? != 0 {
                (wstr(i32_at(28)? as usize), wstr(i32_at(32)? as usize))
            } else {
                (cstr(i32_at(16)? as usize), cstr(i32_at(24)? as usize))
            };
            link.target = if suffix.is_empty() || base.ends_with('\\') {
                base + &suffix
            } else {
                alloc::format!("{base}\\{suffix}")
            };
        }
        at += size;
    }
    let unicode = flags & IS_UNICODE != 0;
    let read = |at: &mut usize| -> Option<String> {
        let n = u16_at(*at)? as usize;
        *at += 2;
        let s = if unicode {
            let raw = b.get(*at..*at + n * 2)?;
            *at += n * 2;
            let units: Vec<u16> =
                raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&units)
        } else {
            let raw = b.get(*at..*at + n)?;
            *at += n;
            raw.iter().map(|&c| c as char).collect()
        };
        Some(s)
    };
    if flags & HAS_NAME != 0 {
        link.description = read(&mut at)?;
    }
    if flags & HAS_RELATIVE_PATH != 0 {
        link.relative = read(&mut at)?;
    }
    if flags & HAS_WORKING_DIR != 0 {
        link.working_dir = read(&mut at)?;
    }
    if flags & HAS_ARGUMENTS != 0 {
        link.arguments = read(&mut at)?;
    }
    if flags & HAS_ICON_LOCATION != 0 {
        link.icon = read(&mut at)?;
    }
    if link.target.is_empty() && !link.relative.is_empty() {
        let folder = &link_path[..link_path.rfind('\\').unwrap_or(0)];
        link.target = files::full_path(&alloc::format!("{folder}\\{}", link.relative))
            .unwrap_or_else(|_| link.relative.clone());
    }
    Some(link)
}

// ---- IShellLinkW and IShellLinkA -------------------------------------------------------

/// Copies `s` into the program's buffer of `cch` characters.
fn give(s: &str, buf: u64, cch: i32, unicode: bool) -> HRESULT {
    if buf == 0 || cch <= 0 {
        return E_INVALIDARG;
    }
    user::write_text(s, buf, cch as usize, unicode);
    S_OK
}

fn get_path(this: u64, off: u64, buf: u64, cch: i32, find: u64, unicode: bool) -> HRESULT {
    guarded(|| {
        let target = object_at(this, off).link.target.clone();
        if find != 0 {
            let size = if unicode { 592 } else { 320 };
            // SAFETY: the program passed a WIN32_FIND_DATA of that size.
            unsafe { core::ptr::write_bytes(find as *mut u8, 0, size) };
            if let Ok((dir, len, _, ro)) = files::stat(&target) {
                // SAFETY: inside the WIN32_FIND_DATA: attributes and the
                // low size.
                unsafe {
                    (find as *mut u32).write_unaligned(files::attributes(dir, ro));
                    ((find + 32) as *mut u32).write_unaligned(len as u32);
                }
            }
            let name = &target[target.rfind('\\').map_or(0, |i| i + 1)..];
            user::write_text(name, find + 44, 260, unicode);
        }
        let hr = give(&target, buf, cch, unicode);
        if hr == S_OK && target.is_empty() { S_FALSE } else { hr }
    })
}

fn set_path(this: u64, off: u64, p: u64, unicode: bool) -> HRESULT {
    let Some(path) = (p != 0).then(|| user::read_text(p, unicode)) else { return E_INVALIDARG };
    guarded(|| {
        let full = files::full_path(&path).unwrap_or(path);
        let o = object_at(this, off);
        o.link.target = full;
        o.dirty = true;
        S_OK
    })
}

fn get_text(this: u64, off: u64, which: u8, buf: u64, cch: i32, unicode: bool) -> HRESULT {
    guarded(|| {
        let l = &object_at(this, off).link;
        let s = match which {
            b'd' => l.description.clone(),
            b'w' => l.working_dir.clone(),
            _ => l.arguments.clone(),
        };
        give(&s, buf, cch, unicode)
    })
}

fn set_text(this: u64, off: u64, which: u8, p: u64, unicode: bool) -> HRESULT {
    let s = if p == 0 { String::new() } else { user::read_text(p, unicode) };
    guarded(|| {
        let o = object_at(this, off);
        match which {
            b'd' => o.link.description = s,
            b'w' => o.link.working_dir = s,
            b'r' => o.link.relative = s,
            _ => o.link.arguments = s,
        }
        o.dirty = true;
        S_OK
    })
}

fn get_icon(this: u64, off: u64, buf: u64, cch: i32, index: *mut i32, unicode: bool) -> HRESULT {
    guarded(|| {
        let l = &object_at(this, off).link;
        if !index.is_null() {
            // SAFETY: the program passed a pointer to an int.
            unsafe { index.write_unaligned(l.icon_index) };
        }
        give(&l.icon.clone(), buf, cch, unicode)
    })
}

fn set_icon(this: u64, off: u64, p: u64, index: i32, unicode: bool) -> HRESULT {
    let s = if p == 0 { String::new() } else { user::read_text(p, unicode) };
    guarded(|| {
        let o = object_at(this, off);
        o.link.icon = s;
        o.link.icon_index = index;
        o.dirty = true;
        S_OK
    })
}

fn get_id_list(this: u64, off: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    guarded(|| {
        let target = object_at(this, off).link.target.clone();
        let p = if target.is_empty() { 0 } else { super::shellapi::make_pidl(&target) };
        // SAFETY: the program passed a pointer to a PIDLIST_ABSOLUTE.
        unsafe { out.write_unaligned(p) };
        if p == 0 { S_FALSE } else { S_OK }
    })
}

fn set_id_list(this: u64, off: u64, pidl: u64) -> HRESULT {
    guarded(|| match super::shellapi::pidl_path(pidl) {
        Some(p) => {
            let o = object_at(this, off);
            o.link.target = p;
            o.dirty = true;
            S_OK
        }
        None => E_INVALIDARG,
    })
}

/// `Resolve`: the target still exists (FoddiOS does not track moved
/// files).
fn resolve(this: u64, off: u64) -> HRESULT {
    guarded(|| {
        let target = object_at(this, off).link.target.clone();
        if !target.is_empty() && files::stat(&target).is_ok() {
            S_OK
        } else {
            println!("winrun: shell link target '{target}' is missing");
            NOT_FOUND
        }
    })
}

macro_rules! link_methods {
    ($off:expr, $unicode:expr, $q:ident, $ar:ident, $rel:ident, $gp:ident, $gid:ident, $sid:ident,
     $gd:ident, $sd:ident, $gw:ident, $sw:ident, $ga:ident, $sa:ident, $gh:ident, $sh:ident,
     $gs:ident, $ss:ident, $gi:ident, $si:ident, $srp:ident, $res:ident, $sp:ident, $vt:ident) => {
        extern "win64" fn $q(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
            query(this, $off, iid, out)
        }
        extern "win64" fn $ar(this: u64) -> u32 {
            add_ref(this, $off)
        }
        extern "win64" fn $rel(this: u64) -> u32 {
            release(this, $off)
        }
        extern "win64" fn $gp(this: u64, buf: u64, cch: i32, find: u64, _flags: u32) -> HRESULT {
            get_path(this, $off, buf, cch, find, $unicode)
        }
        extern "win64" fn $gid(this: u64, out: *mut u64) -> HRESULT {
            get_id_list(this, $off, out)
        }
        extern "win64" fn $sid(this: u64, pidl: u64) -> HRESULT {
            set_id_list(this, $off, pidl)
        }
        extern "win64" fn $gd(this: u64, buf: u64, cch: i32) -> HRESULT {
            get_text(this, $off, b'd', buf, cch, $unicode)
        }
        extern "win64" fn $sd(this: u64, p: u64) -> HRESULT {
            set_text(this, $off, b'd', p, $unicode)
        }
        extern "win64" fn $gw(this: u64, buf: u64, cch: i32) -> HRESULT {
            get_text(this, $off, b'w', buf, cch, $unicode)
        }
        extern "win64" fn $sw(this: u64, p: u64) -> HRESULT {
            set_text(this, $off, b'w', p, $unicode)
        }
        extern "win64" fn $ga(this: u64, buf: u64, cch: i32) -> HRESULT {
            get_text(this, $off, b'a', buf, cch, $unicode)
        }
        extern "win64" fn $sa(this: u64, p: u64) -> HRESULT {
            set_text(this, $off, b'a', p, $unicode)
        }
        extern "win64" fn $gh(this: u64, out: *mut u16) -> HRESULT {
            if out.is_null() {
                return E_POINTER;
            }
            let k = guarded(|| object_at(this, $off).link.hotkey);
            // SAFETY: the program passed a pointer to a WORD.
            unsafe { out.write_unaligned(k) };
            S_OK
        }
        extern "win64" fn $sh(this: u64, k: u16) -> HRESULT {
            guarded(|| object_at(this, $off).link.hotkey = k);
            S_OK
        }
        extern "win64" fn $gs(this: u64, out: *mut i32) -> HRESULT {
            if out.is_null() {
                return E_POINTER;
            }
            let s = guarded(|| object_at(this, $off).link.show);
            // SAFETY: the program passed a pointer to an int.
            unsafe { out.write_unaligned(s as i32) };
            S_OK
        }
        extern "win64" fn $ss(this: u64, s: i32) -> HRESULT {
            guarded(|| object_at(this, $off).link.show = s as u32);
            S_OK
        }
        extern "win64" fn $gi(this: u64, buf: u64, cch: i32, index: *mut i32) -> HRESULT {
            get_icon(this, $off, buf, cch, index, $unicode)
        }
        extern "win64" fn $si(this: u64, p: u64, index: i32) -> HRESULT {
            set_icon(this, $off, p, index, $unicode)
        }
        extern "win64" fn $srp(this: u64, p: u64, _reserved: u32) -> HRESULT {
            set_text(this, $off, b'r', p, $unicode)
        }
        extern "win64" fn $res(this: u64, _hwnd: u64, _flags: u32) -> HRESULT {
            resolve(this, $off)
        }
        extern "win64" fn $sp(this: u64, p: u64) -> HRESULT {
            set_path(this, $off, p, $unicode)
        }
        static $vt: VTable<21> = VTable([
            $q as *const (),
            $ar as *const (),
            $rel as *const (),
            $gp as *const (),
            $gid as *const (),
            $sid as *const (),
            $gd as *const (),
            $sd as *const (),
            $gw as *const (),
            $sw as *const (),
            $ga as *const (),
            $sa as *const (),
            $gh as *const (),
            $sh as *const (),
            $gs as *const (),
            $ss as *const (),
            $gi as *const (),
            $si as *const (),
            $srp as *const (),
            $res as *const (),
            $sp as *const (),
        ]);
    };
}

link_methods!(
    OFF_W,
    true,
    w_query,
    w_add_ref,
    w_release,
    w_get_path,
    w_get_id_list,
    w_set_id_list,
    w_get_description,
    w_set_description,
    w_get_working_dir,
    w_set_working_dir,
    w_get_arguments,
    w_set_arguments,
    w_get_hotkey,
    w_set_hotkey,
    w_get_show,
    w_set_show,
    w_get_icon,
    w_set_icon,
    w_set_relative,
    w_resolve,
    w_set_path,
    LINK_W_VTABLE
);

link_methods!(
    OFF_A,
    false,
    a_query,
    a_add_ref,
    a_release,
    a_get_path,
    a_get_id_list,
    a_set_id_list,
    a_get_description,
    a_set_description,
    a_get_working_dir,
    a_set_working_dir,
    a_get_arguments,
    a_set_arguments,
    a_get_hotkey,
    a_set_hotkey,
    a_get_show,
    a_set_show,
    a_get_icon,
    a_set_icon,
    a_set_relative,
    a_resolve,
    a_set_path,
    LINK_A_VTABLE
);

// ---- IPersistFile ----------------------------------------------------------------------

extern "win64" fn file_query(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    query(this, OFF_FILE, iid, out)
}

extern "win64" fn file_add_ref(this: u64) -> u32 {
    add_ref(this, OFF_FILE)
}

extern "win64" fn file_release(this: u64) -> u32 {
    release(this, OFF_FILE)
}

extern "win64" fn file_class_id(_this: u64, out: *mut Guid) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: the program passed a CLSID.
    unsafe { out.write_unaligned(CLSID_SHELLLINK) };
    S_OK
}

extern "win64" fn file_is_dirty(this: u64) -> HRESULT {
    if guarded(|| object_at(this, OFF_FILE).dirty) { S_OK } else { S_FALSE }
}

extern "win64" fn file_load(this: u64, name: *const u16, _mode: u32) -> HRESULT {
    let Some(name) = wide_arg(name) else { return E_INVALIDARG };
    guarded(|| {
        let Ok(path) = files::full_path(&name) else { return E_INVALIDARG };
        let bytes = match files::read_all(&path) {
            Ok(b) => b,
            Err(e) => return (0x8007_0000 | e) as i32,
        };
        let Some(link) = decode(&bytes, &path) else { return E_FAIL };
        println!("winrun: shell link '{path}' -> '{}'", link.target);
        let o = object_at(this, OFF_FILE);
        o.link = link;
        o.file = Some(path);
        o.dirty = false;
        S_OK
    })
}

extern "win64" fn file_save(this: u64, name: *const u16, remember: i32) -> HRESULT {
    let given = wide_arg(name);
    guarded(|| {
        let o = object_at(this, OFF_FILE);
        let Some(target) = given.or_else(|| o.file.clone()) else { return E_INVALIDARG };
        let Ok(path) = files::full_path(&target) else { return E_INVALIDARG };
        let bytes = encode(&o.link);
        let result = files::open(&path, false, true, files::CREATE_ALWAYS).and_then(|(h, _)| {
            let r = files::file(h)
                .map_or(Err(crate::files::werr::INVALID_HANDLE), |f| f.write(&bytes).map(|_| ()));
            files::close(h);
            r
        });
        match result {
            Ok(()) => {
                println!("winrun: shell link saved '{path}' -> '{}'", o.link.target);
                if remember != 0 || o.file.is_none() {
                    o.file = Some(path);
                }
                o.dirty = false;
                S_OK
            }
            Err(e) => (0x8007_0000 | e) as i32,
        }
    })
}

extern "win64" fn file_save_completed(_this: u64, _name: *const u16) -> HRESULT {
    S_OK
}

extern "win64" fn file_cur_file(this: u64, out: *mut *mut u16) -> HRESULT {
    guarded(|| match object_at(this, OFF_FILE).file.clone() {
        Some(f) => give_string(&f, out),
        None => {
            if !out.is_null() {
                // SAFETY: the program passed a pointer to an LPOLESTR.
                unsafe { out.write_unaligned(core::ptr::null_mut()) };
            }
            S_FALSE
        }
    })
}

static FILE_VTABLE: VTable<9> = VTable([
    file_query as *const (),
    file_add_ref as *const (),
    file_release as *const (),
    file_class_id as *const (),
    file_is_dirty as *const (),
    file_load as *const (),
    file_save as *const (),
    file_save_completed as *const (),
    file_cur_file as *const (),
]);
