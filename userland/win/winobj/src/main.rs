//! `winobj`: the named objects of the Windows subsystem. Events, mutexes,
//! semaphores and file mappings that Windows programs create with a name
//! (`CreateMutexW(.., L"MyApp")`) live here, so every winrun process finds
//! the same object: that is how single-instance programs and programs that
//! talk through shared memory work. Objects without a name stay inside
//! their winrun process.
//!
//! The protocol is in `libfoddi::winobj` and `docs/abi/winobj.md`. vfs
//! hands each winrun process a capability with a badge of its own; the
//! server counts references per badge, and an object goes away when no
//! process holds it any more. Waits do not block here: winrun asks with
//! `TRY_WAIT` and sleeps between tries, so a wait can mix these objects
//! with the ones of its own process.
//!
//! Capabilities: 0 = the endpoint (receive).

#![no_std]
#![no_main]

use libfoddi::fs::Clients;
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::println;
use libfoddi::syscall::{EBADF, EINVAL, ENOENT, ENOMEM, EPERM};
use libfoddi::winobj::*;

libfoddi::entry!(main);

const ENDPOINT: Handle = 0;
const CLIENTS_BASE: u64 = 0x4000_0000;
const MAX_OBJECTS: usize = 256;
/// Processes holding one object at the same time: as many as the server
/// has clients (the registry's mutex is held by every Windows program).
const MAX_HOLDERS: usize = libfoddi::fs::MAX_CLIENTS;
/// Bytes of names, all objects together.
const NAMES_SIZE: usize = 64 * 1024;
/// `EOVERFLOW`: a semaphore released past its maximum.
const EOVERFLOW: i64 = -75;

#[derive(Clone, Copy, PartialEq)]
enum State {
    Event {
        manual: bool,
        set: bool,
    },
    /// `owner`: (badge, thread id) of the holder; `count` the recursion
    /// depth; `abandoned` until the next wait takes it.
    Mutex {
        owner: Option<(u64, u64)>,
        count: u64,
        abandoned: bool,
    },
    Semaphore {
        count: u64,
        max: u64,
    },
    Mapping {
        mem: Handle,
        size: u64,
    },
}

impl State {
    fn kind(&self) -> u64 {
        match self {
            State::Event { .. } => KIND_EVENT,
            State::Mutex { .. } => KIND_MUTEX,
            State::Semaphore { .. } => KIND_SEMAPHORE,
            State::Mapping { .. } => KIND_MAPPING,
        }
    }

    fn ready(&self, who: (u64, u64)) -> bool {
        match *self {
            State::Event { set, .. } => set,
            State::Mutex { owner, .. } => owner.is_none_or(|o| o == who),
            State::Semaphore { count, .. } => count > 0,
            State::Mapping { .. } => false,
        }
    }

    /// Takes a ready object; true when it was an abandoned mutex.
    fn take(&mut self, who: (u64, u64)) -> bool {
        match self {
            State::Event { manual, set } => {
                if !*manual {
                    *set = false;
                }
                false
            }
            State::Mutex { owner, count, abandoned } => {
                *owner = Some(who);
                *count += 1;
                core::mem::take(abandoned)
            }
            State::Semaphore { count, .. } => {
                *count -= 1;
                false
            }
            State::Mapping { .. } => false,
        }
    }
}

#[derive(Clone, Copy)]
struct Object {
    /// Where its name is in `Table::names`.
    name: (usize, usize),
    state: State,
    /// (badge, references) of the processes holding it.
    holders: [(u64, u32); MAX_HOLDERS],
}

impl Object {
    fn refs(&self) -> u32 {
        self.holders.iter().map(|h| h.1).sum()
    }
}

struct Table {
    objects: [Option<Object>; MAX_OBJECTS],
    names: [u8; NAMES_SIZE],
    names_used: usize,
}

impl Table {
    fn name(&self, o: &Object) -> &[u8] {
        &self.names[o.name.0..o.name.0 + o.name.1]
    }

    fn find(&self, name: &[u8]) -> Option<usize> {
        (0..MAX_OBJECTS).find(|&i| self.objects[i].as_ref().is_some_and(|o| self.name(o) == name))
    }

    /// Stores a name, compacting the store when its end is used up.
    fn store_name(&mut self, name: &[u8]) -> Option<(usize, usize)> {
        if self.names_used + name.len() > NAMES_SIZE {
            self.compact();
            if self.names_used + name.len() > NAMES_SIZE {
                return None;
            }
        }
        let at = self.names_used;
        self.names[at..at + name.len()].copy_from_slice(name);
        self.names_used += name.len();
        Some((at, name.len()))
    }

