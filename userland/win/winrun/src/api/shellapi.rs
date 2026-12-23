//! SHELL32's file functions, from Microsoft's public documentation:
//! `ShellExecute(Ex)` and `FindExecutable`, `SHFileOperation`,
//! `SHGetFileInfo`, item ID lists (`SHGetPathFromIDList`,
//! `SHParseDisplayName`, `ILFree`), `SHBrowseForFolder`, and dropped
//! files (`DragQueryFile`, `DragQueryPoint`, `DragFinish`,
//! `DragAcceptFiles`).
//!
//! Programs start other programs through winrun; documents and folders
//! open in FoddiOS's own apps, through the shell (`SHELL_OPEN_PATH`),
//! which winrun reaches when the desktop started it. An item ID list is
//! one item holding a full Windows path, so the lists winrun gives out
//! name file-system objects only.
#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use crate::controls::{self, IDCANCEL, IDOK};
use crate::files::{self, werr};
use crate::layout::SHELL_BUFFER;
use crate::process::{self, set_last_error};
use crate::user::{self, wm};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use foddi_gfx::Rect;
use foddi_locale::{Lang, tr};
use libfoddi::println;

exports! {
    DragAcceptFiles, DragFinish, DragQueryFileA, DragQueryFileW, DragQueryPoint,
    FindExecutableA, FindExecutableW, ILClone, ILFree, SHBrowseForFolderA, SHBrowseForFolderW,
    SHFileOperationA, SHFileOperationW, SHGetFileInfoA, SHGetFileInfoW, SHGetPathFromIDListA,
    SHGetPathFromIDListEx, SHGetPathFromIDListW, SHParseDisplayName, ShellExecuteA,
    ShellExecuteExA, ShellExecuteExW, ShellExecuteW,
}

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

// ShellExecute's answers above 32 mean success; these are its errors.
const SE_ERR_FNF: u64 = 2;
const SE_ERR_PNF: u64 = 3;
const SE_ERR_ACCESSDENIED: u64 = 5;
const SE_ERR_OOM: u64 = 8;
const SE_ERR_NOASSOC: u64 = 31;
/// Success: any value above 32 (Windows gives 42 too).
const SE_OK: u64 = 42;

const SEE_MASK_NOCLOSEPROCESS: u32 = 0x40;
const ERROR_NO_ASSOCIATION: u32 = 1155;

fn lang() -> Lang {
    Lang::from_index(libfoddi::start_args()[1] & 0xff)
}

fn program() -> String {
    process::get().name.clone()
}

fn text(p: u64, unicode: bool) -> Option<String> {
    (p != 0).then(|| user::read_text(p, unicode)).filter(|s| !s.is_empty())
}

fn rd32(p: u64, off: u64) -> u32 {
    // SAFETY: a structure of the program, large enough for the field.
    unsafe { ((p + off) as *const u32).read_unaligned() }
}

fn rd64(p: u64, off: u64) -> u64 {
    // SAFETY: as for `rd32`.
    unsafe { ((p + off) as *const u64).read_unaligned() }
}

fn wr32(p: u64, off: u64, v: u32) {
    // SAFETY: a structure of the program, large enough for the field.
    unsafe { ((p + off) as *mut u32).write_unaligned(v) }
}

fn wr64(p: u64, off: u64, v: u64) {
    // SAFETY: as for `wr32`.
    unsafe { ((p + off) as *mut u64).write_unaligned(v) }
}

fn is_dir(path: &str) -> bool {
    matches!(files::stat(path), Ok((true, ..)))
}

fn extension(path: &str) -> String {
    let name = &path[path.rfind('\\').map_or(0, |i| i + 1)..];
    name.rfind('.').map_or(String::new(), |i| name[i + 1..].to_ascii_lowercase())
}

/// Extensions winrun runs as programs.
fn runnable(path: &str) -> bool {
    matches!(extension(path).as_str(), "exe" | "com")
}

// ---- ShellExecute ----------------------------------------------------------------------

/// What `ShellExecute` did: a process handle (when one was asked for and
/// a program started), or a ShellExecute error code.
enum Opened {
    Program(u64),
    Shell,
}

/// The FoddiOS path of a Windows one ("C:\a\b" -> "/disk/a/b").
fn foddi_path(path: &str) -> Option<String> {
    let r = files::resolve(path).ok()?;
    Some(if r.path.is_empty() {
        format!("/{}", r.mount)
    } else {
        format!("/{}/{}", r.mount, r.path)
    })
}

/// Asks the shell to open a document or folder in a FoddiOS app.
fn open_with_shell(path: &str) -> Result<(), u64> {
    let start = libfoddi::start_args();
    if start[2] != 1 || start[3] & crate::SHELL_FLAG == 0 {
        println!("winrun: {} cannot open '{path}': not started from the desktop", program());
        return Err(SE_ERR_NOASSOC);
    }
    let foddi = foddi_path(path).ok_or(SE_ERR_PNF)?;
    let result = crate::threads::call_out(|| {
        let r = libfoddi::shell::open_path(crate::SHELL, &foddi, SHELL_BUFFER);
        libfoddi::syscall::mem_unmap(SHELL_BUFFER);
        r
    });
    match result {
        Ok(()) => {
            println!("winrun: {} opened '{path}' with Files", program());
            Ok(())
        }
        Err(e) => {
            println!("winrun: {} cannot open '{path}': error {e}", program());
            Err(SE_ERR_NOASSOC)
        }
    }
}

