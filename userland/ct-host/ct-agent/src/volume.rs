//! Volumes (ADR-0056, step 5c): folders whose files outlive a run.
//!
//! containersd keeps each named volume as a tar archive and puts it on the
//! job disk after the image's layers. Before the container starts, the
//! agent unpacks each into its own folder under [`STAGE`] (on the guest's
//! tmpfs, outside the container's tree), and the container's process
//! bind-mounts it at the volume's path before it changes its root. When
//! the container has ended, so that nothing in it can still change the
//! files, the agent packs each folder again and writes the archives to
//! the job disk's volume region, from which containersd keeps them.
//!
//! Neither direction follows a symbolic link: unpacking checks every
//! parent of every path and never follows a final link (`tree.rs`);
//! packing lists folders with `O_NOFOLLOW` and stores links as links.
//! Only folders, regular files and symbolic links are kept.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use foddi_ctjob::Spec;
use foddi_oci::layer::{self, Meta, New, NodeKind, Target};
use foddi_oci::tar::{self, Kind, Writer};
use linux_rt::sys::*;

use crate::tree::Tree;

/// Where the volumes' folders are while the container runs.
pub const STAGE: &str = "/ct/vol";

pub struct Volume {
    /// The cleaned path in the container, relative to its root.
    pub path: String,
    /// Whether the volume had no files yet: its folder then goes to the
    /// container's user.
    pub new: bool,
}

pub fn stage(i: usize) -> String {
    format!("{STAGE}/{i}")
}

/// The volumes' paths, checked: inside the tree, not `/`, `/proc` or
/// `/dev`, and none inside another.
pub fn paths(spec: &Spec) -> core::result::Result<Vec<String>, &'static str> {
    let mut out: Vec<String> = Vec::new();
    for p in &spec.volumes {
        let Ok(Some(c)) = layer::clean(p) else { return Err("a volume's path is not valid") };
        let first = c.split('/').next().unwrap_or("");
        if first == "proc" || first == "dev" {
            return Err("a volume cannot go in /proc or /dev");
        }
        let inside = |a: &str, b: &str| a == b || a.starts_with(&format!("{b}/"));
        if out.iter().any(|o| inside(&c, o) || inside(o, &c)) {
            return Err("two volumes share a path");
        }
        out.push(c);
    }
    Ok(out)
}

/// Unpacks a volume's archive into its folder; returns whether it held
/// no files.
pub fn unpack(i: usize, archive: &[u8]) -> core::result::Result<bool, &'static str> {
    let dir = stage(i);
    for d in [STAGE, dir.as_str()] {
        match mkdirat(AT_FDCWD, d, 0o755) {
            Ok(()) | Err(EEXIST) => {}
            Err(_) => return Err("cannot make a volume's folder"),
        }
    }
    if archive.is_empty() {
        return Ok(true);
    }
    let entries = tar::entries(archive).map_err(|_| "a volume is not a valid tar archive")?;
    let mut t = Tree::open(&dir).map_err(|_| "cannot open a volume's folder")?;
    let mut files = 0;
    for e in &entries {
        let path = layer::clean(&e.path).map_err(|_| "a volume holds a bad path")?;
        let meta = Meta { mode: e.mode & 0o7777, uid: e.uid, gid: e.gid, mtime: e.mtime };
        let Some(path) = path else {
            // The volume's own folder: its owner and permissions.
            t.meta("", meta, false).map_err(|_| "cannot restore a volume")?;
            continue;
        };
        // Every parent must be a folder of this tree, never a link.
        let mut end = 0;
        while let Some(at) = path[end..].find('/') {
            if t.kind(&path[..end + at]) != Some(NodeKind::Dir) {
                return Err("a volume holds a bad path");
            }
            end += at + 1;
        }
        let node = match e.kind {
            Kind::Directory => New::Dir,
            Kind::File => New::File(e.data),
            Kind::SymLink => New::SymLink(&e.link),
            _ => continue,
        };
        match (e.kind, t.kind(&path)) {
            (_, None) | (Kind::Directory, Some(NodeKind::Dir)) => {}
            _ => return Err("a volume holds a path twice"),
        }
        t.create(&path, node, meta).map_err(|_| "cannot restore a volume (out of memory?)")?;
        files += 1;
    }
    Ok(files == 0)
}

/// In the container's process, before it changes its root: makes each
/// volume's path in the tree `root` (refusing a link on the way) and
/// mounts the volume's folder there.
pub fn mount_all(root: &str, volumes: &[Volume]) -> linux_rt::sys::Result<()> {
    for (i, v) in volumes.iter().enumerate() {
        let mut at = String::from(root);
        for part in v.path.split('/') {
            at.push('/');
            at.push_str(part);
            match lmode(AT_FDCWD, &at) {
                Ok(m) if m & S_IFMT == S_IFDIR => {}
                Ok(_) => return Err(20), // ENOTDIR
                Err(ENOENT) => mkdirat(AT_FDCWD, &at, 0o755)?,
                Err(e) => return Err(e),
            }
        }
        mount(&stage(i), &at, "", MS_BIND, "")?;
        // A first bind mount ignores its flags: they are set again.
        mount("", &at, "", MS_REMOUNT | MS_BIND | MS_NOSUID | MS_NODEV, "")?;
    }
    Ok(())
}

