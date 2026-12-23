//! The shares smbd offers:
//!
//! - `Disk` (the `disk` mount of vfs) and one share for each volume
//!   storaged mounted on another disk (`/volN`), named after the
//!   volume's label (or `volN` when it has none, when the label is not a
//!   usable share name, or when an earlier share has that name). Clients
//!   may also connect to a volume as `volN`. Only administrators may use
//!   them.
//! - The shared folders of `FoddiOS/accounts` (`foddi-accounts`): a
//!   folder of the disk or of a volume, open to the users and groups the
//!   administrators chose, read only or read and write.
//!
//! The volume list follows vfs and the accounts follow their file:
//! [`Shares::refresh`] runs every couple of seconds.

use core::ops::{Deref, DerefMut};
use foddi_accounts::{Access, Accounts, FILE_MAX, MAX_GROUPS, MAX_SHARES, NOBODY};
use libfoddi::fs::{ActingFor, FileInfo, Mount};
use libfoddi::ipc::Handle;
use libfoddi::println;
use libfoddi::volumes::{Change, Volumes};

/// Index 0 is `Disk`; index `i + 1` is volume `i`; index
/// `FOLDERS + i` is shared folder `i` of the accounts.
pub const MAX_VOLUMES: usize = 7;
pub const FOLDERS: usize = MAX_VOLUMES + 1;
/// The tree index of `IPC$`.
pub const IPC: u8 = 0xff;
pub const ACCOUNTS_FILE: &str = "FoddiOS/accounts";
/// The administrator's NT hash on machines whose web panel has not
/// moved it into the accounts yet.
const OLD_SMB_FILE: &str = "FoddiOS/smb";

static mut FILE: [u8; FILE_MAX] = [0; FILE_MAX];

/// A share's mount seen from the share's root: paths given to it are
/// relative to the shared folder.
pub struct Root<'a> {
    mount: &'a mut Mount,
    prefix: &'a str,
}

/// `prefix/path` (or either alone) in `buf`.
fn join<'o>(prefix: &str, path: &str, buf: &'o mut [u8; 700]) -> Result<&'o str, i64> {
    let need = prefix.len() + 1 + path.len();
    if need > buf.len() {
        return Err(libfoddi::syscall::ENAMETOOLONG);
    }
    let mut n = 0;
    for part in [prefix, if !prefix.is_empty() && !path.is_empty() { "/" } else { "" }, path] {
        buf[n..n + part.len()].copy_from_slice(part.as_bytes());
        n += part.len();
    }
    core::str::from_utf8(&buf[..n]).map_err(|_| libfoddi::syscall::EINVAL)
}

impl Root<'_> {
    pub fn open(&mut self, path: &str) -> Result<FileInfo, i64> {
        let mut b = [0u8; 700];
        let p = join(self.prefix, path, &mut b)?;
        self.mount.open(p)
    }

    pub fn create(&mut self, path: &str, is_dir: bool) -> Result<FileInfo, i64> {
        let mut b = [0u8; 700];
        let p = join(self.prefix, path, &mut b)?;
        self.mount.create(p, is_dir)
    }

    pub fn remove(&mut self, path: &str) -> Result<(), i64> {
        let mut b = [0u8; 700];
        let p = join(self.prefix, path, &mut b)?;
        self.mount.remove(p)
    }

    pub fn rename(&mut self, old: &str, new: &str) -> Result<(), i64> {
        let (mut a, mut b) = ([0u8; 700], [0u8; 700]);
        let old = join(self.prefix, old, &mut a)?;
        let new = join(self.prefix, new, &mut b)?;
        self.mount.rename(old, new)
    }
}

impl Deref for Root<'_> {
    type Target = Mount;
    fn deref(&self) -> &Mount {
        self.mount
    }
}

impl DerefMut for Root<'_> {
    fn deref_mut(&mut self) -> &mut Mount {
        self.mount
    }
}

/// Who signed in: their name in the accounts (or the administrator of
/// an older machine).
#[derive(Clone, Copy)]
pub struct Who {
    pub name: foddi_accounts::Name,
    /// Their number: a later user of the same name is somebody else.
    id: u32,
}

impl Who {
    /// Before anybody signs in.
    pub const NOBODY: Who = Who { name: foddi_accounts::Name::EMPTY, id: NOBODY };
}

/// The volume `on` (`disk` or a label): 0 for the disk, else its index
/// among the volumes plus one, as in the share indexes.
fn place(vols: &Volumes<MAX_VOLUMES>, on: &str) -> Option<usize> {
    if on.eq_ignore_ascii_case("disk") {
        return Some(0);
    }
    let i = (0..MAX_VOLUMES).find(|&i| {
        vols.peek(i).is_some_and(|v| {
            v.label().eq_ignore_ascii_case(on) || v.share_name().eq_ignore_ascii_case(on)
        })
    })?;
    Some(i + 1)
}

/// Which folder a share is at a given time: another one, or the same one
/// on a volume mounted again, compares different.
#[derive(Clone, Copy, PartialEq)]
pub struct At {
    /// How many folders the share's slot in the accounts has had.
    folder: u32,
    /// The volume, as [`place`] counts them, and how many that place has had.
    place: usize,
    volume: u32,
}

