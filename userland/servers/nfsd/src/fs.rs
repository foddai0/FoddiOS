//! The file systems nfsd exports, behind one interface: `/Disk` (the
//! `disk` mount of vfs), each volume storaged mounted on another disk
//! (`/volN`, exported under its label) and each shared folder of
//! `FoddiOS/accounts` marked for NFS (`/<share name>`, its folder on the
//! disk or a volume).
//!
//! Paths below the Disk export are plain (`Music/a.mp3`); paths below a
//! volume start with `:` and its vfs name (`:vol1/Music/a.mp3`). `:`
//! cannot appear in a FAT name, so the two never meet. File ids carry
//! the file system's index in their top byte, so reads, writes and
//! closes go to the server that opened the file.

use crate::handles::{PATH_MAX, below};
use foddi_accounts::{Accounts, FILE_MAX, NOBODY};
use libfoddi::fs::{ActingFor, DirEntry, FileInfo, Mount};
use libfoddi::ipc::Handle;
use libfoddi::syscall::{EINVAL, EIO, ENOENT};
use libfoddi::volumes::{Change, Volume, Volumes};

pub const MAX_VOLUMES: usize = 6;
const SHIFT: u32 = 56;
const ID_MASK: u64 = (1 << SHIFT) - 1;
/// NFS3ERR_XDEV, as a negative error for `nfs_error`.
pub const EXDEV: i64 = -18;

pub struct Fs {
    pub disk: Option<Mount>,
    pub vols: Volumes<MAX_VOLUMES>,
    accounts: Accounts,
    /// The hash of the accounts file when last read.
    stamp: u64,
}

const ACCOUNTS_FILE: &str = "FoddiOS/accounts";
static mut FILE: [u8; FILE_MAX] = [0; FILE_MAX];

impl Fs {
    pub fn new(disk: Option<Mount>, vol_base: u64) -> Fs {
        Fs { disk, vols: Volumes::new(vol_base), accounts: Accounts::new(), stamp: 0 }
    }

    /// Brings the volumes in line with vfs and the shared folders with
    /// the accounts; true when any came or went. Calls `gone` with the
    /// internal path of each volume that went: its name may be given to
    /// another disk, which the handles of this one must not reach.
    pub fn refresh(&mut self, vfs: Handle, mut gone: impl FnMut(&str)) -> bool {
        let mut names = [([0u8; 9], 0usize); MAX_VOLUMES];
        for (i, v) in self.vols.iter() {
            let vol = v.vol().as_bytes();
            names[i].0[0] = b':';
            names[i].0[1..1 + vol.len()].copy_from_slice(vol);
            names[i].1 = 1 + vol.len();
        }
        let mut changed = false;
        self.vols.refresh(vfs, |change| {
            changed = true;
            if let Change::Removed(i) = change {
                gone(core::str::from_utf8(&names[i].0[..names[i].1]).unwrap_or(""));
            }
        });
        changed | self.reload()
    }

    /// Reads the accounts again if their file changed (compared by a
    /// hash of its bytes).
    fn reload(&mut self) -> bool {
        let Some(m) = self.disk.as_mut() else { return false };
        // SAFETY: nfsd is single-threaded; the buffer is only used here.
        let buf = unsafe { &mut *core::ptr::addr_of_mut!(FILE) };
        let _ = m.act_as(None);
        let Ok(n) = m.read_file(ACCOUNTS_FILE, buf) else {
            let changed = self.stamp != 0;
            self.stamp = 0;
            self.accounts = Accounts::new();
            return changed;
        };
        let stamp = foddi_accounts::fingerprint(&buf[..n]);
        let parsed = (stamp != self.stamp)
            .then(|| core::str::from_utf8(&buf[..n]).ok().and_then(Accounts::parse))
            .flatten();
        buf[..n].fill(0);
        // A file being written is read again next time.
        let Some(a) = parsed else { return false };
        self.stamp = stamp;
        self.accounts = a;
        true
    }