/// After the root changed: a new volume's folder goes to the container's
/// user, so that it can write there.
pub fn give_new(volumes: &[Volume], uid: u32, gid: u32) -> linux_rt::sys::Result<()> {
    for v in volumes.iter().filter(|v| v.new) {
        fchownat(AT_FDCWD, &format!("/{}", v.path), uid, gid, AT_SYMLINK_NOFOLLOW)?;
    }
    Ok(())
}

struct TooLarge;

fn read_file(path: &str, max: usize) -> core::result::Result<Option<Vec<u8>>, TooLarge> {
    let Ok(fd) = openat(AT_FDCWD, path, O_RDONLY | O_NOFOLLOW, 0) else { return Ok(None) };
    let mut out = Vec::new();
    let mut buf = alloc::vec![0u8; 64 * 1024];
    let r = loop {
        match read(fd, &mut buf) {
            Ok(0) => break Ok(Some(out)),
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                if out.len() > max {
                    break Err(TooLarge);
                }
            }
            Err(EINTR) => {}
            Err(_) => break Ok(None),
        }
    };
    close(fd);
    r
}

/// What packing left out.
#[derive(Default)]
struct Left {
    /// Entries that could not be read or named: the volumes are then not
    /// saved, rather than saved without them.
    lost: usize,
    /// Sockets, pipes and devices, which programs make while they run.
    special: usize,
}

/// Adds the folder `rel` of `base` (and what is in it) to `w`.
fn pack(
    base: &str,
    rel: &str,
    w: &mut Writer,
    max: usize,
    skipped: &mut Left,
) -> core::result::Result<(), TooLarge> {
    let full = if rel.is_empty() { String::from(base) } else { format!("{base}/{rel}") };
    let Ok(mut names) = list_dir_bytes(AT_FDCWD, &full) else {
        skipped.lost += 1;
        return Ok(());
    };
    names.sort();
    for name in names {
        let Ok(name) = String::from_utf8(name) else {
            skipped.lost += 1;
            continue;
        };
        let path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        let at = format!("{base}/{path}");
        let Ok(st) = lstat(AT_FDCWD, &at) else {
            skipped.lost += 1;
            continue;
        };
        let (uid, gid, mode) = (u64::from(st.uid), u64::from(st.gid), st.mode & 0o7777);
        match st.mode & S_IFMT {
            S_IFDIR => {
                w.add(&format!("{path}/"), Kind::Directory, mode, uid, gid, st.mtime, "", b"");
                pack(base, &path, w, max, skipped)?;
            }
            S_IFREG => match read_file(&at, max)? {
                Some(data) => w.add(&path, Kind::File, mode, uid, gid, st.mtime, "", &data),
                None => skipped.lost += 1,
            },
            S_IFLNK => match readlinkat(AT_FDCWD, &at).ok().and_then(|l| String::from_utf8(l).ok())
            {
                Some(to) => w.add(&path, Kind::SymLink, mode, uid, gid, st.mtime, &to, b""),
                None => skipped.lost += 1,
            },
            _ => skipped.special += 1,
        }
        if w.len() > max {
            return Err(TooLarge);
        }
    }
    Ok(())
}

/// Why the volumes were not packed.
pub enum NotPacked {
    TooLarge,
    /// Entries that could not be read, or whose names are not UTF-8.
    Unreadable(usize),
}

/// Packs every volume's folder: each at most `each` bytes, all together
/// at most `room`.
pub fn pack_all(
    volumes: &[Volume],
    each: usize,
    room: usize,
) -> core::result::Result<Vec<Vec<u8>>, NotPacked> {
    let mut out = Vec::new();
    let mut used = 0usize;
    for i in 0..volumes.len() {
        let dir = stage(i);
        let mut w = Writer::new();
        if let Ok(st) = lstat(AT_FDCWD, &dir) {
            let (uid, gid) = (u64::from(st.uid), u64::from(st.gid));
            w.add("./", Kind::Directory, st.mode & 0o7777, uid, gid, st.mtime, "", b"");
        }
        let mut left = Left::default();
        let max = each.min(room.saturating_sub(used));
        pack(&dir, "", &mut w, max, &mut left).map_err(|_| NotPacked::TooLarge)?;
        let archive = w.finish();
        used += archive.len();
        if archive.len() > each || used > room {
            return Err(NotPacked::TooLarge);
        }
        if left.lost > 0 {
            return Err(NotPacked::Unreadable(left.lost));
        }
        if left.special > 0 {
            linux_rt::println!(
                "ct-agent: volume {}: {} sockets, pipes or devices left out",
                i + 1,
                left.special
            );
        }
        out.push(archive);
    }
    Ok(out)
}
