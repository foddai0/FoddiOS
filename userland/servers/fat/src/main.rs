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
//! removed; every change is written to the disk at once. The files in
//! `Users/` can be encrypted (`crypt.rs`, ADR-0112).
//!
//! Capabilities: 0 = the fat endpoint (receive), 1 = the block endpoint.
//! Start argument 0: 0 the data volume (`/disk`), 1 the boot partition
//! of an installed system (`/system`), 2 a removable disk (USB, `/usb`),
//! 3 a partition chosen by `storaged` (arguments 1 and 2: the disk from 1
//! and the partition's first sector).

#![no_std]
#![no_main]

extern crate alloc;

mod crypt;
mod dir;
mod maint;
mod volume;

use core::sync::atomic::{AtomicBool, Ordering::Relaxed};
use crypt::Converter;
use dir::Node;
use libfoddi::fs::{self, BUF_SIZE, Clients};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::openfiles::OpenFiles;
use libfoddi::println;
use libfoddi::syscall::{EACCES, EAGAIN, EBUSY, EINVAL, EISDIR, ENODEV, ENOTDIR, EPERM};
use volume::{Disk, Volume, Which};

libfoddi::entry!(main);
libfoddi::heap!();

const ENDPOINT: Handle = 0;
const BLOCK: Handle = 1;
const BLK_BUF_ADDR: u64 = 0x1000_0000;
const CLIENTS_BASE: u64 = 0x4000_0000;

/// Cluster scratch space (a cluster is at most 64 KiB).
static mut CLUSTER: [u8; BUF_SIZE] = [0; BUF_SIZE];

/// The open files: kept out of the 128 KiB stack, which the volume code
/// needs for itself.
static mut OPEN_FILES: OpenFiles<Node> = OpenFiles::new();

fn open_files() -> &'static mut OpenFiles<Node> {
    // SAFETY: the server is single-threaded and `main` takes the only
    // reference, once.
    unsafe { &mut *core::ptr::addr_of_mut!(OPEN_FILES) }
}

pub fn cluster_buf() -> &'static mut [u8; BUF_SIZE] {
    // SAFETY: the server is single-threaded and every user of the buffer
    // finishes with it before the next one starts.
    unsafe { &mut *core::ptr::addr_of_mut!(CLUSTER) }
}

/// How long to wait between two steps of the work on encrypted files, so
/// that it never keeps others from the disk.
const CRYPT_PAUSE_MS: u64 = 4;
/// Files moved per defragmentation call when the client names no number.
const DEFRAG_FILES: u64 = 16;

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

/// The name in log lines: "fat" for the data volume (as before
/// partitions) and the USB disk, "fat-system" for the boot partition.
fn name(which: Which) -> &'static str {
    match which {
        Which::Data => "fat",
        Which::Boot => "fat-system",
    }
}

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

/// Mounts the removable disk's volume. It is asked for its size first:
/// after a disk change its driver refuses reads until then.
fn mount_removable(buf: &'static mut [u8]) -> Result<Volume, i64> {
    let mut msg = Message::new(fs::BLK_INFO);
    ipc::call(BLOCK, &mut msg)?;
    fs::check(&msg)?;
    Volume::mount(Disk { buf, start: 0, block: BLOCK }, Which::Data, false)
}

/// Finds and mounts the volume on a fixed disk. `only_disk` names one disk
/// (its number from 1: the installer's); otherwise every disk is tried,
/// first for the partitions the installer makes, then for any FAT32
/// volume. Returns the volume, its disk's index and the number of disks.
fn mount_fixed(which: Which, only_disk: u64) -> Result<(Volume, usize, usize), i64> {
    attach_block()?;
    let disks = fs::disk_info(BLOCK)?.disks;
    let range = if only_disk != 0 { only_disk as usize - 1..only_disk as usize } else { 0..disks };
    let mut last = Err(ENODEV);
    for ours in [true, false] {
        for index in range.clone() {
            fs::disk_select(BLOCK, index)?;
            // The volume of an earlier attempt is gone.
            match Volume::mount(Disk { buf: block_buf(), start: 0, block: BLOCK }, which, ours) {
                Ok(v) => return Ok((v, index, disks)),
                Err(e) => last = Err(e),
            }
        }
    }
    last
}

/// Mounts the FAT32 volume at sector `first` of disk `disk` (from 1).
fn mount_partition(disk: u64, first: u64) -> Result<(Volume, usize, usize), i64> {
    attach_block()?;
    let disks = fs::disk_info(BLOCK)?.disks;
    let index = (disk as usize).checked_sub(1).filter(|&i| i < disks).ok_or(EINVAL)?;
    fs::disk_select(BLOCK, index)?;
    let v = Volume::mount_at(Disk { buf: block_buf(), start: first, block: BLOCK })?;
    Ok((v, index, disks))
}

