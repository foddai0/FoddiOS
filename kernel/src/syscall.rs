//! System call dispatcher. The ABI is documented in `docs/abi/syscalls.md`.
//!
//! This is a temporary, minimal interface for M5. With IPC (M6) most
//! services move to messages and the system call set becomes the
//! microkernel's IPC and capability primitives.

use crate::arch::interrupts;
use crate::arch::syscall::SyscallFrame;
use crate::cap::{Capability, Handle, Object, Rights};
use crate::ipc::{Endpoint, IpcError, MESSAGE_WORDS, Message, Notification};
use crate::mm::memobj::MemoryObject;
use crate::mm::paging::{self, Flags};
use crate::proc::elf::USER_END;
use crate::sched;
use alloc::sync::Arc;
use alloc::vec::Vec;

pub const DEBUG_WRITE: u64 = 0;
pub const EXIT: u64 = 1;
pub const YIELD: u64 = 2;
pub const SLEEP_MS: u64 = 3;
pub const GETPID: u64 = 4;
pub const UPTIME_MS: u64 = 5;

pub const CAP_CLOSE: u64 = 16;
pub const CAP_DUP: u64 = 17;
pub const ENDPOINT_CREATE: u64 = 20;
pub const IPC_CALL: u64 = 21;
pub const IPC_RECV: u64 = 22;
pub const IPC_REPLY: u64 = 23;
pub const NOTIFY_CREATE: u64 = 24;
pub const NOTIFY_SIGNAL: u64 = 25;
pub const NOTIFY_WAIT: u64 = 26;
pub const MEM_CREATE: u64 = 27;
pub const MEM_MAP: u64 = 28;
pub const IRQ_BIND: u64 = 30;
pub const IRQ_ACK: u64 = 31;
pub const PORT_IN: u64 = 32;
pub const PORT_OUT: u64 = 33;

/// Error codes, returned as negative numbers in `rax`.
pub const EPERM: i64 = -1;
pub const EBADF: i64 = -9;
pub const ENOMEM: i64 = -12;
pub const EFAULT: i64 = -14;
pub const EEXIST: i64 = -17;
pub const EPIPE: i64 = -32;
pub const EINVAL: i64 = -22;
pub const ENOSYS: i64 = -38;

/// Largest buffer accepted by `debug_write`.
const MAX_DEBUG_WRITE: u64 = 4096;

/// Copies `len` bytes from user memory at `ptr`, checking that every page is
/// mapped and user-accessible in the current address space.
fn copy_from_user(ptr: u64, len: u64) -> Result<Vec<u8>, i64> {
    check_user(ptr, len, false)?;
    let mut buffer = Vec::with_capacity(len as usize);
    // SAFETY: every page of the range is mapped and user-accessible in the
    // active address space; processes are single-threaded, so nothing can
    // unmap them while we copy.
    unsafe {
        core::ptr::copy_nonoverlapping(ptr as *const u8, buffer.as_mut_ptr(), len as usize);
        buffer.set_len(len as usize);
    }
    Ok(buffer)
}

/// Checks that `[ptr, ptr + len)` is mapped user memory, writable if asked.
fn check_user(ptr: u64, len: u64, write: bool) -> Result<(), i64> {
    let end = ptr.checked_add(len).ok_or(EFAULT)?;
    if end > USER_END {
        return Err(EFAULT);
    }
    let root = sched::current_root();
    let mut page = crate::mm::align_down(ptr, crate::mm::PAGE_SIZE);
    let need = if write { Flags::USER.union(Flags::WRITABLE) } else { Flags::USER };
    while page < end {
        match paging::translate_in(root, page) {
            Some((_, flags)) if flags.contains(need) => {}
            _ => return Err(EFAULT),
        }
        page += crate::mm::PAGE_SIZE;
    }
    Ok(())
}

/// Copies `bytes` to user memory at `ptr`.
fn copy_to_user(ptr: u64, bytes: &[u8]) -> Result<(), i64> {
    check_user(ptr, bytes.len() as u64, true)?;
    // SAFETY: the range is mapped, user-accessible and writable in the
    // active address space (single-threaded processes).
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len()) };
    Ok(())
}

/// Layout of a message in user memory (64 bytes).
const NO_CAP: u64 = u64::MAX;
const USER_MESSAGE_SIZE: u64 = 8 * (2 + MESSAGE_WORDS as u64);

fn words(bytes: &[u8]) -> impl Iterator<Item = u64> + '_ {
    bytes.chunks_exact(8).map(|c| u64::from_le_bytes(c.try_into().unwrap()))
}