/// The shared part of `ShellExecute(Ex)`: opens `file` with `verb`.
fn shell_execute(
    verb: Option<&str>,
    file: &str,
    params: Option<&str>,
    dir: Option<&str>,
    show: i32,
    want_process: bool,
) -> Result<Opened, u64> {
    let verb = verb.unwrap_or("open").to_ascii_lowercase();
    // URLs and other protocols have no handler yet.
    if file.contains("://") || file.starts_with("mailto:") {
        println!("winrun: {} ShellExecute '{file}': no handler for the protocol", program());
        return Err(SE_ERR_NOASSOC);
    }
    let base = dir.map(String::from).unwrap_or_else(|| process::get().cwd.clone());
    let joined = if file.contains(':') || file.starts_with('\\') {
        String::from(file)
    } else {
        format!("{}\\{file}", base.trim_end_matches('\\'))
    };
    let mut path = files::full_path(&joined).map_err(|_| SE_ERR_PNF)?;
    // A program may be named without ".exe".
    if files::stat(&path).is_err() && extension(&path).is_empty() {
        path.push_str(".exe");
    }
    match files::stat(&path) {
        Ok(_) => {}
        Err(werr::ACCESS_DENIED) => return Err(SE_ERR_ACCESSDENIED),
        Err(werr::PATH_NOT_FOUND) => return Err(SE_ERR_PNF),
        Err(_) => return Err(SE_ERR_FNF),
    }
    let folder = is_dir(&path);
    match verb.as_str() {
        "open" | "runas" | "edit" | "explore" | "opendir" => {}
        _ => {
            println!("winrun: {} ShellExecute '{path}': no verb '{verb}'", program());
            return Err(SE_ERR_NOASSOC);
        }
    }
    if !folder && runnable(&path) {
        let line = match params {
            Some(p) => format!("\"{path}\" {p}"),
            None => format!("\"{path}\""),
        };
        let mut info = super::procapi::ProcessInformation::default();
        // STARTUPINFO with STARTF_USESHOWWINDOW and the show command.
        let mut startup = [0u8; 104];
        startup[..4].copy_from_slice(&104u32.to_le_bytes());
        startup[60..64].copy_from_slice(&1u32.to_le_bytes());
        startup[64..66].copy_from_slice(&(show as u16).to_le_bytes());
        let ok = super::procapi::create_process(
            Some(path.clone()),
            Some(line),
            dir.map(String::from),
            FALSE,
            0,
            None,
            startup.as_ptr(),
            crate::process::Startup::default(),
            &mut info,
        );
        if ok == FALSE {
            return Err(SE_ERR_OOM);
        }
        files::close(info.thread);
        println!("winrun: {} ShellExecute started '{path}'", program());
        if want_process {
            return Ok(Opened::Program(info.process));
        }
        files::close(info.process);
        return Ok(Opened::Program(0));
    }
    open_with_shell(&path).map(|()| Opened::Shell)
}

fn execute(verb: u64, file: u64, params: u64, dir: u64, show: i32, unicode: bool) -> u64 {
    let Some(file) = text(file, unicode) else { return SE_ERR_FNF };
    let (verb, params, dir) = (text(verb, unicode), text(params, unicode), text(dir, unicode));
    match shell_execute(verb.as_deref(), &file, params.as_deref(), dir.as_deref(), show, false) {
        Ok(_) => SE_OK,
        Err(e) => {
            set_last_error(if e == SE_ERR_NOASSOC { ERROR_NO_ASSOCIATION } else { e as u32 });
            e
        }
    }
}

extern "win64" fn ShellExecuteW(
    _hwnd: u64,
    verb: u64,
    file: u64,
    params: u64,
    dir: u64,
    show: i32,
) -> u64 {
    execute(verb, file, params, dir, show, true)
}

extern "win64" fn ShellExecuteA(
    _hwnd: u64,
    verb: u64,
    file: u64,
    params: u64,
    dir: u64,
    show: i32,
) -> u64 {
    execute(verb, file, params, dir, show, false)
}

/// `SHELLEXECUTEINFO`: cbSize, fMask (4), hwnd (8), lpVerb (16), lpFile
/// (24), lpParameters (32), lpDirectory (40), nShow (48), hInstApp (56),
/// ..., hProcess (104); the same for A and W.
fn execute_ex(p: u64, unicode: bool) -> BOOL {
    if p == 0 || rd32(p, 0) < 112 {
        set_last_error(werr::INVALID_PARAMETER);
        return FALSE;
    }
    let mask = rd32(p, 4);
    let s = |off| text(rd64(p, off), unicode);
    let Some(file) = s(24) else {
        set_last_error(werr::FILE_NOT_FOUND);
        wr64(p, 56, SE_ERR_FNF);
        return FALSE;
    };
    let want = mask & SEE_MASK_NOCLOSEPROCESS != 0;
    let show = rd32(p, 48) as i32;
    let (verb, params, dir) = (s(16), s(32), s(40));
    wr64(p, 104, 0);
    match shell_execute(verb.as_deref(), &file, params.as_deref(), dir.as_deref(), show, want) {
        Ok(opened) => {
            wr64(p, 56, SE_OK);
            if let Opened::Program(h) = opened
                && want
            {
                wr64(p, 104, h);
            }
            TRUE
        }
        Err(e) => {
            wr64(p, 56, e);
            set_last_error(if e == SE_ERR_NOASSOC { ERROR_NO_ASSOCIATION } else { e as u32 });
            FALSE
        }
    }
}

