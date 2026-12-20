//! CABINET.dll: the File Decompression Interface (FDI) that installers use
//! to unpack cabinet (`.cab`) files.
//!
//! Written from Microsoft's documentation of the FDI functions and from
//! its published specification of the cabinet format ([MS-CAB]). A
//! cabinet holds folders, each a stream of data blocks compressed one way
//! (stored, or MSZIP: a `CK` signature and a DEFLATE block, RFC 1951, that
//! may refer back to the blocks before it in the folder), and files, each
//! a range of one folder's uncompressed stream.
//!
//! The program gives FDI its own functions for memory and files; winrun
//! reads the whole cabinet through them, unpacks each folder in memory
//! and writes each file through them, asking the program first through
//! its notification function. Quantum and LZX folders, and sets that span
//! several cabinets, are reported as unsupported. The block checksums are
//! not checked (a zero checksum is valid in the format anyway). x64
//! programs only for now.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use crate::threads::call_out;
use alloc::boxed::Box;
use alloc::vec::Vec;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

type Alloc = extern "win64" fn(u32) -> *mut u8;
type Free = extern "win64" fn(*mut u8);
type Open = extern "win64" fn(*const u8, i32, i32) -> isize;
type ReadWrite = extern "win64" fn(isize, *mut u8, u32) -> u32;
type Close = extern "win64" fn(isize) -> i32;
type Seek = extern "win64" fn(isize, i32, i32) -> i32;
type Notify = extern "win64" fn(i32, *mut Notification) -> isize;

/// The functions an FDI context was created with.
struct Fdi {
    _alloc: Alloc,
    _free: Free,
    open: Open,
    read: ReadWrite,
    write: ReadWrite,
    close: Close,
    seek: Seek,
    /// The program's `ERF`: error code, its C runtime error, a flag.
    erf: *mut i32,
}

/// `FDINOTIFICATION`.
#[repr(C)]
pub struct Notification {
    cb: i32,
    psz1: *const u8,
    psz2: *const u8,
    psz3: *const u8,
    pv: u64,
    hf: isize,
    date: u16,
    time: u16,
    attribs: u16,
    set_id: u16,
    i_cabinet: u16,
    i_folder: u16,
    fdie: i32,
}

// Notification types.
const CABINET_INFO: i32 = 0;
const COPY_FILE: i32 = 2;
const CLOSE_FILE_INFO: i32 = 3;

// `FDIERROR` codes.
const FDIERROR_CABINET_NOT_FOUND: i32 = 1;
const FDIERROR_NOT_A_CABINET: i32 = 2;
const FDIERROR_UNKNOWN_CABINET_VERSION: i32 = 3;
const FDIERROR_CORRUPT_CABINET: i32 = 4;
const FDIERROR_ALLOC_FAIL: i32 = 5;
const FDIERROR_BAD_COMPR_TYPE: i32 = 6;
const FDIERROR_MDI_FAIL: i32 = 7;
const FDIERROR_TARGET_FILE: i32 = 8;
const FDIERROR_USER_ABORT: i32 = 10;

const O_BINARY_RDONLY: i32 = 0x8000;
const SEEK_SET: i32 = 0;
const SEEK_END: i32 = 2;

/// The largest cabinet and folder winrun unpacks in memory.
const MAX_SIZE: usize = 256 << 20;

/// One file of a cabinet.
struct File {
    size: u32,
    offset: u32,
    folder: u16,
    date: u16,
    time: u16,
    attribs: u16,
    /// The name, NUL-terminated, as the cabinet stores it.
    name: Vec<u8>,
}

/// One folder: where its blocks start, how many there are, how they are
/// compressed.
struct Folder {
    start: u32,
    blocks: u16,
    compression: u16,
}

/// What the header of a cabinet says.
struct Cabinet {
    size: u32,
    set_id: u16,
    index: u16,
    flags: u16,
    folders: Vec<Folder>,
    files: Vec<File>,
    /// Reserved bytes in each data block's header.
    data_reserve: usize,
}

