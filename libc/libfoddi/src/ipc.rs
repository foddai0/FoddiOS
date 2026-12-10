//! Capabilities, IPC endpoints, notifications and shared memory.
//! See `docs/abi/syscalls.md` for the kernel interface.

use crate::syscall::*;

/// A capability handle (index into the process's capability table).
pub type Handle = u32;

/// Capability rights.
pub mod rights {
    pub const READ: u32 = 1 << 0;
    pub const WRITE: u32 = 1 << 1;
    pub const SEND: u32 = 1 << 2;
    pub const RECV: u32 = 1 << 3;
    pub const GRANT: u32 = 1 << 4;
}

/// "No capability" marker in [`Message::cap`].
pub const NO_CAP: u64 = u64::MAX;

/// An IPC message: a label, six data words and an optional capability.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Message {
    pub label: u64,
    pub data: [u64; 6],
    pub cap: u64,
}

impl Message {
    pub const fn new(label: u64) -> Message {
        Message { label, data: [0; 6], cap: NO_CAP }
    }
}

fn result(r: i64) -> Result<u64, i64> {
    if r < 0 { Err(r) } else { Ok(r as u64) }
}

pub fn endpoint_create() -> Result<Handle, i64> {
    result(syscall0(ENDPOINT_CREATE)).map(|h| h as Handle)
}

/// Sends `msg` on endpoint `ep` and waits for the reply, which overwrites `msg`.
pub fn call(ep: Handle, msg: &mut Message) -> Result<(), i64> {
    result(syscall2(IPC_CALL, ep as u64, msg as *mut Message as u64)).map(|_| ())
}

/// Waits for a call on `ep`. Returns the reply token.
pub fn recv(ep: Handle, msg: &mut Message) -> Result<u64, i64> {
    result(syscall2(IPC_RECV, ep as u64, msg as *mut Message as u64))
}

/// Answers the call identified by `token`.
pub fn reply(token: u64, msg: &Message) -> Result<(), i64> {
    result(syscall2(IPC_REPLY, token, msg as *const Message as u64)).map(|_| ())
}

pub fn notify_create() -> Result<Handle, i64> {
    result(syscall0(NOTIFY_CREATE)).map(|h| h as Handle)
}

pub fn notify_signal(n: Handle, bits: u64) -> Result<(), i64> {
    result(syscall2(NOTIFY_SIGNAL, n as u64, bits)).map(|_| ())
}

pub fn notify_wait(n: Handle) -> Result<u64, i64> {
    result(syscall1(NOTIFY_WAIT, n as u64))
}

/// Creates a shared memory object of `size` bytes.
pub fn mem_create(size: u64) -> Result<Handle, i64> {
    result(syscall1(MEM_CREATE, size)).map(|h| h as Handle)
}

/// Maps a memory object at the page-aligned user address `addr`.
pub fn mem_map(mem: Handle, addr: u64) -> Result<(), i64> {
    result(syscall2(MEM_MAP, mem as u64, addr)).map(|_| ())
}

/// Copies a capability with a subset of its rights.
pub fn cap_dup(h: Handle, rights: u32) -> Result<Handle, i64> {
    result(syscall2(CAP_DUP, h as u64, rights as u64)).map(|h| h as Handle)
}

pub fn cap_close(h: Handle) -> Result<(), i64> {
    result(syscall1(CAP_CLOSE, h as u64)).map(|_| ())
}