/// Reads a message from user memory, resolving a transferred capability.
fn read_message(ptr: u64) -> Result<Message, i64> {
    let bytes = copy_from_user(ptr, USER_MESSAGE_SIZE)?;
    let w: Vec<u64> = words(&bytes).collect();
    let mut data = [0; MESSAGE_WORDS];
    data.copy_from_slice(&w[1..1 + MESSAGE_WORDS]);
    let cap_handle = w[1 + MESSAGE_WORDS];
    let cap = if cap_handle == NO_CAP {
        None
    } else {
        let cap = get_cap(cap_handle)?;
        if !cap.rights.contains(Rights::GRANT) {
            return Err(EPERM);
        }
        Some(cap)
    };
    Ok(Message { label: w[0], data, cap })
}

/// Writes a message to user memory, installing a transferred capability in
/// the current process.
fn write_message(ptr: u64, msg: Message) -> Result<(), i64> {
    let cap_handle = match msg.cap {
        Some(cap) => install_cap(cap)? as u64,
        None => NO_CAP,
    };
    let mut bytes = Vec::with_capacity(USER_MESSAGE_SIZE as usize);
    bytes.extend_from_slice(&msg.label.to_le_bytes());
    for w in msg.data {
        bytes.extend_from_slice(&w.to_le_bytes());
    }
    bytes.extend_from_slice(&cap_handle.to_le_bytes());
    copy_to_user(ptr, &bytes)
}

fn get_cap(handle: u64) -> Result<Capability, i64> {
    let process = sched::current_process().ok_or(EPERM)?;
    let handle = Handle::try_from(handle).map_err(|_| EBADF)?;
    process.caps.lock().get(handle).cloned().ok_or(EBADF)
}

fn install_cap(cap: Capability) -> Result<Handle, i64> {
    let process = sched::current_process().ok_or(EPERM)?;
    process.caps.lock().insert(cap).ok_or(ENOMEM)
}

fn endpoint(handle: u64, need: Rights) -> Result<Arc<Endpoint>, i64> {
    let cap = get_cap(handle)?;
    if !cap.rights.contains(need) {
        return Err(EPERM);
    }
    match cap.object {
        Object::Endpoint(ep) => Ok(ep),
        _ => Err(EBADF),
    }
}

fn notification(handle: u64, need: Rights) -> Result<Arc<Notification>, i64> {
    let cap = get_cap(handle)?;
    if !cap.rights.contains(need) {
        return Err(EPERM);
    }
    match cap.object {
        Object::Notification(n) => Ok(n),
        _ => Err(EBADF),
    }
}

/// Entry point from `syscall_entry` (interrupts disabled on entry).
pub extern "C" fn dispatch(frame: &mut SyscallFrame) {
    interrupts::enable();
    let result = match handle(frame.rax, frame.rdi, frame.rsi, frame.rdx) {
        Ok(v) => v,
        Err(e) => e,
    };
    frame.rax = result as u64;
}

/// Checks an I/O port capability for `port`.
fn io_port(handle: u64, port: u64, need: Rights) -> Result<u16, i64> {
    let cap = get_cap(handle)?;
    let Object::IoPorts { base, count } = cap.object else { return Err(EBADF) };
    if !cap.rights.contains(need) {
        return Err(EPERM);
    }
    if port < base as u64 || port >= base as u64 + count as u64 {
        return Err(EPERM);
    }
    Ok(port as u16)
}

fn irq_line(handle: u64) -> Result<u32, i64> {
    match get_cap(handle)?.object {
        Object::Irq(gsi) => Ok(gsi),
        _ => Err(EBADF),
    }
}

