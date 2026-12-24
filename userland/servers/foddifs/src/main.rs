//! `foddifs`: the server of FoddiFS volumes (ADR-0091). The filesystem
//! itself is the `foddi-foddifs` library; this program runs it on a
//! partition of a block driver's disk and speaks the FS protocol of
//! `libfoddi::fs` with its clients, as `fat` does.
//!
//! Changes are collected and made permanent together: at most a second
//! after the first of them, when a file that was written is closed, when a
//! client leaves and when one asks (`FS_SYNC`). A power cut loses what
//! came after; the volume stays consistent, though a file being written may
//! be part new and part old.
//!
//! Who may do what is asked of the volume for each request that takes a
//! path, for the user a client says it acts for (`FS_IDENTITY`: the file
//! servers of the network do). A client that says nothing is a program of
//! this computer and may do everything.
//!
//! Capabilities: 0 = the endpoint to serve (receive), 1 = the block
//! endpoint. Start arguments (from `storaged`): the disk (from 1), the
//! volume's first sector and its sectors.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use foddi_foddifs::{
    Access, Attributes, BLOCK, Cursor, Device, ENTER, Error, Handle as File, Inode, READ,
    SNAPSHOT_DIR, User, Volume, WRITE,
};
use libfoddi::fs::{self, ActingFor, BUF_SIZE, Clients, MAX_CLIENTS, SECTOR};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::openfiles::{OpenFiles, OpenNode};
use libfoddi::syscall::{
    self, EACCES, EAGAIN, EBUSY, EEXIST, EINVAL, EIO, EISDIR, ENAMETOOLONG, ENODEV, ENOENT, ENOSPC,
    ENOTDIR, ENOTEMPTY, EROFS,
};
use libfoddi::{print, println};

libfoddi::entry!(main);
libfoddi::heap!();

const ENDPOINT: Handle = 0;
const BLOCK_DRIVER: Handle = 1;
const BLK_BUF_ADDR: u64 = 0x1000_0000;
const CLIENTS_BASE: u64 = 0x4000_0000;
/// Changes wait at most this long to be made permanent.
const COMMIT_MS: u64 = 1000;
/// Every right on a file.
const ALL: u8 = READ | WRITE | ENTER;
const PER_BLOCK: u64 = (BLOCK / SECTOR) as u64;
/// Owner and permissions of what is made here: the system's, and not its
/// own ones but those of the directory it is in count, until a client
/// says otherwise (`FS_SET_ATTRIBUTES`).
const FILE_MODE: u32 = 0o644;
const DIR_MODE: u32 = 0o755;

/// The partition, through the buffer shared with the block driver.
struct Partition {
    buf: &'static mut [u8],
    first: u64,
    sectors: u64,
}

impl Partition {
    fn call(&mut self, label: u64, block: u64, bytes: usize) -> Result<(), Error> {
        let mut msg = Message::new(label);
        msg.data[0] = self.first + block * PER_BLOCK;
        msg.data[1] = (bytes / SECTOR) as u64;
        let r = ipc::call(BLOCK_DRIVER, &mut msg).and_then(|()| fs::check(&msg));
        r.map_err(|_| Error::Io)
    }

    fn inside(&self, block: u64, bytes: usize) -> Result<(), Error> {
        let end = block.checked_add((bytes / BLOCK) as u64);
        if end.is_none_or(|e| e > self.blocks()) { Err(Error::Corrupt) } else { Ok(()) }
    }
}

impl Device for Partition {
    fn blocks(&self) -> u64 {
        self.sectors / PER_BLOCK
    }

    fn read(&mut self, block: u64, out: &mut [u8]) -> Result<(), Error> {
        self.inside(block, out.len())?;
        for (i, part) in out.chunks_mut(BUF_SIZE).enumerate() {
            self.call(fs::BLK_READ, block + (i * BUF_SIZE / BLOCK) as u64, part.len())?;
            part.copy_from_slice(&self.buf[..part.len()]);
        }
        Ok(())
    }

