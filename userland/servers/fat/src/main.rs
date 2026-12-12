//! `fat`: a FAT32 filesystem server, written from the Microsoft FAT
//! specification. It reads and writes the disk through a block driver and
//! serves the FS protocol of `libfoddi::fs`; vfs mounts it as `/disk`.
//!
//! The volume is the whole disk, the first MBR partition, or on a GPT
//! disk the partition picked by start argument 0: 0 the data partition
//! ("FoddiOS data", served as `/disk`), 1 the EFI system partition
//! (bootloader and system slots, served as `/system`). Short
//! (8.3) and long (VFAT) names are supported; lookups ignore case. Files
//! and directories can be created, written, shortened, renamed, moved and
//! removed; every change is written to the disk at once.
//!
//! Capabilities: 0 = the fat endpoint (receive), 1 = the block endpoint.

#![no_std]
#![no_main]

mod dir;
mod volume;

use dir::{Node, Slot};
use libfoddi::fs::{self, BUF_SIZE, Clients};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::println;
use libfoddi::syscall::{EBADF, EINVAL, EISDIR, ENODEV, ENOMEM, ENOTDIR};
use volume::{Disk, Volume, Which};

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

/// The name in log lines: "fat" for the data volume (as before
/// partitions), "fat-system" for the boot partition.
fn name(which: Which) -> &'static str {
    match which {
        Which::Data => "fat",
        Which::Boot => "fat-system",
    }
}

fn main() -> i32 {
    let [which, only_disk, ..] = libfoddi::start_args();
    let which = if which == 1 { Which::Boot } else { Which::Data };
    // Share a buffer with the block driver.
    let setup = (|| {
        let mem = ipc::mem_create(BUF_SIZE as u64)?;
        ipc::mem_map(mem, BLK_BUF_ADDR)?;
        let mut msg = Message::new(fs::BLK_ATTACH);
        msg.cap = mem as u64;
        ipc::call(BLOCK, &mut msg)?;
        fs::check(&msg)?;
        let disks = fs::disk_info(BLOCK)?.disks;
        // Start argument 1 names one disk (its number from 1: the
        // installer's); otherwise look on every disk, first for the
        // partitions the installer makes, then for any FAT32 volume.
        let range =
            if only_disk != 0 { only_disk as usize - 1..only_disk as usize } else { 0..disks };
        let mut last = Err(ENODEV);
        for ours in [true, false] {
            for index in range.clone() {
                fs::disk_select(BLOCK, index)?;
                // SAFETY: the buffer was mapped above, writable, BUF_SIZE
                // bytes; the volume of an earlier attempt is gone.
                let buf =
                    unsafe { core::slice::from_raw_parts_mut(BLK_BUF_ADDR as *mut u8, BUF_SIZE) };
                match Volume::mount(Disk { buf, start: 0, block: BLOCK }, which, ours) {
                    Ok(v) => return Ok((v, index, disks)),
                    Err(e) => last = Err(e),
                }
            }
        }
        last
    })();
    let (mut vol, disk_index, disks) = match setup {
        Ok(v) => v,
        Err(e) => {
            println!("{}: no FAT32 volume on the disk: error {e}", name(which));
            // Stay and answer: exiting would leave clients waiting on a
            // dead endpoint (and init would restart us for nothing).
            serve_no_volume();
            return 1;
        }
    };
    println!(
        "{}: FAT32 volume mounted, {} clusters of {} bytes",
        name(which),
        vol.cluster_count,
        vol.cluster_bytes()
    );
    if disks > 1 {
        println!("{}: it is on disk {} of {disks}", name(which), disk_index + 1);
    }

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
            match msg.label {
                fs::FS_OPEN => {
                    let node = dir::lookup(&mut vol, arg(buf, msg.data[0])?)?;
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
                    reply.data[0] = dir::read(&mut vol, node, msg.data[1], &mut buf[..len])? as u64;
                    Ok(())
                }
                fs::FS_READDIR => {
                    let node = open.get(badge, msg.data[0])?;
                    if !node.is_dir {
                        return Err(ENOTDIR);
                    }
                    let mut index = msg.data[1];
                    let found = dir::scan_dir(&mut vol, node.cluster, |_| {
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
                    let node = dir::create(&mut vol, arg(buf, msg.data[0])?, msg.data[1] != 0)?;
                    let id = open.add(badge, node)?;
                    describe(&mut reply, id, &node);
                    Ok(())
                }
                fs::FS_WRITE => {
                    let mut node = open.get(badge, msg.data[0])?;
                    let len = (msg.data[2] as usize).min(buf.len());
                    let n = dir::write(&mut vol, &mut node, msg.data[1], &buf[..len]);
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
                    let result = dir::truncate(&mut vol, &mut node, msg.data[1]);
                    if let Some(slot) = node.entry {
                        open.update(slot, Some(node));
                    }
                    result
                }
                fs::FS_RENAME => {
                    let (a, b) = (msg.data[0] as usize, msg.data[1] as usize);
                    let names = buf.get(..a.checked_add(b).ok_or(EINVAL)?).ok_or(EINVAL)?;
                    let (old, node) = dir::rename(&mut vol, &names[..a], &names[a..])?;
                    open.update(old, Some(node));
                    Ok(())
                }
                fs::FS_REMOVE => {
                    let slot = dir::remove(&mut vol, arg(buf, msg.data[0])?)?;
                    open.update(slot, None);
                    Ok(())
                }
                _ => Err(EINVAL),
            }
        })();
        if let Err(e) = result {
            reply = Message::new(e as u64);
        }
        let _ = ipc::reply(token, &reply);
        match ipc::recv_badged(ENDPOINT, &mut msg) {
            Ok((t, b)) => (token, badge) = (t, b),
            Err(_) => return 1,
        }
    }
}
