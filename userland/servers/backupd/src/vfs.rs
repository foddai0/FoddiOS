//! Files through vfs: the folder destination ([`FolderStore`]) and the
//! files being backed up or restored ([`Files`]).
//!
//! Paths are absolute, the first part naming the mount (`/disk/...`,
//! `/usb/...`, a volume label).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use foddi_backup::Error;
use foddi_backup::store::Store;
use foddi_backup::tree::{Entry, EntryKind, Sink, Source};
use libfoddi::fs::{FileInfo, Mount};
use libfoddi::ipc::Handle;
use libfoddi::syscall::{EEXIST, ENOENT};

/// The address space a set of mounts may use: one 1 MiB window each.
const WINDOW: u64 = 0x10_0000;
const MAX_MOUNTS: usize = 8;

pub fn io(e: i64) -> Error {
    if e == ENOENT {
        Error::NotFound(String::from("file"))
    } else {
        Error::Io(format!("file system error {e}"))
    }
}

/// `/usb/a/b` → (`usb`, `a/b`).
pub fn split(path: &str) -> Option<(&str, &str)> {
    let p = path.strip_prefix('/')?;
    let (m, rest) = p.split_once('/').unwrap_or((p, ""));
    (!m.is_empty()).then_some((m, rest.trim_end_matches('/')))
}

/// Mounts connected on demand, each with its own buffer window.
pub struct Mounts {
    vfs: Handle,
    base: u64,
    used: usize,
    open: Vec<(String, Mount)>,
}

impl Mounts {
    pub fn new(vfs: Handle, base: u64) -> Mounts {
        Mounts { vfs, base, used: 0, open: Vec::new() }
    }

    pub fn get(&mut self, name: &str) -> Result<&mut Mount, Error> {
        if let Some(i) = self.open.iter().position(|(n, _)| n == name) {
            return Ok(&mut self.open[i].1);
        }
        if self.used >= MAX_MOUNTS {
            return Err(Error::Io(String::from("too many mounts")));
        }
        let addr = self.base + self.used as u64 * WINDOW;
        let m = Mount::connect(self.vfs, name, addr)
            .map_err(|e| Error::Io(format!("cannot reach /{name}: error {e}")))?;
        self.used += 1;
        self.open.push((name.to_string(), m));
        Ok(&mut self.open.last_mut().expect("just pushed").1)
    }
}

impl Drop for Mounts {
    fn drop(&mut self) {
        for (_, m) in self.open.drain(..) {
            m.detach();
        }
    }
}

/// Creates every folder of `rel` that is missing.
fn mkdirs(m: &mut Mount, rel: &str) -> Result<(), Error> {
    let mut at = 0;
    while at < rel.len() {
        let end = rel[at..].find('/').map_or(rel.len(), |i| at + i);
        match m.create(&rel[..end], true) {
            Ok(f) => m.close(f),
            Err(EEXIST) => {}
            Err(e) => {
                // Some servers answer an existing folder otherwise: check.
                match m.open(&rel[..end]) {
                    Ok(f) if f.is_dir => m.close(f),
                    _ => return Err(io(e)),
                }
            }
        }
        at = end + 1;
    }
    Ok(())
}

fn read_exact(m: &mut Mount, f: &FileInfo, offset: u64, out: &mut [u8]) -> Result<(), Error> {
    let mut done = 0;
    while done < out.len() {
        let n = m.read(f, offset + done as u64, &mut out[done..]).map_err(io)?;
        if n == 0 {
            return Err(Error::Corrupt("file shorter than expected"));
        }
        done += n;
    }
    Ok(())
}

fn entries(m: &mut Mount, dir: &FileInfo) -> Result<Vec<(String, bool, u64, u32)>, Error> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(e) = m.read_dir(dir, i).map_err(io)? {
        i += 1;
        let name = e.name();
        if name != "." && name != ".." {
            out.push((name.to_string(), e.is_dir, e.size, e.modified));
        }
    }
    Ok(out)
}

