//! Files, directories, permissions and snapshots on top of the tree.

use crate::node::{Key, le16, le32, le64};
use crate::store::Store;
use crate::sum::{crc32c, siphash};
use crate::{BLOCK, Device, Error, MAX_FILE, ROOT_INO};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Item kinds.
pub(crate) const INODE: u8 = 1;
pub(crate) const DIRENT: u8 = 2;
pub(crate) const EXTENT: u8 = 3;
pub(crate) const SNAPSHOT: u8 = 4;
pub(crate) const ORPHAN: u8 = 5;
/// "Inodes" that hold the snapshots and the removed files whose blocks are
/// not all free yet.
pub(crate) const SNAP_INO: u64 = 2;
pub(crate) const ORPHAN_INO: u64 = 3;

/// Blocks in one extent item: each block has a checksum in it.
pub(crate) const EXTENT_BLOCKS: usize = 64;
/// The bytes one write call takes at most.
const WRITE_MAX: usize = 1 << 20;
pub const MAX_SNAPSHOTS: usize = 256;
/// Entries in a file's access list.
pub const MAX_ACCESS: usize = 32;
/// The snapshots appear as folders in here, at the top of the volume.
pub const SNAPSHOT_DIR: &str = ".snapshots";

/// Free blocks a change that frees space needs for the nodes it rewrites,
/// and less for deleting a snapshot: on a full volume whose files are all
/// held by snapshots, that is the way out.
const TO_DELETE: u64 = 40;
const TO_DELETE_SNAPSHOT: u64 = 12;

const NAME_BYTES: usize = 255;
const DIRECTORY: u32 = 0x4000;
const FILE: u32 = 0x8000;
const TYPE: u32 = 0xf000;
const MODE: u32 = 0o777 | OWN;
/// Set in the mode of a file or directory whose permissions count.
/// Without it (as everything is made) the ones of the directory it is in
/// do; the root without it is open to all.
pub const OWN: u32 = 0o1000;
/// Rights: read (a directory: list it), write (a directory: add, remove
/// and rename what is in it), run (a directory: reach what is in it).
pub const READ: u8 = 4;
pub const WRITE: u8 = 2;
pub const ENTER: u8 = 1;
const ALL: u8 = READ | WRITE | ENTER;

/// A right for one user or group besides the owner's and group's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Access {
    pub group: bool,
    pub id: u32,
    /// 4 read, 2 write, 1 run or enter.
    pub rights: u8,
}

/// What can be set on a file: `None` stays as it is.
#[derive(Clone, Default, Debug)]
pub struct Attributes {
    pub owner: Option<u32>,
    pub group: Option<u32>,
    pub mode: Option<u32>,
    pub modified: Option<i64>,
    pub access: Option<Vec<Access>>,
}

/// Someone who wants something from a file.
#[derive(Clone, Copy, Debug)]
pub struct User<'a> {
    pub id: u32,
    pub groups: &'a [u32],
    pub administrator: bool,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Inode {
    mode: u32,
    pub owner: u32,
    pub group: u32,
    /// Bytes of a file, entries of a directory.
    pub size: u64,
    /// The directory a directory is in (0 for files).
    pub(crate) parent: u64,
    /// Milliseconds since 1970: contents changed, inode changed, made.
    pub modified: i64,
    pub changed: i64,
    pub created: i64,
    pub access: Vec<Access>,
}

impl Inode {
    const FIXED: usize = 64;

    pub(crate) fn new(
        dir: bool,
        parent: u64,
        mode: u32,
        owner: u32,
        group: u32,
        now: i64,
    ) -> Inode {
        Inode {
            mode: mode & MODE | if dir { DIRECTORY } else { FILE },
            owner,
            group,
            size: 0,
            parent: if dir { parent } else { 0 },
            modified: now,
            changed: now,
            created: now,
            access: Vec::new(),
        }
    }

    pub fn is_dir(&self) -> bool {
        self.mode & TYPE == DIRECTORY
    }

    /// The nine permission bits (owner, group, others).
    pub fn mode(&self) -> u32 {
        self.mode & MODE
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(Inode::FIXED + self.access.len() * 8);
        b.extend_from_slice(&self.mode.to_le_bytes());
        b.extend_from_slice(&self.owner.to_le_bytes());
        b.extend_from_slice(&self.group.to_le_bytes());
        b.extend_from_slice(&(self.access.len() as u32).to_le_bytes());
        b.extend_from_slice(&self.size.to_le_bytes());
        b.extend_from_slice(&self.parent.to_le_bytes());
        for t in [self.modified, self.changed, self.created] {
            b.extend_from_slice(&t.to_le_bytes());
        }
        b.resize(Inode::FIXED, 0);
        for a in &self.access {
            b.extend_from_slice(&[a.group as u8, a.rights, 0, 0]);
            b.extend_from_slice(&a.id.to_le_bytes());
        }
        b
    }

    pub(crate) fn decode(b: &[u8]) -> Result<Inode, Error> {
        if b.len() < Inode::FIXED {
            return Err(Error::Corrupt);
        }
        let count = le32(b, 12) as usize;
        let list = &b[Inode::FIXED..];
        let mode = le32(b, 0);
        if count > MAX_ACCESS
            || list.len() != count * 8
            || ![DIRECTORY, FILE].contains(&(mode & TYPE))
        {
            return Err(Error::Corrupt);
        }
        Ok(Inode {
            mode,
            owner: le32(b, 4),
            group: le32(b, 8),
            size: le64(b, 16),
            parent: le64(b, 24),
            modified: le64(b, 32) as i64,
            changed: le64(b, 40) as i64,
            created: le64(b, 48) as i64,
            access: list
                .chunks_exact(8)
                .map(|a| Access { group: a[0] != 0, rights: a[1] & 7, id: le32(a, 4) })
                .collect(),
        })
    }

