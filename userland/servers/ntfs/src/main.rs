//! `ntfs`: the server of NTFS volumes, the disks of Windows computers
//! (ADR-0108). Read only: every request that would change the volume
//! answers `EROFS`, and nothing here can write to the disk. The filesystem
//! itself is the `foddi-ntfs` library; this program runs it on a partition
//! and speaks the FS protocol of `libfoddi::fs`, as `fat` does.
//!
//! Capabilities: 0 = the endpoint to serve (receive), 1 = the block
//! endpoint. Start arguments (from `storaged`): the disk (from 1; 0 for a
//! driver with one disk, USB), the volume's first sector and its sectors.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;
use foddi_ntfs::{Cursor, Device, Error, File, Volume};
use libfoddi::fs::{self, BUF_SIZE, Clients, SECTOR};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::openfiles::{MAX_OPEN, OpenFiles, OpenNode};
use libfoddi::println;
use libfoddi::syscall::{
    self, EACCES, EAGAIN, EINVAL, EIO, EISDIR, ENODEV, ENOENT, ENOTDIR, ENOTSUP, EROFS,
};

libfoddi::entry!(main);
libfoddi::heap!();

const ENDPOINT: Handle = 0;
const BLOCK_DRIVER: Handle = 1;
const BLK_BUF_ADDR: u64 = 0x1000_0000;
const CLIENTS_BASE: u64 = 0x4000_0000;

/// The partition, through the buffer shared with the block driver.
struct Partition {
    buf: &'static mut [u8],
    first: u64,
    sectors: u64,
    /// The disk went away (a USB disk pulled out).
    gone: bool,
}

impl Device for Partition {
    fn read(&mut self, offset: u64, out: &mut [u8]) -> Result<(), Error> {
        let sector = offset / SECTOR as u64;
        let count = (out.len() / SECTOR) as u64;
        if sector.checked_add(count).is_none_or(|end| end > self.sectors) {
            return Err(Error::Corrupt);
        }
        for (i, part) in out.chunks_mut(BUF_SIZE).enumerate() {
            let mut msg = Message::new(fs::BLK_READ);
            msg.data[0] = self.first + sector + (i * BUF_SIZE / SECTOR) as u64;
            msg.data[1] = (part.len() / SECTOR) as u64;
            if let Err(e) = ipc::call(BLOCK_DRIVER, &mut msg).and_then(|()| fs::check(&msg)) {
                self.gone |= e == ENODEV;
                return Err(Error::Io);
            }
            part.copy_from_slice(&self.buf[..part.len()]);
        }
        Ok(())
    }
}

/// An open file or directory, for the sharing modes and locks; the file
/// itself is in [`Server::files`] at the same place.
#[derive(Clone, Copy)]
struct Node {
    number: u64,
}

impl OpenNode for Node {
    type Key = u64;
    fn key(&self) -> Option<u64> {
        Some(self.number)
    }
}

/// Kept out of the stack.
static mut OPEN_FILES: OpenFiles<Node> = OpenFiles::new();

fn open_files() -> &'static mut OpenFiles<Node> {
    // SAFETY: the server is single-threaded and `main` takes the only
    // reference, once.
    unsafe { &mut *core::ptr::addr_of_mut!(OPEN_FILES) }
}

fn code(e: Error) -> i64 {
    match e {
        Error::Io | Error::Corrupt => EIO,
        Error::NotNtfs => ENODEV,
        Error::NotFound => ENOENT,
        Error::NotDirectory => ENOTDIR,
        Error::IsDirectory => EISDIR,
        Error::Encrypted => EACCES,
        Error::Unsupported => ENOTSUP,
    }
}

/// Milliseconds since 1970 as the FS protocol's local date and time.
fn stamp(ms: i64) -> u64 {
    let t = foddi_locale::time::local(syscall::time_zone(), ms.max(0) as u64);
    let year = (t.year - 1980).clamp(0, 127) as u64;
    let date = year << 9 | (t.month as u64) << 5 | t.day as u64;
    let time = (t.hour as u64) << 11 | (t.minute as u64) << 5 | (t.second / 2) as u64;
    date << 16 | time
}

