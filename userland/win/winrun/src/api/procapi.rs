//! KERNEL32.dll: starting other programs, from Microsoft's public
//! documentation of `CreateProcess` and the process functions.
//!
//! A new Windows process is a new winrun process. winrun hands it a
//! "launch block": a memory object holding the program's FoddiOS path,
//! its command line and its current directory, separated by NUL bytes
//! (see `main::launch_block`). The new process gets the filesystem
//! service and no console window: its output goes to the system log,
//! prefixed with its name. Handles, environment blocks and console
//! sharing are not inherited yet.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::error;
use super::exports;
use super::kernel32::{fail, store};
use super::{cstr, utf16_to_string, wstr};
use crate::files::{self, Object, werr};
use crate::layout::{LAUNCH_BUFFER, page_up};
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
    CreateProcessA, CreateProcessW, GetExitCodeProcess, GetProcessId,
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
fn launch(path: &str, command_line: &str, cwd: &str) -> Result<(ipc::Handle, u32), u32> {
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
    let grants = [Grant::only(crate::VFS, rights::SEND | rights::GRANT), Grant::all(mem)];
    let result = process::spawn("winrun", &grants, [block.len() as u64, lang, 0, 0]);
    let _ = ipc::cap_close(mem);
    let child = result.map_err(|_| error::NOT_ENOUGH_MEMORY)?;
    Ok((child, process::pid(child) as u32))
}

/// The shared part of `CreateProcessA/W`, with the strings decoded.
fn create_process(
    application: Option<String>,
    command_line: Option<String>,
    cwd: Option<String>,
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
    let (child, pid) = match launch(&full, &line, &cwd) {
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
    _inherit_handles: BOOL,
    _flags: u32,
    _environment: u64,
    cwd: *const u8,
    _startup_info: u64,
    info: *mut ProcessInformation,
) -> BOOL {
    create_process(narrow(application), narrow(command_line), narrow(cwd), info)
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn CreateProcessW(
    application: *const u16,
    command_line: *mut u16,
    _process_attributes: u64,
    _thread_attributes: u64,
    _inherit_handles: BOOL,
    _flags: u32,
    _environment: u64,
    cwd: *const u16,
    _startup_info: u64,
    info: *mut ProcessInformation,
) -> BOOL {
    create_process(wide(application), wide(command_line), wide(cwd), info)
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
