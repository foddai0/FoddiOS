//! The set-up channel between a winrun process and the Windows programs it
//! starts (ADR-0129).
//!
//! FoddiOS cannot map memory into another process or write to its handle
//! table, so each child starts by waiting at a gate: it answers its
//! parent's requests on an endpoint the parent gave it, then runs the
//! program once the parent says so. While a child waits there, its parent
//! can:
//! - pass on the handles it inherits (sections and files keep their
//!   values);
//! - duplicate sections and files into it (`DuplicateHandle`,
//!   `NtDuplicateObject`);
//! - map and unmap views of sections in it (`NtMapViewOfSection`,
//!   `MapViewOfFile2`);
//! - give its main thread a token to impersonate (`SetThreadToken`, as
//!   Chromium's sandbox does before the child runs).
//!
//! A child made without `CREATE_SUSPENDED` is let go at once, after its
//! inherited handles; one made with it waits until `ResumeThread`.
//!
//! Once it runs, a thread of the child's own keeps answering the same
//! requests (ADR-0133), so a parent can still duplicate sections and
//! files into it and map views there, as Chromium's browser does for
//! the shared memory it hands its renderers.

use crate::files::{self, Object};
use crate::mapping::{self, Access, Mapping};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU64, Ordering};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::println;

/// The endpoint comes right after audiod's capability (or what comes
/// before it) when bit 60 of start argument 3 is set.
pub const CONTROL_FLAG: u64 = 1 << 60;

/// Requests (message labels).
const OP_SECTION: u64 = 1;
const OP_FILE: u64 = 2;
const OP_MAP: u64 = 3;
const OP_UNMAP: u64 = 4;
const OP_RESUME: u64 = 5;
const OP_LIMITS: u64 = 6;
const OP_THREAD_TOKEN: u64 = 7;

/// Reply labels.
const OK: u64 = 0;

/// The child's capability for the endpoint, when its parent gave one.
pub fn cap() -> Option<Handle> {
    let start = libfoddi::start_args();
    (start[3] & CONTROL_FLAG != 0).then(|| {
        crate::DISPLAY
            + (start[2] == 1) as Handle
            + (start[3] & crate::SHELL_FLAG != 0) as Handle
            + (start[3] & crate::NET_FLAG != 0) as Handle
            + (start[3] & crate::AUDIO_FLAG != 0) as Handle
    })
}

// ---- The parent's side -----------------------------------------------------

/// A child still at its gate.
struct Child {
    pid: u32,
    ep: Handle,
    /// Let go: past its gate, answered by its service thread.
    running: bool,
    /// The token its main thread impersonates, as this process set it.
    main_token: Option<Arc<crate::sync::Waitable>>,
}

struct Children(UnsafeCell<Vec<Child>>);

// SAFETY: only touched while holding the winrun lock.
unsafe impl Sync for Children {}

static CHILDREN: Children = Children(UnsafeCell::new(Vec::new()));

fn children() -> &'static mut Vec<Child> {
    // SAFETY: see `Children`; no caller keeps the reference across a call.
    unsafe { &mut *CHILDREN.0.get() }
}

/// A new endpoint for a child about to start: the parent keeps it to send,
/// the child gets it to receive.
pub fn endpoint() -> Option<Handle> {
    ipc::endpoint_create().ok()
}

/// Remembers the child `pid` at its gate behind `ep`.
pub fn started(pid: u32, ep: Handle) {
    children().push(Child { pid, ep, running: false, main_token: None });
}

/// Whether the child `pid` waits at its gate.
pub fn waiting(pid: u32) -> bool {
    children().iter().any(|c| c.pid == pid && !c.running)
}

/// Whether the child `pid` takes requests: at its gate or running.
pub fn reachable(pid: u32) -> bool {
    children().iter().any(|c| c.pid == pid)
}

fn endpoint_of(pid: u32) -> Option<Handle> {
    children().iter().find(|c| c.pid == pid).map(|c| c.ep)
}

/// Sends one request to the child and returns its answer (`data[0]`), or
/// the Windows error it gave.
fn request(pid: u32, mut msg: Message) -> Result<u64, u32> {
    let Some(ep) = endpoint_of(pid) else { return Err(crate::api::error::ACCESS_DENIED) };
    // The call blocks until the child answers: let other threads run.
    let r = crate::threads::call_out(|| ipc::call(ep, &mut msg));
    match r {
        Ok(()) if msg.label == OK => Ok(msg.data[0]),
        Ok(()) => Err(msg.label as u32),
        Err(_) => Err(crate::api::error::INVALID_HANDLE),
    }
}

