//! Layers: decompressing them and applying them onto a file tree (OCI
//! Image Format, "Image Layer Filesystem Changeset").
//!
//! A layer is a tar archive of the files it adds or changes. Two kinds of
//! *whiteout* entries remove what lower layers put there: `.wh.<name>`
//! removes `<name>` from the same folder, and `.wh..wh..opq` empties its
//! folder. Whiteouts only ever apply to lower layers, so they are applied
//! first, then the layer's own entries.
//!
//! Paths are cleaned before use: a leading `/` or `./` is dropped and any
//! `..` component refuses the layer, so nothing can be written outside
//! the tree. A path whose parent is a symbolic link or a file is refused
//! too: a link from a lower layer must never redirect a later write.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use crate::Error;
use crate::manifest::Compression;
use crate::tar::{self, Kind};

/// Longest path accepted, and longest single name.
const MAX_PATH: usize = 4096;
const MAX_NAME: usize = 255;
const WHITEOUT: &str = ".wh.";
const OPAQUE: &str = ".wh..wh..opq";

/// Decompresses a layer blob into its tar archive, refusing more than
/// `max` bytes.
pub fn decompress(blob: &[u8], compression: Compression, max: usize) -> Result<Vec<u8>, Error> {
    match compression {
        Compression::None if blob.len() > max => Err(Error::TooLarge),
        Compression::None => Ok(blob.to_vec()),
        Compression::Gzip => foddi_image::inflate::gzip(blob, max).map_err(|e| match e {
            foddi_image::inflate::Error::TooBig => Error::TooLarge,
            _ => Error::BadCompression,
        }),
        Compression::Zstd => Err(Error::UnsupportedCompression),
    }
}

/// The cleaned form of an archive path (`a/b/c`), or `None` for the root
/// itself (`.`, `./`, `/`).
pub fn clean(path: &str) -> Result<Option<String>, Error> {
    if path.len() > MAX_PATH || path.contains('\0') {
        return Err(Error::BadPath);
    }
    let mut out = String::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err(Error::BadPath),
            p if p.len() > MAX_NAME => return Err(Error::BadPath),
            p => {
                if !out.is_empty() {
                    out.push('/');
                }
                out.push_str(p);
            }
        }
    }
    Ok((!out.is_empty()).then_some(out))
}

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() { String::from(name) } else { alloc::format!("{dir}/{name}") }
}

/// Owner, permissions and time of a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Meta {
    /// Permission bits (with set-user-id, set-group-id and sticky).
    pub mode: u32,
    pub uid: u64,
    pub gid: u64,
    pub mtime: u64,
}

impl Meta {
    /// Folders a layer implies without listing them.
    const IMPLIED_DIR: Meta = Meta { mode: 0o755, uid: 0, gid: 0, mtime: 0 };
}

/// What an existing node is, as far as applying needs to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Dir,
    File,
    SymLink,
    Special,
}

/// A node to create.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum New<'a> {
    Dir,
    File(&'a [u8]),
    SymLink(&'a str),
    /// A second name for the file at the given (cleaned) path.
    HardLink(&'a str),
    CharDevice(u32, u32),
    BlockDevice(u32, u32),
    Fifo,
}

/// A file tree that layers are applied onto: in memory ([`Rootfs`]), a
/// folder through the vfs, or a guest's disk. Paths are cleaned and
/// relative to the tree's root. Implementations must never follow
/// symbolic links: [`apply`] has already checked every parent.
pub trait Target {
    fn kind(&self, path: &str) -> Option<NodeKind>;
    /// Creates `path`. Its parent is a folder and `path` does not exist,
    /// except that `New::Dir` on an existing folder only updates `meta`.
    fn create(&mut self, path: &str, node: New<'_>, meta: Meta) -> Result<(), Error>;
    /// Removes `path` and, for a folder, everything in it. A missing path
    /// is not an error.
    fn remove(&mut self, path: &str) -> Result<(), Error>;
    /// Removes everything inside the folder `dir`, keeping the folder.
    fn clear(&mut self, dir: &str) -> Result<(), Error>;
}

/// Caps on one layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_entries: usize,
    pub max_bytes: u64,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { max_entries: 500_000, max_bytes: 8 << 30 }
    }
}

/// What applying a layer did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub entries: usize,
    pub bytes: u64,
    pub whiteouts: usize,
    /// Entries of kinds we do not create (unknown type flags).
    pub skipped: usize,
}

/// Makes sure every parent of `path` is a folder, creating missing ones.
/// With `create` false, returns false instead when one is missing.
fn parents(t: &mut impl Target, path: &str, create: bool) -> Result<bool, Error> {
    let mut end = 0;
    while let Some(i) = path[end..].find('/') {
        let dir = &path[..end + i];
        match t.kind(dir) {
            Some(NodeKind::Dir) => {}
            Some(_) => return Err(Error::PathThroughLink),
            None if create => t.create(dir, New::Dir, Meta::IMPLIED_DIR)?,
            None => return Ok(false),
        }
        end += i + 1;
    }
    Ok(true)
}