    /// The internal path of the root of `on` (`disk` or a volume label).
    fn place_root<'o>(&self, on: &str, out: &'o mut [u8; PATH_MAX], path: &str) -> Option<&'o str> {
        let mut n = 0;
        if !on.eq_ignore_ascii_case("disk") {
            let (_, v) = self.vols.iter().find(|(_, v)| {
                v.label().eq_ignore_ascii_case(on) || v.share_name().eq_ignore_ascii_case(on)
            })?;
            let vol = v.vol().as_bytes();
            out[0] = b':';
            out[1..1 + vol.len()].copy_from_slice(vol);
            n = 1 + vol.len();
            out[n] = b'/';
            n += 1;
        } else {
            self.disk.as_ref()?;
        }
        if n + path.len() > out.len() {
            return None;
        }
        out[n..n + path.len()].copy_from_slice(path.as_bytes());
        core::str::from_utf8(&out[..n + path.len()]).ok()
    }

    /// The export path a client mounts (`Disk`, a volume's share name or
    /// its vfs name, a shared folder's name) as the internal path of its
    /// root. A Windows disk is not exported as a whole: whoever plugs one
    /// in did not choose to share it.
    pub fn export_root<'o>(&self, name: &str, out: &'o mut [u8; PATH_MAX]) -> Option<&'o str> {
        if name.eq_ignore_ascii_case("Disk") {
            return self.disk.as_ref().map(|_| "");
        }
        if let Some(s) = self.accounts.find_share(name).and_then(|i| self.accounts.share(i))
            && s.nfs
        {
            return self.place_root(s.on.as_str(), out, s.path());
        }
        let (_, v) = self.vols.iter().find(|(_, v)| {
            !v.read_only
                && (name.eq_ignore_ascii_case(v.share_name()) || name.eq_ignore_ascii_case(v.vol()))
        })?;
        let vol = v.vol().as_bytes();
        out[0] = b':';
        out[1..1 + vol.len()].copy_from_slice(vol);
        core::str::from_utf8(&out[..1 + vol.len()]).ok()
    }

    /// Calls `f` with each export's name (`Disk`, then the volumes'
    /// share names); the export path is `/` and the name.
    pub fn exports(&self, mut f: impl FnMut(&str)) {
        if self.disk.is_some() {
            f("Disk");
        }
        for (_, v) in self.vols.iter().filter(|(_, v)| !v.read_only) {
            f(v.share_name());
        }
        for s in self.accounts.shares.iter().flatten().filter(|s| s.nfs) {
            f(s.name.as_str());
        }
    }

    /// Whom NFS clients are to the permissions of files: NFS has no
    /// sign-in, and the user number a client sends proves nothing, so they
    /// are nobody known, and what is open to some people only is closed.
    fn nobody(m: &mut Mount) -> Result<&mut Mount, i64> {
        m.act_as(Some(ActingFor::new(NOBODY, &[])))?;
        Ok(m)
    }

    /// The file system of `path` (0 = Disk, `i + 1` = volume `i`) and the
    /// path inside it. Whatever way a client got to the path, a Windows disk
    /// answers only inside the folders shared from it on purpose.
    fn route<'p>(&mut self, path: &'p str) -> Result<(u64, &mut Mount, &'p str), i64> {
        let Some(rest) = path.strip_prefix(':') else {
            return Ok((0, Fs::nobody(self.disk.as_mut().ok_or(EIO)?)?, path));
        };
        let (vol, inner) = rest.split_once('/').unwrap_or((rest, ""));
        let (_, v) = self.vols.iter().find(|(_, v)| v.vol() == vol).ok_or(ENOENT)?;
        if v.read_only && !self.shares_from(v, inner) {
            return Err(ENOENT);
        }
        let (i, v) = self.vols.iter_mut().find(|(_, v)| v.vol() == vol).ok_or(ENOENT)?;
        Ok((i as u64 + 1, Fs::nobody(&mut v.mount)?, inner))
    }

    /// Whether `path` of volume `v` is in a folder shared over NFS.
    fn shares_from(&self, v: &Volume, path: &str) -> bool {
        self.accounts.shares.iter().flatten().any(|s| {
            let on = s.on.as_str();
            s.nfs
                && (v.label().eq_ignore_ascii_case(on) || v.share_name().eq_ignore_ascii_case(on))
                && (s.path().is_empty() || below(path.as_bytes(), s.path().as_bytes()))
        })
    }

    fn by_id(&mut self, file: &FileInfo) -> Result<(&mut Mount, FileInfo), i64> {
        let index = file.id >> SHIFT;
        let mut inner = *file;
        inner.id &= ID_MASK;
        let m = match index {
            0 => self.disk.as_mut(),
            i => self.vols.get(i as usize - 1).map(|v| &mut v.mount),
        };
        Ok((m.ok_or(EIO)?, inner))
    }

    fn tag(index: u64, mut f: FileInfo) -> FileInfo {
        f.id |= index << SHIFT;
        f
    }

    pub fn open(&mut self, path: &str) -> Result<FileInfo, i64> {
        let (i, m, p) = self.route(path)?;
        m.open(p).map(|f| Fs::tag(i, f))
    }

    pub fn create(&mut self, path: &str, is_dir: bool) -> Result<FileInfo, i64> {
        let (i, m, p) = self.route(path)?;
        m.create(p, is_dir).map(|f| Fs::tag(i, f))
    }

    pub fn close(&mut self, file: FileInfo) {
        if let Ok((m, f)) = self.by_id(&file) {
            m.close(f);
        }
    }

    pub fn read(&mut self, file: &FileInfo, offset: u64, out: &mut [u8]) -> Result<usize, i64> {
        let (m, f) = self.by_id(file)?;
        m.read(&f, offset, out)
    }

    pub fn read_dir(&mut self, dir: &FileInfo, index: u64) -> Result<Option<DirEntry>, i64> {
        let (m, f) = self.by_id(dir)?;
        m.read_dir(&f, index)
    }

    pub fn write_all(&mut self, file: &mut FileInfo, offset: u64, data: &[u8]) -> Result<(), i64> {
        let index = file.id >> SHIFT;
        let (m, mut f) = self.by_id(file)?;
        let res = m.write_all(&mut f, offset, data);
        *file = Fs::tag(index, f);
        res
    }

    pub fn truncate(&mut self, file: &mut FileInfo, size: u64) -> Result<(), i64> {
        let index = file.id >> SHIFT;
        let (m, mut f) = self.by_id(file)?;
        let res = m.truncate(&mut f, size);
        *file = Fs::tag(index, f);
        res
    }

    pub fn remove(&mut self, path: &str) -> Result<(), i64> {
        let (_, m, p) = self.route(path)?;
        m.remove(p)
    }

    pub fn rename(&mut self, old: &str, new: &str) -> Result<(), i64> {
        let (a, _, _) = self.route(old)?;
        let (b, _, new_inner) = self.route(new)?;
        if a != b {
            return Err(EXDEV);
        }
        let mut buf = [0u8; 512];
        if new_inner.len() > buf.len() {
            return Err(EINVAL);
        }
        buf[..new_inner.len()].copy_from_slice(new_inner.as_bytes());
        let new_inner = core::str::from_utf8(&buf[..new_inner.len()]).map_err(|_| EINVAL)?;
        let (_, m, old_inner) = self.route(old)?;
        m.rename(old_inner, new_inner)
    }

    /// Size and free space of the file system holding `path`.
    pub fn statfs(&mut self, path: &str) -> Result<(u64, u64), i64> {
        let (_, m, _) = self.route(path)?;
        m.statfs()
    }
}
