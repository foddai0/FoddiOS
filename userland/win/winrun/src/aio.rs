//! Overlapped I/O (ADR-0132): reads, writes and connects that a program
//! starts with an `OVERLAPPED` and that finish later.
//!
//! winrun has no thread of its own to finish them. A started operation is
//! kept here and tried again from the waits (`sync::wait`,
//! `sync::wait_port`) and from `GetOverlappedResult`, which look every
//! few milliseconds while one is pending, as they do for sockets. When it
//! finishes, its `OVERLAPPED` gets the status and the byte count, its
//! event is set and, for a handle associated with a completion port, a
//! packet is posted there.
//!
//! `OVERLAPPED` (Microsoft's public documentation): `Internal` (the
//! status) at 0, `InternalHigh` (bytes) at 8, `Offset` and `OffsetHigh` at
//! 16 and 20, `hEvent` at 24.

use crate::files::{self, Object};
use crate::jobs::Packet;
use crate::sync::Waitable;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

/// `STATUS_PENDING`, in `Internal` while the operation runs.
pub const STATUS_PENDING: u64 = 0x103;
pub const ERROR_IO_INCOMPLETE: u32 = 996;
pub const ERROR_IO_PENDING: u32 = 997;
pub const ERROR_OPERATION_ABORTED: u32 = 995;
/// How often a wait tries pending operations again.
pub const POLL_MS: u64 = 5;

/// Win32 errors an operation ends with, and the NTSTATUS `Internal`
/// carries for each.
const STATUSES: [(u32, u64); 9] = [
    (ERROR_OPERATION_ABORTED, 0xC000_0120),
    (109, 0xC000_014B), // ERROR_BROKEN_PIPE, STATUS_PIPE_BROKEN
    (232, 0xC000_00B1), // ERROR_NO_DATA, STATUS_PIPE_CLOSING
    (233, 0xC000_00B0), // ERROR_PIPE_NOT_CONNECTED, STATUS_PIPE_DISCONNECTED
    (536, 0xC000_00B3), // ERROR_PIPE_LISTENING, STATUS_PIPE_LISTENING
    (6, 0xC000_0008),   // ERROR_INVALID_HANDLE, STATUS_INVALID_HANDLE
    (38, 0xC000_0011),  // ERROR_HANDLE_EOF, STATUS_END_OF_FILE
    (5, 0xC000_0022),   // ERROR_ACCESS_DENIED, STATUS_ACCESS_DENIED
    (112, 0xC000_007F), // ERROR_DISK_FULL, STATUS_DISK_FULL
];
const STATUS_UNSUCCESSFUL: u64 = 0xC000_0001;
/// ERROR_GEN_FAILURE, for a status not in the list.
const GEN_FAILURE: u32 = 31;

pub fn ntstatus(error: u32) -> u64 {
    if error == 0 {
        return 0;
    }
    STATUSES.iter().find(|s| s.0 == error).map_or(STATUS_UNSUCCESSFUL, |s| s.1)
}

pub fn win32(status: u64) -> u32 {
    if status == 0 {
        return 0;
    }
    STATUSES.iter().find(|s| s.1 == status).map_or(GEN_FAILURE, |s| s.0)
}

/// What a pending operation still has to do.
pub enum Op {
    /// Read at most `len` bytes into the program's buffer at `buf`.
    Read { buf: u64, len: usize },
    /// Write `len` bytes from `data`; `done` of them are written.
    Write { data: u64, len: usize, done: usize },
    /// Wait for a client (`ConnectNamedPipe`).
    Connect,
}

struct Pending {
    handle: u64,
    overlapped: u64,
    op: Op,
}

/// A handle associated with a completion port.
struct Bound {
    handle: u64,
    port: Weak<Waitable>,
    key: u64,
    /// `FILE_SKIP_COMPLETION_PORT_ON_SUCCESS`: what finishes at once posts
    /// nothing.
    skip_on_success: bool,
}