fn report_mount(v: &Volume, which: Which, removable: bool) {
    let what = if removable { "FAT32 volume on the USB disk" } else { "FAT32 volume" };
    println!(
        "{}: {what} mounted, {} clusters of {} bytes",
        name(which),
        v.cluster_count,
        v.cluster_bytes()
    );
}

fn block_buf() -> &'static mut [u8] {
    // SAFETY: mapped by `attach_block`; one user at a time (the volume).
    unsafe { core::slice::from_raw_parts_mut(BLK_BUF_ADDR as *mut u8, BUF_SIZE) }
}

fn main() -> i32 {
    // Start argument 0: 0 the data volume, 1 the boot partition of an
    // installed system, 2 a removable disk (USB). A removable disk's
    // volume may come and go: without one, requests answer "no device" and
    // the server tries to mount again (at most once a second); when the
    // disk goes away, open files are forgotten. Start argument 1: see
    // `mount_fixed`.
    // Role 3: the partition `storaged` names, on disk `only_disk` (from 1),
    // first sector in start argument 2.
    let [role, only_disk, first, _] = libfoddi::start_args();
    let removable = role == 2;
    let which = if role == 1 { Which::Boot } else { Which::Data };
    let mounted = if removable {
        attach_block().and_then(|buf| mount_removable(buf).map(|v| (v, 0, 1)))
    } else if role == 3 {
        mount_partition(only_disk, first)
    } else {
        mount_fixed(which, only_disk)
    };
    let (mut vol, disk_index, disks) = match mounted {
        Ok((v, i, n)) => (Some(v), i, n),
        // A removable disk may come later, if a driver serves it.
        Err(_) if removable && BLOCK_ATTACHED.load(Relaxed) => (None, 0, 1),
        Err(e) => {
            if role == 3 {
                println!(
                    "fat-volume: no FAT32 volume at sector {first} of disk {only_disk}: error {e}"
                );
            } else if !removable {
                println!("{}: no FAT32 volume on the disk: error {e}", name(which));
            }
            // Stay and answer: exiting would leave clients waiting on a
            // dead endpoint (and init would restart us for nothing).
            serve_no_volume();
            return 1;
        }
    };
    if let (Some(v), 3) = (&vol, role) {
        println!(
            "fat-volume: FAT32 volume on disk {} at sector {} mounted, {} clusters of {} bytes",
            disk_index + 1,
            v.start(),
            v.cluster_count,
            v.cluster_bytes()
        );
    } else if let Some(v) = &vol {
        report_mount(v, which, removable);
        if disks > 1 {
            println!("{}: it is on disk {} of {disks}", name(which), disk_index + 1);
        }
    }
    let mut last_try = libfoddi::syscall::uptime_ms();

    let mut clients = Clients::new(CLIENTS_BASE);
    let open = open_files();
    let mut crypt = Converter::default();
    // The last entry each recent directory listing got: (client, handle,
    // index asked for, its slot). See FS_READDIR.
    let mut listing: [Option<(u64, u64, u64, dir::Slot)>; 8] = [None; 8];
    let mut listing_next = 0usize;
    let timer = ipc::notify_create().and_then(|n| ipc::notify_bind(ENDPOINT, n).map(|_| n)).ok();
    let mut armed = false;
    let mut msg = Message::new(0);
    let Ok((mut token, mut badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
    loop {
        if msg.label == ipc::NOTIFICATION {
            armed = false;
            if let Some(vol) = vol.as_mut() {
                crypt.step(vol, |slot, cluster, encrypted| {
                    open.edit(slot, |n| (n.cluster, n.encrypted) = (cluster, encrypted))
                });
            }
        }
        let mut reply = Message::new(0);
        let result: Result<(), i64> = (|| {
            if msg.label == fs::FS_ATTACH {
                if msg.cap == NO_CAP {
                    return Err(EINVAL);
                }
                return clients.attach(badge, msg.cap as Handle);
            }
            if msg.label == fs::FS_DETACH {
                open.detach(badge);
                clients.detach(badge);
                return Ok(());
            }
            if msg.label == fs::FS_ENCRYPT {
                // Only the data volume has a user's files.
                if badge != fs::KEYS_BADGE || role != 0 {
                    return Err(EPERM);
                }
                let vol = vol.as_mut().ok_or(ENODEV)?;
                let mut key = [0u8; 32];
                for (b, w) in key.chunks_exact_mut(8).zip(&mut msg.data[1..5]) {
                    b.copy_from_slice(&w.to_le_bytes());
                    // SAFETY: a valid, exclusive reference; volatile, so
                    // that the compiler keeps the write.
                    unsafe { core::ptr::write_volatile(w, 0) };
                }
                vol.key = crypt::cipher(&key);
                foddi_crypto::wipe(&mut key);
                let on = msg.data[0] == 1;
                println!(
                    "fat: the user's files can be opened, encryption {}",
                    ["off", "on"][on as usize]
                );
                crypt.choose(vol, on);
                return Ok(());
            }
            if msg.label == fs::FS_ANY_ENCRYPTED {
                if badge != fs::KEYS_BADGE || role != 0 {
                    return Err(EPERM);
                }
                reply.data[0] = crypt::any(vol.as_mut().ok_or(ENODEV)?)? as u64;
                return Ok(());
            }
            let buf = clients.buffer(badge).ok_or(EINVAL)?;
            if vol.is_none() && removable && libfoddi::syscall::uptime_ms() - last_try >= 1000 {
                last_try = libfoddi::syscall::uptime_ms();
                if let Ok(v) = mount_removable(block_buf()) {
                    report_mount(&v, which, true);
                    vol = Some(v);
                }
            }
            let vol = vol.as_mut().ok_or(ENODEV)?;
            match msg.label {
                fs::FS_OPEN => {
                    let node = dir::lookup(vol, arg(buf, msg.data[0])?)?;
                    if node.encrypted && vol.key.is_none() {
                        return Err(EACCES);
                    }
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
                    if !open.may_access(msg.data[0] as usize, msg.data[1], len as u64, false) {
                        return Err(EAGAIN);
                    }
                    reply.data[0] = dir::read(vol, node, msg.data[1], &mut buf[..len])? as u64;
                    Ok(())
                }
                fs::FS_READDIR => {
                    let node = open.get(badge, msg.data[0])?;
                    if !node.is_dir {
                        return Err(ENOTDIR);
                    }
                    let (handle, want) = (msg.data[0], msg.data[1]);
                    // A listing asks for entry 0, 1, 2, ... Counting live
                    // entries from the start each time would skip one when
                    // another program removes an earlier entry meanwhile, so
                    // the next entry is the first one after the slot of the
                    // previous answer. Counting is the fallback when that
                    // slot is unknown or its cluster has no entry left.
                    let previous = listing
                        .iter()
                        .flatten()
                        .find(|l| l.0 == badge && l.1 == handle && l.2.wrapping_add(1) == want)
                        .map(|l| l.3);
                    let mut found = None;
                    if let Some(prev) = previous {
                        let mut seen = false;
                        found = dir::scan_dir(vol, node.cluster, |f| {
                            let at = f.node.entry.unwrap_or(f.first);
                            if at.cluster == prev.cluster {
                                seen = true;
                                return at.index > prev.index;
                            }
                            seen
                        })?;
                        if found.is_none() && seen {
                            return Ok(()); // the end of the directory
                        }
                    }
                    if found.is_none() {
                        let mut index = want;
                        found = dir::scan_dir(vol, node.cluster, |_| {
                            let hit = index == 0;
                            index = index.wrapping_sub(1);
                            hit
                        })?;
                    }
                    if let Some(f) = &found {
                        let at = f.node.entry.unwrap_or(f.first);
                        let i = listing
                            .iter()
                            .position(|l| l.is_some_and(|l| l.0 == badge && l.1 == handle))
                            .unwrap_or(listing_next % listing.len());
                        if listing[i].is_none_or(|l| l.0 != badge || l.1 != handle) {
                            listing_next += 1;
                        }
                        listing[i] = Some((badge, handle, want, at));
                    }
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
                    open.close(msg.data[0] as usize);
                    Ok(())
                }
                fs::FS_CREATE => {
                    let path = arg(buf, msg.data[0])?;
                    let encrypted = crypt.is_on() && crypt::inside(path);
                    let node = dir::create(vol, path, msg.data[1] != 0, encrypted)?;
                    let id = open.add(badge, node)?;
                    describe(&mut reply, id, &node);
                    Ok(())
                }
                fs::FS_WRITE => {
                    let mut node = open.get(badge, msg.data[0])?;
                    let len = (msg.data[2] as usize).min(buf.len());
                    let at = if msg.data[3] & fs::WRITE_APPEND != 0 {
                        node.size as u64
                    } else {
                        msg.data[1]
                    };
                    if !open.may_access(msg.data[0] as usize, at, len as u64, true) {
                        return Err(EAGAIN);
                    }
                    crypt.interrupt(vol, node.entry);
                    let n = dir::write(vol, &mut node, at, &buf[..len]);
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
                    crypt.interrupt(vol, node.entry);
                    let result = dir::truncate(vol, &mut node, msg.data[1]);
                    if let Some(slot) = node.entry {
                        open.update(slot, Some(node));
                    }
                    result
                }
                fs::FS_RENAME => {
                    let (a, b) = (msg.data[0] as usize, msg.data[1] as usize);
                    let names = buf.get(..a.checked_add(b).ok_or(EINVAL)?).ok_or(EINVAL)?;
                    let file = dir::lookup(vol, &names[..a]).ok().and_then(|n| n.entry);
                    if file.is_some_and(|slot| !open.deletable(slot)) {
                        return Err(EBUSY);
                    }
                    crypt.moving(vol, file);
                    let (old, node) = dir::rename(vol, &names[..a], &names[a..])?;
                    open.update(old, Some(node));
                    if crypt.is_on() && crypt::inside(&names[a..]) && !crypt::inside(&names[..a]) {
                        crypt.look_again();
                    }
                    Ok(())
                }
                fs::FS_REMOVE => {
                    let path = arg(buf, msg.data[0])?;
                    let file = dir::lookup(vol, path).ok().and_then(|n| n.entry);
                    if file.is_some_and(|slot| !open.deletable(slot)) {
                        return Err(EBUSY);
                    }
                    crypt.moving(vol, file);
                    let slot = dir::remove(vol, path)?;
                    open.update(slot, None);
                    Ok(())
                }
                fs::FS_SHARE => {
                    open.get(badge, msg.data[0])?;
                    open.share(msg.data[0] as usize, msg.data[1], msg.data[2])
                }
                fs::FS_LOCK => {
                    open.get(badge, msg.data[0])?;
                    open.lock(msg.data[0] as usize, msg.data[1], msg.data[2], msg.data[3])
                }
                fs::FS_STATFS => {
                    let unit = vol.cluster_bytes() as u64;
                    reply.data[1] = vol.free_clusters()? as u64 * unit;
                    reply.data[0] = vol.cluster_count as u64 * unit;
                    if !removable {
                        reply.data[2] = disk_index as u64 + 1;
                        reply.data[3] = vol.start();
                    }
                    let mut label = [0u8; 16];
                    label[..11].copy_from_slice(&vol.label);
                    reply.data[4] = u64::from_le_bytes(label[..8].try_into().unwrap());
                    reply.data[5] = u64::from_le_bytes(label[8..].try_into().unwrap());
                    Ok(())
                }
                fs::FS_TRIM => {
                    reply.data[0] = vol.trim_free()?;
                    println!("fat: trimmed {} MiB of free space", reply.data[0] / 2048);
                    Ok(())
                }
                fs::FS_FRAGMENTATION => {
                    maint::analyze(vol)?.encode(&mut reply);
                    Ok(())
                }
                fs::FS_DEFRAG => {
                    crypt.interrupt(vol, None);
                    let limit = if msg.data[0] == 0 { DEFRAG_FILES } else { msg.data[0] };
                    let step = maint::defrag(vol, limit, |slot, c| {
                        // Every open copy of the file now starts there.
                        open.edit(slot, |n| n.cluster = c)
                    })?;
                    if step.moved > 0 {
                        println!("fat: defragmented {} file(s), {} left", step.moved, step.left);
                    }
                    reply.data[..3].copy_from_slice(&[step.moved, step.left, step.no_room]);
                    Ok(())
                }
                fs::FS_ENCRYPTION => {
                    reply.data[..4].copy_from_slice(&[
                        crypt.is_on() as u64 | (vol.key.is_some() as u64) << 1,
                        crypt.done,
                        crypt.failed(),
                        crypt.working() as u64,
                    ]);
                    Ok(())
                }
                _ => Err(EINVAL),
            }
        })();
        if let Err(e) = result {
            reply = Message::new(e as u64);
            if e == ENODEV && removable && vol.take().is_some() {
                println!("fat: the removable disk is gone");
                open.clear();
            }
        }
        if msg.label != ipc::NOTIFICATION {
            let _ = ipc::reply(token, &reply);
        }
        if crypt.working()
            && !armed
            && let Some(n) = timer
        {
            armed = ipc::notify_after(n, 1, CRYPT_PAUSE_MS).is_ok();
        }
        match ipc::recv_badged(ENDPOINT, &mut msg) {
            Ok((t, b)) => (token, badge) = (t, b),
            Err(_) => return 1,
        }
    }
}
