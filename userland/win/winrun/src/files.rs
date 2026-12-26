//! Files for Windows programs: drive letters, paths, open files and
//! directory searches, over the FoddiOS vfs.
//!
//! Drive `C:` is the disk (`/disk`), drive `Z:` the system image: `Z:\boot`
//! is `/boot`. Paths are case-insensitive (the FAT server ignores case),
//! accept `/` as well as `\`, and relative paths start from the current
//! directory.

use crate::layout::FS_BUFFER;
use crate::process;
use alloc::string::String;
use alloc::vec::Vec;
use libfoddi::fs::{FileInfo, Mount};
use libfoddi::syscall::*;

/// Windows error codes used here.
pub mod werr {
    pub const FILE_NOT_FOUND: u32 = 2;
    pub const PATH_NOT_FOUND: u32 = 3;
    pub const ACCESS_DENIED: u32 = 5;
    pub const INVALID_HANDLE: u32 = 6;
    pub const NO_MORE_FILES: u32 = 18;
    pub const WRITE_PROTECT: u32 = 19;
    pub const GEN_FAILURE: u32 = 31;
    pub const FILE_EXISTS: u32 = 80;
    pub const INVALID_PARAMETER: u32 = 87;
    pub const DISK_FULL: u32 = 112;
    pub const INVALID_NAME: u32 = 123;
    pub const SHARING_VIOLATION: u32 = 32;
    pub const LOCK_VIOLATION: u32 = 33;
    pub const NOT_LOCKED: u32 = 158;
    pub const USER_MAPPED_FILE: u32 = 1224;
    pub const DIR_NOT_EMPTY: u32 = 145;
    pub const ALREADY_EXISTS: u32 = 183;
    pub const FILENAME_EXCED_RANGE: u32 = 206;
    pub const DIRECTORY: u32 = 267;
}

/// Maps a FoddiOS filesystem error to a Windows error code.
pub fn win_error(e: i64) -> u32 {
    match e {
        ENOENT => werr::FILE_NOT_FOUND,
        ENOTDIR => werr::PATH_NOT_FOUND,
        EEXIST => werr::FILE_EXISTS,
        EISDIR => werr::ACCESS_DENIED,
        EACCES | EPERM => werr::ACCESS_DENIED,
        EROFS => werr::WRITE_PROTECT,
        ENOSPC => werr::DISK_FULL,
        ENOTEMPTY => werr::DIR_NOT_EMPTY,
        ENAMETOOLONG => werr::FILENAME_EXCED_RANGE,
        EINVAL => werr::INVALID_NAME,
        EBUSY => werr::SHARING_VIOLATION,
        EAGAIN => werr::LOCK_VIOLATION,
        _ => werr::GEN_FAILURE,
    }
}

/// A path resolved to a FoddiOS mount and a path inside it ("" is the
/// mount's root).
pub struct Resolved {
    pub mount: &'static str,
    pub path: String,
}

/// Normalises a Windows path to an absolute one ("C:\dir\file").
pub fn full_path(path: &str) -> Result<String, u32> {
    let mut p: String = path.chars().map(|c| if c == '/' { '\\' } else { c }).collect();
    if let Some(rest) = p.strip_prefix("\\\\?\\") {
        p = rest.into();
    }
    let cwd = process::get().cwd.clone();
    let bytes = p.as_bytes();
    let (drive, rest) = if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        let rest = &p[2..];
        let drive = bytes[0].to_ascii_uppercase() as char;
        if rest.starts_with('\\') || !cwd.starts_with(drive) {
            (drive, String::from(rest))
        } else {
            (drive, alloc::format!("{}\\{}", &cwd[2..], rest))
        }
    } else if p.starts_with("\\\\") {
        // Network paths do not exist here.
        return Err(werr::PATH_NOT_FOUND);
    } else if p.starts_with('\\') {
        (cwd.as_bytes()[0] as char, p.clone())
    } else {
        (cwd.as_bytes()[0] as char, alloc::format!("{}\\{}", &cwd[2..], p))
    };
    let mut parts: Vec<&str> = Vec::new();
    for c in rest.split('\\') {
        match c {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            c => parts.push(c),
        }
    }
    let mut out = String::new();
    out.push(drive);
    out.push(':');
    for c in &parts {
        out.push('\\');
        out.push_str(c);
    }
    if parts.is_empty() {
        out.push('\\');
    }
    Ok(out)
}