    /// Whether the permissions of this file count, and not the ones of the
    /// directory it is in ([`OWN`]).
    pub fn has_own(&self) -> bool {
        self.mode & OWN != 0
    }

    /// The rights the permissions of this file give `user`. The owner has
    /// the owner's bits and nothing else; anyone else has what the group,
    /// the access list and the bits for others give together, but an entry
    /// that names the user decides alone, so one person can be kept out.
    pub fn rights(&self, user: &User) -> u8 {
        if user.administrator {
            return ALL;
        }
        let given = if user.id == self.owner {
            (self.mode >> 6) as u8
        } else if let Some(a) = self.access.iter().find(|a| !a.group && a.id == user.id) {
            a.rights
        } else {
            let mut r = self.mode as u8;
            if user.groups.contains(&self.group) {
                r |= (self.mode >> 3) as u8;
            }
            for a in self.access.iter().filter(|a| a.group && user.groups.contains(&a.id)) {
                r |= a.rights;
            }
            r
        };
        given & ALL
    }
}

/// An inode in the live tree (`snapshot` 0) or in a snapshot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Handle {
    pub ino: u64,
    pub snapshot: u64,
}

pub struct Entry {
    pub name: String,
    pub handle: Handle,
    pub inode: Inode,
}

/// A place in a directory: after the entry that came with it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Cursor {
    hash: u64,
    index: usize,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Snapshot {
    pub id: u64,
    pub name: String,
    pub created: i64,
    pub(crate) root: (crate::node::Ptr, u8),
}

impl Snapshot {
    fn encode(&self) -> Vec<u8> {
        let mut b = Vec::new();
        self.root.0.put(&mut b);
        b.extend_from_slice(&[self.root.1, 0, 0, 0]);
        b.extend_from_slice(&self.created.to_le_bytes());
        b.extend_from_slice(self.name.as_bytes());
        b
    }

    pub(crate) fn decode(id: u64, b: &[u8]) -> Result<Snapshot, Error> {
        if b.len() < 32 {
            return Err(Error::Corrupt);
        }
        Ok(Snapshot {
            id,
            root: (crate::node::Ptr::get(b), b[20]),
            created: le64(b, 24) as i64,
            name: core::str::from_utf8(&b[32..]).map_err(|_| Error::Corrupt)?.into(),
        })
    }
}

/// Part of a file in consecutive blocks, with the checksum of each.
#[derive(Clone, Debug)]
pub(crate) struct Extent {
    pub block: u64,
    pub gener: u64,
    pub sums: Vec<u32>,
}

impl Extent {
    fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(16 + self.sums.len() * 4);
        b.extend_from_slice(&self.block.to_le_bytes());
        b.extend_from_slice(&self.gener.to_le_bytes());
        for s in &self.sums {
            b.extend_from_slice(&s.to_le_bytes());
        }
        b
    }

    pub(crate) fn decode(b: &[u8]) -> Result<Extent, Error> {
        if b.len() < 20 || !b.len().is_multiple_of(4) || b.len() > 16 + EXTENT_BLOCKS * 4 {
            return Err(Error::Corrupt);
        }
        Ok(Extent {
            block: le64(b, 0),
            gener: le64(b, 8),
            sums: b[16..].chunks_exact(4).map(|s| le32(s, 0)).collect(),
        })
    }

    pub(crate) fn len(&self) -> u64 {
        self.sums.len() as u64
    }
}

/// One name in a directory item: (inode, name).
type Name = (u64, String);

pub(crate) fn names_decode(mut b: &[u8]) -> Result<Vec<Name>, Error> {
    let mut out = Vec::new();
    while !b.is_empty() {
        if b.len() < 10 {
            return Err(Error::Corrupt);
        }
        let n = le16(b, 8) as usize;
        let name = b.get(10..10 + n).ok_or(Error::Corrupt)?;
        let name = core::str::from_utf8(name).map_err(|_| Error::Corrupt)?;
        out.push((le64(b, 0), name.into()));
        b = &b[10 + n..];
    }
    Ok(out)
}

fn names_encode(names: &[Name]) -> Vec<u8> {
    let mut b = Vec::new();
    for (ino, name) in names {
        b.extend_from_slice(&ino.to_le_bytes());
        b.extend_from_slice(&(name.len() as u16).to_le_bytes());
        b.extend_from_slice(name.as_bytes());
    }
    b
}

/// Checks a new name. The rules are those of the FAT server, so a file can
/// move between volumes and Windows programs and SMB clients see only
/// names they can use.
pub fn valid_name(name: &str) -> Result<(), Error> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.chars().any(|c| (c as u32) < 0x20 || "\\/:*?\"<>|".contains(c))
        || name.ends_with(['.', ' '])
        || name.starts_with(' ')
    {
        return Err(Error::Invalid);
    }
    if name.len() > NAME_BYTES { Err(Error::NameTooLong) } else { Ok(()) }
}

fn parts(path: &str) -> impl Iterator<Item = &str> {
    path.split('/').filter(|p| !p.is_empty())
}

/// The directory part and the last name of a path.
fn split(path: &str) -> (&str, &str) {
    let path = path.trim_end_matches('/');
    path.rsplit_once('/').unwrap_or(("", path))
}

fn blocks_of(bytes: u64) -> u64 {
    bytes.div_ceil(BLOCK as u64)
}

pub struct Volume<D: Device> {
    pub(crate) store: Store<D>,
    pub(crate) snapshots: Vec<Snapshot>,
    /// The time new changes get (milliseconds since 1970), set by the
    /// caller before it asks for a change.
    pub time: i64,
    /// Changes were lost since the last [`Volume::sync`].
    lost: bool,
}