pub struct Shares {
    disk: Option<Mount>,
    vols: Volumes<MAX_VOLUMES>,
    pub accounts: Accounts,
    /// The hash of the accounts file when last read.
    stamp: u64,
    /// How many folders each slot of the accounts' shares has had, and how
    /// many volumes each place: see [`At`].
    folders: [u32; MAX_SHARES],
    volumes: [u32; FOLDERS],
}

impl Shares {
    /// `disk` is the `Disk` share's mount, if there is one; volume mounts
    /// get buffers from `vol_base` on.
    pub fn new(disk: Option<Mount>, vol_base: u64) -> Shares {
        let mut s = Shares {
            disk,
            vols: Volumes::new(vol_base),
            accounts: Accounts::new(),
            stamp: 0,
            folders: [0; MAX_SHARES],
            volumes: [0; FOLDERS],
        };
        s.reload(true);
        s
    }

    /// Reads the accounts again if their file changed (or `force`).
    /// The file is read each time and compared by a hash of its bytes:
    /// FAT times have a two-second step and a change can keep the size.
    pub fn reload(&mut self, force: bool) {
        let Some(m) = self.disk.as_mut() else { return };
        // SAFETY: smbd is single-threaded; the buffer is only used here.
        let buf = unsafe { &mut *core::ptr::addr_of_mut!(FILE) };
        let _ = m.act_as(None);
        let n = match m.read_file(ACCOUNTS_FILE, buf) {
            Ok(n) => n,
            Err(_) => {
                self.set_accounts(Accounts::new());
                self.stamp = 0;
                return;
            }
        };
        let stamp = foddi_accounts::fingerprint(&buf[..n]);
        if force || stamp != self.stamp {
            match core::str::from_utf8(&buf[..n]).ok().and_then(Accounts::parse) {
                Some(a) => {
                    self.set_accounts(a);
                    self.stamp = stamp;
                    let count = self.accounts.shares.iter().flatten().count();
                    println!("smbd: accounts read ({count} shared folders)");
                }
                None => println!(
                    "smbd: {ACCOUNTS_FILE} is incomplete, keeping the accounts read before"
                ),
            }
        }
        buf[..n].fill(0);
    }

    /// Every change of the accounts comes through here, whoever noticed it.
    fn set_accounts(&mut self, new: Accounts) {
        let old = self.accounts.shares.iter().zip(new.shares.iter());
        for ((old, new), count) in old.zip(self.folders.iter_mut()) {
            let same = match (old, new) {
                (Some(a), Some(b)) => a.name == b.name && a.on == b.on && a.path() == b.path(),
                (None, None) => true,
                _ => false,
            };
            if !same {
                *count = count.wrapping_add(1);
            }
        }
        self.accounts = new;
    }

    /// Which folder share `index` is now, to compare later.
    pub fn at(&self, index: u8) -> Option<At> {
        let i = index as usize;
        let (folder, place) = if i < FOLDERS {
            (0, i)
        } else {
            let share = self.accounts.shares.get(i - FOLDERS)?.as_ref()?;
            (self.folders[i - FOLDERS], place(&self.vols, share.on.as_str())?)
        };
        if place > 0 {
            self.vols.peek(place - 1)?;
        }
        Some(At { folder, place, volume: self.volumes[place] })
    }

    /// The NT hash of user `name`, for NTLM.
    pub fn nt_hash(&mut self, name: &str) -> Option<[u8; 16]> {
        self.reload(false);
        if let Some(i) = self.accounts.find_user(name) {
            return self.accounts.user(i)?.nt;
        }
        // Before the web panel moved the administrator into the accounts.
        if !name.eq_ignore_ascii_case("admin") || self.accounts.users.iter().any(|u| u.is_some()) {
            return None;
        }
        let m = self.disk.as_mut()?;
        let mut buf = [0u8; 128];
        let n = m.read_file(OLD_SMB_FILE, &mut buf).ok()?;
        let text = core::str::from_utf8(&buf[..n]).ok()?;
        let hex = text.lines().find_map(|l| l.strip_prefix("nt="))?.trim();
        let mut out = [0u8; 16];
        foddi_accounts::unhex(hex, &mut out)?;
        Some(out)
    }

    /// The user `name`, who just signed in.
    pub fn who(&self, name: foddi_accounts::Name) -> Who {
        let user = self.accounts.find_user(name.as_str()).and_then(|i| self.accounts.user(i));
        Who { name, id: user.map_or(NOBODY, |u| u.id) }
    }

    /// The place of `who` in the accounts, while they are still there.
    fn slot(&self, who: &Who) -> Option<usize> {
        self.accounts.users.iter().position(|u| u.is_some_and(|u| u.id == who.id))
    }

    /// `who` is an administrator (or the only user of an older machine).
    fn admin(&self, who: &Who) -> bool {
        match self.slot(who) {
            Some(i) => self.accounts.user(i).is_some_and(|u| u.admin),
            None => who.name.is("admin") && self.accounts.users.iter().all(|u| u.is_none()),
        }
    }

