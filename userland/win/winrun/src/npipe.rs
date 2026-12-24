//! Named pipes between processes (ADR-0132), from Microsoft's public
//! documentation of `CreateNamedPipe`, `ConnectNamedPipe` and the named
//! pipe client calls.
//!
//! An instance is one memory object of two pipe rings (`pipe`): ring 0
//! carries what the server writes, ring 1 what the client writes. The
//! server makes it known in `winobj` as a mapping named
//! `<pipe>\NAME#k`, `k` the first free number, so every instance of a
//! name can be found. A client opens the instances in turn, counts itself
//! on both rings and takes the first that nobody has taken (`connects`
//! goes from 0 to 1 in ring 0's header). Names are compared without case,
//! as on Windows.
//!
//! Only byte mode is carried: a pipe made for messages works, but message
//! boundaries are not kept.

use crate::aio::Op;
use crate::files::{self, Object};
use crate::pipe::{self, End, Mapping, Try};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use core::sync::atomic::Ordering;
use libfoddi::ipc;
use libfoddi::winobj::KIND_MAPPING;

pub const ERROR_BROKEN_PIPE: u32 = 109;
pub const ERROR_PIPE_BUSY: u32 = 231;
pub const ERROR_NO_DATA: u32 = 232;
pub const ERROR_PIPE_NOT_CONNECTED: u32 = 233;
pub const ERROR_PIPE_CONNECTED: u32 = 535;
pub const ERROR_PIPE_LISTENING: u32 = 536;

/// The most instances of one name winrun looks for.
const MAX_INSTANCES: usize = 64;
const SIZE: u64 = 2 * pipe::PIPE_SIZE;

/// One end of a named pipe instance, behind a handle.
pub struct Pipe {
    pub server: bool,
    /// The name as the program gave it, after `\\.\pipe\`.
    pub name: String,
    map: Arc<Mapping>,
    rx: Option<End>,
    tx: Option<End>,
    /// The server's entry in `winobj`.
    shared: Option<u64>,
    /// Opened with `FILE_FLAG_OVERLAPPED`.
    pub overlapped: bool,
    /// `CreateNamedPipe`'s pipe mode, sizes and instance limit.
    pub mode: u32,
    pub out_size: u32,
    pub in_size: u32,
    pub max_instances: u32,
}

impl Drop for Pipe {
    fn drop(&mut self) {
        if let Some(id) = self.shared.take() {
            crate::named::close(id);
        }
    }
}

/// The pipe name in a path `\\.\pipe\NAME` (also `\\?\pipe\`), if it is
/// one.
pub fn pipe_name(path: &str) -> Option<&str> {
    let lower = path.get(..9)?.to_ascii_lowercase();
    (lower == "\\\\.\\pipe\\" || lower == "\\\\?\\pipe\\")
        .then(|| &path[9..])
        .filter(|n| !n.is_empty())
}

fn entry(name: &str, k: usize) -> String {
    format!("<pipe>\\{}#{k}", name.to_ascii_lowercase())
}

/// Maps instance `k` of `name`, if it exists.
fn instance(name: &str, k: usize) -> Option<Arc<Mapping>> {
    let found = crate::named::open(KIND_MAPPING, &entry(name, k)).ok()?;
    crate::named::close(found.id);
    let mem = found.mem?;
    match Mapping::new(mem, 2) {
        Some(m) => Some(m),
        None => {
            let _ = ipc::cap_close(mem);
            None
        }
    }
}

/// Instances of `name` whose server still listens or serves.
fn live(name: &str) -> impl Iterator<Item = Arc<Mapping>> + '_ {
    (0..MAX_INSTANCES)
        .filter_map(move |k| instance(name, k))
        .filter(|m| m.header(0).writers.load(Ordering::Acquire) > 0)
}

/// A new server instance (`CreateNamedPipe`).
pub fn create(name: &str, first: bool, max_instances: u32) -> Result<Pipe, u32> {
    let existing = live(name).count();
    if first && existing > 0 {
        return Err(crate::api::error::ACCESS_DENIED);
    }
    if max_instances != 255 && existing >= max_instances as usize {
        return Err(ERROR_PIPE_BUSY);
    }
    let mut p = Pipe {
        server: true,
        name: name.into(),
        map: new_instance()?,
        rx: None,
        tx: None,
        shared: None,
        overlapped: false,
        mode: 0,
        out_size: 0,
        in_size: 0,
        max_instances,
    };
    p.listen()?;
    Ok(p)
}

fn new_instance() -> Result<Arc<Mapping>, u32> {
    let no_memory = crate::api::error::NOT_ENOUGH_MEMORY;
    let mem = ipc::mem_create(SIZE).map_err(|_| no_memory)?;
    Mapping::new(mem, 2).ok_or_else(|| {
        let _ = ipc::cap_close(mem);
        no_memory
    })
}