/// An open file, and where the listing of a directory stands: the next
/// entry's index and place.
struct Open {
    file: File,
    index: u64,
    cursor: Cursor,
}

struct Server {
    vol: Volume<Partition>,
    open: &'static mut OpenFiles<Node>,
    files: Vec<Option<Box<Open>>>,
    disk: u64,
    first: u64,
    bytes: u64,
}

impl Server {
    /// The open file `id` of the client with `badge`.
    fn file(&mut self, badge: u64, id: u64) -> Result<(&mut Volume<Partition>, &mut Open), i64> {
        self.open.get(badge, id)?;
        let open = self.files.get_mut(id as usize).and_then(|f| f.as_mut()).ok_or(EINVAL)?;
        Ok((&mut self.vol, open))
    }

    /// Frees the files of the ids that are no longer open.
    fn drop_closed(&mut self) {
        for (id, file) in self.files.iter_mut().enumerate() {
            if file.is_some() && !self.open.is_open(id) {
                *file = None;
            }
        }
    }

    fn request(
        &mut self,
        badge: u64,
        msg: &Message,
        reply: &mut Message,
        buf: &mut [u8],
    ) -> Result<(), i64> {
        let d = msg.data;
        match msg.label {
            fs::FS_OPEN => {
                let path = buf.get(..d[0] as usize).ok_or(EINVAL)?;
                let path = core::str::from_utf8(path).map_err(|_| EINVAL)?;
                let file = self.vol.open(path).map_err(code)?;
                let id = self.open.add(badge, Node { number: file.number })?;
                reply.data[..4].copy_from_slice(&[
                    id,
                    file.size,
                    file.is_dir as u64,
                    stamp(file.modified),
                ]);
                self.files[id as usize] =
                    Some(Box::new(Open { file, index: 0, cursor: Cursor::default() }));
            }
            fs::FS_READ => {
                let len = (d[2] as usize).min(buf.len());
                self.open.get(badge, d[0])?;
                if !self.open.may_access(d[0] as usize, d[1], len as u64, false) {
                    return Err(EAGAIN);
                }
                let (vol, open) = self.file(badge, d[0])?;
                let n = vol.read(&mut open.file, d[1], &mut buf[..len]).map_err(code)?;
                reply.data[0] = n as u64;
            }
            fs::FS_READDIR => {
                let (vol, open) = self.file(badge, d[0])?;
                // Listings go forward: go on from where the last one stopped.
                if d[1] < open.index {
                    (open.index, open.cursor) = (0, Cursor::default());
                }
                while let Some((e, next)) =
                    vol.next_entry(&mut open.file, open.cursor).map_err(code)?
                {
                    open.cursor = next;
                    open.index += 1;
                    if open.index > d[1] {
                        let len = e.name.len();
                        buf.get_mut(..len).ok_or(EINVAL)?.copy_from_slice(e.name.as_bytes());
                        reply.data[..5].copy_from_slice(&[
                            len as u64,
                            e.size,
                            e.is_dir as u64,
                            1,
                            stamp(e.modified),
                        ]);
                        break;
                    }
                }
            }
            fs::FS_CLOSE => {
                self.open.get(badge, d[0])?;
                self.open.close(d[0] as usize);
                self.drop_closed();
            }
            fs::FS_SHARE => {
                self.open.get(badge, d[0])?;
                self.open.share(d[0] as usize, d[1], d[2])?;
            }
            fs::FS_LOCK => {
                self.open.get(badge, d[0])?;
                self.open.lock(d[0] as usize, d[1], d[2], d[3])?;
            }
            fs::FS_STATFS => {
                // The free space is unknown when its map is damaged.
                let (total, free) = self.vol.space().unwrap_or((self.bytes, 0));
                let mut label = [0u8; 16];
                let mut n = self.vol.label().len().min(16);
                while !self.vol.label().is_char_boundary(n) {
                    n -= 1;
                }
                label[..n].copy_from_slice(&self.vol.label().as_bytes()[..n]);
                reply.data = [
                    total,
                    free,
                    self.disk | fs::STATFS_READ_ONLY,
                    self.first,
                    u64::from_le_bytes(label[..8].try_into().unwrap()),
                    u64::from_le_bytes(label[8..].try_into().unwrap()),
                ];
            }
            // Nothing is ever waiting to be written.
            fs::FS_SYNC => {}
            fs::FS_CREATE
            | fs::FS_WRITE
            | fs::FS_TRUNCATE
            | fs::FS_RENAME
            | fs::FS_REMOVE
            | fs::FS_TRIM
            | fs::FS_DEFRAG
            | fs::FS_SET_ATTRIBUTES => return Err(EROFS),
            _ => return Err(EINVAL),
        }
        Ok(())
    }
}

