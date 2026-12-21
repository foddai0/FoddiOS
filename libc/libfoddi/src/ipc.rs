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
    // The third argument (badge pointer) must be 0 when unused.
    result(syscall3(IPC_RECV, ep as u64, msg as *mut Message as u64, 0))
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
    // The flags must be passed: the kernel reads them, and a register left
    // as it was could ask for contiguous memory (at most 1 MiB).
    result(syscall2(MEM_CREATE, size, 0)).map(|h| h as Handle)
}

/// Maps a memory object at the page-aligned user address `addr`. Returns
/// the size of the object (a whole number of pages).
pub fn mem_map(mem: Handle, addr: u64) -> Result<u64, i64> {
    mem_map_with(mem, addr, 0)
}

/// Removes the mapping made by [`mem_map`] at `addr` (the address given
/// then). The memory itself is freed once nothing maps or holds it.
pub fn mem_unmap(addr: u64) -> Result<(), i64> {
    let r = crate::syscall::mem_unmap(addr);
    if r < 0 { Err(r) } else { Ok(()) }
}

/// `mem_map` flag: map the object executable (and never writable).
pub const MAP_EXECUTE: u64 = 1 << 0;
/// `mem_map` flag: map the object read-only even with the `WRITE` right.
pub const MAP_READ_ONLY: u64 = 1 << 1;

/// Like [`mem_map`], with `MAP_*` flags.
pub fn mem_map_with(mem: Handle, addr: u64, flags: u64) -> Result<u64, i64> {
    result(syscall3(MEM_MAP, mem as u64, addr, flags))
}

/// How many references keep a memory object alive: the capabilities to it
/// and the mappings of it, in every process. A server that holds one of
/// each sees 2 once the client that shared the buffer has gone.
pub fn mem_refs(mem: Handle) -> Result<u64, i64> {
    result(syscall1(MEM_REFS, mem as u64))
}

/// Copies a capability with a subset of its rights.
pub fn cap_dup(h: Handle, rights: u32) -> Result<Handle, i64> {
    result(syscall2(CAP_DUP, h as u64, rights as u64)).map(|h| h as Handle)
}

pub fn cap_close(h: Handle) -> Result<(), i64> {
    result(syscall1(CAP_CLOSE, h as u64)).map(|_| ())
}

/// Waits for a call on `ep` like [`recv`], and also returns the badge of
/// the capability the caller used. Returns `(token, badge)`.
pub fn recv_badged(ep: Handle, msg: &mut Message) -> Result<(u64, u64), i64> {
    let mut badge = 0u64;
    let token = result(syscall3(
        IPC_RECV,
        ep as u64,
        msg as *mut Message as u64,
        &mut badge as *mut u64 as u64,
    ))?;
    Ok((token, badge))
}

/// Copies an unbadged endpoint capability, adding `badge` (non-zero) and
/// keeping only `rights`. Calls through the copy carry the badge.
pub fn cap_mint(ep: Handle, rights: u32, badge: u64) -> Result<Handle, i64> {
    result(syscall3(CAP_MINT, ep as u64, rights as u64, badge)).map(|h| h as Handle)
}

/// Creates a physically contiguous memory object (at most 1 MiB) for
/// device DMA.
pub fn mem_create_dma(size: u64) -> Result<Handle, i64> {
    result(syscall2(MEM_CREATE, size, 1)).map(|h| h as Handle)
}

/// Physical address of the byte at `offset` in a memory object (needs
/// read and write rights). Used to program device DMA.
pub fn mem_phys(mem: Handle, offset: u64) -> Result<u64, i64> {
    result(syscall2(MEM_PHYS, mem as u64, offset))
}

/// Label of the message `recv` returns when a notification bound to the
/// endpoint fires; `data[0]` holds the bits. There is nothing to reply to.
pub const NOTIFICATION: u64 = u64::MAX;

/// Binds notification `n` to endpoint `ep`: a server receiving on `ep`
/// also wakes up for `n`'s signals (message label [`NOTIFICATION`]).
pub fn notify_bind(ep: Handle, n: Handle) -> Result<(), i64> {
    result(syscall2(NOTIFY_BIND, ep as u64, n as u64)).map(|_| ())
}

/// Signals `bits` on `n` once, after `ms` milliseconds.
pub fn notify_after(n: Handle, bits: u64, ms: u64) -> Result<(), i64> {
    result(syscall3(NOTIFY_TIMER, n as u64, bits, ms)).map(|_| ())
}

/// Wraps device registers at physical `phys` in a memory object (needs the
/// device-memory root capability `root`). Map it with [`mem_map`].
pub fn mem_device(root: Handle, phys: u64, size: u64) -> Result<Handle, i64> {
    result(syscall3(MEM_DEVICE, root as u64, phys, size)).map(|h| h as Handle)
}