/// Resolves a Windows path to a mount and a path in it.
pub fn resolve(path: &str) -> Result<Resolved, u32> {
    if path.is_empty() {
        return Err(werr::PATH_NOT_FOUND);
    }
    if path.contains(['<', '>', '|', '"']) {
        return Err(werr::INVALID_NAME);
    }
    let full = full_path(path)?;
    let mut parts = full[3..].split('\\').filter(|c| !c.is_empty());
    let mount = match full.as_bytes()[0] {
        b'C' => "disk",
        b'Z' => match parts.next() {
            Some(m) if m.eq_ignore_ascii_case("boot") => "boot",
            _ => return Err(werr::PATH_NOT_FOUND),
        },
        _ => return Err(werr::PATH_NOT_FOUND),
    };
    let rest: Vec<&str> = parts.collect();
    if mount == "disk" && is_private(&rest) {
        return Err(werr::ACCESS_DENIED);
    }
    Ok(Resolved { mount, path: rest.join("/") })
}

/// Whether a path on the disk is inside FoddiOS's system folder: the API key,
/// the password hashes and the panel's private key live there, so Windows
/// programs only get the registry hives (`C:\FoddiOS\Registry`), like
/// the file servers, which do not share the folder at all.
fn is_private(rest: &[&str]) -> bool {
    match rest {
        [top, ..] if top.eq_ignore_ascii_case(".snapshots") => true,
        [top, next, ..] => {
            top.eq_ignore_ascii_case("FoddiOS") && !next.eq_ignore_ascii_case("Registry")
        }
        _ => false,
    }
}

/// The Windows path of a FoddiOS path ("/disk/a/b" -> "C:\a\b").
pub fn windows_path(mount: &str, file: &str) -> String {
    let mut s = String::from(if mount == "disk" { "C:\\" } else { "Z:\\" });
    if mount != "disk" {
        s.push_str(mount);
        s.push('\\');
    }
    s.extend(file.chars().map(|c| if c == '/' { '\\' } else { c }));
    s
}

const MOUNT_BUFFER_STRIDE: u64 = 0x10_0000;

/// The connection to a mount, made at first use.
/// Lets go of every filesystem server this process used (at exit), so
/// their client slots serve other programs.
pub fn detach_all() {
    crate::named::detach();
    for (_, m) in process::get().mounts.drain(..) {
        m.detach();
    }
}

/// Whether the filesystem `name` is mounted already.
pub fn is_mounted(name: &str) -> bool {
    process::get().mounts.iter().any(|(n, _)| n == name)
}

/// Lets go of the filesystem `name` if it was the last one mounted, so its
/// server's client slot is free for others; a later `mount` connects
/// again. Only the last: each mount's buffer follows from its place in
/// the list.
pub fn unmount_last(name: &str) {
    let p = process::get();
    if p.mounts.last().is_some_and(|(n, _)| n == name)
        && let Some((_, m)) = p.mounts.pop()
    {
        m.detach();
    }
}

