//! KERNEL32.dll: named pipes and overlapped I/O, from Microsoft's public
//! documentation of each function (ADR-0132). The pipes themselves are in
//! `crate::npipe`, the pending operations in `crate::aio`.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use super::fileapi::{a, w};
use super::kernel32::{fail, store};
use crate::aio::{self, Op};
use crate::files::{self, Object};
use crate::npipe::{self, Pipe};
use crate::pipe::Try;
use crate::process::set_last_error;
use crate::sync;
use alloc::boxed::Box;
use alloc::string::String;
use libfoddi::syscall;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;
const INVALID_HANDLE_VALUE: u64 = u64::MAX;

exports! {
    CancelIo, CancelIoEx, ConnectNamedPipe, CreateNamedPipeA, CreateNamedPipeW,
    DisconnectNamedPipe, GetNamedPipeInfo, GetOverlappedResult, GetOverlappedResultEx,
    SetFileCompletionNotificationModes, SetNamedPipeHandleState, WaitNamedPipeA, WaitNamedPipeW,
}

pub const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
const PIPE_ACCESS_DUPLEX: u32 = 3;
const PIPE_TYPE_MESSAGE: u32 = 4;
const PIPE_SERVER_END: u32 = 1;
const PIPE_UNLIMITED_INSTANCES: u32 = 255;
const ERROR_INVALID_NAME: u32 = 123;
const ERROR_SEM_TIMEOUT: u32 = 121;
const ERROR_NOT_FOUND: u32 = 1168;
const WAIT_TIMEOUT: u32 = 258;
const INFINITE: u32 = u32::MAX;
/// `NMPWAIT_USE_DEFAULT_WAIT`: the server's default time-out, which
/// winrun does not keep; 50 ms as on Windows when none was given.
const NMPWAIT_USE_DEFAULT_WAIT: u32 = 0;
const DEFAULT_WAIT_MS: u32 = 50;