    fn write(&mut self, block: u64, data: &[u8]) -> Result<(), Error> {
        self.inside(block, data.len())?;
        for (i, part) in data.chunks(BUF_SIZE).enumerate() {
            self.buf[..part.len()].copy_from_slice(part);
            self.call(fs::BLK_WRITE, block + (i * BUF_SIZE / BLOCK) as u64, part.len())?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Error> {
        fs::disk_flush(BLOCK_DRIVER).map_err(|_| Error::Io)
    }

    fn trim(&mut self, block: u64, count: u64) -> Result<(), Error> {
        let first = self.first + block * PER_BLOCK;
        fs::disk_trim(BLOCK_DRIVER, first, count * PER_BLOCK).map_err(|_| Error::Invalid)
    }
}

/// An open file or directory.
#[derive(Clone, Copy)]
struct Node {
    /// `None` for the directory of the snapshots.
    file: Option<File>,
    is_dir: bool,
    root: bool,
    /// What whoever opened it may do with it.
    rights: u8,
    /// Written since it was opened.
    written: bool,
    /// Where the listing of a directory stands: the next entry's index.
    index: u64,
    cursor: Cursor,
}

impl OpenNode for Node {
    type Key = File;
    fn key(&self) -> Option<File> {
        self.file.filter(|_| !self.root)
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
        Error::NotFoddiFs => ENODEV,
        Error::NoSpace => ENOSPC,
        Error::NotFound => ENOENT,
        Error::Exists => EEXIST,
        Error::NotDirectory => ENOTDIR,
        Error::IsDirectory => EISDIR,
        Error::NotEmpty => ENOTEMPTY,
        Error::Invalid | Error::TooBig => EINVAL,
        Error::NameTooLong => ENAMETOOLONG,
        Error::ReadOnly => EROFS,
        Error::Denied => EACCES,
    }
}

/// The first `len` bytes of the client's buffer as text.
fn text(buf: &[u8], len: u64) -> Result<&str, i64> {
    core::str::from_utf8(buf.get(..len as usize).ok_or(EINVAL)?).map_err(|_| EINVAL)
}

/// Milliseconds since 1970 as the FS protocol's local date and time.
fn stamp(ms: i64) -> u32 {
    let t = foddi_locale::time::local(syscall::time_zone(), ms.max(0) as u64);
    let year = (t.year - 1980).clamp(0, 127) as u32;
    let date = year << 9 | (t.month as u32) << 5 | t.day as u32;
    let time = (t.hour as u32) << 11 | (t.minute as u32) << 5 | (t.second / 2) as u32;
    date << 16 | time
}

fn size_of(inode: &Inode) -> u64 {
    if inode.is_dir() { 0 } else { inode.size }
}

fn node(file: File, inode: &Inode, rights: u8) -> Node {
    Node {
        file: Some(file),
        is_dir: inode.is_dir(),
        root: file.ino == foddi_foddifs::ROOT_INO,
        rights,
        written: false,
        index: 0,
        cursor: Cursor::default(),
    }
}

fn describe(reply: &mut Message, id: u64, inode: &Inode, rights: u8) {
    reply.data[..5].copy_from_slice(&[
        id,
        size_of(inode),
        inode.is_dir() as u64,
        stamp(inode.modified) as u64,
        (ALL & !rights) as u64,
    ]);
}

fn user(who: &ActingFor) -> User<'_> {
    User { id: who.user, groups: who.groups(), administrator: false }
}

/// Refuses what is not for the users of the network to do.
fn system_only(who: Option<&ActingFor>) -> Result<(), i64> {
    if who.is_some() { Err(EACCES) } else { Ok(()) }
}

fn is_snapshot_dir(path: &str) -> bool {
    path.trim_matches('/').eq_ignore_ascii_case(SNAPSHOT_DIR)
}

fn mount(first: u64, sectors: u64, disk: u64) -> Result<Volume<Partition>, i64> {
    let mem = ipc::mem_create(BUF_SIZE as u64)?;
    ipc::mem_map(mem, BLK_BUF_ADDR)?;
    let mut msg = Message::new(fs::BLK_ATTACH);
    msg.cap = mem as u64;
    ipc::call(BLOCK_DRIVER, &mut msg)?;
    fs::check(&msg)?;
    fs::disk_select(BLOCK_DRIVER, disk.checked_sub(1).ok_or(EINVAL)? as usize)?;
    // SAFETY: the buffer was just mapped there, writable, BUF_SIZE bytes.
    let buf = unsafe { core::slice::from_raw_parts_mut(BLK_BUF_ADDR as *mut u8, BUF_SIZE) };
    let time = syscall::time_now_ms() as i64;
    Volume::mount(Partition { buf, first, sectors }, time).map_err(code)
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

struct Server {
    vol: Volume<Partition>,
    open: &'static mut OpenFiles<Node>,
    disk: u64,
    first: u64,
}

impl Server {
    /// The open file or directory `id` of the client, if whoever opened it
    /// may do `rights` with it.
    fn file(&mut self, badge: u64, id: u64, rights: u8) -> Result<File, i64> {
        let n = self.open.get(badge, id)?;
        let file = n.file.ok_or(EISDIR)?;
        if n.rights & rights != rights { Err(EACCES) } else { Ok(file) }
    }

    /// Whether `who` may add, remove or rename `path`.
    fn may_change(&mut self, path: &str, who: Option<&ActingFor>) -> Result<(), i64> {
        match who {
            Some(who) => self.vol.may_change(path, &user(who)).map_err(code),
            None => Ok(()),
        }
    }

    /// The next entry of an open directory at `index`.
    fn entry(
        &mut self,
        id: u64,
        n: Node,
        index: u64,
        reply: &mut Message,
        buf: &mut [u8],
    ) -> Result<(), i64> {
        let mut put = |name: &str, size: u64, is_dir: bool, modified: i64| {
            let len = name.len().min(fs::NAME_MAX).min(buf.len());
            buf[..len].copy_from_slice(&name.as_bytes()[..len]);
            let stamp = stamp(modified) as u64;
            reply.data[..5].copy_from_slice(&[len as u64, size, is_dir as u64, 1, stamp]);
        };
        let Some(file) = n.file else {
            if let Some(s) = self.vol.snapshots().get(index as usize) {
                put(&s.name, 0, true, s.created);
            }
            return Ok(());
        };
        // Listings go forward: go on from where the last one stopped.
        let (mut at, mut cursor) =
            if n.index <= index { (n.index, n.cursor) } else { (0, Cursor::default()) };
        while let Some((e, next)) = self.vol.next_entry(file, cursor).map_err(code)? {
            cursor = next;
            at += 1;
            if at > index {
                put(&e.name, size_of(&e.inode), e.inode.is_dir(), e.inode.modified);
                self.open.edit_one(id, |n| (n.index, n.cursor) = (at, cursor));
                break;
            }
        }
        Ok(())
    }

    fn snapshot(&mut self, msg: &Message, reply: &mut Message, buf: &mut [u8]) -> Result<(), i64> {
        if msg.data[0] == fs::SNAP_LIST {
            let s = self.vol.snapshots().get(msg.data[1] as usize).ok_or(ENOENT)?;
            buf[..s.name.len()].copy_from_slice(s.name.as_bytes());
            reply.data[..2].copy_from_slice(&[s.name.len() as u64, s.created as u64]);
            return Ok(());
        }
        let name = text(buf, msg.data[1])?;
        let what = match msg.data[0] {
            fs::SNAP_CREATE => self.vol.create_snapshot(name).map(|_| "made"),
            fs::SNAP_DELETE => self.vol.delete_snapshot(name).map(|_| "deleted"),
            fs::SNAP_RESTORE => {
                let r = self.vol.restore_snapshot(name);
                self.open.clear();
                r.map(|_| "restored")
            }
            _ => return Err(EINVAL),
        };
        println!("foddifs: snapshot {}", what.map_err(code)?);
        Ok(())
    }

    fn request(
        &mut self,
        badge: u64,
        who: Option<&ActingFor>,
        msg: &Message,
        reply: &mut Message,
        buf: &mut [u8],
    ) -> Result<(), i64> {
        let d = msg.data;
        self.vol.time = syscall::time_now_ms() as i64;
        match msg.label {
            fs::FS_OPEN => {
                let path = text(buf, d[0])?;
                if is_snapshot_dir(path) {
                    let n = Node {
                        file: None,
                        is_dir: true,
                        root: true,
                        rights: READ | ENTER,
                        written: false,
                        index: 0,
                        cursor: Cursor::default(),
                    };
                    reply.data[..3].copy_from_slice(&[self.open.add(badge, n)?, 0, 1]);
                    reply.data[4] = if who.is_some() { WRITE as u64 } else { 0 };
                    return Ok(());
                }
                let (file, rights) = self.vol.walk(path, who.map(user).as_ref()).map_err(code)?;
                let inode = self.vol.stat(file).map_err(code)?;
                let id = self.open.add(badge, node(file, &inode, rights))?;
                describe(reply, id, &inode, rights);
            }
            fs::FS_CREATE => {
                let path = text(buf, d[0])?;
                self.may_change(path, who)?;
                let mode = if d[1] != 0 { DIR_MODE } else { FILE_MODE };
                let file = self.vol.create(path, d[1] != 0, mode, 0, 0).map_err(code)?;
                let inode = self.vol.stat(file).map_err(code)?;
                let id = self.open.add(badge, Node { written: true, ..node(file, &inode, ALL) })?;
                describe(reply, id, &inode, ALL);
            }
            fs::FS_READ => {
                let file = self.file(badge, d[0], READ)?;
                let len = (d[2] as usize).min(buf.len());
                if !self.open.may_access(d[0] as usize, d[1], len as u64, false) {
                    return Err(EAGAIN);
                }
                reply.data[0] = self.vol.read(file, d[1], &mut buf[..len]).map_err(code)? as u64;
            }
            fs::FS_READDIR => {
                let n = self.open.get(badge, d[0])?;
                if !n.is_dir {
                    return Err(ENOTDIR);
                }
                if n.rights & READ == 0 {
                    return Err(EACCES);
                }
                self.entry(d[0], n, d[1], reply, buf)?;
            }
            fs::FS_CLOSE => {
                let n = self.open.get(badge, d[0])?;
                self.open.close(d[0] as usize);
                if n.written {
                    self.vol.sync().map_err(code)?;
                }
            }
            fs::FS_WRITE => {
                let file = self.file(badge, d[0], WRITE)?;
                let len = (d[2] as usize).min(buf.len());
                let at = if d[3] & fs::WRITE_APPEND != 0 {
                    self.vol.stat(file).map_err(code)?.size
                } else {
                    d[1]
                };
                if !self.open.may_access(d[0] as usize, at, len as u64, true) {
                    return Err(EAGAIN);
                }
                let (n, size) = self.vol.write(file, at, &buf[..len]).map_err(code)?;
                self.open.edit_one(d[0], |n| n.written = true);
                reply.data[..2].copy_from_slice(&[n as u64, size]);
            }
            fs::FS_TRUNCATE => {
                let file = self.file(badge, d[0], WRITE)?;
                self.vol.truncate(file, d[1]).map_err(code)?;
                self.open.edit_one(d[0], |n| n.written = true);
            }
            fs::FS_RENAME => {
                let both = text(buf, d[0].checked_add(d[1]).ok_or(EINVAL)?)?;
                let (old, new) = both.split_at_checked(d[0] as usize).ok_or(EINVAL)?;
                self.may_change(old, who)?;
                self.may_change(new, who)?;
                self.may_go(old)?;
                self.vol.rename(old, new).map_err(code)?;
            }
            fs::FS_REMOVE => {
                let path = text(buf, d[0])?;
                self.may_change(path, who)?;
                self.may_go(path)?;
                let file = self.vol.remove(path).map_err(code)?;
                self.open.update(file, None);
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
                let (total, free) = self.vol.space();
                let mut label = [0u8; 16];
                let mut n = self.vol.label().len().min(16);
                while !self.vol.label().is_char_boundary(n) {
                    n -= 1;
                }
                label[..n].copy_from_slice(&self.vol.label().as_bytes()[..n]);
                reply.data = [
                    total,
                    free,
                    self.disk,
                    self.first,
                    u64::from_le_bytes(label[..8].try_into().unwrap()),
                    u64::from_le_bytes(label[8..].try_into().unwrap()),
                ];
            }
            fs::FS_TRIM => {
                system_only(who)?;
                let blocks = self.vol.trim().map_err(code)?;
                reply.data[0] = blocks * PER_BLOCK;
                println!("foddifs: trimmed {} MiB of free space", (blocks * BLOCK as u64) >> 20);
            }
            fs::FS_SYNC => self.vol.sync().map_err(code)?,
            fs::FS_ATTRIBUTES => {
                let file = self.open.get(badge, d[0])?.file.ok_or(EINVAL)?;
                let i = self.vol.stat(file).map_err(code)?;
                for (a, b) in i.access.iter().zip(buf.chunks_exact_mut(8)) {
                    let a = fs::Access { group: a.group, id: a.id, rights: a.rights };
                    b.copy_from_slice(&a.to_bytes());
                }
                fs::Attributes {
                    mode: i.mode(),
                    owner: i.owner,
                    group: i.group,
                    modified: i.modified as u64,
                    created: i.created as u64,
                    access: i.access.len(),
                }
                .encode(reply);
            }
            fs::FS_SET_ATTRIBUTES => {
                system_only(who)?;
                let (id, what) = (d[0] & 0xffff_ffff, d[0] >> 32);
                let file = self.open.get(badge, id)?.file.ok_or(EINVAL)?;
                let a = fs::Attributes::decode(msg);
                let list: Vec<Access> = buf[..(a.access * 8).min(buf.len())]
                    .chunks_exact(8)
                    .map(|b| {
                        let a = fs::Access::from_bytes(b);
                        Access { group: a.group, id: a.id, rights: a.rights }
                    })
                    .collect();
                let has = |bit: u64| what & bit != 0;
                let set = Attributes {
                    mode: has(fs::SET_MODE).then_some(a.mode),
                    owner: has(fs::SET_OWNER).then_some(a.owner),
                    group: has(fs::SET_GROUP).then_some(a.group),
                    modified: has(fs::SET_MODIFIED).then_some(a.modified as i64),
                    access: has(fs::SET_ACCESS).then_some(list),
                };
                self.vol.set_attributes(file, &set).map_err(code)?;
            }
            fs::FS_SNAPSHOT => {
                system_only(who)?;
                self.snapshot(msg, reply, buf)?;
            }
            fs::FS_CHECK => {
                system_only(who)?;
                let r = self.vol.check(true).map_err(code)?;
                for p in &r.problems {
                    println!("foddifs: problem: {p}");
                }
                reply.data[..5].copy_from_slice(&[
                    r.problems.len() as u64,
                    r.files,
                    r.directories,
                    r.blocks,
                    r.leaked,
                ]);
            }
            _ => return Err(EINVAL),
        }
        Ok(())
    }

    /// Whether what `path` names may be removed or renamed: no program
    /// that has it open forbids it.
    fn may_go(&mut self, path: &str) -> Result<(), i64> {
        match self.vol.lookup(path) {
            Ok(f) if !self.open.deletable(f) => Err(EBUSY),
            _ => Ok(()),
        }
    }
}

fn main() -> i32 {
    let [disk, first, sectors, _] = libfoddi::start_args();
    let vol = match mount(first, sectors, disk) {
        Ok(v) => v,
        Err(e) => {
            println!("foddifs: no FoddiFS volume at sector {first} of disk {disk}: error {e}");
            serve_no_volume();
            return 1;
        }
    };
    print!(
        "foddifs: volume on disk {disk} at sector {first} mounted, {} MiB, {} snapshot(s)",
        vol.space().0 >> 20,
        vol.snapshots().len()
    );
    match vol.replayed() {
        0 => println!(),
        n => println!(", {n} transaction(s) from the journal"),
    }
    let mut s = Server { vol, open: open_files(), disk, first };
    let timer = ipc::notify_create().and_then(|n| ipc::notify_bind(ENDPOINT, n).map(|_| n)).ok();
    let mut armed = false;
    let mut failed = s.vol.is_failed();
    let mut clients = Clients::new(CLIENTS_BASE);
    // Whom each client acts for, by its slot.
    let mut acting: [Option<ActingFor>; MAX_CLIENTS] = [None; MAX_CLIENTS];
    let mut msg = Message::new(0);
    let Ok((mut token, mut badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
    loop {
        if msg.label == ipc::NOTIFICATION {
            armed = false;
            // A client that asks later learns of an error here.
            s.vol.commit_quietly();
        } else {
            let mut reply = Message::new(0);
            let result = match msg.label {
                fs::FS_ATTACH if msg.cap != NO_CAP => {
                    let r = clients.attach(badge, msg.cap as Handle);
                    if let Some(i) = clients.index(badge) {
                        acting[i] = None;
                    }
                    r
                }
                fs::FS_DETACH => {
                    s.open.detach(badge);
                    clients.detach(badge);
                    s.vol.commit_quietly();
                    Ok(())
                }
                _ => match (clients.index(badge), clients.buffer(badge)) {
                    (Some(i), Some(buf)) if msg.label == fs::FS_IDENTITY => {
                        ActingFor::decode(&msg, buf).map(|who| acting[i] = who)
                    }
                    (Some(i), Some(buf)) => {
                        s.request(badge, acting[i].as_ref(), &msg, &mut reply, buf)
                    }
                    _ => Err(EINVAL),
                },
            };
            if let Err(e) = result {
                reply = Message::new(e as u64);
            }
            let _ = ipc::reply(token, &reply);
        }
        if s.vol.is_failed() && !failed {
            failed = true;
            println!("foddifs: the disk failed: the volume at sector {first} is read only now");
        }
        if s.vol.is_dirty() && !armed {
            armed = match timer {
                Some(n) => ipc::notify_after(n, 1, COMMIT_MS).is_ok(),
                None => false,
            };
            if !armed {
                s.vol.commit_quietly();
            }
        }
        match ipc::recv_badged(ENDPOINT, &mut msg) {
            Ok((t, b)) => (token, badge) = (t, b),
            Err(_) => return 1,
        }
    }
}