extern "win64" fn ShellExecuteExW(p: u64) -> BOOL {
    execute_ex(p, true)
}

extern "win64" fn ShellExecuteExA(p: u64) -> BOOL {
    execute_ex(p, false)
}

/// `FindExecutable`: a program is its own executable; documents open in
/// FoddiOS apps, which are not Windows programs, so they have none.
fn find_executable(file: u64, dir: u64, out: u64, unicode: bool) -> u64 {
    let Some(file) = text(file, unicode) else { return SE_ERR_FNF };
    let base = text(dir, unicode).unwrap_or_else(|| process::get().cwd.clone());
    let joined = if file.contains(':') || file.starts_with('\\') {
        file
    } else {
        format!("{}\\{file}", base.trim_end_matches('\\'))
    };
    let Ok(path) = files::full_path(&joined) else { return SE_ERR_PNF };
    if files::stat(&path).is_err() {
        return SE_ERR_FNF;
    }
    if out != 0 {
        user::write_text("", out, 1, unicode);
    }
    if !runnable(&path) {
        return SE_ERR_NOASSOC;
    }
    if out != 0 {
        user::write_text(&path, out, 260, unicode);
    }
    SE_OK
}

extern "win64" fn FindExecutableW(file: u64, dir: u64, out: u64) -> u64 {
    find_executable(file, dir, out, true)
}

extern "win64" fn FindExecutableA(file: u64, dir: u64, out: u64) -> u64 {
    find_executable(file, dir, out, false)
}

// ---- SHFileOperation -------------------------------------------------------------------

const FO_MOVE: u32 = 1;
const FO_COPY: u32 = 2;
const FO_DELETE: u32 = 3;
const FO_RENAME: u32 = 4;
const FOF_MULTIDESTFILES: u16 = 0x1;
const FOF_RENAMEONCOLLISION: u16 = 0x8;
const FOF_NOCONFIRMATION: u16 = 0x10;
const FOF_FILESONLY: u16 = 0x80;
/// The documented "the source does not exist" answer.
const DE_INVALIDFILES: u32 = 0x7c;
/// Source and destination are the same file.
const DE_SAMEFILE: u32 = 0x71;
/// A folder into itself.
const DE_DESTSUBTREE: u32 = 0x76;

/// A list of NUL-terminated paths ending with an empty one.
fn read_multi(p: u64, unicode: bool) -> Vec<String> {
    let mut out = Vec::new();
    if p == 0 {
        return out;
    }
    let mut at = p;
    loop {
        let s = user::read_text(at, unicode);
        if s.is_empty() {
            return out;
        }
        at += user::encode(&s, unicode).len() as u64;
        out.push(s);
    }
}

fn name_of(path: &str) -> &str {
    &path[path.rfind('\\').map_or(0, |i| i + 1)..]
}

fn parent_of(path: &str) -> String {
    match path.rfind('\\') {
        Some(2) => String::from(&path[..3]),
        Some(i) => String::from(&path[..i]),
        None => String::from(path),
    }
}

fn join(folder: &str, name: &str) -> String {
    format!("{}\\{name}", folder.trim_end_matches('\\'))
}

/// The sources a pattern names: itself, or the matches of a wildcard in
/// its last part.
fn expand(source: &str, files_only: bool) -> Result<Vec<String>, u32> {
    let full = files::full_path(source).map_err(|_| DE_INVALIDFILES)?;
    let name = name_of(&full);
    if !name.contains(['*', '?']) {
        return files::stat(&full).map(|_| alloc::vec![full.clone()]).map_err(|_| DE_INVALIDFILES);
    }
    let folder = parent_of(&full);
    let found = files::list(&folder, name).map_err(|_| DE_INVALIDFILES)?;
    Ok(found
        .into_iter()
        .filter(|e| e.name != "." && e.name != ".." && !(files_only && e.is_dir))
        .map(|e| join(&folder, &e.name))
        .collect())
}

/// "name - Copy.ext", then "name - Copy (2).ext" and so on, in the
/// program's language.
fn free_name(target: &str) -> String {
    let folder = parent_of(target);
    let name = name_of(target);
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    let copy = tr(lang(), "winrun.copy_word");
    for n in 1.. {
        let candidate = if n == 1 {
            join(&folder, &format!("{stem} - {copy}{ext}"))
        } else {
            join(&folder, &format!("{stem} - {copy} ({n}){ext}"))
        };
        if files::stat(&candidate).is_err() {
            return candidate;
        }
    }
    unreachable!()
}

/// Copies a file or a whole folder.
fn copy_tree(from: &str, to: &str) -> Result<(), u32> {
    if !is_dir(from) {
        return super::fileapi::copy(from.into(), to.into(), false);
    }
    if !is_dir(to) {
        files::create_dir(to)?;
    }
    for e in files::list(from, "*")? {
        if e.name == "." || e.name == ".." {
            continue;
        }
        copy_tree(&join(from, &e.name), &join(to, &e.name))?;
    }
    Ok(())
}

/// Removes a file or a whole folder.
fn remove_tree(path: &str) -> Result<(), u32> {
    if !is_dir(path) {
        return files::remove(path, false);
    }
    for e in files::list(path, "*")? {
        if e.name == "." || e.name == ".." {
            continue;
        }
        remove_tree(&join(path, &e.name))?;
    }
    files::remove(path, true)
}

