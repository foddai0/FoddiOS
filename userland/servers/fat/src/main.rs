//! `fat`: a FAT32 filesystem server (read-only for now), written from the
//! Microsoft FAT specification. It reads the disk through a block driver
//! and serves the FS protocol of `libfoddi::fs`; vfs mounts it as `/disk`.
//!
//! The volume is either the whole disk or the first MBR partition. Short
//! (8.3) and long (VFAT) names are supported; lookups ignore case.
//!
//! Capabilities: 0 = the fat endpoint (receive), 1 = the block endpoint.

#![no_std]
#![no_main]

use libfoddi::fs::{self, BUF_SIZE, Clients, SECTOR};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::println;
use libfoddi::syscall::{EBADF, EINVAL, EIO, EISDIR, ENOENT, ENOMEM, ENOTDIR};

libfoddi::entry!(main);

const ENDPOINT: Handle = 0;
const BLOCK: Handle = 1;
const BLK_BUF_ADDR: u64 = 0x1000_0000;
const CLIENTS_BASE: u64 = 0x4000_0000;

const ATTR_DIRECTORY: u8 = 0x10;
const ATTR_VOLUME_ID: u8 = 0x08;
const ATTR_LONG_NAME: u8 = 0x0f;
/// Cluster numbers at or above this end a chain.
const END_OF_CHAIN: u32 = 0x0fff_fff8;

/// The block device, through the buffer shared with its driver.
struct Disk {
    buf: &'static mut [u8],
    /// First sector of the volume (partition offset).
    start: u64,
}

impl Disk {
    /// Reads `count` sectors of the volume starting at `sector` into the
    /// shared buffer and returns them.
    fn read(&mut self, sector: u64, count: usize) -> Result<&[u8], i64> {
        let mut msg = Message::new(fs::BLK_READ);
        msg.data[0] = self.start + sector;
        msg.data[1] = count as u64;
        ipc::call(BLOCK, &mut msg)?;
        fs::check(&msg)?;
        Ok(&self.buf[..count * SECTOR])
    }
}

struct Volume {
    disk: Disk,
    sectors_per_cluster: u32,
    fat_start: u32,
    data_start: u32,
    root_cluster: u32,
    cluster_count: u32,
    /// One cached FAT sector: (sector number, contents).
    fat_cache: Option<(u32, [u8; SECTOR])>,
}

fn le16(b: &[u8], at: usize) -> u32 {
    u16::from_le_bytes([b[at], b[at + 1]]) as u32
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

/// True if `b` looks like a FAT32 boot sector.
fn is_fat32(b: &[u8]) -> bool {
    b[510] == 0x55
        && b[511] == 0xaa
        && le16(b, 0x0b) == SECTOR as u32
        && b[0x0d].is_power_of_two()
        && le16(b, 0x16) == 0
        && le32(b, 0x24) != 0
}

impl Volume {
    fn mount(mut disk: Disk) -> Result<Volume, i64> {
        let mut boot = [0u8; SECTOR];
        boot.copy_from_slice(disk.read(0, 1)?);
        if !is_fat32(&boot) {
            // Maybe a partitioned disk: try the first MBR partition.
            let lba = le32(&boot, 0x1be + 8) as u64;
            if boot[510] != 0x55 || boot[511] != 0xaa || lba == 0 {
                return Err(EIO);
            }
            disk.start = lba;
            boot.copy_from_slice(disk.read(0, 1)?);
            if !is_fat32(&boot) {
                return Err(EIO);
            }
        }
        let spc = boot[0x0d] as u32;
        let reserved = le16(&boot, 0x0e);
        let fats = boot[0x10] as u32;
        let total = le32(&boot, 0x20);
        let fat_size = le32(&boot, 0x24);
        let data_start = reserved + fats * fat_size;
        if spc as usize * SECTOR > BUF_SIZE || total <= data_start {
            return Err(EIO);
        }
        Ok(Volume {
            disk,
            sectors_per_cluster: spc,
            fat_start: reserved,
            data_start,
            root_cluster: le32(&boot, 0x2c),
            cluster_count: (total - data_start) / spc,
            fat_cache: None,
        })
    }

    fn cluster_bytes(&self) -> usize {
        self.sectors_per_cluster as usize * SECTOR
    }

    fn valid(&self, cluster: u32) -> bool {
        cluster >= 2 && cluster < self.cluster_count + 2
    }

    /// The cluster after `cluster` in its chain, or `None` at the end.
    fn next(&mut self, cluster: u32) -> Result<Option<u32>, i64> {
        let sector = self.fat_start + cluster * 4 / SECTOR as u32;
        let at = (cluster * 4) as usize % SECTOR;
        let cached = matches!(self.fat_cache, Some((s, _)) if s == sector);
        if !cached {
            let mut copy = [0u8; SECTOR];
            copy.copy_from_slice(self.disk.read(sector as u64, 1)?);
            self.fat_cache = Some((sector, copy));
        }
        let (_, data) = self.fat_cache.as_ref().unwrap();
        let next = le32(data, at) & 0x0fff_ffff;
        if next >= END_OF_CHAIN {
            return Ok(None);
        }
        if !self.valid(next) {
            return Err(EIO);
        }
        Ok(Some(next))
    }

    /// Reads one whole cluster into `out`.
    fn read_cluster(&mut self, cluster: u32, out: &mut [u8]) -> Result<(), i64> {
        if !self.valid(cluster) {
            return Err(EIO);
        }
        let sector = self.data_start + (cluster - 2) * self.sectors_per_cluster;
        let n = self.cluster_bytes();
        let spc = self.sectors_per_cluster as usize;
        out[..n].copy_from_slice(self.disk.read(sector as u64, spc)?);
        Ok(())
    }
}

/// A file or directory found in a directory.
#[derive(Clone, Copy)]
struct Node {
    cluster: u32,
    size: u32,
    is_dir: bool,
}

/// A directory entry with its display name.
struct Found {
    node: Node,
    name: [u8; 255],
    name_len: usize,
}

/// Cluster scratch space (a cluster is at most 64 KiB).
static mut CLUSTER: [u8; BUF_SIZE] = [0; BUF_SIZE];

fn cluster_buf() -> &'static mut [u8; BUF_SIZE] {
    // SAFETY: the server is single-threaded; callers never hold two of these.
    unsafe { &mut *core::ptr::addr_of_mut!(CLUSTER) }
}

