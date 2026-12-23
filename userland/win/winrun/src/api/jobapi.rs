//! KERNEL32.dll: job objects and I/O completion ports, from Microsoft's
//! public documentation of each function and of the `JOBOBJECT_*`
//! structures (ADR-0130). What a job carries out is described in
//! `crate::jobs`.
//!
//! A completion port holds packets that `PostQueuedCompletionStatus`,
//! jobs and the overlapped I/O of handles associated with it (`aio`,
//! ADR-0132) post.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::error;
use super::exports;
use super::kernel32::{fail, store};
use crate::files::{self, Object};
use crate::jobs::{self, Limits, Packet};
use crate::process::{CURRENT_PROCESS, set_last_error};
use crate::sync::{self, Kind, Waitable};
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use libfoddi::syscall;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

exports! {
    AssignProcessToJobObject, CreateIoCompletionPort, CreateJobObjectA, CreateJobObjectW,
    GetQueuedCompletionStatus, GetQueuedCompletionStatusEx, IsProcessInJob,
    PostQueuedCompletionStatus, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
}

const INVALID_HANDLE_VALUE: u64 = u64::MAX;
const WAIT_TIMEOUT: u32 = 258;

/// `JOBOBJECTINFOCLASS` values winrun knows.
const BASIC_ACCOUNTING: u32 = 1;
const BASIC_LIMIT: u32 = 2;
const BASIC_PROCESS_ID_LIST: u32 = 3;
const BASIC_UI_RESTRICTIONS: u32 = 4;
const ASSOCIATE_COMPLETION_PORT: u32 = 7;
const EXTENDED_LIMIT: u32 = 9;

/// Sizes of the structures, for 64-bit programs.
const BASIC_LIMIT_SIZE: usize = 64;
const EXTENDED_LIMIT_SIZE: usize = 144;
const ACCOUNTING_SIZE: usize = 48;

fn waitable(handle: u64) -> Option<Arc<Waitable>> {
    match files::get(handle)? {
        Object::Waitable(w) => Some(w.clone()),
        _ => None,
    }
}

fn job(handle: u64) -> Option<Arc<Waitable>> {
    waitable(handle).filter(|w| matches!(w.kind(), Kind::Job(_)))
}

fn port(handle: u64) -> Option<Arc<Waitable>> {
    waitable(handle).filter(|w| matches!(w.kind(), Kind::Port(_)))
}

fn with_job<T>(handle: u64, f: impl FnOnce(&mut jobs::Job) -> T) -> Option<T> {
    let w = job(handle)?;
    match w.kind() {
        Kind::Job(j) => Some(f(j)),
        _ => None,
    }
}

// ---- Jobs ---------------------------------------------------------------

/// The name, if any, is not kept: a job is reached by its handle only.
extern "win64" fn CreateJobObjectW(_security: *const u8, _name: *const u16) -> u64 {
    set_last_error(0);
    files::insert(Object::Waitable(jobs::create()))
}

extern "win64" fn CreateJobObjectA(security: *const u8, _name: *const u8) -> u64 {
    CreateJobObjectW(security, core::ptr::null())
}

