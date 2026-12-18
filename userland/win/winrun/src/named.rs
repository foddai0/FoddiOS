//! The client side of `winobj`, the server of named objects shared by all
//! winrun processes (`libfoddi::winobj`, `docs/abi/winobj.md`).
//!
//! The connection is made at the first named object. Names are passed as
//! Windows gives them, minus the `Local\` or `Global\` prefix: FoddiOS has
//! one session, so both name the same object, and `Global\` objects are
//! not shared with other sessions because there are none.

use crate::layout::NAMED_BUFFER;
use alloc::string::String;
use core::cell::UnsafeCell;
use libfoddi::fs::{self, VFS_LOOKUP};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::syscall::EINVAL;
use libfoddi::winobj::{self, *};

struct Connection {
    server: Handle,
    buf: &'static mut [u8],
}

struct Shared(UnsafeCell<Option<Connection>>);

// SAFETY: only used under the winrun lock.
unsafe impl Sync for Shared {}

static CONNECTION: Shared = Shared(UnsafeCell::new(None));

fn connection() -> Result<&'static mut Connection, i64> {
    // SAFETY: under the winrun lock; no reference is kept across calls.
    let c = unsafe { &mut *CONNECTION.0.get() };
    if c.is_none() {
        let mut msg = Message::new(VFS_LOOKUP);
        fs::pack_name(winobj::SERVICE, &mut msg)?;
        ipc::call(crate::VFS, &mut msg)?;
        fs::check(&msg)?;
        let server = msg.cap as Handle;
        let mem = ipc::mem_create(BUF_SIZE as u64)?;
        ipc::mem_map(mem, NAMED_BUFFER)?;
        let mut msg = Message::new(ATTACH);
        msg.cap = mem as u64;
        ipc::call(server, &mut msg)?;
        let _ = ipc::cap_close(mem);
        fs::check(&msg)?;
        // SAFETY: the object was just mapped there, writable, BUF_SIZE
        // bytes, and nothing else uses that range.
        let buf = unsafe { core::slice::from_raw_parts_mut(NAMED_BUFFER as *mut u8, BUF_SIZE) };
        *c = Some(Connection { server, buf });
    }
    Ok(c.as_mut().unwrap())
}

fn call(mut msg: Message) -> Result<Message, i64> {
    let c = connection()?;
    ipc::call(c.server, &mut msg)?;
    fs::check(&msg)?;
    Ok(msg)
}

/// The name an object is known by in `winobj`.
pub fn canonical(name: &str) -> &str {
    name.strip_prefix("Local\\").or_else(|| name.strip_prefix("Global\\")).unwrap_or(name)
}

/// What [`create`] and [`open`] answer.
pub struct Found {
    pub id: u64,
    pub existed: bool,
    /// A mapping's size and memory object (when it existed already).
    pub size: u64,
    pub mem: Option<Handle>,
}

fn create_or_open(
    label: u64,
    kind: u64,
    name: &str,
    args: [u64; 3],
    mem: Option<Handle>,
) -> Result<Found, i64> {
    let name = canonical(name).as_bytes();
    if name.is_empty() || name.len() > NAME_MAX {
        return Err(EINVAL);
    }
    let c = connection()?;
    c.buf[..name.len()].copy_from_slice(name);
    let mut msg = Message::new(label);
    msg.data[0] = kind;
    msg.data[1] = name.len() as u64;
    msg.data[2..5].copy_from_slice(&args);
    msg.cap = mem.map_or(NO_CAP, |m| m as u64);
    let r = call(msg)?;
    Ok(Found {
        id: r.data[0],
        existed: r.data[1] != 0,
        size: r.data[2],
        mem: (r.cap != NO_CAP).then_some(r.cap as Handle),
    })
}

/// Creates the named object or opens it when it exists. `args`: see
/// `winobj::CREATE`.
pub fn create(kind: u64, name: &str, args: [u64; 3], mem: Option<Handle>) -> Result<Found, i64> {
    create_or_open(CREATE, kind, name, args, mem)
}

pub fn open(kind: u64, name: &str) -> Result<Found, i64> {
    create_or_open(OPEN, kind, name, [0; 3], None)
}

pub fn close(id: u64) {
    let mut msg = Message::new(CLOSE);
    msg.data[0] = id;
    let _ = call(msg);
}

/// Tries to take objects `ids` for thread `thread`: the index taken (0
/// for `all`) and whether it was an abandoned mutex, or `None`.
pub fn try_wait(ids: &[u64], all: bool, thread: u32) -> Result<Option<(usize, bool)>, i64> {
    let c = connection()?;
    if ids.is_empty() || ids.len() > MAX_WAIT {
        return Err(EINVAL);
    }
    for (i, id) in ids.iter().enumerate() {
        c.buf[i * 8..i * 8 + 8].copy_from_slice(&id.to_le_bytes());
    }
    let mut msg = Message::new(TRY_WAIT);
    msg.data[0] = thread as u64;
    msg.data[1] = all as u64;
    msg.data[2] = ids.len() as u64;
    let r = call(msg)?;
    Ok((r.data[0] != NOT_READY).then_some((r.data[0] as usize, r.data[1] != 0)))
}

pub fn set_event(id: u64, how: u64) -> bool {
    let mut msg = Message::new(SET_EVENT);
    msg.data[0] = id;
    msg.data[1] = how;
    call(msg).is_ok()
}

pub fn release_mutex(id: u64, thread: u32) -> bool {
    let mut msg = Message::new(RELEASE_MUTEX);
    msg.data[0] = id;
    msg.data[1] = thread as u64;
    call(msg).is_ok()
}

/// The count before, or `None` past the maximum.
pub fn release_semaphore(id: u64, n: u32) -> Option<u32> {
    let mut msg = Message::new(RELEASE_SEMAPHORE);
    msg.data[0] = id;
    msg.data[1] = n as u64;
    call(msg).ok().map(|r| r.data[0] as u32)
}

fn connected() -> bool {
    // SAFETY: under the winrun lock.
    unsafe { (*CONNECTION.0.get()).is_some() }
}

/// A thread ended: the named mutexes it holds are abandoned.
pub fn thread_ended(thread: u32) {
    if connected() {
        let mut msg = Message::new(THREAD_END);
        msg.data[0] = thread as u64;
        let _ = call(msg);
    }
}

/// The process ends: its references go and its mutexes are abandoned.
pub fn detach() {
    if connected() {
        let _ = call(Message::new(DETACH));
    }
}

/// A name argument of the program (null: no name), wide or not.
pub fn name_arg(name: u64, wide: bool) -> Option<String> {
    if name == 0 {
        return None;
    }
    // SAFETY: the program passes a NUL-terminated string.
    let s = unsafe {
        if wide {
            crate::api::utf16_to_string(crate::api::wstr(name as *const u16))
        } else {
            String::from_utf8_lossy(crate::api::cstr(name as *const u8)).into_owned()
        }
    };
    (!s.is_empty()).then_some(s)
}