fn access_word(m: &Mapping) -> u64 {
    let a = match m.access {
        Access::Read => 0,
        Access::Write => 1,
        Access::Copy => 2,
    };
    a | (m.executable as u64) << 8
}

/// A capability for `mem` to send (the parent keeps its own).
fn copy_cap(mem: Handle) -> Result<Handle, u32> {
    ipc::cap_dup(mem, u32::MAX).map_err(|_| crate::api::error::NOT_ENOUGH_MEMORY)
}

/// Hands the child the limits of the job it joins (ADR-0130): the
/// job's limit flags, the most memory it may commit (0: no limit) and its
/// user-interface restrictions.
pub fn limit(pid: u32, flags: u32, memory: u64, ui: u32) -> Result<(), u32> {
    let mut msg = Message::new(OP_LIMITS);
    msg.data[0] = flags as u64;
    msg.data[1] = memory;
    msg.data[2] = ui as u64;
    request(pid, msg).map(|_| ())
}

/// Gives the child a handle for `object` (a section or a file), at the
/// value `want` when it is free there; returns the child's handle.
pub fn give(pid: u32, object: &Object, want: Option<u64>) -> Result<u64, u32> {
    let want = want.unwrap_or(0);
    match object {
        Object::Mapping(m) => {
            let mut msg = Message::new(OP_SECTION);
            msg.data[0] = m.size;
            msg.data[1] = access_word(m);
            msg.data[2] = want;
            msg.cap = copy_cap(m.mem)? as u64;
            request(pid, msg)
        }
        Object::File(f) => {
            // The child opens the file itself: the path goes in a page.
            let path = f.path.as_bytes();
            let mem = text_page(path)?;
            let mut msg = Message::new(OP_FILE);
            msg.data[0] = path.len() as u64;
            msg.data[1] = f.can_read as u64 | (f.can_write as u64) << 1;
            msg.data[2] = f.pos;
            msg.data[3] = want;
            msg.cap = mem as u64;
            request(pid, msg)
        }
        _ => Err(crate::api::error::NOT_SUPPORTED),
    }
}

/// A page (or more) holding `text`, to send.
fn text_page(text: &[u8]) -> Result<Handle, u32> {
    let size = crate::layout::page_up(text.len().max(1) as u64);
    let mem = ipc::mem_create(size).map_err(|_| crate::api::error::NOT_ENOUGH_MEMORY)?;
    let at = crate::layout::LAUNCH_BUFFER;
    if ipc::mem_map(mem, at).is_err() {
        let _ = ipc::cap_close(mem);
        return Err(crate::api::error::NOT_ENOUGH_MEMORY);
    }
    // SAFETY: the page was just mapped there, `size` bytes.
    unsafe { core::ptr::copy_nonoverlapping(text.as_ptr(), at as *mut u8, text.len()) };
    let _ = ipc::mem_unmap(at);
    Ok(mem)
}

/// The text of a page sent by `text_page`, `len` bytes of it.
fn read_page(mem: Handle, len: usize) -> String {
    let at = crate::layout::LAUNCH_BUFFER;
    let text = if len <= 32 * 1024 && ipc::mem_map(mem, at).is_ok() {
        // SAFETY: the parent's page holds `len` bytes.
        let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, len) };
        let p = String::from_utf8_lossy(bytes).into_owned();
        let _ = ipc::mem_unmap(at);
        p
    } else {
        String::new()
    };
    let _ = ipc::cap_close(mem);
    text
}

/// Has the child's main thread impersonate `token` (encoded as in the
/// launch block), or stop impersonating with `None`.
pub fn thread_token(pid: u32, token: Option<crate::security::Token>) -> Result<(), u32> {
    let mut msg = Message::new(OP_THREAD_TOKEN);
    if let Some(t) = &token {
        let text = t.encode();
        msg.cap = text_page(text.as_bytes())? as u64;
        msg.data[0] = text.len() as u64;
        msg.data[1] = 1;
    }
    request(pid, msg)?;
    // Kept for `OpenThreadToken` on the child's thread handle.
    if let Some(c) = children().iter_mut().find(|c| c.pid == pid) {
        c.main_token = token.map(crate::security::impersonation);
    }
    Ok(())
}

