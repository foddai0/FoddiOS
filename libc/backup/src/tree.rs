//! Folders as stored in a repository, and the interfaces to the files
//! being backed up ([`Source`]) and restored ([`Sink`]).
//!
//! A tree lists the entries of one folder, sorted by name: per entry its
//! kind, size, modification time and either the ids of its chunks (files)
//! or the id of its own tree (folders). Identical folders have identical
//! trees and are stored once.

use crate::codec::{Reader, Writer};
use crate::{Error, Id};
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
}

/// One entry of a folder in the files being backed up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub kind: EntryKind,
    pub size: u64,
    /// Milliseconds since 1970 (UTC), 0 when unknown.
    pub mtime: u64,
}

/// The files being backed up (vfs in FoddiOS). Paths are absolute, with
/// `/` between names.
pub trait Source {
    fn list(&mut self, path: &str) -> Result<Vec<Entry>, Error>;
    /// Reads at `offset`; returns the bytes read, 0 at the end.
    fn read(&mut self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, Error>;
}

/// Where a restore writes. Paths are absolute, with `/` between names.
pub trait Sink {
    /// Creates a folder; an existing one is fine.
    fn create_dir(&mut self, path: &str) -> Result<(), Error>;
    /// Creates an empty file, or empties an existing one.
    fn create_file(&mut self, path: &str) -> Result<(), Error>;
    fn append(&mut self, path: &str, data: &[u8]) -> Result<(), Error>;
    fn set_mtime(&mut self, _path: &str, _mtime: u64) -> Result<(), Error> {
        Ok(())
    }
}

/// What a tree entry points to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    /// A file's chunks, in order.
    File(Vec<Id>),
    /// A folder's tree.
    Dir(Id),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    pub size: u64,
    pub mtime: u64,
    pub content: Content,
}

/// A folder: its entries sorted by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tree {
    pub nodes: Vec<Node>,
}

impl Tree {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(self.nodes.len() as u32);
        for n in &self.nodes {
            w.str(&n.name).u64(n.size).u64(n.mtime);
            match &n.content {
                Content::File(chunks) => {
                    w.u8(1).u32(chunks.len() as u32);
                    for c in chunks {
                        w.id(c);
                    }
                }
                Content::Dir(t) => {
                    w.u8(2).id(t);
                }
            }
        }
        w.buf
    }

    pub fn decode(data: &[u8]) -> Result<Tree, Error> {
        let mut r = Reader::new(data);
        let n = r.count(21)?;
        let mut nodes = Vec::with_capacity(n);
        for _ in 0..n {
            let name = r.str()?;
            if !valid_name(&name) {
                return Err(Error::Corrupt("bad name in a tree"));
            }
            let size = r.u64()?;
            let mtime = r.u64()?;
            let content = match r.u8()? {
                1 => {
                    let c = r.count(32)?;
                    let mut chunks = Vec::with_capacity(c);
                    for _ in 0..c {
                        chunks.push(r.id()?);
                    }
                    Content::File(chunks)
                }
                2 => Content::Dir(r.id()?),
                _ => return Err(Error::Corrupt("bad entry kind in a tree")),
            };
            if nodes.last().is_some_and(|p: &Node| p.name >= name) {
                return Err(Error::Corrupt("tree entries out of order"));
            }
            nodes.push(Node { name, size, mtime, content });
        }
        r.end()?;
        Ok(Tree { nodes })
    }

    pub fn find(&self, name: &str) -> Option<&Node> {
        self.nodes.binary_search_by(|n| n.name.as_str().cmp(name)).ok().map(|i| &self.nodes[i])
    }
}

/// A name that is safe to restore: not empty, not `.` or `..`, no `/` and
/// no NUL. A damaged or hostile repository cannot write outside the
/// folder a restore goes to.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\0'])
}

/// `dir` + `/` + `name`.
pub fn join(dir: &str, name: &str) -> String {
    let mut s = String::from(dir.trim_end_matches('/'));
    s.push('/');
    s.push_str(name);
    s
}