impl<D: Device> Volume<D> {
    /// Makes an empty volume. `random` gives the volume's identity and the
    /// key of its name hashes.
    pub fn format(dev: D, random: [u8; 32], label: &str, time: i64) -> Result<Volume<D>, Error> {
        let id = random[..16].try_into().unwrap();
        let key = random[16..].try_into().unwrap();
        let (store, _) = Store::open(Store::format(dev, id, key, label)?)?;
        let mut v = Volume { store, snapshots: Vec::new(), time, lost: false };
        // Its owner may do everything, others read.
        v.put_inode(ROOT_INO, &Inode::new(true, ROOT_INO, 0o755, 0, 0, time))?;
        v.store.commit()?;
        Ok(v)
    }

    /// Opens a volume, bringing it to its last committed state. Work that a
    /// power cut left half done (blocks of removed files and snapshots) is
    /// finished.
    pub fn mount(dev: D, time: i64) -> Result<Volume<D>, Error> {
        let (store, damaged) = Store::open(dev)?;
        let mut v = Volume { store, snapshots: Vec::new(), time, lost: false };
        v.load_snapshots()?;
        if damaged {
            // The free space is made again from what is in use.
            match v.mark() {
                Ok(mut marks) => {
                    marks.all_dirty();
                    v.store.space = marks;
                }
                // Files can still be read.
                Err(_) => v.store.failed = true,
            }
        }
        // Both can wait for the next mount if there is a problem.
        let _ = v.reap_all();
        if v.store.now.sweep {
            let _ = v.sweep();
        }
        Ok(v)
    }

    pub fn label(&self) -> &str {
        self.store.sb.label()
    }

    /// Transactions that were taken from the journal at mount.
    pub fn replayed(&self) -> u64 {
        self.store.replayed
    }

    /// The device, for the server's own needs.
    pub fn device(&mut self) -> &mut D {
        &mut self.store.dev
    }

    /// Commits what is open, writes the free space map and gives the device
    /// back.
    pub fn unmount(mut self) -> Result<D, Error> {
        self.sync()?;
        self.store.checkpoint()?;
        Ok(self.store.dev)
    }

    /// Makes every change so far permanent.
    pub fn sync(&mut self) -> Result<(), Error> {
        self.store.commit()?;
        if core::mem::take(&mut self.lost) { Err(Error::Io) } else { Ok(()) }
    }

    /// Commits what is open without telling: an error is kept for the next
    /// [`Volume::sync`], whose caller can do something about it.
    pub fn commit_quietly(&mut self) {
        self.lost |= self.store.is_changed() && self.store.commit().is_err();
    }

    /// Whether changes wait for a [`Volume::sync`].
    pub fn is_dirty(&self) -> bool {
        self.store.is_changed() && !self.store.failed
    }

    /// Whether the volume stopped taking changes after a write error.
    pub fn is_failed(&self) -> bool {
        self.store.failed
    }

    /// Blocks kept back from new data, so that there is always room to
    /// delete something.
    fn reserve(&self) -> u64 {
        (self.store.sb.blocks / 64).clamp(64, 8192)
    }

    /// Bytes of the volume and bytes free for new files.
    pub fn space(&self) -> (u64, u64) {
        let free = self.store.free_blocks().1.saturating_sub(self.reserve());
        let total = self.store.sb.blocks - self.store.sb.first - self.reserve();
        (total * BLOCK as u64, free.min(total) * BLOCK as u64)
    }

    /// Runs one change that needs `room` free blocks to be safe (see
    /// [`Volume::room_for`], [`TO_DELETE`], [`TO_DELETE_SNAPSHOT`]): when
    /// there are fewer, the open transaction is committed first, which
    /// frees the blocks it let go. All of `f` happens or nothing: an error
    /// in it (damage or a failed device; what can be refused is refused
    /// before) takes the open transaction back, and the next
    /// [`Volume::sync`] reports it if that lost earlier changes.
    fn change<R>(
        &mut self,
        room: u64,
        f: impl FnOnce(&mut Self) -> Result<R, Error>,
    ) -> Result<R, Error> {
        if self.store.failed {
            return Err(Error::ReadOnly);
        }
        self.store.trim_cache();
        let (now, later) = self.store.free_blocks();
        if now < room {
            if later < room {
                return Err(Error::NoSpace);
            }
            self.store.commit()?;
        }
        let earlier = self.store.is_changed();
        match f(self) {
            Ok(r) => {
                if self.store.is_full() {
                    self.store.commit()?;
                }
                Ok(r)
            }
            Err(e) => {
                self.store.abort();
                self.lost |= earlier;
                Err(e)
            }
        }
    }

    /// The room for `blocks` new blocks of data and the nodes that change
    /// with them, leaving the reserve.
    fn room_for(&self, blocks: u64) -> u64 {
        blocks + self.reserve()
    }

    // Inodes.

    fn tree(&self, snapshot: u64) -> Result<(crate::node::Ptr, u8), Error> {
        if snapshot == 0 {
            return Ok(self.store.live());
        }
        let s = self.snapshots.iter().find(|s| s.id == snapshot).ok_or(Error::NotFound)?;
        Ok(s.root)
    }

    pub fn stat(&mut self, h: Handle) -> Result<Inode, Error> {
        let tree = self.tree(h.snapshot)?;
        let b = self.store.get(tree, &Key::new(h.ino, INODE, 0))?.ok_or(Error::NotFound)?;
        Inode::decode(&b)
    }

    fn inode(&mut self, ino: u64) -> Result<Inode, Error> {
        self.stat(Handle { ino, snapshot: 0 })
    }