fn inside(path: &str, folder: &str) -> bool {
    let (p, f) = (path.to_ascii_lowercase(), folder.to_ascii_lowercase());
    p == f || p.starts_with(&format!("{}\\", f.trim_end_matches('\\')))
}

/// One copy or move of `from` to `to` (a folder to go into, or the new
/// name).
fn transfer(from: &str, dest: &str, func: u32, flags: u16) -> Result<(), u32> {
    let mut to = if is_dir(dest) && !from.eq_ignore_ascii_case(dest) {
        join(dest, name_of(from))
    } else {
        String::from(dest)
    };
    if from.eq_ignore_ascii_case(&to) {
        if func == FO_COPY && flags & FOF_RENAMEONCOLLISION != 0 {
            to = free_name(&to);
        } else {
            return Err(DE_SAMEFILE);
        }
    } else if files::stat(&to).is_ok() && flags & FOF_RENAMEONCOLLISION != 0 {
        to = free_name(&to);
    }
    if is_dir(from) && inside(&to, from) {
        return Err(DE_DESTSUBTREE);
    }
    match func {
        FO_COPY => copy_tree(from, &to),
        _ => {
            // A move within a volume is a rename; otherwise copy, then remove.
            let same_volume = from.as_bytes().first() == to.as_bytes().first();
            if same_volume && files::rename(from, &to, true).is_ok() {
                return Ok(());
            }
            copy_tree(from, &to)?;
            remove_tree(from)
        }
    }
}

/// Asks before deleting; without a display the answer is no.
fn confirm_delete(owner: u64) -> bool {
    if !crate::user::has_display() {
        return false;
    }
    let text = tr(lang(), "winrun.confirm_delete");
    let caption = tr(lang(), "winrun.confirm_delete_title");
    // MB_YESNO | MB_ICONWARNING; IDYES is 6.
    super::user32::message_box(owner, text, caption, 0x4 | 0x30) == 6
}

const ERROR_CANCELLED: u32 = 1223;

/// `SHFILEOPSTRUCT`: hwnd, wFunc (8), pFrom (16), pTo (24), fFlags (32),
/// fAnyOperationsAborted (36), hNameMappings (40), lpszProgressTitle
/// (48). Shows no progress. A delete asks first unless the program sets
/// `FOF_NOCONFIRMATION`, and is refused without a display, where nobody
/// can answer. There is no Recycle Bin: `FOF_ALLOWUNDO` deletes for good.
fn file_operation(p: u64, unicode: bool) -> i32 {
    if p == 0 {
        return werr::INVALID_PARAMETER as i32;
    }
    let func = rd32(p, 8);
    // SAFETY: inside the program's SHFILEOPSTRUCT.
    let flags = unsafe { ((p + 32) as *const u16).read_unaligned() };
    let sources = read_multi(rd64(p, 16), unicode);
    let targets = read_multi(rd64(p, 24), unicode);
    wr32(p, 36, 0);
    if func == FO_DELETE && flags & FOF_NOCONFIRMATION == 0 && !confirm_delete(rd64(p, 0)) {
        wr32(p, 36, 1);
        println!("winrun: {} file operation delete: not confirmed", program());
        return ERROR_CANCELLED as i32;
    }
    let files_only = flags & FOF_FILESONLY != 0;
    let mut done = 0usize;
    let result = (|| -> Result<(), u32> {
        if sources.is_empty() {
            return Err(DE_INVALIDFILES);
        }
        let mut list = Vec::new();
        for s in &sources {
            list.extend(expand(s, files_only)?);
        }
        for (i, from) in list.iter().enumerate() {
            match func {
                FO_DELETE => remove_tree(from)?,
                FO_COPY | FO_MOVE | FO_RENAME => {
                    let dest = if flags & FOF_MULTIDESTFILES != 0 {
                        targets.get(i).or(targets.first())
                    } else {
                        targets.first()
                    };
                    let Some(dest) = dest else { return Err(werr::INVALID_PARAMETER) };
                    let base = parent_of(from);
                    let dest = if func == FO_RENAME && !dest.contains('\\') {
                        join(&base, dest)
                    } else {
                        files::full_path(dest).map_err(|_| werr::PATH_NOT_FOUND)?
                    };
                    if func == FO_RENAME {
                        files::rename(from, &dest, false)?;
                    } else {
                        // A missing destination folder is made when several
                        // sources go into it.
                        if list.len() > 1 && flags & FOF_MULTIDESTFILES == 0 && !is_dir(&dest) {
                            files::create_dir(&dest)?;
                        }
                        transfer(from, &dest, func, flags)?;
                    }
                }
                _ => return Err(werr::INVALID_PARAMETER),
            }
            done += 1;
        }
        Ok(())
    })();
    let what = match func {
        FO_MOVE => "move",
        FO_COPY => "copy",
        FO_DELETE => "delete",
        _ => "rename",
    };
    match result {
        Ok(()) => {
            println!("winrun: {} file operation {what}: {done} item(s)", program());
            0
        }
        Err(e) => {
            println!("winrun: {} file operation {what}: error {e:#x}", program());
            wr32(p, 36, (done > 0) as u32);
            e as i32
        }
    }
}

extern "win64" fn SHFileOperationW(p: u64) -> i32 {
    file_operation(p, true)
}

extern "win64" fn SHFileOperationA(p: u64) -> i32 {
    file_operation(p, false)
}

// ---- Item ID lists ----------------------------------------------------------------------

/// The mark at the start of the one item of winrun's lists.
const PIDL_MARK: [u8; 4] = *b"FDPL";

