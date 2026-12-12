//! `fat`: a FAT32 filesystem server, written from the Microsoft FAT
//! specification. It reads and writes the disk through a block driver and
//! serves the FS protocol of `libfoddi::fs`; vfs mounts it as `/disk`.
//!
//! The volume is either the whole disk or the first MBR partition. Short
//! (8.3) and long (VFAT) names are supported; lookups ignore case. Files
//! and directories can be created, written, shortened, renamed, moved and
//! removed; every change is written to the disk at once.
//!
//! Capabilities: 0 = the fat endpoint (receive), 1 = the block endpoint.
//! Start argument 0 = 1 for a removable disk (USB, mounted as `/usb`).

#![no_std]
#![no_main]

mod dir;
mod volume;

use core::sync::atomic::{AtomicBool, Ordering::Relaxed};
use dir::{Node, Slot};
use libfoddi::fs::{self, BUF_SIZE, Clients};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::println;
use libfoddi::syscall::{EBADF, EINVAL, EISDIR, ENODEV, ENOMEM, ENOTDIR};
use volume::{Disk, Volume};

libfoddi::entry!(main);

const ENDPOINT: Handle = 0;
const BLOCK: Handle = 1;
const BLK_BUF_ADDR: u64 = 0x1000_0000;
const CLIENTS_BASE: u64 = 0x4000_0000;

/// Cluster scratch space (a cluster is at most 64 KiB).
static mut CLUSTER: [u8; BUF_SIZE] = [0; BUF_SIZE];

pub fn cluster_buf() -> &'static mut [u8; BUF_SIZE] {
    // SAFETY: the server is single-threaded and every user of the buffer
    // finishes with it before the next one starts.
    unsafe { &mut *core::ptr::addr_of_mut!(CLUSTER) }
}

const MAX_OPEN: usize = 64;

/// Open files: (client badge, node).
struct Open([Option<(u64, Node)>; MAX_OPEN]);

impl Open {
    /// The open file `id` of the client with `badge`.
    fn get(&self, badge: u64, id: u64) -> Result<Node, i64> {
        match self.0.get(id as usize) {
            Some(Some((b, node))) if *b == badge => Ok(*node),
            _ => Err(EBADF),
        }
    }

    fn add(&mut self, badge: u64, node: Node) -> Result<u64, i64> {
        let id = self.0.iter().position(Option::is_none).ok_or(ENOMEM)?;
        self.0[id] = Some((badge, node));
        Ok(id as u64)
    }

    /// Replaces every open copy of the entry at `slot` with `node`, or
    /// closes them when `node` is `None` (the entry is gone).
    fn update(&mut self, slot: Slot, node: Option<Node>) {
        for item in self.0.iter_mut() {
            let Some((_, n)) = item else { continue };
            if n.entry != Some(slot) {
                continue;
            }
            match node {
                Some(new) => *n = new,
                None => *item = None,
            }
        }
    }
}

/// The first `len` bytes of the client's buffer (a path).
fn arg(buf: &[u8], len: u64) -> Result<&[u8], i64> {
    buf.get(..len as usize).ok_or(EINVAL)
}

/// Fills a reply describing an opened node.
fn describe(reply: &mut Message, id: u64, node: &Node) {
    reply.data[..4].copy_from_slice(&[
        id,
        node.size as u64,
        node.is_dir as u64,
        node.modified as u64,
    ]);
}

/// Answers every request with "no device" (no disk, or no FAT32 on it).
/// Attaching still succeeds, so clients start and learn it at their first
/// file operation.
fn serve_no_volume() {
    let mut msg = Message::new(0);
    let Ok(mut token) = ipc::recv(ENDPOINT, &mut msg) else { return };
    loop {
        let label = if msg.label == fs::FS_ATTACH { 0 } else { ENODEV as u64 };
        let _ = ipc::reply(token, &Message::new(label));
        match ipc::recv(ENDPOINT, &mut msg) {
            Ok(t) => token = t,
            Err(_) => return,
        }
    }
}