const PREV_CABINET: u16 = 1;
const NEXT_CABINET: u16 = 2;
const RESERVE_PRESENT: u16 = 4;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The NUL-terminated string at `at` (with its NUL) and the offset after it.
fn string_at(b: &[u8], at: usize) -> Option<(Vec<u8>, usize)> {
    let len = b.get(at..)?.iter().position(|&c| c == 0)?;
    Some((b[at..=at + len].to_vec(), at + len + 1))
}

/// Reads the header, folders and files of the cabinet `b`.
fn parse(b: &[u8]) -> Result<Cabinet, i32> {
    if b.get(0..4) != Some(b"MSCF") {
        return Err(FDIERROR_NOT_A_CABINET);
    }
    let bad = FDIERROR_CORRUPT_CABINET;
    let (minor, major) = (*b.get(24).ok_or(bad)?, *b.get(25).ok_or(bad)?);
    if major != 1 || minor != 3 {
        return Err(FDIERROR_UNKNOWN_CABINET_VERSION);
    }
    let size = u32_at(b, 8).ok_or(bad)?;
    let files_at = u32_at(b, 16).ok_or(bad)? as usize;
    let n_folders = u16_at(b, 26).ok_or(bad)?;
    let n_files = u16_at(b, 28).ok_or(bad)?;
    let flags = u16_at(b, 30).ok_or(bad)?;
    let set_id = u16_at(b, 32).ok_or(bad)?;
    let index = u16_at(b, 34).ok_or(bad)?;
    let mut at = 36;
    let (mut folder_reserve, mut data_reserve) = (0, 0);
    if flags & RESERVE_PRESENT != 0 {
        let header_reserve = u16_at(b, at).ok_or(bad)? as usize;
        folder_reserve = *b.get(at + 2).ok_or(bad)? as usize;
        data_reserve = *b.get(at + 3).ok_or(bad)? as usize;
        at += 4 + header_reserve;
    }
    // The names of the cabinets before and after this one in a set.
    for flag in [PREV_CABINET, NEXT_CABINET] {
        if flags & flag != 0 {
            at = string_at(b, at).ok_or(bad)?.1;
            at = string_at(b, at).ok_or(bad)?.1;
        }
    }
    let mut folders = Vec::new();
    for _ in 0..n_folders {
        folders.push(Folder {
            start: u32_at(b, at).ok_or(bad)?,
            blocks: u16_at(b, at + 4).ok_or(bad)?,
            compression: u16_at(b, at + 6).ok_or(bad)?,
        });
        at += 8 + folder_reserve;
    }
    let mut files = Vec::new();
    let mut at = files_at;
    for _ in 0..n_files {
        let (name, next) = string_at(b, at + 16).ok_or(bad)?;
        files.push(File {
            size: u32_at(b, at).ok_or(bad)?,
            offset: u32_at(b, at + 4).ok_or(bad)?,
            folder: u16_at(b, at + 8).ok_or(bad)?,
            date: u16_at(b, at + 10).ok_or(bad)?,
            time: u16_at(b, at + 12).ok_or(bad)?,
            attribs: u16_at(b, at + 14).ok_or(bad)?,
            name,
        });
        at = next;
    }
    Ok(Cabinet { size, set_id, index, flags, folders, files, data_reserve })
}

/// The uncompressed stream of folder `f` of cabinet `b`.
fn unpack(b: &[u8], cab: &Cabinet, f: &Folder) -> Result<Vec<u8>, i32> {
    let bad = FDIERROR_CORRUPT_CABINET;
    let mut out = Vec::new();
    let mut at = f.start as usize;
    for _ in 0..f.blocks {
        let packed = u16_at(b, at + 4).ok_or(bad)? as usize;
        let size = u16_at(b, at + 6).ok_or(bad)? as usize;
        let data = at + 8 + cab.data_reserve;
        let block = b.get(data..data + packed).ok_or(bad)?;
        let before = out.len();
        if before + size > MAX_SIZE {
            return Err(FDIERROR_ALLOC_FAIL);
        }
        match f.compression & 0xf {
            0 => out.extend_from_slice(block),
            1 => {
                if block.get(0..2) != Some(b"CK") {
                    return Err(bad);
                }
                // The blocks before this one are its dictionary.
                foddi_image::inflate::inflate_into(&block[2..], &mut out, before + size)
                    .map_err(|_| FDIERROR_MDI_FAIL)?;
            }
            _ => return Err(FDIERROR_BAD_COMPR_TYPE),
        }
        if out.len() != before + size {
            return Err(bad);
        }
        at = data + packed;
    }
    Ok(out)
}