/// A list of one item, `cb` (2 bytes) + mark + the UTF-16 path and its
/// NUL, then the terminating empty item; in task memory.
pub fn make_pidl(path: &str) -> u64 {
    let units: Vec<u16> = path.encode_utf16().chain(core::iter::once(0)).collect();
    let cb = 2 + 4 + units.len() * 2;
    let p = super::ole32::CoTaskMemAlloc(cb + 2);
    if p.is_null() {
        return 0;
    }
    // SAFETY: the block was just allocated with `cb + 2` bytes.
    unsafe {
        (p as *mut u16).write_unaligned(cb as u16);
        core::ptr::copy_nonoverlapping(PIDL_MARK.as_ptr(), p.add(2), 4);
        core::ptr::copy_nonoverlapping(units.as_ptr() as *const u8, p.add(6), units.len() * 2);
        (p.add(cb) as *mut u16).write_unaligned(0);
    }
    p as u64
}

/// The path of one of winrun's lists.
pub fn pidl_path(pidl: u64) -> Option<String> {
    if pidl == 0 {
        return None;
    }
    // SAFETY: an ITEMIDLIST: a size, then that many bytes.
    unsafe {
        let cb = (pidl as *const u16).read_unaligned() as usize;
        if cb < 8 || core::slice::from_raw_parts((pidl + 2) as *const u8, 4) != PIDL_MARK {
            return None;
        }
        Some(user::read_text(pidl + 6, true))
    }
}

fn pidl_size(pidl: u64) -> usize {
    let mut at = pidl;
    loop {
        // SAFETY: the items of an ITEMIDLIST, each starting with its size.
        let cb = unsafe { (at as *const u16).read_unaligned() } as u64;
        if cb == 0 {
            return (at - pidl + 2) as usize;
        }
        at += cb;
    }
}

extern "win64" fn ILFree(pidl: u64) {
    super::ole32::CoTaskMemFree(pidl as *mut u8);
}

extern "win64" fn ILClone(pidl: u64) -> u64 {
    if pidl == 0 {
        return 0;
    }
    let n = pidl_size(pidl);
    let p = super::ole32::CoTaskMemAlloc(n);
    if !p.is_null() {
        // SAFETY: both blocks hold `n` bytes.
        unsafe { core::ptr::copy_nonoverlapping(pidl as *const u8, p, n) };
    }
    p as u64
}

fn path_from_pidl(pidl: u64, buf: u64, cap: usize, unicode: bool) -> BOOL {
    if buf == 0 {
        return FALSE;
    }
    match pidl_path(pidl) {
        Some(p) if user::text_len(&p, unicode) < cap => {
            user::write_text(&p, buf, cap, unicode);
            TRUE
        }
        _ => {
            user::write_text("", buf, cap.max(1), unicode);
            FALSE
        }
    }
}

extern "win64" fn SHGetPathFromIDListW(pidl: u64, buf: u64) -> BOOL {
    path_from_pidl(pidl, buf, 260, true)
}

extern "win64" fn SHGetPathFromIDListA(pidl: u64, buf: u64) -> BOOL {
    path_from_pidl(pidl, buf, 260, false)
}

extern "win64" fn SHGetPathFromIDListEx(pidl: u64, buf: u64, cap: u32, _flags: u32) -> BOOL {
    path_from_pidl(pidl, buf, cap as usize, true)
}

/// `SHParseDisplayName`: a list for an existing file or folder.
extern "win64" fn SHParseDisplayName(
    name: u64,
    _bc: u64,
    out: *mut u64,
    _want: u32,
    got: *mut u32,
) -> i32 {
    if out.is_null() {
        return 0x8007_0057_u32 as i32; // E_INVALIDARG
    }
    // SAFETY: the program passed a pointer to a PIDLIST_ABSOLUTE.
    unsafe { out.write_unaligned(0) };
    if !got.is_null() {
        // SAFETY: and to a SFGAOF.
        unsafe { got.write_unaligned(0) };
    }
    let Some(name) = text(name, true) else { return 0x8007_0057_u32 as i32 };
    let Ok(path) = files::full_path(&name) else { return 0x8007_0003_u32 as i32 };
    if files::stat(&path).is_err() {
        return 0x8007_0002_u32 as i32; // HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)
    }
    let p = make_pidl(&path);
    // SAFETY: as above.
    unsafe { out.write_unaligned(p) };
    if p == 0 { 0x8007_000e_u32 as i32 } else { 0 }
}

// ---- SHGetFileInfo ---------------------------------------------------------------------

const SHGFI_LARGEICON: u32 = 0x0;
const SHGFI_SMALLICON: u32 = 0x1;
const SHGFI_PIDL: u32 = 0x8;
const SHGFI_USEFILEATTRIBUTES: u32 = 0x10;
const SHGFI_ICON: u32 = 0x100;
const SHGFI_DISPLAYNAME: u32 = 0x200;
const SHGFI_TYPENAME: u32 = 0x400;
const SHGFI_ATTRIBUTES: u32 = 0x800;
const SHGFI_EXETYPE: u32 = 0x2000;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const SFGAO_FOLDER: u32 = 0x2000_0000;
const SFGAO_FILESYSTEM: u32 = 0x4000_0000;
const SFGAO_STREAM: u32 = 0x0040_0000;
const SFGAO_CANCOPY: u32 = 0x1;
const SFGAO_CANMOVE: u32 = 0x2;
const SFGAO_CANRENAME: u32 = 0x10;
const SFGAO_CANDELETE: u32 = 0x20;