    fn put_inode(&mut self, ino: u64, inode: &Inode) -> Result<(), Error> {
        self.store.put(Key::new(ino, INODE, 0), inode.encode())
    }

    // Directories. Names are kept as written and found ignoring the case
    // of ASCII letters.

    pub(crate) fn hash(&self, name: &str) -> u64 {
        siphash(&self.store.sb.hash_key, name.bytes().map(|b| b.to_ascii_lowercase()))
    }

    fn names(&mut self, dir: Handle, hash: u64) -> Result<Vec<Name>, Error> {
        let tree = self.tree(dir.snapshot)?;
        match self.store.get(tree, &Key::new(dir.ino, DIRENT, hash))? {
            Some(b) => names_decode(&b),
            None => Ok(Vec::new()),
        }
    }

    fn find(&mut self, dir: Handle, name: &str) -> Result<Option<Handle>, Error> {
        let hash = self.hash(name);
        let names = self.names(dir, hash)?;
        let found = names.iter().find(|(_, n)| n.eq_ignore_ascii_case(name));
        Ok(found.map(|&(ino, _)| Handle { ino, snapshot: dir.snapshot }))
    }

    fn add_name(&mut self, dir: u64, name: &str, ino: u64) -> Result<(), Error> {
        let hash = self.hash(name);
        let mut names = self.names(Handle { ino: dir, snapshot: 0 }, hash)?;
        names.push((ino, name.into()));
        self.store.put(Key::new(dir, DIRENT, hash), names_encode(&names))
    }

    fn remove_name(&mut self, dir: u64, name: &str) -> Result<(), Error> {
        let hash = self.hash(name);
        let mut names = self.names(Handle { ino: dir, snapshot: 0 }, hash)?;
        names.retain(|(_, n)| !n.eq_ignore_ascii_case(name));
        let key = Key::new(dir, DIRENT, hash);
        if names.is_empty() {
            self.store.delete(&key).map(|_| ())
        } else {
            self.store.put(key, names_encode(&names))
        }
    }

    /// The file or directory at `path`; `.snapshots/<name>/...` is the
    /// volume as it was at that snapshot.
    pub fn lookup(&mut self, path: &str) -> Result<Handle, Error> {
        self.walk(path, None).map(|(h, _)| h)
    }

    /// As [`Volume::lookup`] for `user`, with the rights they have on what
    /// is there; `None` is the system itself, which may do everything.
    ///
    /// Every directory on the way must let the user enter. A file or
    /// directory with permissions of its own ([`OWN`]) goes by them, any
    /// other by those of the directory it is in, so closing a directory
    /// closes all that is in it at once. In a snapshot the permissions of
    /// today count besides the ones of then: what was closed since does
    /// not stay open there.
    pub fn walk(&mut self, path: &str, user: Option<&User>) -> Result<(Handle, u8), Error> {
        let mut at = Handle { ino: ROOT_INO, snapshot: 0 };
        let mut names = parts(path).peekable();
        if names.peek().is_some_and(|n| n.eq_ignore_ascii_case(SNAPSHOT_DIR)) {
            names.next();
            let name = names.next().ok_or(Error::NotFound)?;
            let s = self.snapshots.iter().find(|s| s.name.eq_ignore_ascii_case(name));
            at.snapshot = s.ok_or(Error::NotFound)?.id;
        }
        let mut rights = ALL;
        // What the permissions of today leave of them in a snapshot.
        let mut today = ALL;
        loop {
            let inode = self.stat(at)?;
            if let Some(user) = user {
                if inode.has_own() {
                    rights = inode.rights(user);
                }
                if at.snapshot != 0 {
                    match self.inode(at.ino) {
                        Ok(now) if now.has_own() => today &= now.rights(user),
                        Ok(_) | Err(Error::NotFound) => {}
                        Err(e) => return Err(e),
                    }
                }
            }
            let Some(name) = names.next() else { return Ok((at, rights & today)) };
            if !inode.is_dir() {
                return Err(Error::NotDirectory);
            }
            if rights & today & ENTER == 0 {
                return Err(Error::Denied);
            }
            at = self.find(at, name)?.ok_or(Error::NotFound)?;
        }
    }

