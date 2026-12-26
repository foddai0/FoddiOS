//! The set-up channel between a winrun process and the Windows programs it
//! starts (ADR-0129).
//!
//! FoddiOS cannot map memory into another process or write to its handle
//! table, so each child starts by waiting at a gate: it answers its
//! parent's requests on an endpoint the parent gave it, then runs the
//! program once the parent says so. While a child waits there, its parent
//! can:
//! - pass on the handles it inherits (sections, files and pipe ends keep
//!   their values);
//! - duplicate sections, files and pipe ends into it (`DuplicateHandle`,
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
const OP_PIPE: u64 = 8;
const OP_NAMED_PIPE: u64 = 9;
const OP_CLOSE: u64 = 10;
/// The child describes one of its own handles, for the parent to make a
/// handle of its own to the same object (`DuplicateHandle` from a child).
const OP_EXPORT: u64 = 11;
/// Parent to child: a copy of the program file the child runs, which the
/// parent keeps (`image`): `data[0]` its size, `data[1]` the index of the
/// chunk whose memory object is in `cap`.
const OP_IMAGE: u64 = 12;
/// An inherited process handle: data[0] the process id, data[1] the
/// handle value, with the kernel's process handle when there is one.
const OP_PROCESS: u64 = 13;
/// An event or semaphore, by the private name `sync::publish` gave it.
const OP_SYNC: u64 = 14;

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
    /// The handles this process gave it, to duplicate them back.
    given: Vec<Given>,
}

/// A handle given to a child: its value there, the access it grants and
/// how to make the same object here again.
struct Given {
    handle: u64,
    access: u32,
    recipe: Recipe,
}

enum Recipe {
    Section(Arc<Mapping>),
    File {
        path: String,
        read: bool,
        write: bool,
        /// Opened for appending only: every write goes to the end.
        append: bool,
    },
    /// An anonymous pipe end: a copy of its memory object, which end.
    Pipe {
        mem: Handle,
        write: bool,
    },
    /// A named pipe end: a copy of the instance, the word that describes
    /// the end, the name.
    NamedPipe {
        mem: Handle,
        word: u64,
        name: String,
    },
}

impl Drop for Recipe {
    fn drop(&mut self) {
        if let Recipe::Pipe { mem, .. } | Recipe::NamedPipe { mem, .. } = self {
            let _ = ipc::cap_close(*mem);
        }
    }
}

fn recipe(object: &Object) -> Option<Recipe> {
    Some(match object {
        Object::Mapping(m) => Recipe::Section(m.clone()),
        Object::File(f) => Recipe::File {
            path: f.path.clone(),
            read: f.can_read,
            write: f.can_write,
            append: f.append,
        },
        Object::Pipe(e) => {
            Recipe::Pipe { mem: ipc::cap_dup(e.map.mem, u32::MAX).ok()?, write: e.write }
        }
        Object::NamedPipe(p) => {
            let (mem, word) = p.recipe().ok()?;
            Recipe::NamedPipe { mem, word, name: p.name.clone() }
        }
        _ => return None,
    })
}

/// A new object here for what `r` describes (another handle to the same
/// section, file or pipe end).
fn make_again(r: &Recipe) -> Result<Object, u32> {
    let no_memory = crate::api::error::NOT_ENOUGH_MEMORY;
    let dup = |mem: Handle| ipc::cap_dup(mem, u32::MAX).map_err(|_| no_memory);
    match r {
        Recipe::Section(m) => Ok(Object::Mapping(m.clone())),
        Recipe::File { path, read, write, append } => {
            let (h, _) = files::open(path, *read, *write, files::OPEN_EXISTING)?;
            if let Some(f) = files::file(h) {
                f.append = *append;
            }
            files::take(h).ok_or(crate::api::error::INVALID_HANDLE)
        }
        Recipe::Pipe { mem, write } => {
            let mem = dup(*mem)?;
            let Some(map) = crate::pipe::Mapping::new(mem, 1) else {
                let _ = ipc::cap_close(mem);
                return Err(no_memory);
            };
            Ok(Object::Pipe(crate::pipe::attach(&map, 0, *write)))
        }
        Recipe::NamedPipe { mem, word, name } => {
            let mem = dup(*mem)?;
            crate::npipe::reopen(mem, *word, name.clone())
                .map(|p| Object::NamedPipe(alloc::boxed::Box::new(p)))
                .ok_or(no_memory)
        }
    }
}

