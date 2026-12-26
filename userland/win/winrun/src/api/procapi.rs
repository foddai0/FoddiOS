//! KERNEL32.dll: starting other programs, from Microsoft's public
//! documentation of `CreateProcess` and the process functions.
//!
//! A new Windows process is a new winrun process. winrun hands it a
//! "launch block": a memory object holding the program's FoddiOS path,
//! its command line, its current directory, its environment and what
//! `STARTUPINFO` asked, separated by NUL bytes (see `main::launch_block`).
//! The new process gets the filesystem service. Its standard handles are
//! those of `STARTUPINFO.hStd*` (with `STARTF_USESTDHANDLES`), else the
//! parent's own: pipes are passed on as capabilities, files by path and
//! position (the child opens the file again, so the two do not share the
//! file position afterwards). Where they are the parent's console, the
//! child writes into a pipe that a thread of the parent copies to its
//! console: parent and child share the console window, as on Windows,
//! unless `CREATE_NEW_CONSOLE` or `DETACHED_PROCESS` is given (the child's
//! output then goes to the system log). The child does not read the
//! parent's console input yet.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::error;
use super::exports;
use super::kernel32::{fail, store};
use super::{cstr, utf16_to_string, wstr};
use crate::files::{self, Object, werr};
use crate::layout::{LAUNCH_BUFFER, page_up};
use crate::pipe;
use crate::process::{CURRENT_PROCESS, Startup, set_last_error};
use crate::sync::{Kind, STILL_ACTIVE, Waitable};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use libfoddi::ipc::{self, rights};
use libfoddi::process::{self, Grant};
use libfoddi::syscall;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

exports! {
    CreatePipe, CreateProcessA, CreateProcessAsUserW, CreateProcessW, GetExitCodeProcess, GetProcessId, PeekNamedPipe,
    DeleteProcThreadAttributeList, InitializeProcThreadAttributeList, ProcessIdToSessionId,
    TerminateProcess, UpdateProcThreadAttribute, WTSGetActiveConsoleSessionId,
}

// ---- Attribute lists (STARTUPINFOEX) ----------------------------------------

// An attribute list is opaque to programs; winrun lays it out as a count
// of room, a count of entries, then entries of (attribute, value pointer,
// size), 24 bytes each.

/// `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`.
const ATTRIBUTE_HANDLE_LIST: u64 = 0x2_0002;
/// Where `lpAttributeList` is in a STARTUPINFOEX (after the STARTUPINFO).
const STARTUP_ATTRIBUTES: usize = 104;

extern "win64" fn InitializeProcThreadAttributeList(
    list: *mut u8,
    count: u32,
    _flags: u32,
    size: *mut usize,
) -> BOOL {
    if size.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let need = 8 + 24 * count as usize;
    // SAFETY: the program passed a SIZE_T for the size.
    let have = unsafe { size.read_unaligned() };
    // SAFETY: as above.
    unsafe { size.write_unaligned(need) };
    if list.is_null() || have < need {
        return fail(error::INSUFFICIENT_BUFFER, FALSE);
    }
    // SAFETY: the program's buffer holds `need` bytes.
    unsafe {
        (list as *mut u32).write_unaligned(count);
        (list.add(4) as *mut u32).write_unaligned(0);
    }
    TRUE
}

/// Records an attribute. Only the handle list changes what winrun does;
/// the others (parent process, mitigation policies, ...) are kept and
/// have no effect.
extern "win64" fn UpdateProcThreadAttribute(
    list: *mut u8,
    _flags: u32,
    attribute: usize,
    value: u64,
    size: usize,
    _previous: u64,
    _returned: u64,
) -> BOOL {
    if list.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: an attribute list InitializeProcThreadAttributeList made.
    let (room, used) = unsafe {
        ((list as *const u32).read_unaligned(), (list.add(4) as *const u32).read_unaligned())
    };
    if used >= room {
        return fail(error::INSUFFICIENT_BUFFER, FALSE);
    }
    // SAFETY: entry `used` is inside the list's `room` entries.
    unsafe {
        let e = list.add(8 + 24 * used as usize) as *mut u64;
        e.write_unaligned(attribute as u64);
        e.add(1).write_unaligned(value);
        e.add(2).write_unaligned(size as u64);
        (list.add(4) as *mut u32).write_unaligned(used + 1);
    }
    TRUE
}