fn set_error(fdi: &Fdi, code: i32) {
    if !fdi.erf.is_null() {
        // SAFETY: the program gave FDICreate its ERF (three ints), which
        // must stay valid while the context is used.
        unsafe {
            *fdi.erf = code;
            *fdi.erf.add(1) = 0;
            *fdi.erf.add(2) = TRUE;
        }
    }
}

/// Reads all of the open file `hf` through the program's functions.
fn read_all(fdi: &Fdi, hf: isize) -> Option<Vec<u8>> {
    let (seek, read) = (fdi.seek, fdi.read);
    let size = call_out(|| seek(hf, 0, SEEK_END));
    if size < 0 || size as usize > MAX_SIZE || call_out(|| seek(hf, 0, SEEK_SET)) != 0 {
        return None;
    }
    let mut b = alloc::vec![0u8; size as usize];
    let mut got = 0;
    while got < b.len() {
        let want = (b.len() - got).min(1 << 20) as u32;
        let p = b[got..].as_mut_ptr();
        let n = call_out(|| read(hf, p, want));
        if n == 0 || n == u32::MAX {
            return None;
        }
        got += n as usize;
    }
    Some(b)
}

extern "win64" fn FDICreate(
    alloc: Alloc,
    free: Free,
    open: Open,
    read: ReadWrite,
    write: ReadWrite,
    close: Close,
    seek: Seek,
    _cpu: i32,
    erf: *mut i32,
) -> u64 {
    let fdi = Fdi { _alloc: alloc, _free: free, open, read, write, close, seek, erf };
    Box::into_raw(Box::new(fdi)) as u64
}

fn context<'a>(h: u64) -> Option<&'a Fdi> {
    // SAFETY: FDICreate made `h` from a Box that lives until FDIDestroy.
    (h != 0).then(|| unsafe { &*(h as *const Fdi) })
}

extern "win64" fn FDIDestroy(h: u64) -> BOOL {
    if h == 0 {
        return FALSE;
    }
    // SAFETY: as in `context`; the program does not use `h` again.
    drop(unsafe { Box::from_raw(h as *mut Fdi) });
    TRUE
}

/// `FDIIsCabinet`: fills `FDICABINETINFO` for the open file `hf`.
extern "win64" fn FDIIsCabinet(h: u64, hf: isize, info: *mut u8) -> BOOL {
    let Some(fdi) = context(h) else { return FALSE };
    let Some(b) = read_all(fdi, hf) else {
        set_error(fdi, FDIERROR_CORRUPT_CABINET);
        return FALSE;
    };
    let cab = match parse(&b) {
        Ok(c) => c,
        Err(e) => {
            set_error(fdi, e);
            return FALSE;
        }
    };
    if !info.is_null() {
        let mut v = [0u8; 24];
        v[0..4].copy_from_slice(&cab.size.to_le_bytes());
        v[4..6].copy_from_slice(&(cab.folders.len() as u16).to_le_bytes());
        v[6..8].copy_from_slice(&(cab.files.len() as u16).to_le_bytes());
        v[8..10].copy_from_slice(&cab.set_id.to_le_bytes());
        v[10..12].copy_from_slice(&cab.index.to_le_bytes());
        v[12] = (cab.flags & RESERVE_PRESENT != 0) as u8;
        v[16] = (cab.flags & PREV_CABINET != 0) as u8;
        v[20] = (cab.flags & NEXT_CABINET != 0) as u8;
        // SAFETY: FDICABINETINFO is 24 bytes, given by the program.
        unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), info, v.len()) };
    }
    TRUE
}