    /// What `who` may do with share `index`.
    pub fn access(&self, who: &Who, index: u8) -> Access {
        let i = index as usize;
        if i < FOLDERS {
            return if self.admin(who) { Access::Write } else { Access::None };
        }
        match self.slot(who) {
            Some(u) => self.accounts.access(u, i - FOLDERS),
            None => Access::None,
        }
    }

    /// Whom a file system is told `who` is: nobody in particular for an
    /// administrator, whom no file permissions limit.
    fn identity(&self, who: &Who) -> Option<ActingFor> {
        if self.admin(who) {
            return None;
        }
        let user = self.slot(who).and_then(|i| self.accounts.user(i));
        let mut groups = [0; MAX_GROUPS];
        Some(match user {
            Some(u) => ActingFor::new(u.id, self.accounts.group_ids(u, &mut groups)),
            None => ActingFor::new(NOBODY, &[]),
        })
    }

    /// The share `index`, seen from its root, for what `who` asks of it:
    /// the permissions of its files are theirs until the next call.
    pub fn mount(&mut self, index: u8, who: &Who) -> Option<Root<'_>> {
        let identity = self.identity(who);
        let root = self.root(index)?;
        root.mount.act_as(identity).ok()?;
        Some(root)
    }

    /// Closes a file of a share that was `at`, whatever the share is now.
    /// The files of a volume that went are gone with it.
    pub fn close(&mut self, at: At, file: FileInfo) {
        if self.volumes[at.place] == at.volume
            && let Some(mount) = self.mount_of(at.place)
        {
            mount.close(file);
        }
    }

    /// The mount of a place ([`place`]).
    fn mount_of(&mut self, place: usize) -> Option<&mut Mount> {
        match place {
            0 => self.disk.as_mut(),
            i => self.vols.get(i - 1).map(|v| &mut v.mount),
        }
    }

    fn root(&mut self, index: u8) -> Option<Root<'_>> {
        let i = index as usize;
        if i < FOLDERS {
            return self.mount_of(i).map(|mount| Root { mount, prefix: "" });
        }
        let share = self.accounts.shares.get(i - FOLDERS)?.as_ref()?;
        let mount = match place(&self.vols, share.on.as_str())? {
            0 => self.disk.as_mut()?,
            i => &mut self.vols.get(i - 1)?.mount,
        };
        Some(Root { mount, prefix: share.path() })
    }

    /// The name of share `index`.
    fn name(&self, index: usize) -> Option<&str> {
        if index == 0 {
            return self.disk.as_ref().map(|_| "Disk");
        }
        if index >= FOLDERS {
            return self.accounts.share(index - FOLDERS).map(|s| s.name.as_str());
        }
        let v = self.vols.peek(index - 1)?;
        let name = v.share_name();
        let taken = (0..index).any(|i| self.name(i).is_some_and(|n| n.eq_ignore_ascii_case(name)))
            || self.accounts.find_share(name).is_some();
        Some(if taken { v.vol() } else { name })
    }

    /// The share a client asks for by name (or a volume by its vfs name).
    pub fn find(&self, name: &str) -> Option<u8> {
        if let Some(i) = self.accounts.find_share(name) {
            return Some((FOLDERS + i) as u8);
        }
        (0..FOLDERS)
            .find(|&i| {
                self.name(i).is_some_and(|n| n.eq_ignore_ascii_case(name))
                    || (i > 0
                        && self
                            .vols
                            .peek(i - 1)
                            .is_some_and(|v| v.vol().eq_ignore_ascii_case(name)))
            })
            .map(|i| i as u8)
    }

    /// Calls `f` with the name and comment of each share `who` may use,
    /// `Disk` first.
    pub fn each(&self, who: &Who, mut f: impl FnMut(&str, &str)) {
        for i in 0..FOLDERS + MAX_SHARES {
            if let Some(name) = self.name(i)
                && self.access(who, i as u8) != Access::None
            {
                f(
                    name,
                    match i {
                        0 => "FoddiOS disk",
                        i if i < FOLDERS => "FoddiOS volume",
                        _ => "FoddiOS shared folder",
                    },
                );
            }
        }
    }

    pub fn count(&self, who: &Who) -> usize {
        let mut n = 0;
        self.each(who, |_, _| n += 1);
        n
    }

    /// Brings the volume shares in line with vfs and the shared folders
    /// with the accounts. The connections compare their trees with them at
    /// each request (`Conn::check_trees`).
    pub fn refresh(&mut self, vfs: Handle) {
        let volumes = &mut self.volumes;
        let mut added = 0u32;
        self.vols.refresh(vfs, |change| match change {
            Change::Added(i, _) => added |= 1 << i,
            Change::Removed(i) => {
                println!("smbd: volume share {} removed", i + 1);
                volumes[i + 1] = volumes[i + 1].wrapping_add(1);
            }
        });
        for i in 0..MAX_VOLUMES {
            if added & 1 << i != 0
                && let (Some(v), Some(name)) = (self.vols.peek(i), self.name(i + 1))
            {
                println!("smbd: sharing /{} as '{}'", v.vol(), name);
            }
        }
        self.reload(false);
    }
}