/// The type name Explorer shows for a file, in the program's language.
fn type_name(path: &str, folder: bool) -> String {
    let lang = lang();
    if folder {
        return tr(lang, "winrun.type_folder").into();
    }
    match extension(path).as_str() {
        "exe" | "com" => tr(lang, "winrun.type_app").into(),
        "txt" => tr(lang, "winrun.type_text").into(),
        "" => tr(lang, "winrun.type_plain").into(),
        e => tr(lang, "winrun.type_file").replace("{}", &e.to_ascii_uppercase()),
    }
}

/// A 32x32 (or 16x16) picture of a folder or a page, drawn here: FoddiOS
/// has no icon theme for Windows programs.
fn file_icon(folder: bool, size: i32) -> u64 {
    let mut px = alloc::vec![0u32; (size * size) as usize];
    let s = |v: i32| v * size / 32;
    for y in 0..size {
        for x in 0..size {
            let c = if folder {
                let tab = y >= s(6) && y < s(10) && x >= s(2) && x < s(14);
                let body = y >= s(9) && y < s(27) && x >= s(2) && x < s(30);
                if body {
                    if y == s(9) || y == s(27) - 1 || x == s(2) || x == s(30) - 1 {
                        0xffc9_8a00
                    } else {
                        0xfff5_c542
                    }
                } else if tab {
                    0xffe8_b02a
                } else {
                    0
                }
            } else {
                let page = x >= s(7) && x < s(25) && y >= s(3) && y < s(29);
                let fold = x >= s(19) && y < s(9) && x - s(19) > y - s(3);
                if !page || fold {
                    0
                } else if x == s(7) || x == s(25) - 1 || y == s(3) || y == s(29) - 1 {
                    0xff80_8080
                } else if (y - s(12)) % s(4).max(2) == 0 && y > s(10) && x > s(9) && x < s(22) {
                    0xffa0_a0a0
                } else {
                    0xffff_ffff
                }
            };
            px[(y * size + x) as usize] = c;
        }
    }
    crate::icons::from_pixels(size, size, px)
}

/// `SHGFI_EXETYPE`: "PE" with the subsystem version for programs with
/// windows, "PE" alone for console ones, 0 for anything else.
fn exe_type(path: &str) -> u64 {
    let Ok(b) = files::read_all(path) else { return 0 };
    let at = |o: usize| b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]));
    if b.len() < 64 || &b[..2] != b"MZ" {
        return 0;
    }
    let pe = at(0x3c).unwrap_or(0) as usize;
    if b.get(pe..pe + 4) != Some(b"PE\0\0") {
        return 0;
    }
    let opt = pe + 24;
    let word = |o: usize| b.get(o..o + 2).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]));
    let subsystem = word(opt + 68);
    let (major, minor) = (word(opt + 48), word(opt + 50));
    let pe_word = 0x4550u64;
    if subsystem == 2 { pe_word | ((major as u64) << 24 | (minor as u64) << 16) } else { pe_word }
}

/// `SHFILEINFO`: hIcon, iIcon (8), dwAttributes (12), szDisplayName
/// (16, 260 characters), szTypeName (80 characters after it).
fn file_info(path: u64, attrs: u32, out: u64, flags: u32, unicode: bool) -> u64 {
    let given = if flags & SHGFI_PIDL != 0 { pidl_path(path) } else { text(path, unicode) };
    let Some(given) = given else { return 0 };
    let full = files::full_path(&given).unwrap_or(given.clone());
    let (exists, folder) = if flags & SHGFI_USEFILEATTRIBUTES != 0 {
        (true, attrs & FILE_ATTRIBUTE_DIRECTORY != 0)
    } else {
        match files::stat(&full) {
            Ok((dir, ..)) => (true, dir),
            Err(_) => (false, false),
        }
    };
    if !exists {
        return 0;
    }
    if flags & SHGFI_EXETYPE != 0 {
        return if folder { 0 } else { exe_type(&full) };
    }
    if out == 0 {
        return 1;
    }
    let unit = if unicode { 2 } else { 1 };
    let (name_at, type_at) = (16, 16 + 260 * unit);
    if flags & SHGFI_ICON != 0 {
        let size = if flags & SHGFI_SMALLICON != 0 { 16 } else { 32 };
        let _ = SHGFI_LARGEICON;
        wr64(out, 0, file_icon(folder, size));
        wr32(out, 8, folder as u32);
    }
    if flags & SHGFI_DISPLAYNAME != 0 {
        let name = if full.len() <= 3 { full.clone() } else { String::from(name_of(&full)) };
        user::write_text(&name, out + name_at, 260, unicode);
    }
    if flags & SHGFI_TYPENAME != 0 {
        user::write_text(&type_name(&full, folder), out + type_at as u64, 80, unicode);
    }
    if flags & SHGFI_ATTRIBUTES != 0 {
        let mut a =
            SFGAO_FILESYSTEM | SFGAO_CANCOPY | SFGAO_CANMOVE | SFGAO_CANRENAME | SFGAO_CANDELETE;
        a |= if folder { SFGAO_FOLDER } else { SFGAO_STREAM };
        wr32(out, 12, a);
    }
    1
}

extern "win64" fn SHGetFileInfoW(path: u64, attrs: u32, out: u64, _size: u32, flags: u32) -> u64 {
    file_info(path, attrs, out, flags, true)
}

