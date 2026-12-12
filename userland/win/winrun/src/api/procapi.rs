//! KERNEL32.dll: starting other programs, from Microsoft's public
//! documentation of `CreateProcess` and the process functions.
//!
//! A new Windows process is a new winrun process. winrun hands it a
//! "launch block": a memory object holding the program's FoddiOS path,
//! its command line and its current directory, separated by NUL bytes
//! (see `main::launch_block`). The new process gets the filesystem
//! service and no console window: its output goes to the system log,
//! prefixed with its name, unless its standard handles are pipes: those
//! are passed on as capabilities (`STARTUPINFO.hStd*` with
//! `STARTF_USESTDHANDLES`, else the parent's own redirections). Other
//! handles, environment blocks and console sharing are not inherited yet.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::error;
use super::exports;
use super::kernel32::{fail, store};
use super::{cstr, utf16_to_string, wstr};
use crate::files::{self, Object, werr};
use crate::layout::{LAUNCH_BUFFER, page_up};
use crate::pipe;
use crate::process::{CURRENT_PROCESS, set_last_error};
use crate::sync::{Kind, STILL_ACTIVE, Waitable};
use alloc::string::String;
use alloc::sync::Arc;
use libfoddi::ipc::{self, rights};
use libfoddi::process::{self, Grant};
use libfoddi::syscall;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

exports! {
    CreatePipe, CreateProcessA, CreateProcessW, GetExitCodeProcess, GetProcessId, PeekNamedPipe,
    TerminateProcess,
}

/// The longest command line Windows accepts (in characters).
const MAX_COMMAND_LINE: usize = 32767;

/// `PROCESS_INFORMATION`.
#[repr(C)]
struct ProcessInformation {
    process: u64,
    thread: u64,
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
    let exists = |path: &str| matches!(files::stat(path), Ok((false, ..)));
    if exists(&name) {
        return Ok(name);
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
) -> Result<(ipc::Handle, u32), u32> {
    let r = files::resolve(path)?;
    let foddi_path = alloc::format!("/{}/{}", r.mount, r.path);
    let mut block = alloc::vec::Vec::new();
    block.extend_from_slice(foddi_path.as_bytes());
    block.push(0);
    block.extend_from_slice(command_line.as_bytes());
    block.push(0);
    block.extend_from_slice(cwd.as_bytes());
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
    // Standard handles that are pipes: capabilities 2, 3... and two bits
    // each in start argument 3 (see `adopt_std_handles`).
    let mut passed = alloc::vec::Vec::new();
    let mut bits = 0u64;
    for (i, h) in std.iter().enumerate() {
        if let Some(Object::Pipe(end)) = h.and_then(files::get) {
            grants.push(Grant::all(end.pass_on()));
            passed.push(h.unwrap());
            bits |= (1 + end.write as u64) << (2 * i);
        }
    }
    let result = process::spawn("winrun", &grants, [block.len() as u64, lang, 0, bits]);
    let _ = ipc::cap_close(mem);
    let child = match result {
        Ok(c) => c,
        Err(_) => {
            for h in passed {
                if let Some(Object::Pipe(end)) = files::get(h) {
                    end.undo_pass_on();
                }
            }
            return Err(error::NOT_ENOUGH_MEMORY);
        }
    };
    Ok((child, process::pid(child) as u32))
}

/// The shared part of `CreateProcessA/W`, with the strings decoded.
fn create_process(
    application: Option<String>,
    command_line: Option<String>,
    cwd: Option<String>,
    inherit: BOOL,
    startup: *const u8,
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
    let std = std_handles(inherit, startup);
    let (child, pid) = match launch(&full, &line, &cwd, std) {
        Ok(c) => c,
        Err(e) => return fail(e, FALSE),
    };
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
/// bits per handle: 1 = read end of a pipe, 2 = write end; their
/// capabilities follow the launch block and the display, in order).
pub fn adopt_std_handles(bits: u64, first_cap: ipc::Handle) {
    let mut cap = first_cap;
    for i in 0..3 {
        let kind = (bits >> (2 * i)) & 3;
        if kind == 0 {
            continue;
        }
        if let Some(end) = pipe::adopt(cap, kind == 2) {
            crate::process::get().std[i] = Some(files::insert(Object::Pipe(end)));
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
    let Some(Object::Pipe(end)) = files::get(handle) else {
        return fail(error::INVALID_HANDLE, FALSE);
    };
    if buf != 0 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    store(read_out, 0);
    store(available_out, end.available().min(u32::MAX as u64) as u32);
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
    _flags: u32,
    _environment: u64,
    cwd: *const u8,
    startup_info: *const u8,
    info: *mut ProcessInformation,
) -> BOOL {
    let (a, l, c) = (narrow(application), narrow(command_line), narrow(cwd));
    create_process(a, l, c, inherit_handles, startup_info, info)
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn CreateProcessW(
    application: *const u16,
    command_line: *mut u16,
    _process_attributes: u64,
    _thread_attributes: u64,
    inherit_handles: BOOL,
    _flags: u32,
    _environment: u64,
    cwd: *const u16,
    startup_info: *const u8,
    info: *mut ProcessInformation,
) -> BOOL {
    let (a, l, c) = (wide(application), wide(command_line), wide(cwd));
    create_process(a, l, c, inherit_handles, startup_info, info)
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
    match process::terminate(*kernel, code as i32) {
        Ok(()) => {
            o.process_code();
            TRUE
        }
        Err(_) => fail(werr::ACCESS_DENIED, FALSE),
    }
}