/// Set once the block driver took our buffer.
static BLOCK_ATTACHED: AtomicBool = AtomicBool::new(false);

/// Shares a buffer with the block driver.
fn attach_block() -> Result<&'static mut [u8], i64> {
    let mem = ipc::mem_create(BUF_SIZE as u64)?;
    ipc::mem_map(mem, BLK_BUF_ADDR)?;
    let mut msg = Message::new(fs::BLK_ATTACH);
    msg.cap = mem as u64;
    ipc::call(BLOCK, &mut msg)?;
    fs::check(&msg)?;
    BLOCK_ATTACHED.store(true, Relaxed);
    // SAFETY: the buffer was just mapped there, writable, BUF_SIZE bytes.
    Ok(unsafe { core::slice::from_raw_parts_mut(BLK_BUF_ADDR as *mut u8, BUF_SIZE) })
}

/// Mounts the volume on the disk. A removable disk is asked for its size
/// first: after a disk change its driver refuses reads until then.
fn mount(buf: &'static mut [u8], removable: bool) -> Result<Volume, i64> {
    if removable {
        let mut msg = Message::new(fs::BLK_INFO);
        ipc::call(BLOCK, &mut msg)?;
        fs::check(&msg)?;
    }
    Volume::mount(Disk { buf, start: 0, block: BLOCK })
}

fn report_mount(v: &Volume, removable: bool) {
    let what = if removable { "FAT32 volume on the USB disk" } else { "FAT32 volume" };
    println!("fat: {what} mounted, {} clusters of {} bytes", v.cluster_count, v.cluster_bytes());
}

fn block_buf() -> &'static mut [u8] {
    // SAFETY: mapped by `attach_block`; one user at a time (the volume).
    unsafe { core::slice::from_raw_parts_mut(BLK_BUF_ADDR as *mut u8, BUF_SIZE) }
}