extern "win64" fn SHGetFileInfoA(path: u64, attrs: u32, out: u64, _size: u32, flags: u32) -> u64 {
    file_info(path, attrs, out, flags, false)
}

// ---- SHBrowseForFolder ------------------------------------------------------------------

const BFFM_INITIALIZED: u32 = 1;
const BFFM_SELCHANGED: u32 = 2;
const BFFM_SETSELECTIONA: u32 = 0x400 + 102;
const BFFM_SETSELECTIONW: u32 = 0x400 + 103;
const BFFM_SETSTATUSTEXTW: u32 = 0x400 + 104;
const BFFM_ENABLEOK: u32 = 0x400 + 101;
const BFFM_SETOKTEXT: u32 = 0x400 + 105;
const BFFM_SETEXPANDED: u32 = 0x400 + 106;
const BFFM_SETSTATUSTEXTA: u32 = 0x400 + 100;

const ID_PATH: u64 = 0x3a0;
const ID_FOLDERS: u64 = 0x3a1;
const ID_TITLE: u64 = 0x3a2;

struct Browse {
    folder: String,
    root: Option<String>,
    callback: u64,
    param: u64,
    unicode: bool,
}

static BROWSE: crate::comctl::Global<Option<Browse>> = crate::comctl::Global::new(None);

/// Calls the program's `BrowseCallbackProc`.
fn notify_program(h: u64, msg: u32, lparam: u64) {
    let Some(b) = BROWSE.get().as_ref() else { return };
    if b.callback == 0 {
        return;
    }
    let (f, param) = (b.callback, b.param);
    type Callback = extern "win64" fn(u64, u32, u64, u64) -> i32;
    // SAFETY: the program's BFFCALLBACK.
    let cb: Callback = unsafe { core::mem::transmute(f) };
    crate::threads::call_out(|| cb(h, msg, lparam, param));
}

/// Shows the folders inside the current one, ".." first.
fn fill_folders(h: u64) {
    let Some(b) = BROWSE.get().as_ref() else { return };
    let folder = b.folder.clone();
    super::comdlg32::set_text(super::comdlg32::item(h, ID_PATH), &folder);
    let list = super::comdlg32::item(h, ID_FOLDERS);
    user::send(list, crate::lists::LB_RESETCONTENT, 0, 0, true);
    let mut names = Vec::new();
    if folder.len() > 3 {
        names.push(String::from(".."));
    }
    if let Ok(found) = files::list(&folder, "*") {
        let mut dirs: Vec<String> = found
            .into_iter()
            .filter(|e| e.is_dir && e.name != "." && e.name != "..")
            .map(|e| e.name)
            .collect();
        dirs.sort_by_key(|n| n.to_ascii_lowercase());
        names.extend(dirs);
    }
    for n in names {
        let buf = user::encode(&n, true);
        user::send(list, crate::lists::LB_ADDSTRING, 0, buf.as_ptr() as u64, true);
    }
}

/// Moves the selection to `path` when it is a folder.
fn select_folder(h: u64, path: String) {
    let Ok(full) = files::full_path(&path) else { return };
    if !is_dir(&full) {
        return;
    }
    if let Some(b) = BROWSE.get().as_mut() {
        b.folder = full.clone();
    }
    if h != 0 {
        fill_folders(h);
    }
    let pidl = make_pidl(&full);
    notify_program(h, BFFM_SELCHANGED, pidl);
    ILFree(pidl);
}

/// The browse dialog's procedure: the folder list, and the messages the
/// program's callback sends it.
extern "win64" fn browse_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    match msg {
        BFFM_SETSELECTIONW | BFFM_SETSELECTIONA => {
            let unicode = msg == BFFM_SETSELECTIONW;
            let path = if wparam != 0 { text(lparam, unicode) } else { pidl_path(lparam) };
            if let Some(p) = path {
                select_folder(h, p);
            }
            1
        }
        BFFM_SETSTATUSTEXTW | BFFM_SETSTATUSTEXTA | BFFM_ENABLEOK | BFFM_SETOKTEXT
        | BFFM_SETEXPANDED => 1,
        wm::COMMAND => {
            let (id, code) = (wparam & 0xffff, (wparam >> 16) as u32);
            match (id, code) {
                (IDOK, _) => {
                    controls::end_dialog(h, 1);
                }
                (IDCANCEL, _) => {
                    controls::end_dialog(h, 0);
                }
                // LBN_DBLCLK: into the folder (or up for "..").
                (ID_FOLDERS, 2) => {
                    let list = super::comdlg32::item(h, ID_FOLDERS);
                    let i = user::send(list, crate::lists::LB_GETCURSEL, 0, 0, true);
                    if i < 0 {
                        return 1;
                    }
                    let mut buf = [0u16; 260];
                    user::send(
                        list,
                        crate::lists::LB_GETTEXT,
                        i as u64,
                        buf.as_mut_ptr() as u64,
                        true,
                    );
                    let name = user::read_text(buf.as_ptr() as u64, true);
                    let Some(b) = BROWSE.get().as_ref() else { return 1 };
                    let next =
                        if name == ".." { parent_of(&b.folder) } else { join(&b.folder, &name) };
                    // Not above the root the program gave.
                    if let Some(root) = &b.root
                        && !inside(&next, root)
                    {
                        return 1;
                    }
                    select_folder(h, next);
                }
                _ => return 0,
            }
            1
        }
        _ => 0,
    }
}