fn create(name: String, open_mode: u32, pipe_mode: u32, max: u32, out: u32, inn: u32) -> u64 {
    let Some(pipe_name) = npipe::pipe_name(&name) else {
        return fail(ERROR_INVALID_NAME, INVALID_HANDLE_VALUE);
    };
    if open_mode & PIPE_ACCESS_DUPLEX == 0 || max == 0 || max > PIPE_UNLIMITED_INSTANCES {
        return fail(super::error::INVALID_PARAMETER, INVALID_HANDLE_VALUE);
    }
    match npipe::create(pipe_name, open_mode & FILE_FLAG_FIRST_PIPE_INSTANCE != 0, max) {
        Ok(mut p) => {
            p.overlapped = open_mode & FILE_FLAG_OVERLAPPED != 0;
            p.mode = pipe_mode;
            p.out_size = out;
            p.in_size = inn;
            set_last_error(0);
            files::insert(Object::NamedPipe(Box::new(p)))
        }
        Err(e) => fail(e, INVALID_HANDLE_VALUE),
    }
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn CreateNamedPipeW(
    name: *const u16,
    open_mode: u32,
    pipe_mode: u32,
    max: u32,
    out: u32,
    inn: u32,
    _timeout: u32,
    sec: u64,
) -> u64 {
    super::kernel32::inheriting(sec, create(w(name), open_mode, pipe_mode, max, out, inn))
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn CreateNamedPipeA(
    name: *const u8,
    open_mode: u32,
    pipe_mode: u32,
    max: u32,
    out: u32,
    inn: u32,
    _timeout: u32,
    sec: u64,
) -> u64 {
    super::kernel32::inheriting(sec, create(a(name), open_mode, pipe_mode, max, out, inn))
}

/// `CreateFile` of `\\.\pipe\NAME`: the client end.
pub(super) fn open_client(name: &str, flags: u32) -> u64 {
    match npipe::open(name) {
        Ok(mut p) => {
            p.overlapped = flags & FILE_FLAG_OVERLAPPED != 0;
            set_last_error(0);
            files::insert(Object::NamedPipe(Box::new(p)))
        }
        Err(e) => fail(e, INVALID_HANDLE_VALUE),
    }
}

extern "win64" fn ConnectNamedPipe(handle: u64, overlapped: u64) -> BOOL {
    let Some(p) = npipe::get(handle) else { return fail(super::error::INVALID_HANDLE, FALSE) };
    if !p.server {
        return fail(super::error::INVALID_PARAMETER, FALSE);
    }
    match p.connect_state() {
        // A client came before the call: Windows says so with an error.
        Some(Ok(())) => return fail(npipe::ERROR_PIPE_CONNECTED, FALSE),
        Some(Err(e)) => return fail(e, FALSE),
        None => {}
    }
    if p.overlapped && overlapped != 0 {
        aio::begin(overlapped);
        aio::queue(handle, overlapped, Op::Connect);
        return fail(aio::ERROR_IO_PENDING, FALSE);
    }
    match p.wait_client() {
        Ok(()) => TRUE,
        Err(e) => fail(e, FALSE),
    }
}

extern "win64" fn DisconnectNamedPipe(handle: u64) -> BOOL {
    let Some(p) = npipe::get(handle) else { return fail(super::error::INVALID_HANDLE, FALSE) };
    aio::cancel(handle, None);
    match p.disconnect() {
        Ok(()) => TRUE,
        Err(e) => fail(e, FALSE),
    }
}

fn wait_named(name: String, timeout_ms: u32) -> BOOL {
    let Some(pipe_name) = npipe::pipe_name(&name) else { return fail(ERROR_INVALID_NAME, FALSE) };
    let timeout = if timeout_ms == NMPWAIT_USE_DEFAULT_WAIT { DEFAULT_WAIT_MS } else { timeout_ms };
    let start = syscall::uptime_ms();
    loop {
        match npipe::free_instance(pipe_name) {
            None => return fail(super::error::FILE_NOT_FOUND, FALSE),
            Some(true) => return TRUE,
            Some(false) => {}
        }
        if timeout != INFINITE && syscall::uptime_ms() - start >= timeout as u64 {
            return fail(ERROR_SEM_TIMEOUT, FALSE);
        }
        sync::wait(&[], false, 10);
    }
}

extern "win64" fn WaitNamedPipeW(name: *const u16, timeout_ms: u32) -> BOOL {
    wait_named(w(name), timeout_ms)
}

extern "win64" fn WaitNamedPipeA(name: *const u8, timeout_ms: u32) -> BOOL {
    wait_named(a(name), timeout_ms)
}

extern "win64" fn GetNamedPipeInfo(
    handle: u64,
    flags: *mut u32,
    out_size: *mut u32,
    in_size: *mut u32,
    max: *mut u32,
) -> BOOL {
    let Some(p) = npipe::get(handle) else { return fail(super::error::INVALID_HANDLE, FALSE) };
    let end = if p.server { PIPE_SERVER_END } else { 0 };
    store(flags, end | (p.mode & PIPE_TYPE_MESSAGE));
    store(out_size, p.out_size);
    store(in_size, p.in_size);
    store(max, p.max_instances);
    TRUE
}

/// Accepted; reads stay in byte mode (see `npipe`).
extern "win64" fn SetNamedPipeHandleState(
    handle: u64,
    _mode: u64,
    _max: u64,
    _timeout: u64,
) -> BOOL {
    if npipe::get(handle).is_none() {
        return fail(super::error::INVALID_HANDLE, FALSE);
    }
    TRUE
}

/// The end of the operation of `overlapped`, waiting at most `timeout_ms`.
fn overlapped_result(overlapped: u64, bytes: *mut u32, timeout_ms: u32) -> BOOL {
    if overlapped == 0 {
        return fail(super::error::INVALID_PARAMETER, FALSE);
    }
    let start = syscall::uptime_ms();
    loop {
        aio::poll();
        let (status, n) = aio::result(overlapped);
        if status != aio::STATUS_PENDING {
            store(bytes, n as u32);
            return match aio::win32(status) {
                0 => TRUE,
                e => fail(e, FALSE),
            };
        }
        if timeout_ms == 0 {
            return fail(aio::ERROR_IO_INCOMPLETE, FALSE);
        }
        if timeout_ms != INFINITE && syscall::uptime_ms() - start >= timeout_ms as u64 {
            return fail(WAIT_TIMEOUT, FALSE);
        }
        sync::wait(&[], false, aio::POLL_MS as u32);
    }
}

extern "win64" fn GetOverlappedResult(
    _handle: u64,
    overlapped: u64,
    bytes: *mut u32,
    wait: BOOL,
) -> BOOL {
    overlapped_result(overlapped, bytes, if wait != 0 { INFINITE } else { 0 })
}

extern "win64" fn GetOverlappedResultEx(
    _handle: u64,
    overlapped: u64,
    bytes: *mut u32,
    timeout_ms: u32,
    _alertable: BOOL,
) -> BOOL {
    overlapped_result(overlapped, bytes, timeout_ms)
}

extern "win64" fn CancelIo(handle: u64) -> BOOL {
    if files::get(handle).is_none() {
        return fail(super::error::INVALID_HANDLE, FALSE);
    }
    aio::cancel(handle, None);
    TRUE
}

extern "win64" fn CancelIoEx(handle: u64, overlapped: u64) -> BOOL {
    if files::get(handle).is_none() {
        return fail(super::error::INVALID_HANDLE, FALSE);
    }
    if aio::cancel(handle, (overlapped != 0).then_some(overlapped)) == 0 {
        return fail(ERROR_NOT_FOUND, FALSE);
    }
    TRUE
}

/// `FILE_SKIP_COMPLETION_PORT_ON_SUCCESS` (1) is kept; skipping the
/// handle's event (2) changes nothing, as winrun does not signal file
/// handles.
extern "win64" fn SetFileCompletionNotificationModes(handle: u64, flags: u8) -> BOOL {
    if files::get(handle).is_none() {
        return fail(super::error::INVALID_HANDLE, FALSE);
    }
    aio::set_skip_on_success(handle, flags & 1 != 0);
    TRUE
}

/// `ReadFile` on a named pipe.
pub(super) fn read(p: &Pipe, handle: u64, out: &mut [u8], read: *mut u32, overlapped: u64) -> BOOL {
    if !(p.overlapped && overlapped != 0) {
        return match p.read(out) {
            Ok(n) => {
                store(read, n as u32);
                done_at_once(handle, overlapped, n, 0)
            }
            Err(e) => fail(e, FALSE),
        };
    }
    aio::begin(overlapped);
    if aio::queued(handle, false) {
        // An earlier read waits: this one comes after it.
        aio::queue(handle, overlapped, Op::Read { buf: out.as_mut_ptr() as u64, len: out.len() });
        return fail(aio::ERROR_IO_PENDING, FALSE);
    }
    match p.try_read(out) {
        Ok(Try::Done(n)) => {
            store(read, n as u32);
            done_at_once(handle, overlapped, n, 0)
        }
        Ok(Try::WouldBlock) => {
            aio::queue(
                handle,
                overlapped,
                Op::Read { buf: out.as_mut_ptr() as u64, len: out.len() },
            );
            fail(aio::ERROR_IO_PENDING, FALSE)
        }
        Err(e) => {
            aio::finish(handle, overlapped, 0, e, true);
            fail(e, FALSE)
        }
    }
}

/// `WriteFile` on a named pipe.
pub(super) fn write(
    p: &Pipe,
    handle: u64,
    data: &[u8],
    written: *mut u32,
    overlapped: u64,
) -> BOOL {
    if !(p.overlapped && overlapped != 0) {
        return match p.write(data) {
            Ok(n) => {
                store(written, n as u32);
                done_at_once(handle, overlapped, n, 0)
            }
            Err(e) => fail(e, FALSE),
        };
    }
    aio::begin(overlapped);
    if aio::queued(handle, true) {
        // An earlier write is not all in the pipe yet: this one's bytes go
        // after it.
        aio::queue(
            handle,
            overlapped,
            Op::Write { data: data.as_ptr() as u64, len: data.len(), done: 0 },
        );
        return fail(aio::ERROR_IO_PENDING, FALSE);
    }
    let done = match p.try_write(data) {
        Ok(Try::Done(n)) => n,
        Ok(Try::WouldBlock) => 0,
        Err(e) => {
            aio::finish(handle, overlapped, 0, e, true);
            return fail(e, FALSE);
        }
    };
    if done == data.len() {
        store(written, done as u32);
        return done_at_once(handle, overlapped, done, 0);
    }
    aio::queue(handle, overlapped, Op::Write { data: data.as_ptr() as u64, len: data.len(), done });
    fail(aio::ERROR_IO_PENDING, FALSE)
}

/// A read or write with an `OVERLAPPED` that ended in the call.
fn done_at_once(handle: u64, overlapped: u64, n: usize, error: u32) -> BOOL {
    if overlapped != 0 {
        aio::finish(handle, overlapped, n as u64, error, true);
    }
    set_last_error(0);
    TRUE
}