impl Pipe {
    /// The server opens its ends of the instance and makes it known.
    fn listen(&mut self) -> Result<(), u32> {
        self.tx = Some(pipe::attach(&self.map, 0, true));
        self.rx = Some(pipe::attach(&self.map, 1, false));
        for k in 0..MAX_INSTANCES {
            let found = crate::named::create(
                KIND_MAPPING,
                &entry(&self.name, k),
                [SIZE, 0, 0],
                Some(self.map.mem),
            )
            .map_err(|_| crate::api::error::NOT_ENOUGH_MEMORY)?;
            if !found.existed {
                self.shared = Some(found.id);
                return Ok(());
            }
            crate::named::close(found.id);
            if let Some(mem) = found.mem {
                let _ = ipc::cap_close(mem);
            }
        }
        Err(ERROR_PIPE_BUSY)
    }

    /// A client has taken this instance.
    pub fn connected(&self) -> bool {
        self.map.header(0).connects.load(Ordering::Acquire) != 0
    }

    /// The client has closed its end.
    fn client_gone(&self) -> bool {
        self.connected() && !self.tx.as_ref().is_some_and(End::other_open)
    }

    /// Bytes waiting to be read.
    pub fn available(&self) -> u64 {
        self.rx.as_ref().map_or(0, End::available)
    }

    /// `DisconnectNamedPipe`: the client's end breaks, and the server's
    /// handle gets a fresh instance for the next client.
    pub fn disconnect(&mut self) -> Result<(), u32> {
        if !self.server {
            return Err(crate::api::error::INVALID_HANDLE);
        }
        self.tx = None;
        self.rx = None;
        if let Some(id) = self.shared.take() {
            crate::named::close(id);
        }
        self.map = new_instance()?;
        self.listen()
    }

    /// Why a read or write cannot be done now, if it cannot.
    fn blocked(&self) -> Option<u32> {
        if self.server && !self.connected() {
            return Some(ERROR_PIPE_LISTENING);
        }
        None
    }

    pub fn try_read(&self, out: &mut [u8]) -> Result<Try, u32> {
        if let Some(e) = self.blocked() {
            return Err(e);
        }
        let rx = self.rx.as_ref().ok_or(ERROR_PIPE_NOT_CONNECTED)?;
        rx.try_read(out).map_err(|_| ERROR_BROKEN_PIPE)
    }

    pub fn try_write(&self, data: &[u8]) -> Result<Try, u32> {
        if let Some(e) = self.blocked() {
            return Err(e);
        }
        let tx = self.tx.as_ref().ok_or(ERROR_PIPE_NOT_CONNECTED)?;
        tx.try_write(data).map_err(|_| ERROR_NO_DATA)
    }

    /// Reads, waiting for data (a handle without `FILE_FLAG_OVERLAPPED`).
    pub fn read(&self, out: &mut [u8]) -> Result<usize, u32> {
        if let Some(e) = self.blocked() {
            return Err(e);
        }
        let rx = self.rx.as_ref().ok_or(ERROR_PIPE_NOT_CONNECTED)?;
        rx.read(out).map_err(|_| ERROR_BROKEN_PIPE)
    }

    pub fn write(&self, data: &[u8]) -> Result<usize, u32> {
        if let Some(e) = self.blocked() {
            return Err(e);
        }
        let tx = self.tx.as_ref().ok_or(ERROR_PIPE_NOT_CONNECTED)?;
        tx.write(data).map_err(|_| ERROR_NO_DATA)
    }

    /// `ConnectNamedPipe` without overlapped I/O: waits for a client.
    pub fn wait_client(&self) -> Result<(), u32> {
        loop {
            let seen = self.map.header(0).changes.load(Ordering::Acquire);
            if let Some(r) = self.connect_state() {
                return r;
            }
            self.map.sleep(0, seen);
        }
    }

    /// What `ConnectNamedPipe` answers now: `None` while no client came.
    pub fn connect_state(&self) -> Option<Result<(), u32>> {
        if !self.connected() {
            return None;
        }
        Some(if self.client_gone() { Err(ERROR_NO_DATA) } else { Ok(()) })
    }
}

/// Opens the client end of pipe `name` (`CreateFile` of `\\.\pipe\NAME`).
pub fn open(name: &str) -> Result<Pipe, u32> {
    let mut any = false;
    for map in live(name) {
        any = true;
        let rx = pipe::attach(&map, 0, false);
        let tx = pipe::attach(&map, 1, true);
        if map
            .header(0)
            .connects
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            map.changed(0);
            return Ok(Pipe {
                server: false,
                name: name.into(),
                map,
                rx: Some(rx),
                tx: Some(tx),
                shared: None,
                overlapped: false,
                mode: 0,
                out_size: 0,
                in_size: 0,
                max_instances: 0,
            });
        }
    }
    Err(if any { ERROR_PIPE_BUSY } else { crate::api::error::FILE_NOT_FOUND })
}

/// `WaitNamedPipe`: whether an instance of `name` waits for a client;
/// `None` when the name has no instance at all.
pub fn free_instance(name: &str) -> Option<bool> {
    let mut any = false;
    for map in live(name) {
        any = true;
        if map.header(0).connects.load(Ordering::Acquire) == 0 {
            return Some(true);
        }
    }
    any.then_some(false)
}