/// `BROWSEINFO`: hwndOwner, pidlRoot (8), pszDisplayName (16), lpszTitle
/// (24), ulFlags (32), lpfn (40), lParam (48), iImage (56).
fn browse(p: u64, unicode: bool) -> u64 {
    if p == 0 {
        return 0;
    }
    let owner = rd64(p, 0);
    let root = pidl_path(rd64(p, 8));
    let title = text(rd64(p, 24), unicode).unwrap_or_default();
    let start = root.clone().unwrap_or_else(|| process::get().cwd.clone());
    *BROWSE.get() =
        Some(Browse { folder: start, root, callback: rd64(p, 40), param: rd64(p, 48), unicode });
    let lang = lang();
    let h = controls::code_dialog(
        owner,
        tr(lang, "winrun.browse_folder"),
        420,
        360,
        browse_proc as *const () as u64,
    );
    let ok = if h == 0 {
        false
    } else {
        let tab = controls::WS_TABSTOP;
        controls::add_control(h, "Static", &title, 0, ID_TITLE, Rect::new(12, 10, 396, 36));
        controls::add_control(h, "Static", "", 0, ID_PATH, Rect::new(12, 50, 396, 20));
        // LBS_NOTIFY | WS_BORDER | WS_VSCROLL
        let style = tab | 0x1 | 0x0080_0000 | crate::scroll::WS_VSCROLL;
        controls::add_control(h, "ListBox", "", style, ID_FOLDERS, Rect::new(12, 76, 396, 228));
        controls::add_control(
            h,
            "Button",
            tr(lang, "winrun.ok"),
            tab | 0x1,
            IDOK,
            Rect::new(224, 318, 88, 28),
        );
        controls::add_control(
            h,
            "Button",
            tr(lang, "winrun.cancel"),
            tab,
            IDCANCEL,
            Rect::new(320, 318, 88, 28),
        );
        fill_folders(h);
        // The program usually moves the selection here.
        notify_program(h, BFFM_INITIALIZED, 0);
        let ok = if user::has_display() { controls::run_modal(h) == 1 } else { true };
        user::destroy(h);
        ok
    };
    let Some(b) = BROWSE.get().take() else { return 0 };
    if !ok {
        println!("winrun: {} folder browser: cancelled", program());
        return 0;
    }
    let display = rd64(p, 16);
    if display != 0 {
        let name =
            if b.folder.len() <= 3 { b.folder.clone() } else { String::from(name_of(&b.folder)) };
        user::write_text(&name, display, 260, b.unicode);
    }
    wr32(p, 56, 0);
    println!("winrun: {} folder browser: {}", program(), b.folder);
    make_pidl(&b.folder)
}

extern "win64" fn SHBrowseForFolderW(p: u64) -> u64 {
    browse(p, true)
}

extern "win64" fn SHBrowseForFolderA(p: u64) -> u64 {
    browse(p, false)
}

// ---- Dropped files --------------------------------------------------------------------

/// Windows that take dropped files (`DragAcceptFiles`).
static ACCEPTING: crate::comctl::Global<Vec<u64>> = crate::comctl::Global::new(Vec::new());

extern "win64" fn DragAcceptFiles(hwnd: u64, accept: BOOL) {
    let list = ACCEPTING.get();
    list.retain(|&h| h != hwnd);
    if accept != FALSE {
        list.push(hwnd);
    }
}

/// `DROPFILES`: pFiles (offset of the list), pt, fNC (12), fWide (16);
/// the HDROP is the block itself.
fn dropped(hdrop: u64) -> Option<(Vec<String>, i32, i32, bool)> {
    if hdrop == 0 {
        return None;
    }
    let at = rd32(hdrop, 0) as u64;
    let wide = rd32(hdrop, 16) != 0;
    let names = read_multi(hdrop + at, wide);
    Some((names, rd32(hdrop, 4) as i32, rd32(hdrop, 8) as i32, rd32(hdrop, 12) != 0))
}

/// `DragQueryFile`: the count for index 0xFFFFFFFF, the length (without
/// the NUL) when there is no buffer, else the characters copied.
fn query_file(hdrop: u64, i: u32, buf: u64, cap: u32, unicode: bool) -> u32 {
    let Some((names, ..)) = dropped(hdrop) else { return 0 };
    if i == u32::MAX {
        return names.len() as u32;
    }
    let Some(name) = names.get(i as usize) else { return 0 };
    if buf == 0 {
        return user::text_len(name, unicode) as u32;
    }
    if cap == 0 {
        return 0;
    }
    user::write_text(name, buf, cap as usize, unicode) as u32
}

extern "win64" fn DragQueryFileW(hdrop: u64, i: u32, buf: u64, cap: u32) -> u32 {
    query_file(hdrop, i, buf, cap, true)
}

extern "win64" fn DragQueryFileA(hdrop: u64, i: u32, buf: u64, cap: u32) -> u32 {
    query_file(hdrop, i, buf, cap, false)
}

/// The drop point; TRUE when it was in the client area.
extern "win64" fn DragQueryPoint(hdrop: u64, pt: u64) -> BOOL {
    let Some((_, x, y, nc)) = dropped(hdrop) else { return FALSE };
    if pt != 0 {
        wr32(pt, 0, x as u32);
        wr32(pt, 4, y as u32);
    }
    if nc { FALSE } else { TRUE }
}

extern "win64" fn DragFinish(hdrop: u64) {
    if hdrop != 0 {
        super::kernel32::LocalFree(hdrop as *mut u8);
    }
}