fn mount(disk: u64, first: u64, sectors: u64) -> Result<Volume<Partition>, i64> {
    let mem = ipc::mem_create(BUF_SIZE as u64)?;
    ipc::mem_map(mem, BLK_BUF_ADDR)?;
    let mut msg = Message::new(fs::BLK_ATTACH);
    msg.cap = mem as u64;
    ipc::call(BLOCK_DRIVER, &mut msg)?;
    fs::check(&msg)?;
    match disk.checked_sub(1) {
        Some(disk) => fs::disk_select(BLOCK_DRIVER, disk as usize)?,
        // The USB driver answers reads only to who asked for the size.
        None => fs::disk_info(BLOCK_DRIVER).map(|_| ())?,
    }
    // SAFETY: the buffer was just mapped there, writable, BUF_SIZE bytes.
    let buf = unsafe { core::slice::from_raw_parts_mut(BLK_BUF_ADDR as *mut u8, BUF_SIZE) };
    let partition = Partition { buf, first, sectors, gone: false };
    Volume::mount(partition, sectors * SECTOR as u64).map_err(code)
}

/// Answers every request with "no device": exiting would leave clients
/// waiting on a dead endpoint.
fn serve_no_volume() {
    let mut msg = Message::new(0);
    while let Ok(token) = ipc::recv(ENDPOINT, &mut msg) {
        let label = if msg.label == fs::FS_ATTACH { 0 } else { ENODEV as u64 };
        let _ = ipc::reply(token, &Message::new(label));
    }
}

fn main() -> i32 {
    let [disk, first, sectors, _] = libfoddi::start_args();
    let vol = match mount(disk, first, sectors) {
        Ok(v) => v,
        Err(e) => {
            println!("ntfs: no readable NTFS volume at sector {first}: error {e}");
            serve_no_volume();
            return 1;
        }
    };
    println!(
        "ntfs: volume at sector {first} mounted read-only, {} MiB{}",
        sectors / 2048,
        if vol.is_dirty() {
            ", marked as not closed by Windows: the latest changes may be missing"
        } else {
            ""
        }
    );
    let files = (0..MAX_OPEN).map(|_| None).collect();
    let mut s =
        Server { vol, open: open_files(), files, disk, first, bytes: sectors * SECTOR as u64 };
    let mut clients = Clients::new(CLIENTS_BASE);
    let mut msg = Message::new(0);
    while let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) {
        let mut reply = Message::new(0);
        let result = match msg.label {
            fs::FS_ATTACH if msg.cap != NO_CAP => clients.attach(badge, msg.cap as Handle),
            fs::FS_DETACH => {
                s.open.detach(badge);
                s.drop_closed();
                clients.detach(badge);
                Ok(())
            }
            _ => match clients.buffer(badge) {
                Some(buf) => s.request(badge, &msg, &mut reply, buf),
                None => Err(EINVAL),
            },
        };
        if let Err(e) = result {
            // A USB disk that was pulled out, rather than a damaged one.
            let e = if s.vol.device().gone { ENODEV } else { e };
            reply = Message::new(e as u64);
        }
        let _ = ipc::reply(token, &reply);
    }
    1
}
