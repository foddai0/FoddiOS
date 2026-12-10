//! Filesystem and block-device protocols, and a client for them.
//!
//! The pieces (see `docs/abi/fs.md`):
//! - `vfs` keeps the mount table. A client asks it for a mount by name
//!   ("boot", "disk") and gets back a capability to that filesystem server,
//!   badged so the server can tell clients apart.
//! - A filesystem server (`initfs`, `fat`) speaks the FS protocol below.
//! - A block driver (`virtio-blk`) speaks the BLK protocol.
//!
//! Bulk data moves through a shared buffer: each client creates a memory
//! object, maps it, and hands it to the server once with `ATTACH`. Paths
//! and file data are then exchanged through that buffer. A reply's label
//! is 0 on success or a negative error code.

use crate::ipc::{self, Handle, Message, rights};
use crate::syscall::{EINVAL, EIO};

/// Size of the shared buffer between a client and a server.
pub const BUF_SIZE: usize = 64 * 1024;
/// Block size of block devices.
pub const SECTOR: usize = 512;

/// vfs: look up a mount. `data[0..5]` hold the name bytes, `data[5]` its
/// length (≤ 40). The reply carries a capability to the filesystem server.
pub const VFS_LOOKUP: u64 = 1;

/// FS: attach the shared buffer (`cap` = memory object).
pub const FS_ATTACH: u64 = 1;
/// FS: open the path held in the buffer (`data[0]` = length). Reply:
/// `data[0]` file id, `data[1]` size in bytes, `data[2]` 1 for a directory.
pub const FS_OPEN: u64 = 2;
/// FS: read (`data[0]` file id, `data[1]` offset, `data[2]` length ≤
/// `BUF_SIZE`) into the buffer. Reply: `data[0]` bytes read (0 at the end).
pub const FS_READ: u64 = 3;
/// FS: directory entry `data[1]` of directory `data[0]`. The name goes to
/// the buffer. Reply: `data[0]` name length, `data[1]` size, `data[2]` 1 for
/// a directory, `data[3]` 0 when there are no more entries.
pub const FS_READDIR: u64 = 4;
/// FS: close file id `data[0]`.
pub const FS_CLOSE: u64 = 5;

/// BLK: attach the shared buffer (`cap` = memory object).
pub const BLK_ATTACH: u64 = 1;
/// BLK: device size. Reply: `data[0]` number of sectors.
pub const BLK_INFO: u64 = 2;
/// BLK: read `data[1]` sectors from sector `data[0]` into the buffer.
pub const BLK_READ: u64 = 3;
/// BLK: write `data[1]` sectors at sector `data[0]` from the buffer.
pub const BLK_WRITE: u64 = 4;

/// Packs a short name into message words (for `VFS_LOOKUP`).
pub fn pack_name(name: &str, msg: &mut Message) -> Result<(), i64> {
    let bytes = name.as_bytes();
    if bytes.len() > 40 {
        return Err(EINVAL);
    }
    let mut raw = [0u8; 40];
    raw[..bytes.len()].copy_from_slice(bytes);
    for (i, chunk) in raw.chunks_exact(8).enumerate() {
        msg.data[i] = u64::from_le_bytes(chunk.try_into().unwrap());
    }
    msg.data[5] = bytes.len() as u64;
    Ok(())
}

/// Unpacks a name packed by [`pack_name`] into `out`; returns its length.
pub fn unpack_name(msg: &Message, out: &mut [u8; 40]) -> Option<usize> {
    let len = msg.data[5] as usize;
    if len > 40 {
        return None;
    }
    for i in 0..5 {
        out[i * 8..i * 8 + 8].copy_from_slice(&msg.data[i].to_le_bytes());
    }
    Some(len)
}

/// Turns a reply label into a result.
pub fn check(msg: &Message) -> Result<(), i64> {
    let code = msg.label as i64;
    if code < 0 { Err(code) } else { Ok(()) }
}

/// Information about an open file.
#[derive(Clone, Copy, Debug)]
pub struct FileInfo {
    pub id: u64,
    pub size: u64,
    pub is_dir: bool,
}

/// One directory entry. The name is in the client's buffer copy.
#[derive(Clone, Copy, Debug)]
pub struct DirEntry {
    pub name: [u8; 64],
    pub name_len: usize,
    pub size: u64,
    pub is_dir: bool,
}

impl DirEntry {
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("?")
    }
}

/// A connection to one mounted filesystem.
pub struct Mount {
    server: Handle,
    buf: &'static mut [u8],
}

