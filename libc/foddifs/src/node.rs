//! Tree nodes: one block each, checked when read. The checksum of a node
//! is kept in the pointer to it, so a node that was never written, was
//! written elsewhere or rotted is found when it is reached.

use crate::sum::crc32c;
use crate::{BLOCK, Error};
use alloc::vec::Vec;

const MAGIC: u32 = 0x4e53_4646; // "FFSN"
const HEADER: usize = 32;
/// Bytes for items in a node.
pub const CAPACITY: usize = BLOCK - HEADER;
/// Largest value of an item: two of them always fit in a node.
pub const MAX_VALUE: usize = 1024;
const KEY: usize = 17;
const LEAF_ITEM: usize = KEY + 2;
const INNER_ITEM: usize = KEY + 20;

/// Items are ordered by inode, then kind, then offset.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Key {
    pub ino: u64,
    pub kind: u8,
    pub off: u64,
}

impl Key {
    pub const fn new(ino: u64, kind: u8, off: u64) -> Key {
        Key { ino, kind, off }
    }

    fn put(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.ino.to_le_bytes());
        out.push(self.kind);
        out.extend_from_slice(&self.off.to_le_bytes());
    }

    fn get(b: &[u8]) -> Key {
        Key { ino: le64(b, 0), kind: b[8], off: le64(b, 9) }
    }
}

/// Where a node is, the transaction that wrote it and its checksum.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Ptr {
    pub block: u64,
    pub gener: u64,
    pub crc: u32,
}

impl Ptr {
    pub fn put(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.block.to_le_bytes());
        out.extend_from_slice(&self.gener.to_le_bytes());
        out.extend_from_slice(&self.crc.to_le_bytes());
    }

    pub fn get(b: &[u8]) -> Ptr {
        Ptr { block: le64(b, 0), gener: le64(b, 8), crc: le32(b, 16) }
    }
}

pub fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

pub fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

pub fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

/// A node in memory. Leaves (level 0) use `items`, the others `kids`:
/// each child with a lower bound of its keys (the first child also holds
/// anything smaller).
#[derive(Clone, Debug, Default)]
pub struct Node {
    pub level: u8,
    pub items: Vec<(Key, Vec<u8>)>,
    pub kids: Vec<(Key, Ptr)>,
}

impl Node {
    pub fn bytes(&self) -> usize {
        self.items.iter().map(|(_, v)| LEAF_ITEM + v.len()).sum::<usize>()
            + self.kids.len() * INNER_ITEM
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty() && self.kids.is_empty()
    }

    /// The child whose subtree holds `key`.
    pub fn child_for(&self, key: &Key) -> usize {
        self.kids.partition_point(|(k, _)| k <= key).saturating_sub(1)
    }

    /// Splits off the upper part of a node that is too full. When the last
    /// item was just added the lower part stays full, so that files written
    /// in order fill their nodes.
    pub fn split(&mut self, appended: bool) -> (Key, Node) {
        let mut upper = Node { level: self.level, ..Node::default() };
        if self.level > 0 {
            let at = if appended { self.kids.len() - 1 } else { self.kids.len() / 2 };
            upper.kids = self.kids.split_off(at);
            return (upper.kids[0].0, upper);
        }
        let at = if appended {
            self.items.len() - 1
        } else {
            let half = self.bytes() / 2;
            let mut sum = 0;
            let at = self.items.iter().position(|(_, v)| {
                sum += LEAF_ITEM + v.len();
                sum > half
            });
            at.unwrap_or(0).clamp(1, self.items.len() - 1)
        };
        upper.items = self.items.split_off(at);
        (upper.items[0].0, upper)
    }

    pub fn encode(&self, block: u64, gener: u64) -> Vec<u8> {
        let mut out = Vec::with_capacity(BLOCK);
        out.extend_from_slice(&MAGIC.to_le_bytes());
        out.push(self.level);
        out.push(0);
        out.extend_from_slice(&((self.items.len() + self.kids.len()) as u16).to_le_bytes());
        out.extend_from_slice(&block.to_le_bytes());
        out.extend_from_slice(&gener.to_le_bytes());
        out.resize(HEADER, 0);
        for (k, v) in &self.items {
            k.put(&mut out);
            out.extend_from_slice(&(v.len() as u16).to_le_bytes());
            out.extend_from_slice(v);
        }
        for (k, p) in &self.kids {
            k.put(&mut out);
            p.put(&mut out);
        }
        debug_assert!(out.len() <= BLOCK);
        out.resize(BLOCK, 0);
        out
    }

    /// The node `ptr` points to, from its block. Nothing in the block is
    /// trusted: it must match the pointer and be well formed.
    pub fn decode(b: &[u8], ptr: &Ptr) -> Result<Node, Error> {
        if b.len() != BLOCK
            || crc32c(b) != ptr.crc
            || le32(b, 0) != MAGIC
            || le64(b, 8) != ptr.block
            || le64(b, 16) != ptr.gener
        {
            return Err(Error::Corrupt);
        }
        let mut node = Node { level: b[4], ..Node::default() };
        let count = le16(b, 6) as usize;
        let mut at = HEADER;
        let mut last: Option<Key> = None;
        for _ in 0..count {
            let head = if node.level == 0 { LEAF_ITEM } else { INNER_ITEM };
            let item = b.get(at..at + head).ok_or(Error::Corrupt)?;
            let key = Key::get(item);
            if last.is_some_and(|l| l >= key) {
                return Err(Error::Corrupt);
            }
            last = Some(key);
            at += head;
            if node.level == 0 {
                let len = le16(item, KEY) as usize;
                let value = b.get(at..at + len).ok_or(Error::Corrupt)?;
                node.items.push((key, value.to_vec()));
                at += len;
            } else {
                node.kids.push((key, Ptr::get(&item[KEY..])));
            }
        }
        if node.level > 0 && node.kids.is_empty() {
            return Err(Error::Corrupt);
        }
        Ok(node)
    }
}