fn handle(number: u64, a0: u64, a1: u64, a2: u64) -> Result<i64, i64> {
    match number {
        IRQ_BIND => {
            let gsi = irq_line(a0)?;
            let n = notification(a1, Rights::SEND)?;
            if crate::irq::bind(gsi, n, a2) { Ok(0) } else { Err(EINVAL) }
        }
        IRQ_ACK => {
            crate::irq::ack(irq_line(a0)?);
            Ok(0)
        }
        PORT_IN => {
            let port = io_port(a0, a1, Rights::READ)?;
            // SAFETY: the process holds a capability for this port.
            Ok(unsafe { crate::arch::port::inb(port) } as i64)
        }
        PORT_OUT => {
            let port = io_port(a0, a1, Rights::WRITE)?;
            // SAFETY: the process holds a capability for this port.
            unsafe { crate::arch::port::outb(port, a2 as u8) };
            Ok(0)
        }
        CAP_CLOSE => {
            let process = sched::current_process().ok_or(EPERM)?;
            let handle = Handle::try_from(a0).map_err(|_| EBADF)?;
            let removed = process.caps.lock().remove(handle);
            removed.map(|_| 0).ok_or(EBADF)
        }
        CAP_DUP => {
            let cap = get_cap(a0)?;
            if !cap.rights.contains(Rights::GRANT) {
                return Err(EPERM);
            }
            let rights = cap.rights.intersect(Rights(a1 as u32));
            install_cap(Capability { object: cap.object, rights }).map(|h| h as i64)
        }
        ENDPOINT_CREATE => install_cap(Capability {
            object: Object::Endpoint(Arc::new(Endpoint::new())),
            rights: Rights::ALL,
        })
        .map(|h| h as i64),
        IPC_CALL => {
            let ep = endpoint(a0, Rights::SEND)?;
            let msg = read_message(a1)?;
            check_user(a1, USER_MESSAGE_SIZE, true)?;
            match ep.call(msg) {
                Ok(reply) => write_message(a1, reply).map(|_| 0),
                Err(IpcError::PeerGone) => Err(EPIPE),
                Err(IpcError::BadToken) => Err(EINVAL),
            }
        }
        IPC_RECV => {
            let ep = endpoint(a0, Rights::RECV)?;
            check_user(a1, USER_MESSAGE_SIZE, true)?;
            let (msg, token) = ep.recv();
            write_message(a1, msg)?;
            Ok(token as i64)
        }
        IPC_REPLY => {
            let msg = read_message(a1)?;
            crate::ipc::reply(a0, msg).map(|_| 0).map_err(|_| EINVAL)
        }
        NOTIFY_CREATE => install_cap(Capability {
            object: Object::Notification(Arc::new(Notification::new())),
            rights: Rights::ALL,
        })
        .map(|h| h as i64),
        NOTIFY_SIGNAL => {
            notification(a0, Rights::SEND)?.signal(a1);
            Ok(0)
        }
        NOTIFY_WAIT => Ok(notification(a0, Rights::RECV)?.wait() as i64),
        MEM_CREATE => {
            let obj = MemoryObject::new(a0).ok_or(ENOMEM)?;
            install_cap(Capability { object: Object::Memory(Arc::new(obj)), rights: Rights::ALL })
                .map(|h| h as i64)
        }
        MEM_MAP => {
            let cap = get_cap(a0)?;
            let Object::Memory(obj) = cap.object else {
                return Err(EBADF);
            };
            if !cap.rights.contains(Rights::READ) {
                return Err(EPERM);
            }
            let virt = a1;
            if !virt.is_multiple_of(crate::mm::PAGE_SIZE)
                || virt.checked_add(obj.size()).is_none_or(|e| e > USER_END)
            {
                return Err(EINVAL);
            }
            let process = sched::current_process().ok_or(EPERM)?;
            let mut flags = Flags::PRESENT.union(Flags::USER).union(Flags::NO_EXECUTE);
            if cap.rights.contains(Rights::WRITE) {
                flags = flags.union(Flags::WRITABLE);
            }
            // Refuse to overlap existing mappings.
            let mut page = virt;
            while page < virt + obj.size() {
                if paging::translate_in(process.root, page).is_some() {
                    return Err(EEXIST);
                }
                page += crate::mm::PAGE_SIZE;
            }
            obj.map_into(process.root, virt, flags).map_err(|_| ENOMEM)?;
            process.mappings.lock().push(obj);
            Ok(0)
        }
        DEBUG_WRITE => {
            if a1 > MAX_DEBUG_WRITE {
                return Err(EINVAL);
            }
            let bytes = copy_from_user(a0, a1)?;
            crate::kprint!("{}", alloc::string::String::from_utf8_lossy(&bytes));
            Ok(a1 as i64)
        }
        EXIT => {
            let pid = sched::current_pid().unwrap_or(0);
            crate::serial_println!("[kernel] process {pid} exited with code {}", a0 as i32);
            sched::exit();
        }
        YIELD => {
            sched::yield_now();
            Ok(0)
        }
        SLEEP_MS => {
            sched::sleep_ms(a0.min(24 * 3600 * 1000));
            Ok(0)
        }
        GETPID => Ok(sched::current_pid().unwrap_or(0) as i64),
        UPTIME_MS => Ok((interrupts::ticks() * 1000 / interrupts::TICK_HZ as u64) as i64),
        _ => Err(ENOSYS),
    }
}