/// A FAT date and time (date in the high 16 bits) as milliseconds since
/// 1970, read as UTC; 0 when the file system gave none.
pub fn fat_time_ms(t: u32) -> u64 {
    if t == 0 {
        return 0;
    }
    let date = t >> 16;
    let (y, mo, d) = (1980 + (date >> 9) as i64, ((date >> 5) & 15) as i64, (date & 31) as i64);
    let (h, mi, s) = (((t >> 11) & 31) as i64, ((t >> 5) & 63) as i64, ((t & 31) * 2) as i64);
    // Days from 1970-01-01 to y-mo-d (proleptic Gregorian).
    let (y2, m2) = if mo <= 2 { (y - 1, mo + 9) } else { (y, mo - 3) };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * m2 + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    ((days * 86_400 + h * 3600 + mi * 60 + s).max(0) as u64) * 1000
}

/// A repository in a folder on a FoddiOS volume (a USB disk, a second disk).
pub struct FolderStore {
    mounts: Mounts,
    mount: String,
    root: String,
}

impl FolderStore {
    /// Connects to the folder `path`, making it if needed. Fails when its
    /// volume is not there (the destination cannot be reached).
    pub fn open(vfs: Handle, base: u64, path: &str) -> Result<FolderStore, Error> {
        let (mount, root) = split(path).ok_or(Error::Unsupported("folder paths start with /"))?;
        if root.is_empty() {
            return Err(Error::Unsupported("backups go into a folder, not the volume's root"));
        }
        let mut s = FolderStore {
            mounts: Mounts::new(vfs, base),
            mount: mount.to_string(),
            root: root.to_string(),
        };
        let root = s.root.clone();
        mkdirs(s.mount()?, &root)?;
        Ok(s)
    }

    fn mount(&mut self) -> Result<&mut Mount, Error> {
        let name = self.mount.clone();
        self.mounts.get(&name)
    }

    fn full(&self, name: &str) -> String {
        format!("{}/{}", self.root, name)
    }

    fn walk(&mut self, rel: &str, prefix: &str, out: &mut Vec<String>) -> Result<(), Error> {
        let full = self.full(rel);
        let m = self.mount()?;
        let dir = match m.open(&full) {
            Ok(d) => d,
            Err(ENOENT) => return Ok(()),
            Err(e) => return Err(io(e)),
        };
        let list = entries(m, &dir);
        m.close(dir);
        for (name, is_dir, _, _) in list? {
            let child = format!("{rel}/{name}");
            if is_dir {
                self.walk(&child, prefix, out)?;
            } else if child.starts_with(prefix) && !child.ends_with(".tmp") {
                out.push(child);
            }
        }
        Ok(())
    }
}

impl Store for FolderStore {
    fn put(&mut self, name: &str, data: &[u8]) -> Result<(), Error> {
        let full = self.full(name);
        let m = self.mount()?;
        if let Ok(f) = m.open(&full) {
            let same = f.size == data.len() as u64;
            m.close(f);
            if same {
                return Ok(());
            }
            m.remove(&full).map_err(io)?;
        }
        if let Some(i) = full.rfind('/') {
            mkdirs(m, &full[..i])?;
        }
        // Written under a temporary name, then renamed: a half-written
        // object is never seen under its real name.
        let tmp = format!("{full}.tmp");
        let _ = m.remove(&tmp);
        let mut f = m.create(&tmp, false).map_err(io)?;
        let w = m.write_all(&mut f, 0, data).map_err(io);
        m.close(f);
        w?;
        m.rename(&tmp, &full).map_err(io)
    }

    fn get(&mut self, name: &str) -> Result<Vec<u8>, Error> {
        let full = self.full(name);
        let m = self.mount()?;
        let f = m
            .open(&full)
            .map_err(|e| if e == ENOENT { Error::NotFound(name.to_string()) } else { io(e) })?;
        let mut out = alloc::vec![0u8; f.size as usize];
        let r = read_exact(m, &f, 0, &mut out);
        m.close(f);
        r.map(|_| out)
    }

    fn get_range(&mut self, name: &str, offset: u64, len: usize) -> Result<Vec<u8>, Error> {
        let full = self.full(name);
        let m = self.mount()?;
        let f = m
            .open(&full)
            .map_err(|e| if e == ENOENT { Error::NotFound(name.to_string()) } else { io(e) })?;
        if offset.saturating_add(len as u64) > f.size {
            m.close(f);
            return Err(Error::Corrupt("range past the end"));
        }
        let mut out = alloc::vec![0u8; len];
        let r = read_exact(m, &f, offset, &mut out);
        m.close(f);
        r.map(|_| out)
    }