    /// Moves the names of live objects to the front of the store.
    fn compact(&mut self) {
        let mut order: [(usize, usize); MAX_OBJECTS] = [(usize::MAX, 0); MAX_OBJECTS];
        for (i, o) in self.objects.iter().enumerate() {
            if let Some(o) = o {
                order[i] = (o.name.0, i);
            }
        }
        order.sort_unstable();
        let mut to = 0;
        for &(from, i) in order.iter().take_while(|e| e.0 != usize::MAX) {
            let o = self.objects[i].as_mut().unwrap();
            let len = o.name.1;
            self.names.copy_within(from..from + len, to);
            o.name.0 = to;
            to += len;
        }
        self.names_used = to;
    }

    fn get(&mut self, badge: u64, id: u64) -> Result<&mut Object, i64> {
        let o = self.objects.get_mut(id as usize).and_then(Option::as_mut).ok_or(EBADF)?;
        if o.holders.iter().any(|h| h.0 == badge && h.1 > 0) { Ok(o) } else { Err(EBADF) }
    }

    /// One more reference of `badge` to object `id`.
    fn hold(&mut self, badge: u64, id: usize) -> Result<(), i64> {
        let o = self.objects[id].as_mut().ok_or(EBADF)?;
        if let Some(h) = o.holders.iter_mut().find(|h| h.0 == badge && h.1 > 0) {
            h.1 += 1;
            return Ok(());
        }
        let h = o.holders.iter_mut().find(|h| h.1 == 0).ok_or(ENOMEM)?;
        *h = (badge, 1);
        Ok(())
    }

    /// Drops `n` references of `badge` (all of them for `u32::MAX`); the
    /// object goes when nobody holds it.
    fn drop_refs(&mut self, badge: u64, id: usize, n: u32) {
        let Some(o) = self.objects[id].as_mut() else { return };
        for h in o.holders.iter_mut().filter(|h| h.0 == badge && h.1 > 0) {
            h.1 = h.1.saturating_sub(n);
        }
        if o.refs() == 0 {
            if let State::Mapping { mem, .. } = o.state {
                let _ = ipc::cap_close(mem);
            }
            self.objects[id] = None;
        }
    }

    /// Mutexes held by `badge` (by its thread `thread`, or by any thread
    /// for `None`) become abandoned and free.
    fn abandon(&mut self, badge: u64, thread: Option<u64>) {
        for o in self.objects.iter_mut().flatten() {
            if let State::Mutex { owner, count, abandoned } = &mut o.state
                && owner.is_some_and(|(b, t)| b == badge && thread.is_none_or(|th| th == t))
            {
                *owner = None;
                *count = 0;
                *abandoned = true;
            }
        }
    }
}

/// The name sent in the client's buffer.
fn name_of(buf: &[u8], len: u64) -> Result<&[u8], i64> {
    let len = len as usize;
    if len == 0 || len > NAME_MAX || len > buf.len() {
        return Err(EINVAL);
    }
    Ok(&buf[..len])
}

fn initial(kind: u64, msg: &Message) -> Result<State, i64> {
    let d = &msg.data;
    Ok(match kind {
        KIND_EVENT => State::Event { manual: d[2] != 0, set: d[3] != 0 },
        KIND_MUTEX => State::Mutex { owner: None, count: 0, abandoned: false },
        KIND_SEMAPHORE if d[3] > 0 && d[2] <= d[3] => State::Semaphore { count: d[2], max: d[3] },
        KIND_MAPPING if msg.cap != NO_CAP && d[2] > 0 => {
            State::Mapping { mem: msg.cap as Handle, size: d[2] }
        }
        _ => return Err(EINVAL),
    })
}