fn main() -> i32 {
    // Start argument 0 = 1: a removable disk (USB). Its volume may come
    // and go: without one, requests answer "no device" and the server
    // tries to mount again (at most once a second); when the disk goes
    // away, open files are forgotten.
    let removable = libfoddi::start_args()[0] == 1;
    let mounted = match attach_block() {
        Ok(buf) => mount(buf, removable),
        Err(e) => Err(e),
    };
    let mut vol = match mounted {
        Ok(v) => Some(v),
        // A removable disk may come later, if a driver serves it.
        Err(_) if removable && BLOCK_ATTACHED.load(Relaxed) => None,
        Err(e) => {
            if !removable {
                println!("fat: no FAT32 volume on the disk: error {e}");
            }
            // Stay and answer: exiting would leave clients waiting on a
            // dead endpoint (and init would restart us for nothing).
            serve_no_volume();
            return 1;
        }
    };
    if let Some(v) = &vol {
        report_mount(v, removable);
    }
    let mut last_try = libfoddi::syscall::uptime_ms();

    let mut clients = Clients::new(CLIENTS_BASE);
    let mut open = Open([None; MAX_OPEN]);
    let mut msg = Message::new(0);
    let Ok((mut token, mut badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
    loop {
        let mut reply = Message::new(0);
        let result: Result<(), i64> = (|| {
            if msg.label == fs::FS_ATTACH {
                if msg.cap == NO_CAP {
                    return Err(EINVAL);
                }
                return clients.attach(badge, msg.cap as Handle);
            }
            let buf = clients.buffer(badge).ok_or(EINVAL)?;
            if vol.is_none() && removable && libfoddi::syscall::uptime_ms() - last_try >= 1000 {
                last_try = libfoddi::syscall::uptime_ms();
                if let Ok(v) = mount(block_buf(), true) {
                    report_mount(&v, true);
                    vol = Some(v);
                }
            }
            let vol = vol.as_mut().ok_or(ENODEV)?;
            match msg.label {
                fs::FS_OPEN => {
                    let node = dir::lookup(vol, arg(buf, msg.data[0])?)?;
                    let id = open.add(badge, node)?;
                    describe(&mut reply, id, &node);
                    Ok(())
                }
                fs::FS_READ => {
                    let node = open.get(badge, msg.data[0])?;
                    if node.is_dir {
                        return Err(EISDIR);
                    }
                    let len = (msg.data[2] as usize).min(buf.len());
                    reply.data[0] = dir::read(vol, node, msg.data[1], &mut buf[..len])? as u64;
                    Ok(())
                }
                fs::FS_READDIR => {
                    let node = open.get(badge, msg.data[0])?;
                    if !node.is_dir {
                        return Err(ENOTDIR);
                    }
                    let mut index = msg.data[1];
                    let found = dir::scan_dir(vol, node.cluster, |_| {
                        let hit = index == 0;
                        index = index.wrapping_sub(1);
                        hit
                    })?;
                    if let Some(f) = found {
                        let n = f.name_len.min(fs::NAME_MAX).min(buf.len());
                        buf[..n].copy_from_slice(&f.name[..n]);
                        reply.data[..5].copy_from_slice(&[
                            n as u64,
                            f.node.size as u64,
                            f.node.is_dir as u64,
                            1,
                            f.node.modified as u64,
                        ]);
                    }
                    Ok(())
                }
                fs::FS_CLOSE => {
                    open.get(badge, msg.data[0])?;
                    open.0[msg.data[0] as usize] = None;
                    Ok(())
                }
                fs::FS_CREATE => {
                    let node = dir::create(vol, arg(buf, msg.data[0])?, msg.data[1] != 0)?;
                    let id = open.add(badge, node)?;
                    describe(&mut reply, id, &node);
                    Ok(())
                }
                fs::FS_WRITE => {
                    let mut node = open.get(badge, msg.data[0])?;
                    let len = (msg.data[2] as usize).min(buf.len());
                    let n = dir::write(vol, &mut node, msg.data[1], &buf[..len]);
                    // Even a failed write may have grown the file.
                    if let Some(slot) = node.entry {
                        open.update(slot, Some(node));
                    }
                    reply.data[0] = n? as u64;
                    reply.data[1] = node.size as u64;
                    Ok(())
                }
                fs::FS_TRUNCATE => {
                    let mut node = open.get(badge, msg.data[0])?;
                    let result = dir::truncate(vol, &mut node, msg.data[1]);
                    if let Some(slot) = node.entry {
                        open.update(slot, Some(node));
                    }
                    result
                }
                fs::FS_RENAME => {
                    let (a, b) = (msg.data[0] as usize, msg.data[1] as usize);
                    let names = buf.get(..a.checked_add(b).ok_or(EINVAL)?).ok_or(EINVAL)?;
                    let (old, node) = dir::rename(vol, &names[..a], &names[a..])?;
                    open.update(old, Some(node));
                    Ok(())
                }
                fs::FS_REMOVE => {
                    let slot = dir::remove(vol, arg(buf, msg.data[0])?)?;
                    open.update(slot, None);
                    Ok(())
                }
                fs::FS_STATFS => {
                    let unit = vol.cluster_bytes() as u64;
                    reply.data[1] = vol.free_clusters()? as u64 * unit;
                    reply.data[0] = vol.cluster_count as u64 * unit;
                    Ok(())
                }
                _ => Err(EINVAL),
            }
        })();
        if let Err(e) = result {
            reply = Message::new(e as u64);
            if e == ENODEV && removable && vol.take().is_some() {
                println!("fat: the removable disk is gone");
                open = Open([None; MAX_OPEN]);
            }
        }
        let _ = ipc::reply(token, &reply);
        match ipc::recv_badged(ENDPOINT, &mut msg) {
            Ok((t, b)) => (token, badge) = (t, b),
            Err(_) => return 1,
        }
    }
}