extern "win64" fn DeleteProcThreadAttributeList(_list: *mut u8) {}

/// The handles of a handle list attribute, when the STARTUPINFOEX has one.
fn handle_list(flags: u32, startup: *const u8) -> Option<Vec<u64>> {
    if flags & EXTENDED_STARTUPINFO_PRESENT == 0 || startup.is_null() {
        return None;
    }
    // SAFETY: with EXTENDED_STARTUPINFO_PRESENT, a STARTUPINFOEX.
    let list = unsafe { (startup.add(STARTUP_ATTRIBUTES) as *const u64).read_unaligned() };
    if list == 0 {
        return None;
    }
    let list = list as *const u8;
    // SAFETY: an attribute list InitializeProcThreadAttributeList made.
    let used = unsafe { (list.add(4) as *const u32).read_unaligned() };
    for i in 0..used as usize {
        // SAFETY: entry `i` is one UpdateProcThreadAttribute wrote.
        let (attribute, value, size) = unsafe {
            let e = list.add(8 + 24 * i) as *const u64;
            (e.read_unaligned(), e.add(1).read_unaligned(), e.add(2).read_unaligned())
        };
        if attribute == ATTRIBUTE_HANDLE_LIST && value != 0 {
            let n = size as usize / 8;
            // SAFETY: the program's array of `n` handles.
            let handles = unsafe { core::slice::from_raw_parts(value as *const u64, n) };
            return Some(handles.to_vec());
        }
    }
    None
}

/// Every Windows program runs in the signed-in user's session, 1 (as
/// `NtQueryInformationProcess` reports it).
const SESSION_ID: u32 = 1;

extern "win64" fn ProcessIdToSessionId(_pid: u32, session: *mut u32) -> BOOL {
    if session.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    store(session, SESSION_ID);
    TRUE
}

extern "win64" fn WTSGetActiveConsoleSessionId() -> u32 {
    SESSION_ID
}

/// The longest command line Windows accepts (in characters).
const MAX_COMMAND_LINE: usize = 32767;

/// `PROCESS_INFORMATION`.
#[repr(C)]
#[derive(Default)]
pub(crate) struct ProcessInformation {
    pub(crate) process: u64,
    pub(crate) thread: u64,
    process_id: u32,
    thread_id: u32,
}

/// The program named by `application` or, without it, by the first word of
/// the command line (quoted or up to the first space). ".exe" is added to a
/// name without an extension; a relative name is looked up in the current
/// directory, then in the directory of the running program.
fn program_file(application: Option<&str>, command_line: &str) -> Result<String, u32> {
    let name: String = match application {
        Some(a) => a.into(),
        None => {
            let line = command_line.trim_start();
            if let Some(rest) = line.strip_prefix('"') {
                rest.split('"').next().unwrap_or("").into()
            } else {
                line.split([' ', '\t']).next().unwrap_or("").into()
            }
        }
    };
    if name.is_empty() {
        return Err(werr::FILE_NOT_FOUND);
    }
    let file_name = name.rsplit(['\\', '/']).next().unwrap_or(&name);
    let name = if application.is_none() && !file_name.contains('.') {
        alloc::format!("{name}.exe")
    } else {
        name
    };
    // Every failure is logged with its error: CreateProcess reports any of
    // them as "file not found", and the log tells a missing file from a
    // full table or a disk error.
    let exists = |path: &str| match files::stat(path) {
        Ok((dir, ..)) => !dir,
        Err(e) => {
            libfoddi::println!("winrun: CreateProcess: cannot look at {path}: error {e}");
            false
        }
    };
    if exists(&name) {
        return Ok(name);
    }
    if application.is_none()
        && let Some(found) = super::envapi::search(None, &name, None)
    {
        return Ok(found);
    }
    let relative = !name.contains(':') && !name.starts_with(['\\', '/']);
    if relative {
        let own = &crate::process::get().path;
        if let Some((dir, _)) = own.rsplit_once('\\') {
            let candidate = alloc::format!("{dir}\\{name}");
            if exists(&candidate) {
                return Ok(candidate);
            }
        }
    }
    Err(werr::FILE_NOT_FOUND)
}

