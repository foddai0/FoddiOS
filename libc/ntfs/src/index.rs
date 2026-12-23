//! Directories: B-trees of file names. The root is in the file record, the
//! other nodes are blocks of the `$INDEX_ALLOCATION` attribute.

use crate::record::fix_up;
use crate::{Error, le16, le32, le64, slice};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;

/// Names longer than this (in UTF-8) are shown shortened.
const NAME_MAX: usize = 255;

/// Entry flags.
const HAS_CHILD: u16 = 1;
const LAST: u16 = 2;

/// Name spaces: the 8.3 name of a file that also has a long one.
const DOS_ONLY: u8 = 2;

const ATTRIBUTE_DIRECTORY: u32 = 0x1000_0000;

/// A name in a directory.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    /// The size the directory notes (the file may have changed since).
    pub size: u64,
    /// Milliseconds since 1970.
    pub modified: i64,
    /// The file's reference in the MFT.
    pub reference: u64,
}

/// Where a listing stands: which node (0 the root, then the blocks) and
/// where in it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Debug)]
pub struct Cursor {
    pub(crate) node: u64,
    pub(crate) at: usize,
}

/// The entries of a node: bytes from its header on.
pub struct Node {
    data: Vec<u8>,
    first: usize,
    end: usize,
}

/// An entry as it is on the disk.
pub struct Raw<'a> {
    b: &'a [u8],
    pub next: usize,
    flags: u16,
}

impl Node {
    /// `data` from the node header at `header`.
    fn new(data: Vec<u8>, header: usize) -> Result<Node, Error> {
        let first = header.checked_add(le32(&data, header)? as usize).ok_or(Error::Corrupt)?;
        let end = header.checked_add(le32(&data, header + 4)? as usize).ok_or(Error::Corrupt)?;
        if first < header + 16 || end > data.len() || first > end {
            return Err(Error::Corrupt);
        }
        Ok(Node { data, first, end })
    }

    /// The value of an `$INDEX_ROOT`; also the bytes of an index block.
    pub fn root(value: &[u8]) -> Result<(Node, usize), Error> {
        // Indexed by file name, in file name order.
        if le32(value, 0)? != 0x30 || le32(value, 4)? != 1 {
            return Err(Error::Corrupt);
        }
        let block = le32(value, 8)? as usize;
        if !block.is_power_of_two() || !(512..=65536).contains(&block) {
            return Err(Error::Corrupt);
        }
        Ok((Node::new(value.to_vec(), 16)?, block))
    }

    /// An index block, which must say it is the one at `vcn`.
    pub fn block(mut data: Vec<u8>, vcn: u64) -> Result<Node, Error> {
        fix_up(&mut data, b"INDX")?;
        if le64(&data, 16)? != vcn {
            return Err(Error::Corrupt);
        }
        Node::new(data, 24)
    }

    /// The entry at `at` (0: the first).
    pub fn entry(&self, at: usize) -> Result<Raw<'_>, Error> {
        let at = at.max(self.first);
        let b = &self.data[..self.end];
        let len = le16(b, at + 8)? as usize;
        if len < 16 {
            return Err(Error::Corrupt);
        }
        Ok(Raw { b: slice(b, at, len)?, next: at + len, flags: le16(b, at + 12)? })
    }
}

impl Raw<'_> {
    /// The last entry of a node has no name.
    pub fn is_last(&self) -> bool {
        self.flags & LAST != 0
    }

    /// The block with the names before this one.
    pub fn child(&self) -> Result<Option<u64>, Error> {
        if self.flags & HAS_CHILD == 0 {
            return Ok(None);
        }
        le64(self.b, self.b.len().checked_sub(8).ok_or(Error::Corrupt)?).map(Some)
    }

    pub fn reference(&self) -> Result<u64, Error> {
        le64(self.b, 0)
    }

    /// The name's UTF-16 units.
    pub fn units(&self) -> Result<Vec<u16>, Error> {
        let len = *self.b.get(16 + 64).ok_or(Error::Corrupt)? as usize;
        let raw = slice(self.b, 16 + 66, 2 * len)?;
        Ok(raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect())
    }

    /// The entry as a listing shows it; `None` for what it leaves out: the
    /// second, 8.3 name of a file.
    pub fn show(&self) -> Result<Option<Entry>, Error> {
        if self.b.get(16 + 65) == Some(&DOS_ONLY) {
            return Ok(None);
        }
        let reference = self.reference()?;
        let is_dir = le32(self.b, 16 + 56)? & ATTRIBUTE_DIRECTORY != 0;
        Ok(Some(Entry {
            name: shown_name(&self.units()?, reference),
            is_dir,
            size: if is_dir { 0 } else { le64(self.b, 16 + 48)? },
            modified: crate::unix_ms(le64(self.b, 16 + 16)?),
            reference,
        }))
    }
}

/// Marks a name that is not the file's real one.
pub const STAND_IN: &str = "~#";

/// The name as UTF-8. NTFS allows names that are not text, or too long for
/// a directory entry of FoddiOS: they get a stand-in that ends with the
/// file's number, by which it can be opened too.
pub fn shown_name(units: &[u16], reference: u64) -> String {
    if let Ok(name) = String::from_utf16(units)
        && name.len() <= NAME_MAX
        && !name.contains(['/', '\0'])
    {
        return name;
    }
    let tail = format!("{STAND_IN}{:x}", crate::record::segment(reference));
    let mut name = String::new();
    for c in char::decode_utf16(units.iter().copied()) {
        let c = c.ok().filter(|c| !matches!(c, '/' | '\0')).unwrap_or('_');
        if name.len() + c.len_utf8() + tail.len() > NAME_MAX {
            break;
        }
        name.push(c);
    }
    name + &tail
}

/// The order of names in a directory: capitals do not count (by the
/// volume's own table), except between names that differ in nothing else.
pub fn compare(a: &[u16], b: &[u16], upcase: &[u16]) -> (Ordering, bool) {
    let up = |u: &u16| upcase.get(*u as usize).copied().unwrap_or(*u);
    let loose = a.iter().map(up).cmp(b.iter().map(up));
    (loose.then_with(|| a.cmp(b)), loose == Ordering::Equal)
}
