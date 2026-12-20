//! Starting and watching other processes.

use crate::ipc::Handle;
use crate::syscall::*;

/// A capability to pass to a new process: a handle and the rights to keep
/// (0 keeps all of them).
#[derive(Clone, Copy)]
pub struct Grant {
    pub handle: Handle,
    pub rights: u32,
}

impl Grant {
    pub const fn all(handle: Handle) -> Grant {
        Grant { handle, rights: 0 }
    }

    pub const fn only(handle: Handle, rights: u32) -> Grant {
        Grant { handle, rights }
    }
}

/// Starts the program `name` from the initrd. The capabilities in `grants`
/// become its handles 0, 1, 2... Returns a process handle.
pub fn spawn(name: &str, grants: &[Grant], args: [u64; 4]) -> Result<Handle, i64> {
    let entries = grant_entries(grants)?;
    let request: [u64; 8] = request(name, &entries, grants.len(), args);
    let r = syscall1(PROC_SPAWN, request.as_ptr() as u64);
    if r < 0 { Err(r) } else { Ok(r as Handle) }
}

/// Starts a program whose ELF image is the first `len` bytes of the memory
/// object `image` (an app installed outside the initrd, ADR-0052); `name`
/// becomes the process's name. Otherwise like [`spawn`].
pub fn spawn_image(
    name: &str,
    image: Handle,
    len: u64,
    grants: &[Grant],
    args: [u64; 4],
) -> Result<Handle, i64> {
    let entries = grant_entries(grants)?;
    let head = request(name, &entries, grants.len(), args);
    let mut request = [0u64; 10];
    request[..8].copy_from_slice(&head);
    request[8] = image as u64;
    request[9] = len;
    let r = syscall1(PROC_SPAWN_IMAGE, request.as_ptr() as u64);
    if r < 0 { Err(r) } else { Ok(r as Handle) }
}

/// The most capabilities a new process can start with (the kernel's limit
/// for `PROC_SPAWN` and `PROC_SPAWN_IMAGE`).
pub const MAX_GRANTS: usize = 32;

fn grant_entries(grants: &[Grant]) -> Result<[u64; MAX_GRANTS], i64> {
    let mut entries = [0u64; MAX_GRANTS];
    if grants.len() > entries.len() {
        return Err(-22);
    }
    for (e, g) in entries.iter_mut().zip(grants) {
        *e = g.handle as u64 | (g.rights as u64) << 32;
    }
    Ok(entries)
}

fn request(name: &str, entries: &[u64; MAX_GRANTS], count: usize, args: [u64; 4]) -> [u64; 8] {
    [
        name.as_ptr() as u64,
        name.len() as u64,
        entries.as_ptr() as u64,
        count as u64,
        args[0],
        args[1],
        args[2],
        args[3],
    ]
}

/// Signals `bits` on notification `n` when the process ends.
pub fn watch(process: Handle, n: Handle, bits: u64) -> Result<(), i64> {
    let r = syscall3(PROC_WATCH, process as u64, n as u64, bits);
    if r < 0 { Err(r) } else { Ok(()) }
}

/// The exit code of an ended process, or `None` while it runs.
pub fn exit_code(process: Handle) -> Option<i64> {
    let r = syscall1(PROC_STATUS, process as u64);
    if r == EAGAIN { None } else { Some(r) }
}

pub fn pid(process: Handle) -> u64 {
    syscall1(PROC_PID, process as u64) as u64
}

/// Ends another process with exit `code` (the capability needs `WRITE`;
/// a process's own handle is refused, use `exit`).
pub fn terminate(process: Handle, code: i32) -> Result<(), i64> {
    let r = syscall2(PROC_TERMINATE, process as u64, code as u32 as u64);
    if r < 0 { Err(r) } else { Ok(()) }
}