/// Starts winrun for `path` (a Windows path); returns the kernel's
/// process handle and the process id.
fn launch(
    path: &str,
    command_line: &str,
    cwd: &str,
    std: [Option<u64>; 3],
    env: &[String],
    startup: &Startup,
    console: Option<u64>,
) -> Result<(ipc::Handle, u32), u32> {
    let r = files::resolve(path)?;
    let foddi_path = alloc::format!("/{}/{}", r.mount, r.path);
    let mut block = alloc::vec::Vec::new();
    block.extend_from_slice(foddi_path.as_bytes());
    block.push(0);
    block.extend_from_slice(command_line.as_bytes());
    block.push(0);
    block.extend_from_slice(cwd.as_bytes());
    let mut part = |text: &str| {
        block.push(0);
        block.extend_from_slice(text.as_bytes());
    };
    part("env");
    for v in env {
        part(&alloc::format!("env={v}"));
    }
    part(&alloc::format!("flags={}", startup.flags));
    part(&alloc::format!("show={}", startup.show));
    if let Some(t) = &startup.title {
        part(&alloc::format!("title={t}"));
    }
    if let Some(d) = &startup.desktop {
        part(&alloc::format!("desktop={d}"));
    }
    if let Some(t) = &startup.token {
        part(&alloc::format!("token={t}"));
    }
    for (i, h) in std.iter().enumerate() {
        if let Some(Object::File(f)) = h.and_then(files::get) {
            // W = 2: writing at the end only (FILE_APPEND_DATA).
            let (r, w) = (f.can_read as u8, if f.append { 2 } else { f.can_write as u8 });
            part(&alloc::format!("stdfile={i}|{r}|{w}|{}|{}", f.pos, f.path));
        }
    }
    if block.len() as u64 > MAX_LAUNCH {
        return Err(error::INVALID_PARAMETER);
    }
    let size = page_up(block.len() as u64);
    let mem = ipc::mem_create(size).map_err(|_| error::NOT_ENOUGH_MEMORY)?;
    if ipc::mem_map(mem, LAUNCH_BUFFER).is_err() {
        let _ = ipc::cap_close(mem);
        return Err(error::NOT_ENOUGH_MEMORY);
    }
    // SAFETY: the object was just mapped there, `size` bytes, writable.
    unsafe {
        core::ptr::copy_nonoverlapping(block.as_ptr(), LAUNCH_BUFFER as *mut u8, block.len())
    };
    syscall::mem_unmap(LAUNCH_BUFFER);
    let lang = libfoddi::start_args()[1];
    let mut grants =
        alloc::vec![Grant::only(crate::VFS, rights::SEND | rights::GRANT), Grant::all(mem)];
    // The network goes on to the child (start argument 3, bit 62), right
    // before the standard handles.
    let net = crate::net_cap();
    if let Some(cap) = net {
        grants.push(Grant::only(cap, rights::SEND | rights::GRANT));
    }
    // Sound too (bit 61), after the network.
    let audio = crate::audio_cap();
    if let Some(cap) = audio {
        grants.push(Grant::only(cap, rights::SEND | rights::GRANT));
    }
    // The set-up channel (bit 60), after sound: the child waits there for
    // the handles it inherits and the parent's go (ADR-0129).
    let control = crate::control::endpoint();
    if let Some(ep) = control {
        grants.push(Grant::only(ep, rights::RECV));
    }
    // Standard handles that are pipes: capabilities 2, 3... and two bits
    // each in start argument 3 (see `adopt_std_handles`).
    let mut passed = alloc::vec::Vec::new();
    // A pipe that stands for the console (the parent's, or the one this
    // process got from its own parent) is marked as such.
    let own_console = crate::process::get().console_out;
    let mut bits = 0u64;
    for (i, h) in std.iter().enumerate() {
        if let Some(Object::Pipe(end)) = h.and_then(files::get) {
            grants.push(Grant::all(end.pass_on()));
            passed.push(h.unwrap());
            let is_console = end.write && (*h == console || (h.is_some() && *h == own_console));
            let kind = if is_console { 3 } else { 1 + end.write as u64 };
            bits |= kind << (2 * i);
        }
    }
    if net.is_some() {
        bits |= crate::NET_FLAG;
    }
    if audio.is_some() {
        bits |= crate::AUDIO_FLAG;
    }
    if control.is_some() {
        bits |= crate::control::CONTROL_FLAG;
    }
    let result = process::spawn("winrun", &grants, [block.len() as u64, lang, 0, bits]);
    let _ = ipc::cap_close(mem);
    let child = match result {
        Ok(c) => c,
        Err(_) => {
            if let Some(ep) = control {
                let _ = ipc::cap_close(ep);
            }
            for h in passed {
                if let Some(Object::Pipe(end)) = files::get(h) {
                    end.undo_pass_on();
                }
            }
            return Err(error::NOT_ENOUGH_MEMORY);
        }
    };
    let pid = process::pid(child) as u32;
    if let Some(ep) = control {
        crate::control::started(pid, ep);
    }
    Ok((child, pid))
}

