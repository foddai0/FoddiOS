//! `vfs`: the mount table. Clients ask for a mount by name and get a
//! capability to the filesystem server behind it, with a badge unique to
//! that client. File operations then go straight to that server.
//!
//! Capabilities: 0 = the vfs endpoint (receive), 1 = `initfs` endpoint,
//! 2 = `fat` endpoint, 3 = the boot partition's `fat` endpoint, 4 = the
//! endpoint of the `fat` serving the USB disk (all with the grant right,
//! to mint client copies).
//!
//! Mounts: `boot` (the initrd, read-only), `disk` (the data partition, or
//! the whole first disk), `system` (the boot partition of an installed
//! system: bootloader and system slots) and `usb` (the USB disk, when one
//! is plugged in).

#![no_std]
#![no_main]

use libfoddi::fs::{self, CLIENT_RIGHTS};
use libfoddi::ipc::{self, Handle, Message};
use libfoddi::println;
use libfoddi::syscall::ENOENT;

libfoddi::entry!(main);

const ENDPOINT: Handle = 0;
const MOUNTS: [(&str, Handle); 4] = [("boot", 1), ("disk", 2), ("system", 3), ("usb", 4)];

fn main() -> i32 {
    println!("vfs: ready, mounts /boot /disk /system /usb");
    let mut next_badge = 1u64;
    let mut msg = Message::new(0);
    let Ok(mut token) = ipc::recv(ENDPOINT, &mut msg) else { return 1 };
    loop {
        let mut reply = Message::new(0);
        let mut name = [0u8; 40];
        let minted = match (msg.label, fs::unpack_name(&msg, &mut name)) {
            (fs::VFS_LOOKUP, Some(len)) => {
                let name = core::str::from_utf8(&name[..len]).unwrap_or("");
                match MOUNTS.iter().find(|m| m.0 == name) {
                    Some(&(_, server)) => {
                        let badge = next_badge;
                        next_badge += 1;
                        ipc::cap_mint(server, CLIENT_RIGHTS, badge).ok()
                    }
                    None => None,
                }
            }
            _ => None,
        };
        match minted {
            Some(h) => reply.cap = h as u64,
            None => reply.label = ENOENT as u64,
        }
        let _ = ipc::reply(token, &reply);
        // The client now holds its own copy.
        if let Some(h) = minted {
            let _ = ipc::cap_close(h);
        }
        match ipc::recv(ENDPOINT, &mut msg) {
            Ok(t) => token = t,
            Err(_) => return 1,
        }
    }
}