pub fn mount(name: &str) -> Result<&'static mut Mount, u32> {
    let p = process::get();
    if let Some(i) = p.mounts.iter().position(|(n, _)| n == name) {
        return Ok(&mut p.mounts[i].1);
    }
    let at = FS_BUFFER + p.mounts.len() as u64 * MOUNT_BUFFER_STRIDE;
    // A filesystem server serves a fixed number of clients at once
    // (`fs::MAX_CLIENTS`); when they are all taken, wait a while for one
    // to go rather than fail, as happens when many programs start at
    // the same moment.
    let mut tries = 0;
    let m = loop {
        match Mount::connect(crate::VFS, name, at) {
            Ok(m) => break m,
            Err(e) if e != ENOENT && tries < 200 => {
                tries += 1;
                libfoddi::syscall::sleep_ms(50);
            }
            Err(_) => return Err(werr::PATH_NOT_FOUND),
        }
    };
    p.mounts.push((name.into(), m));
    Ok(&mut p.mounts.last_mut().unwrap().1)
}

/// An open file.
pub struct OpenFile {
    pub mount: &'static str,
    /// The full Windows path it was opened by (handed to child processes
    /// that inherit the handle).
    pub path: String,
    pub info: FileInfo,
    pub pos: u64,
    pub can_read: bool,
    pub can_write: bool,
    pub append: bool,
    /// Removed when the handle closes (`FILE_FLAG_DELETE_ON_CLOSE`,
    /// `FileDispositionInfo`).
    pub delete_on_close: bool,
}

/// One entry found by a directory search.
pub struct FoundEntry {
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
    pub modified: u32,
    pub read_only: bool,
}

/// A directory search (`FindFirstFile`).
pub struct Search {
    pub entries: Vec<FoundEntry>,
    pub next: usize,
}

pub enum Object {
    File(OpenFile),
    Search(Search),
    /// An event, mutex, semaphore, thread or process.
    Waitable(alloc::sync::Arc<crate::sync::Waitable>),
    /// One end of a pipe.
    Pipe(crate::pipe::End),
    /// An open registry key.
    Key(crate::api::advapi32::OpenKey),
    /// A file mapping (`CreateFileMapping`).
    Mapping(alloc::sync::Arc<crate::mapping::Mapping>),
    /// One end of a named pipe instance.
    NamedPipe(alloc::boxed::Box<crate::npipe::Pipe>),
}

/// Handles of files and searches: 0x100, 0x104, ...
const HANDLE_BASE: u64 = 0x100;

pub fn insert(o: Object) -> u64 {
    let h = &mut process::get().handles;
    let i = match h.iter().position(|s| s.is_none()) {
        Some(i) => {
            h[i] = Some(o);
            i
        }
        None => {
            h.push(Some(o));
            h.len() - 1
        }
    };
    HANDLE_BASE + i as u64 * 4
}

/// Puts `o` at handle `value` when that slot is free (a handle a parent
/// passes on keeps its value, ADR-0129); false if it is taken.
pub fn insert_at(value: u64, o: Object) -> Result<(), Object> {
    let Some(i) = index(value) else { return Err(o) };
    let h = &mut process::get().handles;
    if i >= h.len() {
        if i > 0xffff {
            return Err(o);
        }
        h.resize_with(i + 1, || None);
    }
    if h[i].is_some() {
        return Err(o);
    }
    h[i] = Some(o);
    Ok(())
}

/// Takes the object out of a handle without closing it (it moves to
/// another handle).
pub fn take(handle: u64) -> Option<Object> {
    let i = index(handle)?;
    let o = process::get().handles.get_mut(i)?.take();
    if o.is_some() {
        process::get().inheritable.retain(|&h| h != handle);
        process::get().access.retain(|&(h, _)| h != handle);
    }
    o
}

/// Records the access mask a handle was given (`DuplicateHandle`).
pub fn set_access(handle: u64, mask: u32) {
    let list = &mut process::get().access;
    list.retain(|&(h, _)| h != handle);
    if get(handle).is_some() {
        list.push((handle, mask));
    }
}

/// The access mask recorded for a handle, if one was.
pub fn access(handle: u64) -> Option<u32> {
    process::get().access.iter().find(|&&(h, _)| h == handle).map(|&(_, m)| m)
}