/// Another handle in this process for the object behind `handle` (a
/// section, file or pipe end): `DuplicateHandle` within the process.
pub fn local_copy(handle: u64) -> Result<Object, u32> {
    let o = files::get(handle).ok_or(crate::api::error::INVALID_HANDLE)?;
    let r = recipe(o).ok_or(crate::api::error::NOT_SUPPORTED)?;
    let mut copy = make_again(&r)?;
    // Windows shares one position between duplicates; the copy starts
    // where the original is.
    let pos = match files::get(handle) {
        Some(Object::File(old)) => Some(old.pos),
        _ => None,
    };
    if let (Object::File(new), Some(pos)) = (&mut copy, pos) {
        new.pos = pos;
    }
    Ok(copy)
}

/// A handle here for the object behind `handle` in child `pid`, which
/// this process gave it: (the object, the access it grants).
pub fn take_back(pid: u32, handle: u64) -> Result<(Object, u32), u32> {
    let c = children().iter().find(|c| c.pid == pid).ok_or(crate::api::error::ACCESS_DENIED)?;
    if let Some(g) = c.given.iter().find(|g| g.handle == handle) {
        return Ok((make_again(&g.recipe)?, g.access));
    }
    // A handle the child made itself: it describes the object.
    let mut msg = Message::new(OP_EXPORT);
    msg.data[0] = handle;
    let reply = request_full(pid, msg)?;
    let cap = (reply.cap != NO_CAP).then_some(reply.cap as Handle);
    let access = reply.data[5] as u32;
    let recipe = match (reply.data[0], cap) {
        (EXPORT_SECTION, Some(mem)) => {
            let (a, executable) = access_of(reply.data[2]);
            Recipe::Section(mapping::adopt(mem, reply.data[1], a, executable))
        }
        (EXPORT_FILE, Some(page)) => {
            let path = read_page(page, reply.data[1] as usize);
            Recipe::File {
                path,
                read: reply.data[2] & 1 != 0,
                write: reply.data[2] & 2 != 0,
                append: reply.data[2] & 4 != 0,
            }
        }
        (EXPORT_PIPE, Some(mem)) => Recipe::Pipe { mem, write: reply.data[1] != 0 },
        (EXPORT_NAMED_PIPE, Some(mem)) => {
            Recipe::NamedPipe { mem, word: reply.data[1], name: String::new() }
        }
        (_, cap) => {
            if let Some(c) = cap {
                let _ = ipc::cap_close(c);
            }
            return Err(crate::api::error::NOT_SUPPORTED);
        }
    };
    let mut object = make_again(&recipe)?;
    if let Object::File(f) = &mut object {
        f.pos = reply.data[3];
        f.append = reply.data[2] & 4 != 0;
    }
    Ok((object, access))
}

const EXPORT_SECTION: u64 = 1;
const EXPORT_FILE: u64 = 2;
const EXPORT_PIPE: u64 = 3;
const EXPORT_NAMED_PIPE: u64 = 4;

