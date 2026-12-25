//! The container's root file tree on the guest's tmpfs, as a
//! [`foddi_oci::layer::Target`]: layers are applied onto it with the
//! `*at` system calls, relative to a descriptor of the root folder.
//!
//! `apply` has checked that no parent of a path is a symbolic link, and
//! nothing else runs in the guest while the layers are applied, so the
//! paths resolve inside the tree. The final component is never followed
//! (`O_NOFOLLOW`, `AT_SYMLINK_NOFOLLOW`).

use alloc::format;
use alloc::string::String;
use foddi_oci::Error;
use foddi_oci::layer::{Meta, New, NodeKind, Target};
use linux_rt::sys::{self, *};

pub struct Tree {
    root: i32,
    /// Device nodes in layers are not created: the container gets its
    /// own small `/dev`.
    pub devices_skipped: usize,
}

fn w<T>(r: sys::Result<T>) -> core::result::Result<T, Error> {
    r.map_err(|_| Error::Write)
}

/// "." for the root itself.
fn at(path: &str) -> &str {
    if path.is_empty() { "." } else { path }
}

impl Tree {
    pub fn open(path: &str) -> sys::Result<Tree> {
        let root = openat(AT_FDCWD, path, O_RDONLY | O_DIRECTORY, 0)?;
        Ok(Tree { root, devices_skipped: 0 })
    }

    pub fn meta(&self, path: &str, meta: Meta, symlink: bool) -> core::result::Result<(), Error> {
        let path = at(path);
        // Owners beyond 32 bits cannot exist on Linux: such entries stay
        // root's.
        if let (Ok(uid), Ok(gid)) = (u32::try_from(meta.uid), u32::try_from(meta.gid)) {
            w(fchownat(self.root, path, uid, gid, AT_SYMLINK_NOFOLLOW))?;
        }
        // After the owner: changing it clears the set-user-id bits.
        if !symlink {
            w(fchmodat(self.root, path, meta.mode & 0o7777))?;
        }
        w(set_mtime(self.root, path, meta.mtime))
    }

    fn remove_at(&self, path: &str) -> core::result::Result<(), Error> {
        let mode = match lmode(self.root, path) {
            Ok(m) => m,
            Err(ENOENT) => return Ok(()),
            Err(_) => return Err(Error::Write),
        };
        if mode & S_IFMT == S_IFDIR {
            self.clear_at(path)?;
            w(unlinkat(self.root, path, AT_REMOVEDIR))
        } else {
            w(unlinkat(self.root, path, 0))
        }
    }

    fn clear_at(&self, dir: &str) -> core::result::Result<(), Error> {
        for name in w(list_dir(self.root, at(dir)))? {
            let child: String = if dir.is_empty() { name } else { format!("{dir}/{name}") };
            self.remove_at(&child)?;
        }
        Ok(())
    }
}

impl Target for Tree {
    fn kind(&self, path: &str) -> Option<NodeKind> {
        let mode = lmode(self.root, path).ok()?;
        Some(match mode & S_IFMT {
            S_IFDIR => NodeKind::Dir,
            S_IFREG => NodeKind::File,
            S_IFLNK => NodeKind::SymLink,
            _ => NodeKind::Special,
        })
    }

    fn create(&mut self, path: &str, node: New<'_>, meta: Meta) -> core::result::Result<(), Error> {
        match node {
            New::Dir => {
                match mkdirat(self.root, path, 0o700) {
                    Ok(()) => {}
                    // Only an existing folder, never a link to one.
                    Err(EEXIST) if lmode(self.root, path).is_ok_and(|m| m & S_IFMT == S_IFDIR) => {}
                    Err(_) => return Err(Error::Write),
                }
                self.meta(path, meta, false)
            }
            New::File(data) => {
                let fd =
                    w(openat(self.root, path, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW, 0o600))?;
                let mut rest = data;
                while !rest.is_empty() {
                    match write(fd, rest) {
                        Ok(n) if n > 0 => rest = &rest[n..],
                        Err(EINTR) => {}
                        _ => {
                            close(fd);
                            return Err(Error::Write);
                        }
                    }
                }
                close(fd);
                self.meta(path, meta, false)
            }
            New::SymLink(to) => {
                w(symlinkat(to, self.root, path))?;
                self.meta(path, meta, true)
            }
            // A second name shares the first one's owner and mode.
            New::HardLink(to) => w(linkat(self.root, to, path)),
            New::Fifo => {
                w(mknodat(self.root, path, S_IFIFO | 0o600, 0))?;
                self.meta(path, meta, false)
            }
            New::CharDevice(..) | New::BlockDevice(..) => {
                self.devices_skipped += 1;
                Ok(())
            }
        }
    }

    fn remove(&mut self, path: &str) -> core::result::Result<(), Error> {
        self.remove_at(path)
    }

    fn clear(&mut self, dir: &str) -> core::result::Result<(), Error> {
        self.clear_at(dir)
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        close(self.root);
    }
}