/// Marks a handle as inherited by child processes, or not.
pub fn set_inheritable(handle: u64, on: bool) {
    let list = &mut process::get().inheritable;
    list.retain(|&h| h != handle);
    if on && get(handle).is_some() {
        list.push(handle);
    }
}

/// Whether child processes inherit the handle.
pub fn inheritable(handle: u64) -> bool {
    process::get().inheritable.contains(&handle)
}

/// Every open handle of the files table, lowest first.
pub fn open_handles() -> alloc::vec::Vec<u64> {
    let h = &process::get().handles;
    (0..h.len()).filter(|&i| h[i].is_some()).map(|i| HANDLE_BASE + i as u64 * 4).collect()
}

fn index(handle: u64) -> Option<usize> {
    let off = handle.checked_sub(HANDLE_BASE)?;
    off.is_multiple_of(4).then_some((off / 4) as usize)
}

pub fn get(handle: u64) -> Option<&'static mut Object> {
    let i = index(handle)?;
    process::get().handles.get_mut(i)?.as_mut()
}

pub fn file(handle: u64) -> Option<&'static mut OpenFile> {
    match get(handle)? {
        Object::File(f) => Some(f),
        _ => None,
    }
}

/// Closes a handle; false if it was not open.
pub fn close(handle: u64) -> bool {
    let Some(i) = index(handle) else { return false };
    let Some(slot) = process::get().handles.get_mut(i) else { return false };
    let taken = slot.take();
    if taken.is_some() {
        process::get().inheritable.retain(|&h| h != handle);
        process::get().access.retain(|&(h, _)| h != handle);
    }
    match taken {
        Some(Object::File(f)) => {
            if let Ok(m) = mount(f.mount) {
                m.close(f.info);
            }
            if f.delete_on_close {
                let _ = remove(&f.path, false);
            }
            true
        }
        Some(
            Object::Search(_)
            | Object::Waitable(_)
            | Object::Pipe(_)
            | Object::Key(_)
            | Object::Mapping(_),
        ) => true,
        Some(Object::NamedPipe(p)) => {
            // Its pending operations end (aborted) after the end is gone.
            drop(p);
            crate::aio::closed(handle);
            true
        }
        None => false,
    }
}

/// `CreateFile` dispositions.
pub const CREATE_NEW: u32 = 1;
pub const CREATE_ALWAYS: u32 = 2;
pub const OPEN_EXISTING: u32 = 3;
pub const OPEN_ALWAYS: u32 = 4;
pub const TRUNCATE_EXISTING: u32 = 5;

/// Opens or creates a file. Returns the handle and whether the file
/// already existed (for ERROR_ALREADY_EXISTS).
pub fn open(path: &str, read: bool, write: bool, disposition: u32) -> Result<(u64, bool), u32> {
    open_shared(path, read, write, disposition, None)
}

/// [`open`] that also claims the file for Windows sharing modes:
/// `share` is (what this open does, what it lets other opens do), bits
/// `fs::SHARE_READ`, `SHARE_WRITE`, `SHARE_DELETE`. The claim is made
/// before the file is truncated, as Windows checks sharing first.
/// Filesystems without sharing modes (the read-only boot image) accept
/// every open.
pub fn open_shared(
    path: &str,
    read: bool,
    write: bool,
    disposition: u32,
    share: Option<(u64, u64)>,
) -> Result<(u64, bool), u32> {
    open_shared_dir(path, read, write, disposition, share, false)
}