/// `FDICopy`: unpacks cabinet `path` + `name`, asking `notify` about each
/// file.
extern "win64" fn FDICopy(
    h: u64,
    name: *const u8,
    path: *const u8,
    _flags: i32,
    notify: Notify,
    _decrypt: u64,
    user: u64,
) -> BOOL {
    let Some(fdi) = context(h) else { return FALSE };
    match copy(fdi, name, path, notify, user) {
        Ok(()) => TRUE,
        Err(e) => {
            set_error(fdi, e);
            FALSE
        }
    }
}

fn c_string(p: *const u8) -> Vec<u8> {
    let mut v = Vec::new();
    if !p.is_null() {
        // SAFETY: the program passes NUL-terminated strings.
        unsafe {
            let mut i = 0;
            while *p.add(i) != 0 {
                v.push(*p.add(i));
                i += 1;
            }
        }
    }
    v
}

fn copy(fdi: &Fdi, name: *const u8, path: *const u8, notify: Notify, user: u64) -> Result<(), i32> {
    let mut full = c_string(path);
    full.extend_from_slice(&c_string(name));
    full.push(0);
    let open = fdi.open;
    let hf = call_out(|| open(full.as_ptr(), O_BINARY_RDONLY, 0));
    if hf == -1 {
        return Err(FDIERROR_CABINET_NOT_FOUND);
    }
    let b = read_all(fdi, hf);
    let close = fdi.close;
    call_out(|| close(hf));
    let b = b.ok_or(FDIERROR_CORRUPT_CABINET)?;
    let cab = parse(&b)?;
    let empty = [0u8];
    let mut path_z = c_string(path);
    path_z.push(0);
    let mut n = Notification {
        cb: 0,
        psz1: empty.as_ptr(),
        psz2: empty.as_ptr(),
        psz3: path_z.as_ptr(),
        pv: user,
        hf: 0,
        date: 0,
        time: 0,
        attribs: 0,
        set_id: cab.set_id,
        i_cabinet: cab.index,
        i_folder: 0,
        fdie: 0,
    };
    if call_out(|| notify(CABINET_INFO, &mut n)) == -1 {
        return Err(FDIERROR_USER_ABORT);
    }
    let mut unpacked: Option<(u16, Vec<u8>)> = None;
    for file in &cab.files {
        // Files continued from or into another cabinet (folder indexes
        // 0xfffd-0xffff) are not supported.
        let folder = cab.folders.get(file.folder as usize).ok_or(FDIERROR_CORRUPT_CABINET)?;
        n = Notification {
            cb: file.size as i32,
            psz1: file.name.as_ptr(),
            psz2: empty.as_ptr(),
            psz3: path_z.as_ptr(),
            pv: user,
            hf: 0,
            date: file.date,
            time: file.time,
            attribs: file.attribs,
            set_id: cab.set_id,
            i_cabinet: cab.index,
            i_folder: file.folder,
            fdie: 0,
        };
        let out = call_out(|| notify(COPY_FILE, &mut n));
        if out == -1 {
            return Err(FDIERROR_USER_ABORT);
        }
        if out == 0 {
            continue;
        }
        if unpacked.as_ref().map(|u| u.0) != Some(file.folder) {
            unpacked = Some((file.folder, unpack(&b, &cab, folder)?));
        }
        let data = unpacked.as_ref().map_or(&[][..], |u| &u.1[..]);
        let (from, to) = (file.offset as usize, file.offset as usize + file.size as usize);
        let bytes = data.get(from..to).ok_or(FDIERROR_CORRUPT_CABINET)?;
        let write = fdi.write;
        let mut done = 0;
        while done < bytes.len() {
            let want = (bytes.len() - done).min(1 << 20) as u32;
            let p = bytes[done..].as_ptr() as *mut u8;
            let wrote = call_out(|| write(out, p, want));
            if wrote != want {
                return Err(FDIERROR_TARGET_FILE);
            }
            done += want as usize;
        }
        n.hf = out;
        // `cb` of the close notification: whether to run the file.
        n.cb = (file.attribs & 0x40 != 0) as i32;
        if call_out(|| notify(CLOSE_FILE_INFO, &mut n)) == 0 {
            return Err(FDIERROR_TARGET_FILE);
        }
    }
    Ok(())
}

exports! { FDICopy, FDICreate, FDIDestroy, FDIIsCabinet }