/// The largest launch block a child reads (see `main::MAX_LAUNCH`).
const MAX_LAUNCH: u64 = 128 << 10;

/// `CreateProcess` flags.
const CREATE_SUSPENDED: u32 = 0x4;
const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x8_0000;
const DETACHED_PROCESS: u32 = 0x8;
const CREATE_NEW_CONSOLE: u32 = 0x10;
const CREATE_UNICODE_ENVIRONMENT: u32 = 0x400;

/// Offsets in `STARTUPINFOA/W`.
const STARTUP_DESKTOP: usize = 16;
const STARTUP_TITLE: usize = 24;
const STARTUP_SHOW: usize = 64;

/// The shared part of `CreateProcessA/W`, with the strings decoded.
#[allow(clippy::too_many_arguments)]
pub(crate) fn create_process(
    application: Option<String>,
    command_line: Option<String>,
    cwd: Option<String>,
    inherit: BOOL,
    flags: u32,
    environment: Option<Vec<String>>,
    startup: *const u8,
    strings: Startup,
    info: *mut ProcessInformation,
) -> BOOL {
    let line = match (&command_line, &application) {
        (Some(l), _) if !l.is_empty() => l.clone(),
        (_, Some(a)) => alloc::format!("\"{a}\""),
        _ => return fail(error::INVALID_PARAMETER, FALSE),
    };
    if line.len() > MAX_COMMAND_LINE {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let path = match program_file(application.as_deref(), &line) {
        Ok(p) => p,
        Err(e) => return fail(e, FALSE),
    };
    let cwd = match cwd {
        Some(c) if !c.is_empty() => match files::full_path(&c) {
            Ok(full) => full,
            Err(e) => return fail(e, FALSE),
        },
        _ => crate::process::get().cwd.clone(),
    };
    let full = match files::full_path(&path) {
        Ok(full) => full,
        Err(e) => return fail(e, FALSE),
    };
    let mut std = std_handles(inherit, startup);
    // Console handles (or anything that is not a pipe or file) stand for
    // the console.
    for s in std.iter_mut() {
        if s.is_some_and(|h| !matches!(files::get(h), Some(Object::Pipe(_) | Object::File(_)))) {
            *s = None;
        }
    }
    // A child gets its parent's token unless it is given one.
    let token = strings.token.clone().or_else(crate::security::inherited);
    let mut startup_data = Startup { token, ..strings };
    if !startup.is_null() {
        // SAFETY: a STARTUPINFO from the program.
        unsafe {
            startup_data.flags = (startup.add(STARTUP_FLAGS) as *const u32).read_unaligned();
            startup_data.show = (startup.add(STARTUP_SHOW) as *const u16).read_unaligned();
        }
    }
    // The child shares the parent's console: its output reaches it
    // through a pipe that a thread of the parent empties.
    let mut pump = None;
    if flags & (DETACHED_PROCESS | CREATE_NEW_CONSOLE) == 0
        && (std[1].is_none() || std[2].is_none())
        && let Some((read, write)) = pipe::create()
    {
        let w = files::insert(Object::Pipe(write));
        for s in &mut std[1..] {
            s.get_or_insert(w);
        }
        pump = Some((files::insert(Object::Pipe(read)), w));
    }
    let env = environment.unwrap_or_else(crate::env::strings);
    let launched = launch(&full, &line, &cwd, std, &env, &startup_data, pump.map(|(_, w)| w));
    if let Some((read, write)) = pump {
        // The child holds its own write end now (or failed to start).
        files::close(write);
        match launched {
            Ok((_, pid)) => share_console(read, pid),
            Err(_) => {
                files::close(read);
            }
        }
    }
    let (child, pid) = match launched {
        Ok(c) => c,
        Err(e) => return fail(e, FALSE),
    };
    // Inherited handles, then the go unless the child starts suspended.
    if inherit != 0 {
        let list = handle_list(flags, startup);
        crate::control::pass_inherited(pid, list.as_deref());
    }
    crate::control::share_image(pid, &path);
    if flags & CREATE_SUSPENDED == 0 {
        crate::control::resume(pid);
    }
    let object = Arc::new(Waitable::new(Kind::Process { process: child, pid, code: None }));
    // The thread handle stands for the main thread: waiting on it waits
    // for the process.
    let process_handle = files::insert(Object::Waitable(object.clone()));
    let thread_handle = files::insert(Object::Waitable(object));
    if info.is_null() {
        files::close(process_handle);
        files::close(thread_handle);
    } else {
        // SAFETY: the program passes room for a PROCESS_INFORMATION.
        unsafe {
            info.write_unaligned(ProcessInformation {
                process: process_handle,
                thread: thread_handle,
                process_id: pid,
                thread_id: pid,
            })
        };
    }
    set_last_error(0);
    TRUE
}

/// The children whose output a pump thread still copies: (process id,
/// pipe handle). Used under the winrun lock.
struct Pumps(core::cell::UnsafeCell<alloc::vec::Vec<(u32, u64)>>);

// SAFETY: only used under the winrun lock.
unsafe impl Sync for Pumps {}

static PUMPS: Pumps = Pumps(core::cell::UnsafeCell::new(alloc::vec::Vec::new()));

fn pumps() -> &'static mut alloc::vec::Vec<(u32, u64)> {
    // SAFETY: under the winrun lock; no reference is kept across calls.
    unsafe { &mut *PUMPS.0.get() }
}

