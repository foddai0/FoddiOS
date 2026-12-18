//! `vfs`: the mount table. Clients ask for a mount by name and get a
//! capability to the filesystem server behind it, with a badge unique to
//! that client. File operations then go straight to that server.
//!
//! Capabilities: 0 = the vfs endpoint (receive), 1 = `initfs` endpoint,
//! 2 = `fat` endpoint, 3 = the boot partition's `fat` endpoint, 4 = the
//! endpoint of the `fat` serving the USB disk (all with the grant right,
//! to mint client copies).
//!
//! Fixed mounts: `boot` (the initrd, read-only), `disk` (the data
//! partition, or the whole first disk), `system` (the boot partition of an
//! installed system: bootloader and system slots) and `usb` (the USB disk,
//! when one is plugged in). `storaged` adds and removes the volumes of
//! other disks at run time (`VFS_MOUNT`, `VFS_UNMOUNT`; ADR-0024).
//!
//! Capability 5 is the endpoint of `winobj`, the named objects of the
//! Windows subsystem: a service found by `LOOKUP` like a mount, but not
//! listed among them.

#![no_std]
#![no_main]

use libfoddi::fs::{self, CLIENT_RIGHTS};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::println;
use libfoddi::syscall::{EEXIST, EINVAL, ENOENT, ENOSPC, EPERM};

libfoddi::entry!(main);

const ENDPOINT: Handle = 0;
const FIXED: [(&str, Handle); 4] = [("boot", 1), ("disk", 2), ("system", 3), ("usb", 4)];
/// Services found by name that are not mounts (`LIST` leaves them out).
const SERVICES: [(&str, Handle); 1] = [(libfoddi::winobj::SERVICE, 5)];
/// Mounts `storaged` can add.
const MAX_DYNAMIC: usize = 16;

/// A mount added at run time: its name and the server's endpoint.
#[derive(Clone, Copy)]
struct Dynamic {
    name: [u8; 40],
    len: usize,
    server: Handle,
}

impl Dynamic {
    fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.len]).unwrap_or("")
    }
}

struct Table {
    dynamic: [Option<Dynamic>; MAX_DYNAMIC],
}

impl Table {
    fn find(&self, name: &str) -> Option<Handle> {
        if let Some(&(_, h)) = FIXED.iter().chain(SERVICES.iter()).find(|m| m.0 == name) {
            return Some(h);
        }
        self.dynamic.iter().flatten().find(|d| d.name() == name).map(|d| d.server)
    }

    /// The name of the mount at `index` (fixed ones first).
    fn nth(&self, index: usize) -> Option<&str> {
        if let Some(m) = FIXED.get(index) {
            return Some(m.0);
        }
        self.dynamic.iter().flatten().nth(index - FIXED.len()).map(|d| d.name())
    }

    fn add(&mut self, name: &[u8], server: Handle) -> Result<(), i64> {
        let text = core::str::from_utf8(name).map_err(|_| EINVAL)?;
        if text.is_empty() || text.contains('/') {
            return Err(EINVAL);
        }
        if self.find(text).is_some() {
            return Err(EEXIST);
        }
        let slot = self.dynamic.iter_mut().find(|d| d.is_none()).ok_or(ENOSPC)?;
        let mut d = Dynamic { name: [0; 40], len: name.len(), server };
        d.name[..name.len()].copy_from_slice(name);
        *slot = Some(d);
        Ok(())
    }

    fn remove(&mut self, name: &str) -> Result<Handle, i64> {
        let slot = self.dynamic.iter_mut().find(|d| d.is_some_and(|d| d.name() == name));
        let slot = slot.ok_or(ENOENT)?;
        let server = slot.map(|d| d.server).ok_or(ENOENT)?;
        *slot = None;
        Ok(server)
    }
}

fn main() -> i32 {
    println!("vfs: ready, mounts /boot /disk /system /usb");
    let mut table = Table { dynamic: [None; MAX_DYNAMIC] };
    let mut next_badge = 1u64;
    let mut msg = Message::new(0);
    let Ok((mut token, mut badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
    loop {
        let mut reply = Message::new(0);
        let mut name = [0u8; 40];
        let len = fs::unpack_name(&msg, &mut name);
        let mut minted = None;
        let result: Result<(), i64> = match (msg.label, len) {
            (fs::VFS_LOOKUP, Some(len)) => {
                let name = core::str::from_utf8(&name[..len]).unwrap_or("");
                match table.find(name) {
                    Some(server) => {
                        let b = next_badge;
                        next_badge += 1;
                        minted = ipc::cap_mint(server, CLIENT_RIGHTS, b).ok();
                        minted.map(|h| reply.cap = h as u64).ok_or(ENOENT)
                    }
                    None => Err(ENOENT),
                }
            }
            (fs::VFS_MOUNT | fs::VFS_UNMOUNT, _) if badge != fs::VFS_STORAGED_BADGE => Err(EPERM),
            (fs::VFS_MOUNT, Some(len)) if msg.cap != NO_CAP => {
                let server = msg.cap as Handle;
                table.add(&name[..len], server).map(|()| {
                    println!("vfs: mounted /{}", core::str::from_utf8(&name[..len]).unwrap_or("?"))
                })
            }
            (fs::VFS_UNMOUNT, Some(len)) => {
                let text = core::str::from_utf8(&name[..len]).unwrap_or("");
                table.remove(text).map(|server| {
                    let _ = ipc::cap_close(server);
                    println!("vfs: unmounted /{text}");
                })
            }
            (fs::VFS_LIST, _) => match table.nth(msg.data[0] as usize) {
                Some(n) => fs::pack_name(n, &mut reply),
                None => Err(ENOENT),
            },
            _ => Err(EINVAL),
        };
        if let Err(e) = result {
            reply = Message::new(e as u64);
            // A capability sent with a refused request is not kept.
            if msg.cap != NO_CAP {
                let _ = ipc::cap_close(msg.cap as Handle);
            }
        }
        let _ = ipc::reply(token, &reply);
        // The client now holds its own copy.
        if let Some(h) = minted {
            let _ = ipc::cap_close(h);
        }
        match ipc::recv_badged(ENDPOINT, &mut msg) {
            Ok(r) => (token, badge) = r,
            Err(_) => return 1,
        }
    }
}