/// The child's side of `OP_EXPORT`: a description of its handle `handle`
/// (kind, details, the access it grants) and a capability for the object
/// (a copy; the child keeps its own).
fn export(handle: u64) -> Result<Message, u32> {
    let o = files::get(handle).ok_or(crate::api::error::INVALID_HANDLE)?;
    let no_memory = crate::api::error::NOT_ENOUGH_MEMORY;
    let mut m = Message::new(OK);
    let kind = crate::api::ntdll::kind_name(handle).unwrap_or("unknown");
    m.data[5] = crate::api::ntdll::granted_access(handle, kind) as u64;
    match o {
        Object::Mapping(map) => {
            m.data[0] = EXPORT_SECTION;
            m.data[1] = map.size;
            m.data[2] = access_word(map);
            m.cap = copy_cap(map.mem)? as u64;
        }
        Object::File(f) => {
            m.data[0] = EXPORT_FILE;
            m.data[1] = f.path.len() as u64;
            m.data[2] = f.can_read as u64 | (f.can_write as u64) << 1 | (f.append as u64) << 2;
            m.data[3] = f.pos;
            m.cap = text_page(f.path.as_bytes())? as u64;
        }
        Object::Pipe(end) => {
            m.data[0] = EXPORT_PIPE;
            m.data[1] = end.write as u64;
            m.cap = ipc::cap_dup(end.map.mem, u32::MAX).map_err(|_| no_memory)? as u64;
        }
        Object::NamedPipe(p) => {
            let (mem, word) = p.recipe()?;
            m.data[0] = EXPORT_NAMED_PIPE;
            m.data[1] = word;
            m.cap = mem as u64;
        }
        other => {
            println!(
                "winrun: the parent asked for a {} handle, which cannot cross processes yet",
                crate::api::ntdll::kind_name(handle).unwrap_or("unknown")
            );
            let _ = other;
            return Err(crate::api::error::NOT_SUPPORTED);
        }
    }
    Ok(m)
}