/// Starts the thread that copies a child's output from the pipe `read`
/// to this process's console, until every writer has closed it.
fn share_console(read: u64, pid: u32) {
    if crate::threads::create(console_pump as *const () as u64, read, 64 << 10, false, false)
        .is_none()
    {
        files::close(read);
    } else {
        pumps().push((pid, read));
    }
}

/// Waits (at most a second) until the output of child `pid`, or of every
/// child for `None`, has reached the console. On Windows a child writes
/// to the shared console itself, so its output is there once it ended;
/// here a pump thread copies it, and a parent that saw the child end (or
/// ends itself) waits for that copy. Called with the winrun lock held.
pub fn drain_console(pid: Option<u32>) {
    let start = libfoddi::syscall::uptime_ms();
    while pumps().iter().any(|p| pid.is_none_or(|id| id == p.0))
        && libfoddi::syscall::uptime_ms() - start < 1000
    {
        crate::threads::call_out(|| libfoddi::syscall::sleep_ms(2));
    }
}

/// The body of that thread. It runs like a thread of the program, so it
/// takes the winrun lock itself (the pipe read releases it while it
/// waits). Only this thread uses the handle.
extern "win64" fn console_pump(read: u64) -> u32 {
    let mut buf = [0u8; 512];
    loop {
        crate::threads::ensure_locked();
        let r = match files::get(read) {
            Some(Object::Pipe(end)) => end.read(&mut buf),
            _ => Err(pipe::Error::Ended),
        };
        match r {
            Ok(n) => crate::process::get().console.write(&buf[..n]),
            Err(_) => {
                files::close(read);
                pumps().retain(|p| p.1 != read);
                crate::threads::unlock();
                return 0;
            }
        }
        crate::threads::unlock();
    }
}

/// `STARTUPINFO.dwFlags`: the `hStd*` fields are set.
const STARTF_USESTDHANDLES: u32 = 0x100;
/// Offsets in `STARTUPINFOA/W` (the same layout for both).
const STARTUP_FLAGS: usize = 60;
const STARTUP_STD_INPUT: usize = 80;

/// The standard handles of a new process: those in `STARTUPINFO` when it
/// asks for them and handles are inherited, else the parent's own.
fn std_handles(inherit: BOOL, startup: *const u8) -> [Option<u64>; 3] {
    // SAFETY: null or a STARTUPINFO (104 bytes) from the program.
    let flags = if startup.is_null() {
        0
    } else {
        unsafe { (startup.add(STARTUP_FLAGS) as *const u32).read_unaligned() }
    };
    if flags & STARTF_USESTDHANDLES != 0 {
        if inherit == 0 {
            return [None; 3];
        }
        // SAFETY: as above.
        return core::array::from_fn(|i| {
            Some(unsafe { (startup.add(STARTUP_STD_INPUT + 8 * i) as *const u64).read_unaligned() })
        });
    }
    crate::process::get().std
}