struct State {
    pending: Vec<Pending>,
    bound: Vec<Bound>,
}

static mut STATE: State = State { pending: Vec::new(), bound: Vec::new() };

fn state() -> &'static mut State {
    // SAFETY: only touched under the winrun lock, and no reference is kept
    // across a call that could come back here.
    unsafe { &mut *core::ptr::addr_of_mut!(STATE) }
}

/// The fields of an `OVERLAPPED` winrun reads and writes. `Internal`,
/// `InternalHigh` and `hEvent` have the size of a pointer, so a 32-bit
/// program's structure has them at other offsets (`Offset` and
/// `OffsetHigh` follow the first two, `hEvent` comes last).
#[derive(Clone, Copy)]
enum Field {
    Internal,
    InternalHigh,
    Offset,
    Event,
}

fn offset_of(field: Field) -> u64 {
    let w = if crate::win32::active() { 4 } else { 8 };
    match field {
        Field::Internal => 0,
        Field::InternalHigh => w,
        Field::Offset => 2 * w,
        Field::Event => 2 * w + 8,
    }
}

fn read_field(overlapped: u64, field: Field) -> u64 {
    let at = overlapped + offset_of(field);
    // SAFETY: the program passed an OVERLAPPED (20 bytes for a 32-bit
    // program, 32 otherwise).
    unsafe {
        match (field, crate::win32::active()) {
            (Field::Offset, _) => (at as *const u64).read_unaligned(),
            // A 32-bit handle is sign-extended, as the thunks do.
            (Field::Event, true) => (at as *const i32).read_unaligned() as i64 as u64,
            (_, true) => (at as *const u32).read_unaligned() as u64,
            (_, false) => (at as *const u64).read_unaligned(),
        }
    }
}

fn write_field(overlapped: u64, field: Field, v: u64) {
    let at = overlapped + offset_of(field);
    // SAFETY: as in `read_field`; the program keeps it until the end.
    unsafe {
        if crate::win32::active() {
            (at as *mut u32).write_unaligned(v as u32)
        } else {
            (at as *mut u64).write_unaligned(v)
        }
    }
}

/// The status and the byte count of an `OVERLAPPED`.
pub fn result(overlapped: u64) -> (u64, u64) {
    (read_field(overlapped, Field::Internal), read_field(overlapped, Field::InternalHigh))
}

/// Stores a status and a byte count in an `OVERLAPPED`.
pub fn store_result(overlapped: u64, status: u64, bytes: u64) {
    write_field(overlapped, Field::InternalHigh, bytes);
    write_field(overlapped, Field::Internal, status);
}

/// The file offset an `OVERLAPPED` asks for (`Offset`, `OffsetHigh`).
pub fn file_offset(overlapped: u64) -> u64 {
    read_field(overlapped, Field::Offset)
}

pub fn event(overlapped: u64) -> u64 {
    read_field(overlapped, Field::Event)
}

fn set_event(overlapped: u64, on: bool) {
    // The low bit of hEvent asks for no completion packet; the rest is
    // the handle.
    let h = event(overlapped) & !1;
    if h != 0
        && let Some(Object::Waitable(w)) = files::get(h)
    {
        w.set_event(on);
    }
}

/// Associates `handle` with completion port `port`.
pub fn bind(handle: u64, port: &Arc<Waitable>, key: u64) {
    let s = state();
    s.bound.retain(|b| b.handle != handle);
    s.bound.push(Bound { handle, port: Arc::downgrade(port), key, skip_on_success: false });
}

/// `SetFileCompletionNotificationModes`.
pub fn set_skip_on_success(handle: u64, on: bool) {
    if let Some(b) = state().bound.iter_mut().find(|b| b.handle == handle) {
        b.skip_on_success = on;
    }
}