/// [`open_shared`], and with `dir_ok` (`FILE_FLAG_BACKUP_SEMANTICS`) an
/// existing folder opens too: a handle to ask about, flush or watch, which
/// cannot be read or written.
pub fn open_shared_dir(
    path: &str,
    read: bool,
    write: bool,
    disposition: u32,
    share: Option<(u64, u64)>,
    dir_ok: bool,
) -> Result<(u64, bool), u32> {
    let r = resolve(path)?;
    if r.path.is_empty() {
        return Err(werr::ACCESS_DENIED);
    }
    let read_only_mount = r.mount != "disk";
    let changes = write || disposition != OPEN_EXISTING && disposition != OPEN_ALWAYS;
    if read_only_mount && changes {
        return Err(werr::ACCESS_DENIED);
    }
    if changes && !may_change(path) {
        return Err(werr::ACCESS_DENIED);
    }
    let m = mount(r.mount)?;
    let existing = m.open(&r.path);
    let (mut info, existed) = match (existing, disposition) {
        (Ok(f), CREATE_NEW) => {
            m.close(f);
            return Err(werr::FILE_EXISTS);
        }
        (Ok(f), _) => (f, true),
        (Err(ENOENT), CREATE_NEW | CREATE_ALWAYS | OPEN_ALWAYS) => {
            (m.create(&r.path, false).map_err(win_error)?, false)
        }
        (Err(ENOENT), OPEN_EXISTING | TRUNCATE_EXISTING) => return Err(werr::FILE_NOT_FOUND),
        (Err(e), _) => return Err(win_error(e)),
    };
    let folder = info.is_dir && dir_ok && !write && existed;
    if info.is_dir && !folder {
        m.close(info);
        return Err(werr::ACCESS_DENIED);
    }
    if let Some((access, others)) = share.filter(|_| !folder) {
        match m.share(&info, access, others) {
            Ok(()) | Err(EINVAL) => {}
            Err(e) => {
                m.close(info);
                return Err(win_error(e));
            }
        }
    }
    if existed
        && (disposition == CREATE_ALWAYS || disposition == TRUNCATE_EXISTING)
        && let Err(e) = m.truncate(&mut info, 0)
    {
        m.close(info);
        return Err(win_error(e));
    }
    let f = OpenFile {
        mount: r.mount,
        path: full_path(path).unwrap_or_else(|_| path.into()),
        info,
        pos: 0,
        can_read: read,
        can_write: write,
        append: false,
        delete_on_close: false,
    };
    Ok((insert(Object::File(f)), existed))
}

/// Reads a whole file (a DLL or program) of at most 1 GiB, the largest
/// image the loader maps (Chromium's chrome.dll is about 350 MB).
pub fn read_all(path: &str) -> Result<Vec<u8>, u32> {
    let (handle, _) = open(path, true, false, OPEN_EXISTING)?;
    let f = file(handle).ok_or(werr::INVALID_HANDLE)?;
    if f.info.size > 1 << 30 {
        close(handle);
        return Err(crate::api::error::NOT_ENOUGH_MEMORY);
    }
    let mut data = alloc::vec![0u8; f.info.size as usize];
    let r = f.read(&mut data);
    close(handle);
    data.truncate(r?);
    Ok(data)
}

impl OpenFile {
    pub fn read(&mut self, out: &mut [u8]) -> Result<usize, u32> {
        if !self.can_read {
            return Err(werr::ACCESS_DENIED);
        }
        let m = mount(self.mount)?;
        let mut done = 0;
        while done < out.len() {
            let n = m.read(&self.info, self.pos, &mut out[done..]).map_err(win_error)?;
            if n == 0 {
                break;
            }
            done += n;
            self.pos += n as u64;
        }
        Ok(done)
    }

    pub fn write(&mut self, data: &[u8]) -> Result<usize, u32> {
        if !self.can_write {
            return Err(werr::ACCESS_DENIED);
        }
        let m = mount(self.mount)?;
        if self.append {
            // Another process may have grown the file since: the server
            // writes at the end it knows.
            m.append(&mut self.info, data).map_err(win_error)?;
            self.pos = self.info.size;
            return Ok(data.len());
        }
        // Writing past the end fills the gap with zeros first.
        while self.info.size < self.pos {
            let zeros = [0u8; 4096];
            let n = ((self.pos - self.info.size) as usize).min(zeros.len());
            let at = self.info.size;
            m.write_all(&mut self.info, at, &zeros[..n]).map_err(win_error)?;
        }
        m.write_all(&mut self.info, self.pos, data).map_err(win_error)?;
        self.pos += data.len() as u64;
        Ok(data.len())
    }