extern "win64" fn AssignProcessToJobObject(job_handle: u64, process: u64) -> BOOL {
    let Some(w) = job(job_handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    let (object, pid) = if process == CURRENT_PROCESS {
        (None, syscall::getpid() as u32)
    } else {
        let Some(o) = waitable(process) else { return fail(error::INVALID_HANDLE, FALSE) };
        let Kind::Process { pid, .. } = *o.kind() else {
            return fail(error::INVALID_HANDLE, FALSE);
        };
        if o.process_code().is_some() {
            return fail(error::ACCESS_DENIED, FALSE);
        }
        (Some(o), pid)
    };
    let Kind::Job(j) = w.kind() else { return FALSE };
    match j.assign(object, pid) {
        Ok(()) => TRUE,
        Err(e) => fail(e, FALSE),
    }
}

extern "win64" fn TerminateJobObject(job_handle: u64, code: u32) -> BOOL {
    match with_job(job_handle, |j| j.terminate(code)) {
        Some(_) => TRUE,
        None => fail(error::INVALID_HANDLE, FALSE),
    }
}

/// `job` 0 asks whether the process is in any job.
extern "win64" fn IsProcessInJob(process: u64, job_handle: u64, result: *mut BOOL) -> BOOL {
    if result.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let pid = if process == CURRENT_PROCESS {
        syscall::getpid() as u32
    } else {
        match waitable(process).map(|o| match *o.kind() {
            Kind::Process { pid, .. } => Some(pid),
            _ => None,
        }) {
            Some(Some(pid)) => pid,
            _ => return fail(error::INVALID_HANDLE, FALSE),
        }
    };
    let inside = if job_handle == 0 {
        (process == CURRENT_PROCESS && jobs::in_job()) || {
            jobs::poll();
            jobs::any_has(pid)
        }
    } else {
        match with_job(job_handle, |j| j.has(pid)) {
            Some(i) => i,
            None => return fail(error::INVALID_HANDLE, FALSE),
        }
    };
    // SAFETY: checked above; the program passes room for a BOOL.
    unsafe { result.write_unaligned(inside as BOOL) };
    TRUE
}

fn read<T: Copy>(p: *const u8, at: usize) -> T {
    // SAFETY: the callers checked that the program's buffer holds `at`
    // plus the size of `T`.
    unsafe { (p.add(at) as *const T).read_unaligned() }
}

fn write<T: Copy>(p: *mut u8, at: usize, v: T) {
    // SAFETY: as for `read`.
    unsafe { (p.add(at) as *mut T).write_unaligned(v) }
}

fn read_basic(info: *const u8, l: &mut Limits) {
    l.process_time = read(info, 0);
    l.job_time = read(info, 8);
    l.flags = read(info, 16);
    l.min_working_set = read(info, 24);
    l.max_working_set = read(info, 32);
    l.active = read(info, 40);
    l.affinity = read(info, 48);
    l.priority = read(info, 56);
    l.scheduling = read(info, 60);
}

fn write_basic(info: *mut u8, l: &Limits) {
    // SAFETY: the callers checked the size.
    unsafe { core::ptr::write_bytes(info, 0, BASIC_LIMIT_SIZE) };
    write(info, 0, l.process_time);
    write(info, 8, l.job_time);
    write(info, 16, l.flags);
    write(info, 24, l.min_working_set);
    write(info, 32, l.max_working_set);
    write(info, 40, l.active);
    write(info, 48, l.affinity);
    write(info, 56, l.priority);
    write(info, 60, l.scheduling);
}

extern "win64" fn SetInformationJobObject(
    job_handle: u64,
    class: u32,
    info: *const u8,
    len: u32,
) -> BOOL {
    let Some(w) = job(job_handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    let Kind::Job(j) = w.kind() else { return FALSE };
    let len = len as usize;
    let need = match class {
        BASIC_LIMIT => BASIC_LIMIT_SIZE,
        EXTENDED_LIMIT => EXTENDED_LIMIT_SIZE,
        BASIC_UI_RESTRICTIONS => 4,
        ASSOCIATE_COMPLETION_PORT => 16,
        _ => return fail(error::INVALID_PARAMETER, FALSE),
    };
    if info.is_null() || len < need {
        return fail(error::BAD_LENGTH, FALSE);
    }
    match class {
        BASIC_LIMIT | EXTENDED_LIMIT => {
            let mut l = j.limits;
            read_basic(info, &mut l);
            if class == EXTENDED_LIMIT {
                l.process_memory = read(info, 112);
                l.job_memory = read(info, 120);
            } else {
                // The basic structure has room only for the basic flags.
                l.flags &= 0xff;
            }
            j.limits = l;
            j.limits_changed();
        }
        BASIC_UI_RESTRICTIONS => {
            j.limits.ui = read(info, 0);
            j.limits_changed();
        }
        _ => {
            let key: u64 = read(info, 0);
            let Some(p) = port(read(info, 8)) else { return fail(error::INVALID_PARAMETER, FALSE) };
            j.set_port(&p, key);
        }
    }
    TRUE
}

/// `job` 0 asks about the job this process is in.
extern "win64" fn QueryInformationJobObject(
    job_handle: u64,
    class: u32,
    info: *mut u8,
    len: u32,
    returned: *mut u32,
) -> BOOL {
    let len = len as usize;
    let mut own = Limits::default();
    let w = if job_handle == 0 {
        let Some((flags, memory, ui)) = jobs::own_limits() else {
            return fail(error::ACCESS_DENIED, FALSE);
        };
        own.flags = flags;
        own.process_memory = memory;
        own.ui = ui;
        None
    } else {
        match job(job_handle) {
            Some(w) => Some(w),
            None => return fail(error::INVALID_HANDLE, FALSE),
        }
    };
    let j = w.as_ref().and_then(|w| match w.kind() {
        Kind::Job(j) => {
            j.poll_now();
            Some(&**j)
        }
        _ => None,
    });
    let limits = j.map_or(own, |j| j.limits);
    let pids = j.map(|j| j.pids()).unwrap_or_default();
    let need = match class {
        BASIC_ACCOUNTING => ACCOUNTING_SIZE,
        BASIC_LIMIT => BASIC_LIMIT_SIZE,
        EXTENDED_LIMIT => EXTENDED_LIMIT_SIZE,
        BASIC_UI_RESTRICTIONS => 4,
        BASIC_PROCESS_ID_LIST => 8,
        _ => return fail(error::INVALID_PARAMETER, FALSE),
    };
    if info.is_null() || len < need {
        return fail(error::BAD_LENGTH, FALSE);
    }
    let written = match class {
        BASIC_ACCOUNTING => {
            // SAFETY: checked above.
            unsafe { core::ptr::write_bytes(info, 0, ACCOUNTING_SIZE) };
            write(info, 36, j.map_or(1, |j| j.total));
            write(info, 40, j.map_or(1, |j| j.active()));
            write(info, 44, j.map_or(0, |j| j.terminated));
            ACCOUNTING_SIZE
        }
        BASIC_LIMIT | EXTENDED_LIMIT => {
            write_basic(info, &limits);
            if class == EXTENDED_LIMIT {
                // SAFETY: checked above.
                unsafe { core::ptr::write_bytes(info.add(BASIC_LIMIT_SIZE), 0, 80) };
                write(info, 112, limits.process_memory);
                write(info, 120, limits.job_memory);
                EXTENDED_LIMIT_SIZE
            } else {
                BASIC_LIMIT_SIZE
            }
        }
        BASIC_UI_RESTRICTIONS => {
            write(info, 0, limits.ui);
            4
        }
        _ => {
            let room = (len - 8) / 8;
            write(info, 0, pids.len() as u32);
            write(info, 4, pids.len().min(room) as u32);
            for (i, pid) in pids.iter().take(room).enumerate() {
                write(info, 8 + 8 * i, *pid as u64);
            }
            let w = 8 + 8 * pids.len().min(room);
            if pids.len() > room {
                store(returned, w as u32);
                return fail(error::MORE_DATA, FALSE);
            }
            w
        }
    };
    store(returned, written as u32);
    TRUE
}

// ---- Completion ports ---------------------------------------------------

/// A new port (no file), or `existing` with `file` associated. File I/O
/// does not reach a port yet (ADR-0130), so an association is only
/// accepted.
extern "win64" fn CreateIoCompletionPort(file: u64, existing: u64, key: u64, _threads: u32) -> u64 {
    let target = if existing == 0 {
        files::insert(Object::Waitable(Arc::new(Waitable::new(Kind::Port(VecDeque::new())))))
    } else if port(existing).is_some() {
        existing
    } else {
        return fail(error::INVALID_PARAMETER, 0);
    };
    if file != INVALID_HANDLE_VALUE {
        if files::get(file).is_none() {
            return fail(error::INVALID_HANDLE, 0);
        }
        if let Some(p) = port(target) {
            crate::aio::bind(file, &p, key);
        }
    }
    set_last_error(0);
    target
}

extern "win64" fn PostQueuedCompletionStatus(
    port_handle: u64,
    bytes: u32,
    key: u64,
    overlapped: u64,
) -> BOOL {
    match port(port_handle) {
        Some(p) => {
            jobs::post(&p, Packet { bytes, key, overlapped, error: 0 });
            TRUE
        }
        None => fail(error::INVALID_HANDLE, FALSE),
    }
}

fn put64(out: *mut u64, v: u64) {
    if !out.is_null() {
        // SAFETY: the program passed a pointer to a ULONG_PTR or pointer.
        unsafe { out.write_unaligned(v) };
    }
}

extern "win64" fn GetQueuedCompletionStatus(
    port_handle: u64,
    bytes: *mut u32,
    key: *mut u64,
    overlapped: *mut u64,
    timeout_ms: u32,
) -> BOOL {
    let Some(p) = port(port_handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    match sync::wait_port(&p, timeout_ms) {
        Some(packet) => {
            store(bytes, packet.bytes);
            put64(key, packet.key);
            put64(overlapped, packet.overlapped);
            // A packet of an operation that failed: FALSE with its error.
            if packet.error != 0 {
                return fail(packet.error, FALSE);
            }
            set_last_error(0);
            TRUE
        }
        None => {
            put64(overlapped, 0);
            fail(WAIT_TIMEOUT, FALSE)
        }
    }
}

/// `OVERLAPPED_ENTRY`: key, overlapped pointer, internal, byte count.
const ENTRY_SIZE: usize = 32;

extern "win64" fn GetQueuedCompletionStatusEx(
    port_handle: u64,
    entries: *mut u8,
    count: u32,
    removed: *mut u32,
    timeout_ms: u32,
    _alertable: BOOL,
) -> BOOL {
    let Some(p) = port(port_handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    if entries.is_null() || count == 0 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let mut n = 0;
    let mut timeout = timeout_ms;
    while (n as u32) < count {
        let Some(packet) = sync::wait_port(&p, timeout) else { break };
        let e = n * ENTRY_SIZE;
        write(entries, e, packet.key);
        write(entries, e + 8, packet.overlapped);
        write(entries, e + 16, crate::aio::ntstatus(packet.error));
        write(entries, e + 24, packet.bytes);
        n += 1;
        // After the first packet, take only those already there.
        timeout = 0;
    }
    store(removed, n as u32);
    if n == 0 {
        return fail(WAIT_TIMEOUT, FALSE);
    }
    TRUE
}