/// Opens the standard handles the parent passed on (start argument 3, two
/// bits per handle: 1 = read end of a pipe, 2 = write end, 3 = write end
/// that carries the parent's console; their capabilities follow the launch
/// block and the display, in order).
pub fn adopt_std_handles(bits: u64, first_cap: ipc::Handle) {
    let mut cap = first_cap;
    for i in 0..3 {
        let kind = (bits >> (2 * i)) & 3;
        if kind == 0 {
            continue;
        }
        let console = kind == 3;
        if let Some(end) = pipe::adopt(cap, kind >= 2) {
            let h = files::insert(Object::Pipe(end));
            let p = crate::process::get();
            p.std[i] = Some(h);
            if console {
                // Output and error usually share one pipe; the first marked
                // handle stands for the console, a second one too.
                if p.console_out.is_none() {
                    p.console_out = Some(h);
                } else {
                    p.console_err = Some(h);
                }
            }
        }
        cap += 1;
    }
}

/// `CreatePipe`: an anonymous pipe; the buffer size is fixed.
extern "win64" fn CreatePipe(
    read_out: *mut u64,
    write_out: *mut u64,
    _sa: u64,
    _size: u32,
) -> BOOL {
    if read_out.is_null() || write_out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let Some((r, w)) = pipe::create() else { return fail(error::NOT_ENOUGH_MEMORY, FALSE) };
    // SAFETY: the program passes two pointers to handles.
    unsafe {
        read_out.write_unaligned(files::insert(Object::Pipe(r)));
        write_out.write_unaligned(files::insert(Object::Pipe(w)));
    }
    TRUE
}

/// `PeekNamedPipe`: how many bytes wait in a pipe. Copying them without
/// taking them is not supported: `buf` must be null.
extern "win64" fn PeekNamedPipe(
    handle: u64,
    buf: u64,
    _size: u32,
    read_out: *mut u32,
    available_out: *mut u32,
    left_out: *mut u32,
) -> BOOL {
    let available = match files::get(handle) {
        Some(Object::Pipe(end)) => end.available(),
        Some(Object::NamedPipe(p)) => p.available(),
        _ => return fail(error::INVALID_HANDLE, FALSE),
    };
    if buf != 0 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    store(read_out, 0);
    store(available_out, available.min(u32::MAX as u64) as u32);
    store(left_out, 0);
    TRUE
}

/// Decodes an optional NUL-terminated string.
fn narrow(p: *const u8) -> Option<String> {
    // SAFETY: null or a NUL-terminated string.
    (!p.is_null()).then(|| String::from_utf8_lossy(unsafe { cstr(p) }).into_owned())
}