    /// Whether `user` may add, remove or rename `path`: that takes the
    /// right to write in the directory it is in and, if it exists, on
    /// itself.
    pub fn may_change(&mut self, path: &str, user: &User) -> Result<(), Error> {
        let (_, rights) = self.walk(split(path).0, Some(user))?;
        if rights & (WRITE | ENTER) != WRITE | ENTER {
            return Err(Error::Denied);
        }
        match self.walk(path, Some(user)) {
            Ok((_, rights)) if rights & WRITE == 0 => Err(Error::Denied),
            Ok(_) | Err(Error::NotFound) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// The live directory a new name goes into.
    fn parent(&mut self, path: &str) -> Result<(u64, Inode), Error> {
        let h = self.lookup(path)?;
        if h.snapshot != 0 {
            return Err(Error::ReadOnly);
        }
        let inode = self.inode(h.ino)?;
        if inode.is_dir() { Ok((h.ino, inode)) } else { Err(Error::NotDirectory) }
    }

    /// The entry after `cursor` in a directory (the first for the default
    /// cursor) and the cursor after it. Entries come in no special order.
    pub fn next_entry(
        &mut self,
        dir: Handle,
        cursor: Cursor,
    ) -> Result<Option<(Entry, Cursor)>, Error> {
        let tree = self.tree(dir.snapshot)?;
        let mut cursor = cursor;
        loop {
            let from = Key::new(dir.ino, DIRENT, cursor.hash);
            let Some((key, value)) = self.store.next(tree, &from)? else { return Ok(None) };
            if (key.ino, key.kind) != (dir.ino, DIRENT) {
                return Ok(None);
            }
            if key.off != cursor.hash {
                cursor = Cursor { hash: key.off, index: 0 };
            }
            let mut names = names_decode(&value)?;
            if cursor.index < names.len() {
                let (ino, name) = names.swap_remove(cursor.index);
                let handle = Handle { ino, snapshot: dir.snapshot };
                let inode = self.stat(handle)?;
                cursor.index += 1;
                return Ok(Some((Entry { name, handle, inode }, cursor)));
            }
            let Some(hash) = cursor.hash.checked_add(1) else { return Ok(None) };
            cursor = Cursor { hash, index: 0 };
        }
    }

    /// Makes an empty file or directory.
    pub fn create(
        &mut self,
        path: &str,
        dir: bool,
        mode: u32,
        owner: u32,
        group: u32,
    ) -> Result<Handle, Error> {
        let (parent, name) = split(path);
        valid_name(name)?;
        let (parent, mut up) = self.parent(parent)?;
        let reserved = parent == ROOT_INO && name.eq_ignore_ascii_case(SNAPSHOT_DIR);
        let there = Handle { ino: parent, snapshot: 0 };
        if reserved || self.find(there, name)?.is_some() {
            return Err(Error::Exists);
        }
        self.change(self.room_for(0), |v| {
            let ino = v.store.now.next_ino;
            v.store.now.next_ino += 1;
            v.put_inode(ino, &Inode::new(dir, parent, mode, owner, group, v.time))?;
            v.add_name(parent, name, ino)?;
            up.size += 1;
            up.modified = v.time;
            up.changed = v.time;
            v.put_inode(parent, &up)?;
            Ok(Handle { ino, snapshot: 0 })
        })
    }

    /// Removes a file or an empty directory.
    pub fn remove(&mut self, path: &str) -> Result<Handle, Error> {
        let (parent, name) = split(path);
        if name.is_empty() {
            return Err(Error::Invalid);
        }
        let (parent, mut up) = self.parent(parent)?;
        let h = self.find(Handle { ino: parent, snapshot: 0 }, name)?.ok_or(Error::NotFound)?;
        let inode = self.inode(h.ino)?;
        if inode.is_dir() && inode.size > 0 {
            return Err(Error::NotEmpty);
        }
        self.change(TO_DELETE, |v| {
            v.remove_name(parent, name)?;
            up.size = up.size.saturating_sub(1);
            up.modified = v.time;
            up.changed = v.time;
            v.put_inode(parent, &up)?;
            // From here on the file is gone; its blocks follow, in as
            // many transactions as they need.
            v.store.put(Key::new(ORPHAN_INO, ORPHAN, h.ino), Vec::new())
        })?;
        self.reap(h.ino)?;
        Ok(h)
    }

    /// Frees what is left of a removed file.
    fn reap(&mut self, ino: u64) -> Result<(), Error> {
        self.shrink(ino, 0)?;
        self.change(TO_DELETE, |v| {
            v.store.delete(&Key::new(ino, INODE, 0))?;
            v.store.delete(&Key::new(ORPHAN_INO, ORPHAN, ino))?;
            Ok(())
        })
    }

    fn reap_all(&mut self) -> Result<(), Error> {
        loop {
            let first = self.store.next(self.store.live(), &Key::new(ORPHAN_INO, ORPHAN, 0))?;
            match first {
                Some((k, _)) if (k.ino, k.kind) == (ORPHAN_INO, ORPHAN) => self.reap(k.off)?,
                _ => return Ok(()),
            }
        }
    }

    /// Renames or moves a file or directory. A taken name is refused,
    /// except that a name may change its own case.
    pub fn rename(&mut self, old: &str, new: &str) -> Result<Handle, Error> {
        let (from, old_name) = split(old);
        let (to, name) = split(new);
        if old_name.is_empty() {
            return Err(Error::Invalid);
        }
        valid_name(name)?;
        let (from, _) = self.parent(from)?;
        let (to, _) = self.parent(to)?;
        let h = self.find(Handle { ino: from, snapshot: 0 }, old_name)?.ok_or(Error::NotFound)?;
        let taken = self.find(Handle { ino: to, snapshot: 0 }, name)?;
        let reserved = to == ROOT_INO && name.eq_ignore_ascii_case(SNAPSHOT_DIR);
        if reserved || taken.is_some_and(|t| t != h) {
            return Err(Error::Exists);
        }
        let mut inode = self.inode(h.ino)?;
        if inode.is_dir() {
            // Not into itself or something inside it.
            let mut at = to;
            while at != ROOT_INO {
                if at == h.ino {
                    return Err(Error::Invalid);
                }
                let up = self.inode(at)?.parent;
                at = if up == 0 { return Err(Error::Corrupt) } else { up };
            }
            inode.parent = to;
        }
        inode.changed = self.time;
        self.change(self.room_for(0), |v| {
            v.remove_name(from, old_name)?;
            v.add_name(to, name, h.ino)?;
            v.put_inode(h.ino, &inode)?;
            for (dir, add) in [(from, false), (to, true)] {
                let mut d = v.inode(dir)?;
                d.size = if add { d.size + 1 } else { d.size.saturating_sub(1) };
                d.modified = v.time;
                d.changed = v.time;
                v.put_inode(dir, &d)?;
            }
            Ok(h)
        })
    }

    pub fn set_attributes(&mut self, h: Handle, set: &Attributes) -> Result<Inode, Error> {
        if h.snapshot != 0 {
            return Err(Error::ReadOnly);
        }
        let mut i = self.inode(h.ino)?;
        i.owner = set.owner.unwrap_or(i.owner);
        i.group = set.group.unwrap_or(i.group);
        if let Some(m) = set.mode {
            i.mode = i.mode & TYPE | m & MODE;
        }
        i.modified = set.modified.unwrap_or(i.modified);
        if let Some(list) = &set.access {
            if list.len() > MAX_ACCESS {
                return Err(Error::TooBig);
            }
            i.access = list.clone();
        }
        i.changed = self.time;
        self.change(self.room_for(0), |v| v.put_inode(h.ino, &i))?;
        Ok(i)
    }

    // File data.

    /// The extent that holds block `at` of a file, with its first block.
    fn extent_at(&mut self, h: Handle, at: u64) -> Result<Option<(u64, Extent)>, Error> {
        let tree = self.tree(h.snapshot)?;
        let Some((k, v)) = self.store.prev(tree, &Key::new(h.ino, EXTENT, at))? else {
            return Ok(None);
        };
        if (k.ino, k.kind) != (h.ino, EXTENT) {
            return Ok(None);
        }
        let e = Extent::decode(&v)?;
        Ok((k.off + e.len() > at).then_some((k.off, e)))
    }

    /// The first extent that starts at or after block `at`.
    fn extent_from(&mut self, h: Handle, at: u64) -> Result<Option<(u64, Extent)>, Error> {
        let tree = self.tree(h.snapshot)?;
        match self.store.next(tree, &Key::new(h.ino, EXTENT, at))? {
            Some((k, v)) if (k.ino, k.kind) == (h.ino, EXTENT) => {
                Ok(Some((k.off, Extent::decode(&v)?)))
            }
            _ => Ok(None),
        }
    }

    /// Reads whole blocks from block `first` on; holes read as zeros.
    fn read_blocks(&mut self, h: Handle, first: u64, out: &mut [u8]) -> Result<(), Error> {
        let end = first + (out.len() / BLOCK) as u64;
        let mut at = first;
        while at < end {
            let to = |v: u64| (v - first) as usize * BLOCK;
            let Some((start, e)) = self.extent_at(h, at)? else {
                // A hole up to the next extent.
                let next = self.extent_from(h, at)?.map_or(end, |(s, _)| s.min(end));
                out[to(at)..to(next)].fill(0);
                at = next;
                continue;
            };
            let skip = at - start;
            let n = (e.len() - skip).min(end - at);
            if e.block < self.store.sb.first
                || e.block.checked_add(e.len()).is_none_or(|x| x > self.store.sb.blocks)
            {
                return Err(Error::Corrupt);
            }
            let part = &mut out[to(at)..to(at + n)];
            self.store.dev.read(e.block + skip, part)?;
            for (b, &sum) in part.chunks_exact(BLOCK).zip(&e.sums[skip as usize..]) {
                if crc32c(b) != sum {
                    return Err(Error::Corrupt);
                }
            }
            at += n;
        }
        Ok(())
    }

    /// Reads up to `out.len()` bytes at `offset`; 0 at the end.
    pub fn read(&mut self, h: Handle, offset: u64, out: &mut [u8]) -> Result<usize, Error> {
        self.store.trim_cache();
        let inode = self.stat(h)?;
        if inode.is_dir() {
            return Err(Error::IsDirectory);
        }
        if offset >= inode.size {
            return Ok(0);
        }
        let len = (out.len() as u64).min(inode.size - offset) as usize;
        let skip = (offset % BLOCK as u64) as usize;
        let first = offset / BLOCK as u64;
        if skip == 0 && len.is_multiple_of(BLOCK) {
            self.read_blocks(h, first, &mut out[..len])?;
            return Ok(len);
        }
        let mut buf = vec![0u8; (skip + len).next_multiple_of(BLOCK)];
        self.read_blocks(h, first, &mut buf)?;
        out[..len].copy_from_slice(&buf[skip..skip + len]);
        Ok(len)
    }

    /// Writes at `offset`, which may lie past the end (what is between
    /// reads as zeros). Returns the bytes written (at most 1 MiB a call)
    /// and the new size.
    pub fn write(&mut self, h: Handle, offset: u64, data: &[u8]) -> Result<(usize, u64), Error> {
        if h.snapshot != 0 {
            return Err(Error::ReadOnly);
        }
        let mut inode = self.inode(h.ino)?;
        if inode.is_dir() {
            return Err(Error::IsDirectory);
        }
        let data = &data[..data.len().min(WRITE_MAX)];
        if data.is_empty() {
            return Ok((0, inode.size));
        }
        let end = offset.checked_add(data.len() as u64).filter(|&e| e <= MAX_FILE);
        let end = end.ok_or(Error::TooBig)?;
        let first = offset / BLOCK as u64;
        let last = (end - 1) / BLOCK as u64;
        let skip = (offset % BLOCK as u64) as usize;
        let count = last - first + 1;
        // Whole blocks: what the write does not cover comes from the file.
        let mut whole;
        let blocks = if skip == 0 && data.len().is_multiple_of(BLOCK) {
            data
        } else {
            whole = vec![0u8; count as usize * BLOCK];
            if skip != 0 {
                self.read_blocks(h, first, &mut whole[..BLOCK])?;
            }
            if !end.is_multiple_of(BLOCK as u64) && (last != first || skip == 0) {
                let at = (count as usize - 1) * BLOCK;
                self.read_blocks(h, last, &mut whole[at..])?;
            }
            whole[skip..skip + data.len()].copy_from_slice(data);
            &whole
        };
        self.change(self.room_for(count), |v| {
            v.write_blocks(h, first, blocks)?;
            inode.size = inode.size.max(end);
            inode.modified = v.time;
            inode.changed = v.time;
            v.put_inode(h.ino, &inode)
        })?;
        Ok((data.len(), inode.size))
    }

    /// Puts whole blocks into a file from its block `first` on. Blocks the
    /// open transaction wrote itself are written over; all others get a new
    /// place.
    fn write_blocks(&mut self, h: Handle, first: u64, data: &[u8]) -> Result<(), Error> {
        let end = first + (data.len() / BLOCK) as u64;
        let mut at = first;
        while at < end {
            let bytes = |a: u64, n: u64| {
                let s = (a - first) as usize * BLOCK;
                &data[s..s + n as usize * BLOCK]
            };
            if let Some((start, mut e)) = self.extent_at(h, at)?
                && e.gener == self.store.now.gener
            {
                let skip = at - start;
                let n = (e.len() - skip).min(end - at);
                let part = bytes(at, n);
                self.store.dev.write(e.block + skip, part)?;
                for (s, b) in e.sums[skip as usize..].iter_mut().zip(part.chunks_exact(BLOCK)) {
                    *s = crc32c(b);
                }
                self.store.put(Key::new(h.ino, EXTENT, start), e.encode())?;
                at += n;
                continue;
            }
            // Up to the next extent of this transaction.
            let mut stop = end;
            let mut look = at;
            while let Some((s, e)) = self.extent_from(h, look)?.filter(|(s, _)| *s < end) {
                if e.gener == self.store.now.gener {
                    stop = s;
                    break;
                }
                look = s + e.len();
            }
            let (block, n) = self.store.take_data(stop - at)?;
            let part = bytes(at, n);
            self.store.dev.write(block, part)?;
            self.punch(h.ino, at, at + n)?;
            let sums: Vec<u32> = part.chunks_exact(BLOCK).map(crc32c).collect();
            self.add_extent(h, at, block, &sums)?;
            at += n;
        }
        Ok(())
    }

    /// Adds data blocks at a place where the file has none, joining them to
    /// the extent before when they follow it on the disk too.
    fn add_extent(&mut self, h: Handle, at: u64, block: u64, sums: &[u32]) -> Result<(), Error> {
        let gener = self.store.now.gener;
        let mut done = 0;
        if at > 0
            && let Some((start, mut e)) = self.extent_at(h, at - 1)?
            && e.gener == gener
            && e.block + e.len() == block
            && e.sums.len() < EXTENT_BLOCKS
        {
            done = (EXTENT_BLOCKS - e.sums.len()).min(sums.len());
            e.sums.extend_from_slice(&sums[..done]);
            self.store.put(Key::new(h.ino, EXTENT, start), e.encode())?;
        }
        for part in sums[done..].chunks(EXTENT_BLOCKS) {
            let e = Extent { block: block + done as u64, gener, sums: part.to_vec() };
            self.store.put(Key::new(h.ino, EXTENT, at + done as u64), e.encode())?;
            done += part.len();
        }
        Ok(())
    }

    /// Makes a hole of the blocks `from..to` of a file.
    fn punch(&mut self, ino: u64, from: u64, to: u64) -> Result<(), Error> {
        let h = Handle { ino, snapshot: 0 };
        let mut next = match self.extent_at(h, from)? {
            Some(e) => Some(e),
            None => self.extent_from(h, from)?,
        };
        while let Some((start, e)) = next.filter(|(s, _)| *s < to) {
            let end = start + e.len();
            let (a, b) = (from.max(start), to.min(end));
            let piece = |x: u64, y: u64| Extent {
                block: e.block + (x - start),
                gener: e.gener,
                sums: e.sums[(x - start) as usize..(y - start) as usize].to_vec(),
            };
            if start < a {
                self.store.put(Key::new(ino, EXTENT, start), piece(start, a).encode())?;
            } else {
                self.store.delete(&Key::new(ino, EXTENT, start))?;
            }
            if b < end {
                self.store.put(Key::new(ino, EXTENT, b), piece(b, end).encode())?;
            }
            self.store.release(e.block + (a - start), b - a, e.gener);
            next = self.extent_from(h, end)?;
        }
        Ok(())
    }

    /// Sets the size of a file; a longer one gets zeros at the end, which
    /// take no space.
    pub fn truncate(&mut self, h: Handle, size: u64) -> Result<(), Error> {
        if h.snapshot != 0 {
            return Err(Error::ReadOnly);
        }
        let mut inode = self.inode(h.ino)?;
        if inode.is_dir() {
            return Err(Error::IsDirectory);
        }
        if size > MAX_FILE {
            return Err(Error::TooBig);
        }
        if size < inode.size {
            return self.shrink(h.ino, size);
        }
        inode.size = size;
        inode.modified = self.time;
        inode.changed = self.time;
        self.change(self.room_for(0), |v| v.put_inode(h.ino, &inode))
    }

    /// Cuts a file from its end, in steps that each fit in a transaction:
    /// after a power cut a long file may be cut only in part.
    fn shrink(&mut self, ino: u64, size: u64) -> Result<(), Error> {
        const STEP: usize = 256;
        let h = Handle { ino, snapshot: 0 };
        let keep = blocks_of(size);
        loop {
            // The start of the last few extents, or of what must go.
            let mut cut = u64::MAX;
            for _ in 0..STEP {
                let before = cut.checked_sub(1).filter(|&b| b >= keep);
                let Some(before) = before else { break };
                let key = Key::new(ino, EXTENT, before);
                match self.store.prev(self.store.live(), &key)? {
                    Some((k, _)) if (k.ino, k.kind) == (ino, EXTENT) && k.off >= keep => {
                        cut = k.off
                    }
                    _ => cut = keep,
                }
            }
            let cut = cut.max(keep);
            let mut inode = self.inode(ino)?;
            let tail = (size % BLOCK as u64) as usize;
            let mut last = None;
            if cut == keep && tail != 0 && self.extent_at(h, keep - 1)?.is_some() {
                // Bytes past the end are kept at zero.
                let mut b = vec![0u8; BLOCK];
                self.read_blocks(h, keep - 1, &mut b)?;
                b[tail..].fill(0);
                last = Some(b);
            }
            self.change(TO_DELETE, |v| {
                v.punch(ino, cut, u64::MAX)?;
                if let Some(b) = last {
                    v.write_blocks(h, keep - 1, &b)?;
                }
                if !inode.is_dir() {
                    let left = if cut == keep { size } else { cut * BLOCK as u64 };
                    inode.size = inode.size.min(left);
                }
                inode.modified = v.time;
                inode.changed = v.time;
                v.put_inode(ino, &inode)
            })?;
            if cut == keep {
                return Ok(());
            }
        }
    }

    // Snapshots.

    pub fn snapshots(&self) -> &[Snapshot] {
        &self.snapshots
    }

    fn load_snapshots(&mut self) -> Result<(), Error> {
        self.snapshots.clear();
        let mut id = 0;
        while let Some((k, v)) =
            self.store.next(self.store.live(), &Key::new(SNAP_INO, SNAPSHOT, id))?
        {
            if (k.ino, k.kind) != (SNAP_INO, SNAPSHOT) {
                break;
            }
            self.snapshots.push(Snapshot::decode(k.off, &v)?);
            id = k.off + 1;
        }
        Ok(())
    }

    /// Keeps the volume as it is now under a name. Takes no space until
    /// files change.
    pub fn create_snapshot(&mut self, name: &str) -> Result<Snapshot, Error> {
        valid_name(name)?;
        if self.snapshots.iter().any(|s| s.name.eq_ignore_ascii_case(name)) {
            return Err(Error::Exists);
        }
        if self.snapshots.len() >= MAX_SNAPSHOTS {
            return Err(Error::TooBig);
        }
        self.store.commit()?;
        let state = self.store.committed();
        let snapshot = Snapshot {
            id: state.gener,
            name: name.into(),
            created: self.time,
            root: (state.root, state.level),
        };
        self.change(self.room_for(0), |v| {
            v.store.now.held = state.gener;
            v.store.put(Key::new(SNAP_INO, SNAPSHOT, snapshot.id), snapshot.encode())
        })?;
        self.store.commit()?;
        self.snapshots.push(snapshot.clone());
        Ok(snapshot)
    }

    /// Forgets a snapshot and frees the blocks only it used.
    pub fn delete_snapshot(&mut self, name: &str) -> Result<(), Error> {
        let at = self.snapshots.iter().position(|s| s.name.eq_ignore_ascii_case(name));
        let at = at.ok_or(Error::NotFound)?;
        let id = self.snapshots[at].id;
        self.store.commit()?;
        self.change(TO_DELETE_SNAPSHOT, |v| {
            v.store.delete(&Key::new(SNAP_INO, SNAPSHOT, id))?;
            let left = v.snapshots.iter().filter(|s| s.id != id).map(|s| s.id);
            v.store.now.held = left.max().unwrap_or(0);
            v.store.now.sweep = true;
            Ok(())
        })?;
        self.store.commit()?;
        self.snapshots.remove(at);
        self.sweep()
    }

    /// Brings the whole volume back to a snapshot. The snapshots stay; what
    /// changed since is lost, unless a newer snapshot has it.
    pub fn restore_snapshot(&mut self, name: &str) -> Result<(), Error> {
        let s = self.snapshots.iter().find(|s| s.name.eq_ignore_ascii_case(name));
        let root = s.ok_or(Error::NotFound)?.root;
        self.store.commit()?;
        self.change(self.room_for(0), |v| {
            (v.store.now.root, v.store.now.level) = root;
            // The list of snapshots is part of the tree: put today's
            // list into the old one.
            let mut id = 0;
            while let Some((k, _)) =
                v.store.next(v.store.live(), &Key::new(SNAP_INO, SNAPSHOT, id))?
            {
                if (k.ino, k.kind) != (SNAP_INO, SNAPSHOT) {
                    break;
                }
                if !v.snapshots.iter().any(|s| s.id == k.off) {
                    v.store.delete(&k)?;
                }
                id = k.off + 1;
            }
            for s in v.snapshots.clone() {
                v.store.put(Key::new(SNAP_INO, SNAPSHOT, s.id), s.encode())?;
            }
            v.store.now.sweep = true;
            Ok(())
        })?;
        self.store.commit()?;
        self.reap_all()?;
        self.sweep()
    }

    /// Frees every block that neither the live tree nor a snapshot uses.
    fn sweep(&mut self) -> Result<(), Error> {
        const STEP: usize = 2000;
        self.store.commit()?;
        let marks = self.mark()?;
        loop {
            let runs = self.store.space.used_but_not(&marks, STEP);
            let last = runs.len() < STEP;
            for (s, n) in runs {
                self.store.release_swept(s, n);
            }
            if last {
                self.store.now.sweep = false;
                self.store.touch();
            }
            self.store.commit()?;
            if last {
                return Ok(());
            }
        }
    }

    /// Tells the disk which blocks are free; returns how many.
    pub fn trim(&mut self) -> Result<u64, Error> {
        self.store.commit()?;
        // What the last checkpoint still uses is not needed: the journal
        // leads past it.
        let mut runs = Vec::new();
        self.store.space.free_runs(|s, n| runs.push((s, n)));
        let mut done = 0;
        for (s, n) in runs {
            self.store.dev.trim(s, n)?;
            done += n;
        }
        Ok(done)
    }
}