impl Mount {
    /// Looks up `name` in vfs and connects to its server, using a buffer
    /// mapped at `buf_addr` (page aligned, `BUF_SIZE` bytes free).
    pub fn connect(vfs: Handle, name: &str, buf_addr: u64) -> Result<Mount, i64> {
        let mut msg = Message::new(VFS_LOOKUP);
        pack_name(name, &mut msg)?;
        ipc::call(vfs, &mut msg)?;
        check(&msg)?;
        let server = msg.cap as Handle;

        let mem = ipc::mem_create(BUF_SIZE as u64)?;
        ipc::mem_map(mem, buf_addr)?;
        let mut msg = Message::new(FS_ATTACH);
        msg.cap = mem as u64;
        ipc::call(server, &mut msg)?;
        check(&msg)?;
        // SAFETY: the object was just mapped there, writable, BUF_SIZE bytes,
        // and nothing else in this process uses that range.
        let buf = unsafe { core::slice::from_raw_parts_mut(buf_addr as *mut u8, BUF_SIZE) };
        Ok(Mount { server, buf })
    }

    /// Opens a path relative to the mount ("" or "/" is the root directory).
    pub fn open(&mut self, path: &str) -> Result<FileInfo, i64> {
        let path = path.as_bytes();
        if path.len() > self.buf.len() {
            return Err(EINVAL);
        }
        self.buf[..path.len()].copy_from_slice(path);
        let mut msg = Message::new(FS_OPEN);
        msg.data[0] = path.len() as u64;
        ipc::call(self.server, &mut msg)?;
        check(&msg)?;
        Ok(FileInfo { id: msg.data[0], size: msg.data[1], is_dir: msg.data[2] != 0 })
    }

    /// Reads from `offset` into `out`. Returns the number of bytes read.
    pub fn read(&mut self, file: &FileInfo, offset: u64, out: &mut [u8]) -> Result<usize, i64> {
        let len = out.len().min(self.buf.len());
        let mut msg = Message::new(FS_READ);
        msg.data[0] = file.id;
        msg.data[1] = offset;
        msg.data[2] = len as u64;
        ipc::call(self.server, &mut msg)?;
        check(&msg)?;
        let n = msg.data[0] as usize;
        if n > len {
            return Err(EIO);
        }
        out[..n].copy_from_slice(&self.buf[..n]);
        Ok(n)
    }

    /// Entry `index` of a directory, or `None` past the last one.
    pub fn read_dir(&mut self, dir: &FileInfo, index: u64) -> Result<Option<DirEntry>, i64> {
        let mut msg = Message::new(FS_READDIR);
        msg.data[0] = dir.id;
        msg.data[1] = index;
        ipc::call(self.server, &mut msg)?;
        check(&msg)?;
        if msg.data[3] == 0 {
            return Ok(None);
        }
        let mut entry = DirEntry {
            name: [0; 64],
            name_len: (msg.data[0] as usize).min(64),
            size: msg.data[1],
            is_dir: msg.data[2] != 0,
        };
        entry.name[..entry.name_len].copy_from_slice(&self.buf[..entry.name_len]);
        Ok(Some(entry))
    }

    pub fn close(&mut self, file: FileInfo) {
        let mut msg = Message::new(FS_CLOSE);
        msg.data[0] = file.id;
        let _ = ipc::call(self.server, &mut msg);
    }
}

/// Server side: the shared buffers of up to `MAX_CLIENTS` clients, found by
/// badge. Each buffer gets its own 16 MiB window starting at `base`, so a
/// client cannot make its buffer overlap another one's.
pub struct Clients {
    base: u64,
    slots: [(u64, usize); MAX_CLIENTS],
    used: usize,
}

pub const MAX_CLIENTS: usize = 32;
const WINDOW: u64 = 16 << 20;

impl Clients {
    pub const fn new(base: u64) -> Clients {
        Clients { base, slots: [(0, 0); MAX_CLIENTS], used: 0 }
    }

    /// Maps the buffer `mem` sent by the client with `badge`.
    pub fn attach(&mut self, badge: u64, mem: Handle) -> Result<(), i64> {
        if self.slots[..self.used].iter().any(|s| s.0 == badge) || self.used == MAX_CLIENTS {
            return Err(EINVAL);
        }
        let addr = self.base + self.used as u64 * WINDOW;
        let size = ipc::mem_map(mem, addr)?;
        self.slots[self.used] = (badge, (size as usize).min(BUF_SIZE));
        self.used += 1;
        Ok(())
    }

    /// The buffer of the client with `badge`, if it attached one.
    pub fn buffer(&mut self, badge: u64) -> Option<&'static mut [u8]> {
        let i = self.slots[..self.used].iter().position(|s| s.0 == badge)?;
        let addr = self.base + i as u64 * WINDOW;
        // SAFETY: the window holds a mapping of at least `len` bytes made by
        // `attach`; the server is single-threaded and uses one buffer at a time.
        Some(unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, self.slots[i].1) })
    }
}

/// Rights a filesystem client gets on its server capability.
pub const CLIENT_RIGHTS: u32 = rights::SEND | rights::GRANT;