/// Applies the layer archive `tar` onto `target`.
pub fn apply(tar: &[u8], target: &mut impl Target, limits: Limits) -> Result<Stats, Error> {
    let entries = tar::entries(tar)?;
    if entries.len() > limits.max_entries {
        return Err(Error::TooLarge);
    }
    let mut stats = Stats::default();
    // Clean every path first, so a bad one refuses the layer before any
    // change is made.
    let mut cleaned = Vec::with_capacity(entries.len());
    for e in &entries {
        cleaned.push(clean(&e.path)?);
        stats.bytes = stats.bytes.saturating_add(e.data.len() as u64);
    }
    if stats.bytes > limits.max_bytes {
        return Err(Error::TooLarge);
    }

    // 1. Whiteouts, against the lower layers only.
    for path in cleaned.iter().flatten() {
        let (dir, name) = split(path);
        let Some(hidden) = name.strip_prefix(WHITEOUT) else { continue };
        stats.whiteouts += 1;
        if name != OPAQUE && (hidden.is_empty() || hidden == "." || hidden.starts_with(WHITEOUT)) {
            return Err(Error::BadPath);
        }
        if !parents(target, path, false)? {
            continue;
        }
        if name == OPAQUE {
            if dir.is_empty() || target.kind(dir) == Some(NodeKind::Dir) {
                target.clear(dir)?;
            }
        } else {
            target.remove(&join(dir, hidden))?;
        }
    }

    // 2. The layer's own entries, in order.
    for (e, path) in entries.iter().zip(&cleaned) {
        let Some(path) = path else { continue };
        if split(path).1.starts_with(WHITEOUT) {
            continue;
        }
        let link_target = match e.kind {
            Kind::HardLink => Some(clean(&e.link)?.ok_or(Error::BadLink)?),
            _ => None,
        };
        let new = match e.kind {
            Kind::Directory => New::Dir,
            Kind::File => New::File(e.data),
            Kind::SymLink => New::SymLink(&e.link),
            Kind::HardLink => {
                let to = link_target.as_deref().unwrap_or_default();
                // The target must be a regular file reached through folders.
                if !parents(target, to, false)? || target.kind(to) != Some(NodeKind::File) {
                    return Err(Error::BadLink);
                }
                if to == path {
                    stats.entries += 1;
                    continue;
                }
                New::HardLink(to)
            }
            Kind::CharDevice => New::CharDevice(e.dev_major, e.dev_minor),
            Kind::BlockDevice => New::BlockDevice(e.dev_major, e.dev_minor),
            Kind::Fifo => New::Fifo,
            Kind::Other(_) => {
                stats.skipped += 1;
                continue;
            }
        };
        parents(target, path, true)?;
        let meta = Meta { mode: e.mode, uid: e.uid, gid: e.gid, mtime: e.mtime };
        match (target.kind(path), new) {
            (Some(NodeKind::Dir), New::Dir) => {}
            (Some(_), _) => target.remove(path)?,
            (None, _) => {}
        }
        target.create(path, new, meta)?;
        stats.entries += 1;
    }
    Ok(stats)
}

/// A node of a [`Rootfs`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Node {
    Dir(Meta),
    /// Hard links are stored as copies of the file.
    File(Meta, Vec<u8>),
    SymLink(Meta, String),
    CharDevice(Meta, u32, u32),
    BlockDevice(Meta, u32, u32),
    Fifo(Meta),
}

impl Node {
    pub fn kind(&self) -> NodeKind {
        match self {
            Node::Dir(_) => NodeKind::Dir,
            Node::File(..) => NodeKind::File,
            Node::SymLink(..) => NodeKind::SymLink,
            _ => NodeKind::Special,
        }
    }
}

/// A file tree in memory, keyed by cleaned path (the root is implied).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rootfs {
    pub nodes: BTreeMap<String, Node>,
}

impl Rootfs {
    pub fn new() -> Rootfs {
        Rootfs::default()
    }

    pub fn get(&self, path: &str) -> Option<&Node> {
        self.nodes.get(path)
    }

    /// Paths of everything inside `dir` ("" for the root), at any depth.
    fn inside(&self, dir: &str) -> Vec<String> {
        if dir.is_empty() {
            return self.nodes.keys().cloned().collect();
        }
        let prefix = alloc::format!("{dir}/");
        self.nodes
            .range(prefix.clone()..)
            .take_while(|(k, _)| k.starts_with(&prefix))
            .map(|(k, _)| k.clone())
            .collect()
    }
}

impl Target for Rootfs {
    fn kind(&self, path: &str) -> Option<NodeKind> {
        self.nodes.get(path).map(Node::kind)
    }

    fn create(&mut self, path: &str, node: New<'_>, meta: Meta) -> Result<(), Error> {
        let node = match node {
            New::Dir => Node::Dir(meta),
            New::File(data) => Node::File(meta, data.to_vec()),
            New::SymLink(to) => Node::SymLink(meta, String::from(to)),
            New::HardLink(to) => match self.nodes.get(to) {
                Some(Node::File(_, data)) => Node::File(meta, data.clone()),
                _ => return Err(Error::BadLink),
            },
            New::CharDevice(a, b) => Node::CharDevice(meta, a, b),
            New::BlockDevice(a, b) => Node::BlockDevice(meta, a, b),
            New::Fifo => Node::Fifo(meta),
        };
        self.nodes.insert(String::from(path), node);
        Ok(())
    }

    fn remove(&mut self, path: &str) -> Result<(), Error> {
        for k in self.inside(path) {
            self.nodes.remove(&k);
        }
        self.nodes.remove(path);
        Ok(())
    }

    fn clear(&mut self, dir: &str) -> Result<(), Error> {
        for k in self.inside(dir) {
            self.nodes.remove(&k);
        }
        Ok(())
    }
}