fn main() -> i32 {
    println!("winobj: ready");
    // SAFETY: the table is only used by this single-threaded server; it is
    // large, so it lives in static memory instead of on the stack.
    static mut TABLE: Table =
        Table { objects: [None; MAX_OBJECTS], names: [0; NAMES_SIZE], names_used: 0 };
    // SAFETY: see above; this is the only reference.
    let table = unsafe { &mut *core::ptr::addr_of_mut!(TABLE) };
    let mut clients = Clients::new(CLIENTS_BASE);
    let mut msg = Message::new(0);
    let Ok((mut token, mut badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
    loop {
        let mut reply = Message::new(0);
        // Whether the capability that came with the request was kept.
        let mut kept = false;
        let result: Result<(), i64> = (|| match msg.label {
            ATTACH if msg.cap != NO_CAP => {
                kept = true;
                clients.attach(badge, msg.cap as Handle)
            }
            DETACH => {
                table.abandon(badge, None);
                for id in 0..MAX_OBJECTS {
                    table.drop_refs(badge, id, u32::MAX);
                }
                clients.detach(badge);
                Ok(())
            }
            CREATE | OPEN => {
                let buf = clients.buffer(badge).ok_or(EINVAL)?;
                let name = name_of(buf, msg.data[1])?;
                let kind = msg.data[0];
                if let Some(id) = table.find(name) {
                    let o = table.objects[id].as_ref().unwrap();
                    if o.state.kind() != kind {
                        return Err(EBADF);
                    }
                    table.hold(badge, id)?;
                    let o = table.objects[id].as_ref().unwrap();
                    reply.data[0] = id as u64;
                    reply.data[1] = 1;
                    if let State::Mapping { mem, size } = o.state {
                        reply.data[2] = size;
                        reply.cap = mem as u64;
                    }
                    return Ok(());
                }
                if msg.label == OPEN {
                    return Err(ENOENT);
                }
                let mut state = initial(kind, &msg)?;
                let id = table.objects.iter().position(Option::is_none).ok_or(ENOMEM)?;
                let name = table.store_name(name).ok_or(ENOMEM)?;
                if let State::Mutex { owner, count, .. } = &mut state
                    && msg.data[2] != 0
                {
                    *owner = Some((badge, msg.data[2]));
                    *count = 1;
                }
                kept = matches!(state, State::Mapping { .. });
                let mut holders = [(0, 0); MAX_HOLDERS];
                holders[0] = (badge, 1);
                table.objects[id] = Some(Object { name, state, holders });
                reply.data[0] = id as u64;
                Ok(())
            }
            CLOSE => {
                table.get(badge, msg.data[0])?;
                table.drop_refs(badge, msg.data[0] as usize, 1);
                Ok(())
            }
            TRY_WAIT => {
                let buf = clients.buffer(badge).ok_or(EINVAL)?;
                let (thread, all, n) = (msg.data[0], msg.data[1] != 0, msg.data[2] as usize);
                if n == 0 || n > MAX_WAIT || n * 8 > buf.len() {
                    return Err(EINVAL);
                }
                let mut ids = [0u64; MAX_WAIT];
                for (i, id) in ids[..n].iter_mut().enumerate() {
                    *id = u64::from_le_bytes(buf[i * 8..i * 8 + 8].try_into().unwrap());
                    table.get(badge, *id)?;
                }
                let who = (badge, thread);
                let ready =
                    |t: &mut Table, id: u64| t.get(badge, id).is_ok_and(|o| o.state.ready(who));
                reply.data[0] = NOT_READY;
                if all {
                    if ids[..n].iter().all(|&id| ready(table, id)) {
                        let mut abandoned = false;
                        for &id in &ids[..n] {
                            abandoned |= table.get(badge, id)?.state.take(who);
                        }
                        reply.data[0] = 0;
                        reply.data[1] = abandoned as u64;
                    }
                } else if let Some(i) = (0..n).find(|&i| ready(table, ids[i])) {
                    reply.data[1] = table.get(badge, ids[i])?.state.take(who) as u64;
                    reply.data[0] = i as u64;
                }
                Ok(())
            }
            SET_EVENT => {
                let o = table.get(badge, msg.data[0])?;
                let State::Event { set, .. } = &mut o.state else { return Err(EBADF) };
                // A pulse wakes nobody that is not asking at this moment;
                // with waits made of tries that is nobody.
                *set = msg.data[1] == 1;
                Ok(())
            }
            RELEASE_MUTEX => {
                let o = table.get(badge, msg.data[0])?;
                let State::Mutex { owner, count, .. } = &mut o.state else { return Err(EBADF) };
                if *owner != Some((badge, msg.data[1])) || *count == 0 {
                    return Err(EPERM);
                }
                *count -= 1;
                if *count == 0 {
                    *owner = None;
                }
                Ok(())
            }
            RELEASE_SEMAPHORE => {
                let o = table.get(badge, msg.data[0])?;
                let State::Semaphore { count, max } = &mut o.state else { return Err(EBADF) };
                let n = msg.data[1];
                if n == 0 || n > *max - *count {
                    return Err(EOVERFLOW);
                }
                reply.data[0] = *count;
                *count += n;
                Ok(())
            }
            THREAD_END => {
                table.abandon(badge, Some(msg.data[0]));
                Ok(())
            }
            _ => Err(EINVAL),
        })();
        if let Err(e) = result {
            reply = Message::new(e as u64);
            kept = false;
        }
        // A capability sent with a request and not kept is closed.
        if msg.cap != NO_CAP && !kept {
            let _ = ipc::cap_close(msg.cap as Handle);
        }
        let _ = ipc::reply(token, &reply);
        match ipc::recv_badged(ENDPOINT, &mut msg) {
            Ok(r) => (token, badge) = r,
            Err(_) => return 1,
        }
    }
}