/// Appends a code point as UTF-8.
fn push_utf8(out: &mut [u8; 255], len: &mut usize, c: u32) {
    let ch = char::from_u32(c).unwrap_or('?');
    let mut tmp = [0u8; 4];
    let s = ch.encode_utf8(&mut tmp);
    if *len + s.len() <= out.len() {
        out[*len..*len + s.len()].copy_from_slice(s.as_bytes());
        *len += s.len();
    }
}

/// Builds the display name of a short (8.3) entry.
fn short_name(e: &[u8], out: &mut [u8; 255]) -> usize {
    let lower_base = e[12] & 0x08 != 0;
    let lower_ext = e[12] & 0x10 != 0;
    let mut len = 0;
    let base = &e[0..8];
    let ext = &e[8..11];
    for (i, &c) in base.iter().enumerate() {
        if c == b' ' {
            break;
        }
        let c = if i == 0 && c == 0x05 { 0xe5 } else { c };
        out[len] = if lower_base { c.to_ascii_lowercase() } else { c };
        len += 1;
    }
    if ext[0] != b' ' {
        out[len] = b'.';
        len += 1;
        for &c in ext.iter().take_while(|&&c| c != b' ') {
            out[len] = if lower_ext { c.to_ascii_lowercase() } else { c };
            len += 1;
        }
    }
    len
}

/// Calls `visit` for each entry of the directory starting at `cluster`
/// until it returns true. Returns the entry it stopped at.
fn scan_dir(
    vol: &mut Volume,
    first: u32,
    mut visit: impl FnMut(&Found) -> bool,
) -> Result<Option<Found>, i64> {
    let mut cluster = Some(first);
    let mut lfn = [0u16; 260];
    let mut lfn_len = 0usize;
    let mut guard = 0u32;
    while let Some(c) = cluster {
        guard += 1;
        if guard > vol.cluster_count {
            return Err(EIO); // a loop in the chain
        }
        let buf = cluster_buf();
        vol.read_cluster(c, buf)?;
        for e in buf[..vol.cluster_bytes()].chunks_exact(32) {
            match e[0] {
                0x00 => return Ok(None),
                0xe5 => {
                    lfn_len = 0;
                    continue;
                }
                _ => {}
            }
            let attr = e[11];
            if attr & ATTR_LONG_NAME == ATTR_LONG_NAME {
                // Long-name pieces come last-first; piece n holds chars 13(n-1)..
                let seq = (e[0] & 0x1f) as usize;
                if seq == 0 || seq > 20 {
                    continue;
                }
                let at = (seq - 1) * 13;
                let offsets = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
                for (k, &o) in offsets.iter().enumerate() {
                    lfn[at + k] = u16::from_le_bytes([e[o], e[o + 1]]);
                }
                if e[0] & 0x40 != 0 {
                    lfn_len = at + 13;
                }
                continue;
            }
            if attr & ATTR_VOLUME_ID != 0 || e[0] == b'.' {
                lfn_len = 0;
                continue;
            }
            let mut found = Found {
                node: Node {
                    cluster: le16(e, 20) << 16 | le16(e, 26),
                    size: le32(e, 28),
                    is_dir: attr & ATTR_DIRECTORY != 0,
                },
                name: [0; 255],
                name_len: 0,
            };
            if lfn_len > 0 {
                let mut len = 0;
                for &u in lfn[..lfn_len].iter().take_while(|&&u| u != 0 && u != 0xffff) {
                    push_utf8(&mut found.name, &mut len, u as u32);
                }
                found.name_len = len;
            } else {
                found.name_len = short_name(e, &mut found.name);
            }
            lfn_len = 0;
            if visit(&found) {
                return Ok(Some(found));
            }
        }
        cluster = vol.next(c)?;
    }
    Ok(None)
}