fn wide(p: *const u16) -> Option<String> {
    // SAFETY: null or a NUL-terminated string.
    (!p.is_null()).then(|| utf16_to_string(unsafe { wstr(p) }))
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn CreateProcessA(
    application: *const u8,
    command_line: *mut u8,
    _process_attributes: u64,
    _thread_attributes: u64,
    inherit_handles: BOOL,
    flags: u32,
    environment: u64,
    cwd: *const u8,
    startup_info: *const u8,
    info: *mut ProcessInformation,
) -> BOOL {
    let (a, l, c) = (narrow(application), narrow(command_line), narrow(cwd));
    let env = environment_block(environment, flags);
    // SAFETY: null or a STARTUPINFOA.
    let string = |at: usize| {
        (!startup_info.is_null())
            .then(|| narrow(unsafe { (startup_info.add(at) as *const *const u8).read_unaligned() }))
            .flatten()
    };
    let strings = Startup {
        title: string(STARTUP_TITLE),
        desktop: string(STARTUP_DESKTOP),
        ..Startup::default()
    };
    create_process(a, l, c, inherit_handles, flags, env, startup_info, strings, info)
}

/// The `lpEnvironment` block: UTF-16 with `CREATE_UNICODE_ENVIRONMENT`,
/// else ANSI; `None` (the parent's environment) when null.
fn environment_block(environment: u64, flags: u32) -> Option<Vec<String>> {
    if environment == 0 {
        return None;
    }
    Some(if flags & CREATE_UNICODE_ENVIRONMENT != 0 {
        super::envapi::read_block_w(environment as *const u16)
    } else {
        super::envapi::read_block_a(environment as *const u8)
    })
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn CreateProcessW(
    application: *const u16,
    command_line: *mut u16,
    _process_attributes: u64,
    _thread_attributes: u64,
    inherit_handles: BOOL,
    flags: u32,
    environment: u64,
    cwd: *const u16,
    startup_info: *const u8,
    info: *mut ProcessInformation,
) -> BOOL {
    let (a, l, c) = (wide(application), wide(command_line), wide(cwd));
    let env = environment_block(environment, flags);
    create_process(
        a,
        l,
        c,
        inherit_handles,
        flags,
        env,
        startup_info,
        wide_strings(startup_info),
        info,
    )
}

/// The title and desktop of a STARTUPINFOW.
fn wide_strings(startup_info: *const u8) -> Startup {
    // SAFETY: null or a STARTUPINFOW.
    let string = |at: usize| {
        (!startup_info.is_null())
            .then(|| wide(unsafe { (startup_info.add(at) as *const *const u16).read_unaligned() }))
            .flatten()
    };
    Startup { title: string(STARTUP_TITLE), desktop: string(STARTUP_DESKTOP), ..Startup::default() }
}

/// `CreateProcessAsUser`: `CreateProcess` with the token the child gets
/// (ADR-0131).
#[allow(clippy::too_many_arguments)]
extern "win64" fn CreateProcessAsUserW(
    token: u64,
    application: *const u16,
    command_line: *mut u16,
    _process_attributes: u64,
    _thread_attributes: u64,
    inherit_handles: BOOL,
    flags: u32,
    environment: u64,
    cwd: *const u16,
    startup_info: *const u8,
    info: *mut ProcessInformation,
) -> BOOL {
    let Some(encoded) = super::advsec::for_child(token) else {
        return fail(error::INVALID_HANDLE, FALSE);
    };
    let (a, l, c) = (wide(application), wide(command_line), wide(cwd));
    let env = environment_block(environment, flags);
    let strings = Startup { token: Some(encoded), ..wide_strings(startup_info) };
    create_process(a, l, c, inherit_handles, flags, env, startup_info, strings, info)
}

fn process_object(handle: u64) -> Option<Arc<Waitable>> {
    super::synch::object(handle).filter(|o| matches!(o.kind(), Kind::Process { .. }))
}

extern "win64" fn GetExitCodeProcess(handle: u64, code_out: *mut u32) -> BOOL {
    if handle == CURRENT_PROCESS {
        store(code_out, STILL_ACTIVE);
        return TRUE;
    }
    match process_object(handle) {
        Some(o) => {
            store(code_out, o.process_code().unwrap_or(STILL_ACTIVE));
            TRUE
        }
        None => fail(error::INVALID_HANDLE, FALSE),
    }
}

extern "win64" fn GetProcessId(handle: u64) -> u32 {
    if handle == CURRENT_PROCESS {
        return syscall::getpid() as u32;
    }
    match process_object(handle).as_deref().map(Waitable::kind) {
        Some(Kind::Process { pid, .. }) => *pid,
        _ => fail(error::INVALID_HANDLE, 0),
    }
}

/// Ends a process at once with `code`. Its pipe ends stay counted as open
/// (as after a crash), so a reader of its output waits until the other
/// writers close.
extern "win64" fn TerminateProcess(handle: u64, code: u32) -> BOOL {
    if handle == CURRENT_PROCESS {
        crate::process::exit(code);
    }
    let Some(o) = process_object(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    let Kind::Process { process: kernel, .. } = o.kind() else { return FALSE };
    if *kernel == crate::sync::SELF_PROCESS {
        crate::process::exit(code);
    }
    if *kernel == crate::sync::OTHER_PROCESS {
        return fail(werr::ACCESS_DENIED, FALSE);
    }
    match process::terminate(*kernel, code as i32) {
        Ok(()) => {
            o.process_code();
            TRUE
        }
        Err(_) => fail(werr::ACCESS_DENIED, FALSE),
    }
}