    /// Moves the position: `method` 0 from the start, 1 from the current
    /// position, 2 from the end.
    pub fn seek(&mut self, distance: i64, method: u32) -> Result<u64, u32> {
        let base = match method {
            0 => 0,
            1 => self.pos as i64,
            2 => self.info.size as i64,
            _ => return Err(werr::INVALID_PARAMETER),
        };
        let to = base.checked_add(distance).filter(|&p| p >= 0).ok_or(werr::INVALID_PARAMETER)?;
        self.pos = to as u64;
        Ok(self.pos)
    }

    /// Cuts or extends the file at the current position.
    pub fn set_end(&mut self) -> Result<(), u32> {
        if !self.can_write {
            return Err(werr::ACCESS_DENIED);
        }
        if self.pos < self.info.size {
            let m = mount(self.mount)?;
            m.truncate(&mut self.info, self.pos).map_err(win_error)
        } else {
            let pos = self.pos;
            self.write(&[])?;
            self.pos = pos;
            Ok(())
        }
    }
}

/// Facts about a path (`GetFileAttributes`): (is directory, size, FAT
/// modification time, read-only).
pub fn stat(path: &str) -> Result<(bool, u64, u32, bool), u32> {
    let r = resolve(path)?;
    let m = mount(r.mount)?;
    let f = m
        .open(&r.path)
        .map_err(|e| if e == ENOENT { werr::FILE_NOT_FOUND } else { win_error(e) })?;
    let out = (f.is_dir, f.size, f.modified, r.mount != "disk");
    m.close(f);
    Ok(out)
}

fn writable(path: &str) -> Result<Resolved, u32> {
    let r = resolve(path)?;
    if r.mount != "disk" || r.path.is_empty() || !may_change(path) {
        return Err(werr::ACCESS_DENIED);
    }
    Ok(r)
}

/// Whether this process may change the file at `path`: a process below
/// medium integrity only writes under its user's `AppData\LocalLow`, as
/// files elsewhere carry the medium label ("no write up", ADR-0131).
fn may_change(path: &str) -> bool {
    if !crate::security::below_medium() {
        return true;
    }
    let low = alloc::format!("C:\\Users\\{}\\AppData\\LocalLow", crate::env::user_name());
    let full = full_path(path).unwrap_or_default();
    let (f, l) = (full.to_ascii_lowercase(), low.to_ascii_lowercase());
    f == l || f.strip_prefix(&l).is_some_and(|rest| rest.starts_with('\\'))
}

/// A path that a program may remove or give another name: not the system
/// folder itself, whose name the checks of `is_private` go by.
fn movable(path: &str) -> Result<Resolved, u32> {
    let r = writable(path)?;
    if r.path.eq_ignore_ascii_case("FoddiOS") {
        return Err(werr::ACCESS_DENIED);
    }
    Ok(r)
}

pub fn create_dir(path: &str) -> Result<(), u32> {
    let r = writable(path)?;
    let m = mount(r.mount)?;
    let f = m
        .create(&r.path, true)
        .map_err(|e| if e == EEXIST { werr::ALREADY_EXISTS } else { win_error(e) })?;
    m.close(f);
    Ok(())
}

/// Removes a file (`dir` false) or an empty directory (`dir` true).
pub fn remove(path: &str, dir: bool) -> Result<(), u32> {
    let (is_dir, ..) = stat(path)?;
    if is_dir != dir {
        return Err(if dir { werr::DIRECTORY } else { werr::ACCESS_DENIED });
    }
    let r = movable(path)?;
    mount(r.mount)?.remove(&r.path).map_err(win_error)
}