    fn list(&mut self, prefix: &str) -> Result<Vec<String>, Error> {
        let mut out = Vec::new();
        match prefix.rfind('/') {
            Some(i) => self.walk(&prefix[..i], prefix, &mut out)?,
            None => {
                let root = self.root.clone();
                let m = self.mount()?;
                let dir = m.open(&root).map_err(io)?;
                let list = entries(m, &dir);
                m.close(dir);
                out.extend(
                    list?.into_iter().filter(|e| !e.1 && e.0.starts_with(prefix)).map(|e| e.0),
                );
            }
        }
        Ok(out)
    }

    fn delete(&mut self, name: &str) -> Result<(), Error> {
        let full = self.full(name);
        match self.mount()?.remove(&full) {
            Ok(()) | Err(ENOENT) => Ok(()),
            Err(e) => Err(io(e)),
        }
    }
}

/// The files being backed up, and where a restore writes.
pub struct Files {
    mounts: Mounts,
    /// The file kept open between reads or appends.
    cur: Option<(String, String, FileInfo)>,
}

impl Files {
    pub fn new(vfs: Handle, base: u64) -> Files {
        Files { mounts: Mounts::new(vfs, base), cur: None }
    }

    fn close(&mut self) {
        if let Some((mount, _, f)) = self.cur.take()
            && let Ok(m) = self.mounts.get(&mount)
        {
            m.close(f);
        }
    }

    /// The open file for `path`, opening (or with `create`, emptying or
    /// creating) it when another one was open.
    fn file(&mut self, path: &str, create: bool) -> Result<(&mut Mount, &mut FileInfo), Error> {
        if create || self.cur.as_ref().is_none_or(|c| c.1 != path) {
            self.close();
            let (mount, rel) = split(path).ok_or(Error::NotFound(path.to_string()))?;
            let m = self.mounts.get(mount)?;
            let f = if create {
                match m.open(rel) {
                    Ok(mut f) => {
                        m.truncate(&mut f, 0).map_err(io)?;
                        f
                    }
                    Err(ENOENT) => m.create(rel, false).map_err(io)?,
                    Err(e) => return Err(io(e)),
                }
            } else {
                m.open(rel).map_err(io)?
            };
            self.cur = Some((mount.to_string(), path.to_string(), f));
        }
        let (mount, _, f) = self.cur.as_mut().expect("just opened");
        let m = self.mounts.get(mount)?;
        Ok((m, f))
    }

    /// Closes the file still open.
    pub fn finish(&mut self) {
        self.close();
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        self.close();
    }
}

impl Source for Files {
    fn list(&mut self, path: &str) -> Result<Vec<Entry>, Error> {
        self.close();
        let (mount, rel) = split(path).ok_or(Error::NotFound(path.to_string()))?;
        let m = self.mounts.get(mount)?;
        let dir = m.open(if rel.is_empty() { "/" } else { rel }).map_err(io)?;
        if !dir.is_dir {
            m.close(dir);
            return Err(Error::Io(String::from("not a folder")));
        }
        let list = entries(m, &dir);
        m.close(dir);
        Ok(list?
            .into_iter()
            .map(|(name, is_dir, size, t)| Entry {
                name,
                kind: if is_dir { EntryKind::Dir } else { EntryKind::File },
                size: if is_dir { 0 } else { size },
                mtime: fat_time_ms(t),
            })
            .collect())
    }

    fn read(&mut self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, Error> {
        let (m, f) = self.file(path, false)?;
        let f = *f;
        m.read(&f, offset, buf).map_err(io)
    }
}

impl Sink for Files {
    fn create_dir(&mut self, path: &str) -> Result<(), Error> {
        self.close();
        let (mount, rel) = split(path).ok_or(Error::NotFound(path.to_string()))?;
        if rel.is_empty() {
            return Ok(());
        }
        let m = self.mounts.get(mount)?;
        mkdirs(m, rel)
    }

    fn create_file(&mut self, path: &str) -> Result<(), Error> {
        self.file(path, true).map(|_| ())
    }

    fn append(&mut self, path: &str, data: &[u8]) -> Result<(), Error> {
        let (m, f) = self.file(path, false)?;
        let at = f.size;
        m.write_all(f, at, data).map_err(io)
    }
}