/// The token the child's main thread impersonates, as set by
/// `thread_token`.
pub fn main_token(pid: u32) -> Option<Arc<crate::sync::Waitable>> {
    children().iter().find(|c| c.pid == pid).and_then(|c| c.main_token.clone())
}

/// Maps a view of `m` in the child: returns its address there.
pub fn map(pid: u32, m: &Mapping, offset: u64, len: u64, write: bool) -> Result<u64, u32> {
    let mut msg = Message::new(OP_MAP);
    msg.data[0] = m.size;
    msg.data[1] = access_word(m);
    msg.data[2] = offset;
    msg.data[3] = len;
    msg.data[4] = write as u64;
    msg.cap = copy_cap(m.mem)? as u64;
    request(pid, msg)
}

/// Unmaps the child's view at `addr`.
pub fn unmap(pid: u32, addr: u64) -> Result<(), u32> {
    let mut msg = Message::new(OP_UNMAP);
    msg.data[0] = addr;
    request(pid, msg).map(|_| ())
}

/// Lets the child run its program; its service thread then answers.
pub fn resume(pid: u32) -> bool {
    let ok = request(pid, Message::new(OP_RESUME)).is_ok();
    let list = children();
    if let Some(i) = list.iter().position(|c| c.pid == pid) {
        if ok {
            list[i].running = true;
        } else {
            let c = list.remove(i);
            let _ = ipc::cap_close(c.ep);
        }
    }
    ok
}

/// Forgets the child `pid` (it ended).
pub fn forget(pid: u32) {
    let list = children();
    if let Some(i) = list.iter().position(|c| c.pid == pid) {
        let c = list.remove(i);
        let _ = ipc::cap_close(c.ep);
    }
}

/// Gives the child every handle it inherits: those of `list` (a handle
/// list attribute), or all inheritable ones. Sections and files keep
/// their values; other kinds are not passed on yet.
pub fn pass_inherited(pid: u32, list: Option<&[u64]>) {
    let handles: Vec<u64> = match list {
        Some(l) => l.iter().copied().filter(|&h| files::inheritable(h)).collect(),
        None => crate::process::get().inheritable.clone(),
    };
    let (mut passed, mut other) = (0, 0);
    for h in handles {
        let Some(object) = files::get(h) else { continue };
        if !matches!(object, Object::Mapping(_) | Object::File(_)) {
            other += 1;
            continue;
        }
        // `give` reads what it sends before it calls out.
        match give(pid, object, Some(h)) {
            Ok(v) if v == h => passed += 1,
            Ok(v) => println!("winrun: inherited handle {h:#x} became {v:#x} in the child"),
            Err(e) => println!("winrun: cannot pass handle {h:#x} on to the child: error {e}"),
        }
    }
    if passed + other > 0 {
        println!("winrun: {passed} inherited handle(s) passed on, {other} of other kinds not yet");
    }
}

// ---- The child's side -------------------------------------------------------

/// Waits at the gate, answering the parent, until it says to run.
pub fn gate() {
    MAIN_THREAD.store(crate::threads::current_id() as u64, Ordering::Relaxed);
    let Some(ep) = cap() else { return };
    let mut requests = 0;
    loop {
        let mut msg = Message::new(0);
        let token = match ipc::recv(ep, &mut msg) {
            Ok(t) => t,
            Err(e) => {
                println!("winrun: the set-up channel failed (error {e}); running anyway");
                return;
            }
        };
        let label = msg.label;
        let answer = serve(&msg);
        let mut reply = Message::new(OK);
        match answer {
            Ok(v) => reply.data[0] = v,
            Err(e) => reply.label = e as u64,
        }
        let _ = ipc::reply(token, &reply);
        if label == OP_RESUME {
            break;
        }
        requests += 1;
    }
    KEPT.store(ep as u64 + 1, Ordering::Relaxed);
    if requests > 0 {
        println!("winrun: set up by the parent ({requests} request(s))");
    }
}

/// The id of the main thread, which `gate` runs on.
static MAIN_THREAD: AtomicU64 = AtomicU64::new(0);

/// The endpoint, kept after the gate for the service thread (plus one).
static KEPT: AtomicU64 = AtomicU64::new(0);