pub fn get(handle: u64) -> Option<&'static mut Pipe> {
    match files::get(handle)? {
        Object::NamedPipe(p) => Some(p),
        _ => None,
    }
}

/// Moves a pending operation on `handle` forward: `Some((bytes, error))`
/// once it has ended.
pub fn progress(handle: u64, op: &mut Op) -> Option<(u64, u32)> {
    let Some(p) = get(handle) else {
        return Some((0, crate::aio::ERROR_OPERATION_ABORTED));
    };
    match op {
        Op::Connect => p.connect_state().map(|r| (0, r.err().unwrap_or(0))),
        Op::Read { buf, len } => {
            if p.server && !p.connected() {
                return None;
            }
            // SAFETY: the program keeps the buffer of `len` bytes it gave
            // the read until the read ends.
            let out = unsafe { core::slice::from_raw_parts_mut(*buf as *mut u8, *len) };
            match p.try_read(out) {
                Ok(Try::Done(n)) => Some((n as u64, 0)),
                Ok(Try::WouldBlock) => None,
                Err(e) => Some((0, e)),
            }
        }
        Op::Write { data, len, done } => {
            if p.server && !p.connected() {
                return None;
            }
            // SAFETY: as for reads, `len` bytes kept until the write ends.
            let bytes = unsafe { core::slice::from_raw_parts(*data as *const u8, *len) };
            match p.try_write(&bytes[*done..]) {
                Ok(Try::Done(n)) => {
                    *done += n;
                    (*done == *len).then_some((*len as u64, 0))
                }
                Ok(Try::WouldBlock) => None,
                Err(e) => Some((*done as u64, e)),
            }
        }
    }
}

/// What `pass_on` tells the child about an end, in one word.
const PASS_SERVER: u64 = 1;
const PASS_OVERLAPPED: u64 = 2;
const PASS_RX: u64 = 4;
const PASS_TX: u64 = 8;

impl Pipe {
    /// For a child this end is passed on to (ADR-0133): a capability for
    /// the instance (a copy; this process keeps its own) and a word that
    /// describes the end. The child's ends are counted here, so the other
    /// side sees them open from now on.
    pub fn pass_on(&self) -> Result<(ipc::Handle, u64), u32> {
        let r = self.recipe()?;
        if let Some(e) = &self.rx {
            e.pass_on();
        }
        if let Some(e) = &self.tx {
            e.pass_on();
        }
        Ok(r)
    }
}

/// The end a parent passed on with `Pipe::pass_on`: `mem` becomes this
/// process's; the ends are already counted.
pub fn adopt(mem: ipc::Handle, word: u64, name: String) -> Option<Pipe> {
    let map = Mapping::new(mem, 2)?;
    let server = word & PASS_SERVER != 0;
    // The server reads ring 1 and writes ring 0; the client the other way.
    let (rx_ring, tx_ring) = if server { (1, 0) } else { (0, 1) };
    let rx = (word & PASS_RX != 0).then(|| End { map: map.clone(), write: false, ring: rx_ring });
    let tx = (word & PASS_TX != 0).then(|| End { map: map.clone(), write: true, ring: tx_ring });
    Some(Pipe {
        server,
        name,
        map,
        rx,
        tx,
        shared: None,
        overlapped: word & PASS_OVERLAPPED != 0,
        mode: (word >> 32) as u32,
        out_size: 0,
        in_size: 0,
        max_instances: 0,
    })
}

/// Another end on the instance `mem` described by `word` (as
/// `Pipe::pass_on` describes one), counted now: a duplicate of a handle
/// a child holds, made in this process.
pub fn reopen(mem: ipc::Handle, word: u64, name: String) -> Option<Pipe> {
    let map = Mapping::new(mem, 2)?;
    let server = word & PASS_SERVER != 0;
    let (rx_ring, tx_ring) = if server { (1, 0) } else { (0, 1) };
    let rx = (word & PASS_RX != 0).then(|| pipe::attach(&map, rx_ring, false));
    let tx = (word & PASS_TX != 0).then(|| pipe::attach(&map, tx_ring, true));
    Some(Pipe {
        server,
        name,
        map,
        rx,
        tx,
        shared: None,
        overlapped: word & PASS_OVERLAPPED != 0,
        mode: (word >> 32) as u32,
        out_size: 0,
        in_size: 0,
        max_instances: 0,
    })
}

impl Pipe {
    /// The instance's memory object (a copy) and the word that describes
    /// this end, without counting another end: for `reopen` later.
    pub fn recipe(&self) -> Result<(ipc::Handle, u64), u32> {
        let mem = ipc::cap_dup(self.map.mem, u32::MAX)
            .map_err(|_| crate::api::error::NOT_ENOUGH_MEMORY)?;
        let word = if self.server { PASS_SERVER } else { 0 }
            | if self.overlapped { PASS_OVERLAPPED } else { 0 }
            | if self.rx.is_some() { PASS_RX } else { 0 }
            | if self.tx.is_some() { PASS_TX } else { 0 }
            | (self.mode as u64) << 32;
        Ok((mem, word))
    }
}