pub fn rename(from: &str, to: &str, replace: bool) -> Result<(), u32> {
    let (a, b) = (movable(from)?, movable(to)?);
    let m = mount(a.mount)?;
    if let Ok(f) = m.open(&b.path) {
        let is_dir = f.is_dir;
        m.close(f);
        if !replace || is_dir {
            return Err(werr::ALREADY_EXISTS);
        }
        m.remove(&b.path).map_err(win_error)?;
    }
    m.rename(&a.path, &b.path).map_err(win_error)
}

/// Whether `name` matches a pattern with `*` and `?` (any case).
pub fn wildcard(pattern: &[u8], name: &[u8]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some((b'*', rest)) => (0..=name.len()).any(|i| wildcard(rest, &name[i..])),
        Some((b'?', rest)) => !name.is_empty() && wildcard(rest, &name[1..]),
        Some((&c, rest)) => {
            name.first().is_some_and(|n| n.eq_ignore_ascii_case(&c)) && wildcard(rest, &name[1..])
        }
    }
}

/// Starts a directory search for a pattern such as `C:\dir\*.txt`.
pub fn find_first(pattern: &str) -> Result<u64, u32> {
    let full = full_path(pattern)?;
    let (dir, mask) = full.rsplit_once('\\').ok_or(werr::PATH_NOT_FOUND)?;
    let dir = if dir.len() == 2 { alloc::format!("{dir}\\") } else { dir.into() };
    // "*.*" matches every name, with or without a dot.
    let mask = if mask == "*.*" { "*" } else { mask };
    let entries = list(&dir, mask)?;
    if entries.is_empty() {
        return Err(werr::FILE_NOT_FOUND);
    }
    Ok(insert(Object::Search(Search { entries, next: 0 })))
}

/// The entries of folder `dir` (a full Windows path) whose names match
/// `mask` (`*` and `?` wildcards).
pub fn list(dir: &str, mask: &str) -> Result<Vec<FoundEntry>, u32> {
    let r = resolve(dir)?;
    let m = mount(r.mount)?;
    let d = m
        .open(&r.path)
        .map_err(|e| if e == ENOENT { werr::PATH_NOT_FOUND } else { win_error(e) })?;
    if !d.is_dir {
        m.close(d);
        return Err(werr::PATH_NOT_FOUND);
    }
    let mut entries = Vec::new();
    let mut i = 0;
    while let Ok(Some(e)) = m.read_dir(&d, i) {
        i += 1;
        let hidden = r.mount == "disk" && is_private(&[r.path.as_str(), e.name()]);
        if !hidden && wildcard(mask.as_bytes(), e.name().as_bytes()) {
            entries.push(FoundEntry {
                name: e.name().into(),
                size: e.size,
                is_dir: e.is_dir,
                modified: e.modified,
                read_only: r.mount != "disk",
            });
        }
    }
    m.close(d);
    Ok(entries)
}

/// A FAT date and time (date in the high 16 bits) as a Windows FILETIME
/// (100 ns units since 1601); FAT times are local, taken as UTC here.
pub fn filetime(fat: u32) -> u64 {
    if fat == 0 {
        return 0;
    }
    let (date, time) = (fat >> 16, fat & 0xffff);
    let (y, m, d) = (1980 + (date >> 9) as i64, ((date >> 5) & 15) as i64, (date & 31) as i64);
    let (h, min, s) = ((time >> 11) as i64, ((time >> 5) & 63) as i64, ((time & 31) * 2) as i64);
    // Days from 1970-01-01 (the civil-from-days algorithm, inverted).
    let (y2, m2) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * m2 + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + h * 3600 + min * 60 + s;
    (secs.max(0) as u64) * 10_000_000 + 116_444_736_000_000_000
}

/// Windows attributes of an entry.
pub fn attributes(is_dir: bool, read_only: bool) -> u32 {
    let mut a = if is_dir { 0x10 } else { 0x20 }; // DIRECTORY or ARCHIVE
    if read_only {
        a |= 0x1;
    }
    a
}