/// Starts the thread that answers the parent while the program runs.
/// Called once the thread machinery is up, before the program's code.
pub fn keep_serving() {
    let ep = KEPT.load(Ordering::Relaxed);
    if ep == 0 {
        return;
    }
    let had = crate::threads::locked_by_me();
    crate::threads::ensure_locked();
    if crate::threads::create(service as *const () as u64, ep - 1, 64 << 10, false, false).is_none()
    {
        println!("winrun: no thread to answer the parent; it can no longer set this process up");
    }
    if !had {
        crate::threads::unlock();
    }
}

/// The service thread: waits for a request without the winrun lock and
/// answers it with the lock held. It ends when the parent goes away.
extern "win64" fn service(ep: u64) -> u32 {
    let ep = ep as Handle;
    loop {
        let mut msg = Message::new(0);
        let Ok(token) = ipc::recv(ep, &mut msg) else { break };
        crate::threads::ensure_locked();
        let answer = match msg.label {
            OP_RESUME => Ok(0),
            _ => serve(&msg),
        };
        crate::threads::unlock();
        let mut reply = Message::new(OK);
        match answer {
            Ok(v) => reply.data[0] = v,
            Err(e) => reply.label = e as u64,
        }
        let _ = ipc::reply(token, &reply);
    }
    0
}

fn access_of(word: u64) -> (Access, bool) {
    let a = match word & 0xff {
        0 => Access::Read,
        1 => Access::Write,
        _ => Access::Copy,
    };
    (a, word >> 8 & 1 != 0)
}

/// Puts `o` at `want` when it is free, else wherever there is room.
fn place(o: Object, want: u64) -> u64 {
    if want != 0 {
        match files::insert_at(want, o) {
            Ok(()) => return want,
            Err(o) => return files::insert(o),
        }
    }
    files::insert(o)
}

fn serve(msg: &Message) -> Result<u64, u32> {
    let cap = (msg.cap != NO_CAP).then_some(msg.cap as Handle);
    match msg.label {
        OP_SECTION => {
            let mem = cap.ok_or(crate::api::error::INVALID_PARAMETER)?;
            let (access, executable) = access_of(msg.data[1]);
            let m = mapping::adopt(mem, msg.data[0], access, executable);
            let h = place(Object::Mapping(m), msg.data[2]);
            files::set_inheritable(h, true);
            Ok(h)
        }
        OP_FILE => {
            let mem = cap.ok_or(crate::api::error::INVALID_PARAMETER)?;
            let path = read_page(mem, msg.data[0] as usize);
            let (read, write) = (msg.data[1] & 1 != 0, msg.data[1] & 2 != 0);
            let (h, _) = files::open(&path, read, write, files::OPEN_EXISTING)?;
            if let Some(f) = files::file(h) {
                f.pos = msg.data[2];
            }
            let want = msg.data[3];
            if want != 0 && want != h {
                // Move it to the value the parent's handle has.
                if let Some(o) = files::take(h) {
                    let v = place(o, want);
                    files::set_inheritable(v, true);
                    return Ok(v);
                }
            }
            files::set_inheritable(h, true);
            Ok(h)
        }
        OP_MAP => {
            let mem = cap.ok_or(crate::api::error::INVALID_PARAMETER)?;
            let (access, executable) = access_of(msg.data[1]);
            let m: Arc<Mapping> = mapping::adopt(mem, msg.data[0], access, executable);
            mapping::map_view(&m, msg.data[2], msg.data[3], msg.data[4] != 0, false)
        }
        OP_UNMAP => {
            if mapping::unmap_view(msg.data[0]) {
                Ok(0)
            } else {
                Err(487) // ERROR_INVALID_ADDRESS
            }
        }
        OP_LIMITS => {
            crate::jobs::set_own(msg.data[0] as u32, msg.data[1], msg.data[2] as u32);
            Ok(0)
        }
        OP_THREAD_TOKEN => {
            let main = MAIN_THREAD.load(Ordering::Relaxed) as u32;
            if msg.data[1] == 0 {
                crate::security::set_thread_token(main, None);
                return Ok(0);
            }
            let mem = cap.ok_or(crate::api::error::INVALID_PARAMETER)?;
            let text = read_page(mem, msg.data[0] as usize);
            let t = crate::security::Token::decode(&text)
                .ok_or(crate::api::error::INVALID_PARAMETER)?;
            crate::security::set_thread_token(main, Some(crate::security::impersonation(t)));
            Ok(0)
        }
        OP_RESUME => Ok(0),
        _ => Err(crate::api::error::INVALID_PARAMETER),
    }
}