/// Resolves a path (components separated by '/') from the root directory.
fn lookup(vol: &mut Volume, path: &[u8]) -> Result<Node, i64> {
    let mut node = Node { cluster: vol.root_cluster, size: 0, is_dir: true };
    for part in path.split(|&c| c == b'/').filter(|p| !p.is_empty()) {
        if !node.is_dir {
            return Err(ENOTDIR);
        }
        let found =
            scan_dir(vol, node.cluster, |f| f.name[..f.name_len].eq_ignore_ascii_case(part))?;
        node = found.ok_or(ENOENT)?.node;
    }
    Ok(node)
}

/// Reads up to `out.len()` bytes of a file from `offset`.
fn read_file(vol: &mut Volume, node: Node, offset: u64, out: &mut [u8]) -> Result<usize, i64> {
    if offset >= node.size as u64 {
        return Ok(0);
    }
    let want = out.len().min((node.size as u64 - offset) as usize);
    let csize = vol.cluster_bytes() as u64;
    let mut cluster = Some(node.cluster);
    for _ in 0..offset / csize {
        cluster = vol.next(cluster.ok_or(EIO)?)?;
    }
    let mut done = 0;
    let mut skip = (offset % csize) as usize;
    while done < want {
        let c = cluster.ok_or(EIO)?;
        let buf = cluster_buf();
        vol.read_cluster(c, buf)?;
        let n = (csize as usize - skip).min(want - done);
        out[done..done + n].copy_from_slice(&buf[skip..skip + n]);
        done += n;
        skip = 0;
        cluster = vol.next(c)?;
    }
    Ok(done)
}

const MAX_OPEN: usize = 64;

/// The open file `id` of the client with `badge`.
fn file(open: &[Option<(u64, Node)>], badge: u64, id: u64) -> Result<Node, i64> {
    match open.get(id as usize) {
        Some(Some((b, node))) if *b == badge => Ok(*node),
        _ => Err(EBADF),
    }
}

fn main() -> i32 {
    // Share a buffer with the block driver.
    let setup = (|| {
        let mem = ipc::mem_create(BUF_SIZE as u64)?;
        ipc::mem_map(mem, BLK_BUF_ADDR)?;
        let mut msg = Message::new(fs::BLK_ATTACH);
        msg.cap = mem as u64;
        ipc::call(BLOCK, &mut msg)?;
        fs::check(&msg)?;
        // SAFETY: the buffer was just mapped there, writable, BUF_SIZE bytes.
        let buf = unsafe { core::slice::from_raw_parts_mut(BLK_BUF_ADDR as *mut u8, BUF_SIZE) };
        Volume::mount(Disk { buf, start: 0 })
    })();
    let mut vol = match setup {
        Ok(v) => v,
        Err(e) => {
            println!("fat: no FAT32 volume on the disk: error {e}");
            return 1;
        }
    };
    println!(
        "fat: FAT32 volume mounted, {} clusters of {} bytes",
        vol.cluster_count,
        vol.cluster_bytes()
    );

    let mut clients = Clients::new(CLIENTS_BASE);
    let mut open: [Option<(u64, Node)>; MAX_OPEN] = [None; MAX_OPEN];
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
                    let path = buf.get(..msg.data[0] as usize).ok_or(EINVAL)?;
                    let node = lookup(&mut vol, path)?;
                    let id = open.iter().position(Option::is_none).ok_or(ENOMEM)?;
                    open[id] = Some((badge, node));
                    reply.data[..3].copy_from_slice(&[
                        id as u64,
                        node.size as u64,
                        node.is_dir as u64,
                    ]);
                    Ok(())
                }
                fs::FS_READ => {
                    let node = file(&open, badge, msg.data[0])?;
                    if node.is_dir {
                        return Err(EISDIR);
                    }
                    let len = (msg.data[2] as usize).min(buf.len());
                    reply.data[0] = read_file(&mut vol, node, msg.data[1], &mut buf[..len])? as u64;
                    Ok(())
                }
                fs::FS_READDIR => {
                    let node = file(&open, badge, msg.data[0])?;
                    if !node.is_dir {
                        return Err(ENOTDIR);
                    }
                    let mut index = msg.data[1];
                    let found = scan_dir(&mut vol, node.cluster, |_| {
                        let hit = index == 0;
                        index = index.wrapping_sub(1);
                        hit
                    })?;
                    if let Some(f) = found {
                        let n = f.name_len.min(64).min(buf.len());
                        buf[..n].copy_from_slice(&f.name[..n]);
                        reply.data[..4].copy_from_slice(&[
                            n as u64,
                            f.node.size as u64,
                            f.node.is_dir as u64,
                            1,
                        ]);
                    }
                    Ok(())
                }
                fs::FS_CLOSE => {
                    file(&open, badge, msg.data[0])?;
                    open[msg.data[0] as usize] = None;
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