/// Closes `handle` in child `pid` (`DUPLICATE_CLOSE_SOURCE`).
pub fn close_in(pid: u32, handle: u64) -> Result<(), u32> {
    let mut msg = Message::new(OP_CLOSE);
    msg.data[0] = handle;
    request(pid, msg)?;
    if let Some(c) = children().iter_mut().find(|c| c.pid == pid) {
        c.given.retain(|g| g.handle != handle);
    }
    Ok(())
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
    // The parent keeps only the right to send: once the child's receiving
    // capability goes with it, a request it never took fails at once
    // instead of waiting forever.
    let ep = match ipc::cap_dup(ep, ipc::rights::SEND | ipc::rights::GRANT) {
        Ok(send) => {
            let _ = ipc::cap_close(ep);
            send
        }
        Err(_) => ep,
    };
    children().push(Child { pid, ep, running: false, main_token: None, given: Vec::new() });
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
/// Like `request`, with the child's whole answer.
fn request_full(pid: u32, mut msg: Message) -> Result<Message, u32> {
    let Some(ep) = endpoint_of(pid) else { return Err(crate::api::error::ACCESS_DENIED) };
    let r = crate::threads::call_out(|| ipc::call(ep, &mut msg));
    match r {
        Ok(()) if msg.label == OK => Ok(msg),
        Ok(()) => Err(msg.label as u32),
        Err(_) => Err(crate::api::error::INVALID_HANDLE),
    }
}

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

/// Gives the child a handle for `object` (a section, a file or a pipe
/// end), at the value `want` when it is free there; returns the child's
/// handle.
pub fn give(pid: u32, object: &Object, want: Option<u64>, access: u32) -> Result<u64, u32> {
    let r = recipe(object);
    let h = give_object(pid, object, want)?;
    if let (Some(recipe), Some(c)) = (r, children().iter_mut().find(|c| c.pid == pid)) {
        c.given.retain(|g| g.handle != h);
        c.given.push(Given { handle: h, access, recipe });
    }
    Ok(h)
}

fn give_object(pid: u32, object: &Object, want: Option<u64>) -> Result<u64, u32> {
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
            msg.data[1] = f.can_read as u64 | (f.can_write as u64) << 1 | (f.append as u64) << 2;
            msg.data[2] = f.pos;
            msg.data[3] = want;
            msg.cap = mem as u64;
            request(pid, msg)
        }
        Object::Pipe(end) => {
            let mut msg = Message::new(OP_PIPE);
            msg.cap = copy_cap(end.map.mem)? as u64;
            // The child's end counts from now on.
            end.pass_on();
            msg.data[0] = end.write as u64;
            msg.data[1] = want;
            request(pid, msg)
        }
        Object::NamedPipe(p) => {
            // The name goes in a page, for the child's GetNamedPipeInfo
            // and friends.
            let page = text_page(p.name.as_bytes())?;
            let (mem, word) = match p.pass_on() {
                Ok(v) => v,
                Err(e) => {
                    let _ = ipc::cap_close(page);
                    return Err(e);
                }
            };
            // Two capabilities do not fit one message: the name's page
            // goes first, then the instance.
            let mut first = Message::new(OP_NAMED_PIPE);
            first.cap = page as u64;
            first.data[0] = p.name.len() as u64;
            first.data[1] = 0;
            request(pid, first)?;
            let mut msg = Message::new(OP_NAMED_PIPE);
            msg.cap = mem as u64;
            msg.data[1] = 1;
            msg.data[2] = word;
            msg.data[3] = want;
            request(pid, msg)
        }
        Object::Waitable(w) => match *w.kind() {
            crate::sync::Kind::Process { process, pid: target, .. } => {
                let mut msg = Message::new(OP_PROCESS);
                msg.data[0] = target as u64;
                msg.data[1] = want;
                if crate::sync::has_kernel_handle(process) {
                    msg.cap = copy_cap(process)? as u64;
                }
                request(pid, msg)
            }
            _ => {
                let (name, kind) = crate::sync::publish(w)?;
                let mut msg = Message::new(OP_SYNC);
                msg.data[0] = name.len() as u64;
                msg.data[1] = kind;
                msg.data[2] = want;
                msg.cap = text_page(name.as_bytes())? as u64;
                request(pid, msg)
            }
        },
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

/// Hands the child `pid`, which runs the program file `path`, this
/// process's copy of it when it keeps one (`image`), so that the child
/// need not read it from the disk.
pub fn share_image(pid: u32, path: &str) {
    let Some((chunks, size)) = crate::image::for_child(path) else { return };
    for (i, &mem) in chunks.iter().enumerate() {
        let Ok(copy) = copy_cap(mem) else { return };
        let mut msg = Message::new(OP_IMAGE);
        msg.data[0] = size;
        msg.data[1] = i as u64;
        msg.cap = copy as u64;
        if request(pid, msg).is_err() {
            let _ = ipc::cap_close(copy);
            return;
        }
    }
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
/// list attribute), or all inheritable ones. Sections, files and named
/// pipe ends keep their values; other kinds are not passed on yet.
pub fn pass_inherited(pid: u32, list: Option<&[u64]>) {
    let handles: Vec<u64> = match list {
        Some(l) => l.iter().copied().filter(|&h| files::inheritable(h)).collect(),
        None => crate::process::get().inheritable.clone(),
    };
    let (mut passed, mut other) = (0, 0);
    for h in handles {
        let Some(object) = files::get(h) else { continue };
        // Anonymous pipe ends reach a child as its standard handles
        // (`adopt_std_handles`), so they are not passed twice here.
        use crate::sync::Kind;
        let waitable = matches!(object, Object::Waitable(w) if matches!(
            w.kind(),
            Kind::Process { .. } | Kind::Event { .. } | Kind::Semaphore { .. } | Kind::Named { public: Some(_), .. }
        ));
        if !waitable
            && !matches!(object, Object::Mapping(_) | Object::File(_) | Object::NamedPipe(_))
        {
            other += 1;
            continue;
        }
        // `give` reads what it sends before it calls out.
        let access = files::access(h).unwrap_or(0x0012_019f);
        match give(pid, object, Some(h), access) {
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
        let reply = answer_to(&msg);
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

/// The name sent ahead of a named pipe end (`OP_NAMED_PIPE`).
struct PendingName(UnsafeCell<Option<String>>);

// SAFETY: only touched while holding the winrun lock (or at the gate,
// before other threads).
unsafe impl Sync for PendingName {}

static PIPE_NAME: PendingName = PendingName(UnsafeCell::new(None));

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
        let reply = answer_to(&msg);
        crate::threads::unlock();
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

/// The answer to one request from the parent.
fn answer_to(msg: &Message) -> Message {
    if msg.label == OP_EXPORT {
        return export(msg.data[0]).unwrap_or_else(|e| Message::new(e as u64));
    }
    let mut reply = Message::new(OK);
    match serve(msg) {
        Ok(v) => reply.data[0] = v,
        Err(e) => reply.label = e as u64,
    }
    reply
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
                f.append = msg.data[1] & 4 != 0;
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
        OP_IMAGE => {
            let mem = cap.ok_or(crate::api::error::INVALID_PARAMETER)?;
            crate::image::given(mem, msg.data[1], msg.data[0]).map(|()| 0)
        }
        OP_LIMITS => {
            crate::jobs::set_own(msg.data[0] as u32, msg.data[1], msg.data[2] as u32);
            Ok(0)
        }
        OP_CLOSE => {
            if files::close(msg.data[0]) {
                Ok(0)
            } else {
                Err(crate::api::error::INVALID_HANDLE)
            }
        }
        OP_PIPE => {
            let mem = cap.ok_or(crate::api::error::INVALID_PARAMETER)?;
            let end = crate::pipe::adopt(mem, msg.data[0] != 0)
                .ok_or(crate::api::error::NOT_ENOUGH_MEMORY)?;
            let h = place(Object::Pipe(end), msg.data[1]);
            files::set_inheritable(h, true);
            Ok(h)
        }
        OP_NAMED_PIPE if msg.data[1] == 0 => {
            // The name of the pipe end that comes next.
            let mem = cap.ok_or(crate::api::error::INVALID_PARAMETER)?;
            let name = read_page(mem, msg.data[0] as usize);
            // SAFETY: only touched under the winrun lock.
            unsafe { *PIPE_NAME.0.get() = Some(name) };
            Ok(0)
        }
        OP_NAMED_PIPE => {
            let mem = cap.ok_or(crate::api::error::INVALID_PARAMETER)?;
            // SAFETY: as above.
            let name = unsafe { (*PIPE_NAME.0.get()).take() }.unwrap_or_default();
            let p = crate::npipe::adopt(mem, msg.data[2], name)
                .ok_or(crate::api::error::NOT_ENOUGH_MEMORY)?;
            let h = place(Object::NamedPipe(alloc::boxed::Box::new(p)), msg.data[3]);
            files::set_inheritable(h, true);
            Ok(h)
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
        OP_PROCESS => {
            let process = cap.unwrap_or(crate::sync::OTHER_PROCESS);
            let w = Arc::new(crate::sync::Waitable::new(crate::sync::Kind::Process {
                process,
                pid: msg.data[0] as u32,
                code: None,
            }));
            let h = place(Object::Waitable(w), msg.data[1]);
            files::set_inheritable(h, true);
            Ok(h)
        }
        OP_SYNC => {
            let mem = cap.ok_or(crate::api::error::INVALID_PARAMETER)?;
            let name = read_page(mem, msg.data[0] as usize);
            let kind = msg.data[1];
            let found =
                crate::named::open(kind, &name).map_err(|_| crate::api::error::INVALID_HANDLE)?;
            let w = Arc::new(crate::sync::Waitable::new(crate::sync::Kind::Named {
                id: found.id,
                kind,
                public: Some(name),
            }));
            let h = place(Object::Waitable(w), msg.data[2]);
            files::set_inheritable(h, true);
            Ok(h)
        }
        OP_RESUME => Ok(0),
        _ => Err(crate::api::error::INVALID_PARAMETER),
    }
}