/// An operation starts: `Internal` says pending, the event is reset.
pub fn begin(overlapped: u64) {
    write_field(overlapped, Field::Internal, STATUS_PENDING);
    write_field(overlapped, Field::InternalHigh, 0);
    set_event(overlapped, false);
}

/// The operation of `overlapped` on `handle` ended with `error` (0 for
/// success) after `bytes` bytes. `at_once`: it ended in the call that
/// started it, which then returns its result itself.
pub fn finish(handle: u64, overlapped: u64, bytes: u64, error: u32, at_once: bool) {
    store_result(overlapped, ntstatus(error), bytes);
    set_event(overlapped, true);
    // A call that fails at once posts nothing; one that succeeds at once
    // posts unless the handle asked not to.
    if at_once && error != 0 {
        return;
    }
    if event(overlapped) & 1 != 0 {
        return;
    }
    let Some(b) = state().bound.iter().find(|b| b.handle == handle) else { return };
    if at_once && b.skip_on_success {
        return;
    }
    let (key, port) = (b.key, b.port.upgrade());
    if let Some(port) = port {
        crate::jobs::post(&port, Packet { bytes: bytes as u32, key, overlapped, error });
    }
}

/// Keeps an operation that could not finish at once.
pub fn queue(handle: u64, overlapped: u64, op: Op) {
    state().pending.push(Pending { handle, overlapped, op });
}

/// Whether a write (`write` true) or a read on `handle` is still pending:
/// a new one must wait behind it, since a byte stream keeps the order in
/// which the operations were issued.
pub fn queued(handle: u64, write: bool) -> bool {
    state().pending.iter().any(|p| {
        p.handle == handle
            && match p.op {
                Op::Write { .. } => write,
                Op::Read { .. } => !write,
                Op::Connect => false,
            }
    })
}

/// Whether an operation is pending (so waits look again soon).
pub fn pending() -> bool {
    !state().pending.is_empty()
}

/// Tries every pending operation again.
pub fn poll() {
    if !pending() {
        return;
    }
    let list = core::mem::take(&mut state().pending);
    let mut done = Vec::new();
    // Handles whose earlier write (or read) is still unfinished: later ones
    // wait their turn, in the order they were issued.
    let mut busy: Vec<(u64, bool)> = Vec::new();
    for mut p in list {
        let kind = match p.op {
            Op::Write { .. } => Some(true),
            Op::Read { .. } => Some(false),
            Op::Connect => None,
        };
        if let Some(k) = kind
            && busy.contains(&(p.handle, k))
        {
            state().pending.push(p);
            continue;
        }
        match crate::npipe::progress(p.handle, &mut p.op) {
            Some((bytes, error)) => done.push((p.handle, p.overlapped, bytes, error)),
            None => {
                if let Some(k) = kind {
                    busy.push((p.handle, k));
                }
                state().pending.push(p)
            }
        }
    }
    for (handle, overlapped, bytes, error) in done {
        finish(handle, overlapped, bytes, error, false);
    }
}

/// Cancels the pending operations of `handle` (only that of `overlapped`
/// when given): they end with `ERROR_OPERATION_ABORTED`. Returns how many.
pub fn cancel(handle: u64, overlapped: Option<u64>) -> usize {
    let list = core::mem::take(&mut state().pending);
    let (gone, kept): (Vec<Pending>, Vec<Pending>) = list
        .into_iter()
        .partition(|p| p.handle == handle && overlapped.is_none_or(|o| o == p.overlapped));
    state().pending = kept;
    for p in &gone {
        let bytes = match p.op {
            Op::Write { done, .. } => done as u64,
            _ => 0,
        };
        finish(p.handle, p.overlapped, bytes, ERROR_OPERATION_ABORTED, false);
    }
    gone.len()
}

/// The handle was closed: what it had pending is cancelled and its port
/// association ends.
pub fn closed(handle: u64) {
    cancel(handle, None);
    state().bound.retain(|b| b.handle != handle);
}
