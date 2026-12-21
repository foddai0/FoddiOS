//! Transactions over the tree of items: the copy-on-write tree, the free
//! space and the journal that makes each transaction happen as a whole.
//!
//! A transaction never writes over anything the last committed state uses:
//! changed nodes and data go to free blocks, and blocks it lets go stay
//! untouched until it is committed. A commit is
//!
//! 1. the new nodes (the data was written before), then a cache flush;
//! 2. one journal record with the new root and the blocks taken and let
//!    go, then a cache flush.
//!
//! The record is whole (its checksum matches) or it does not count, so
//! after a power cut the volume is exactly as one of its commits left it.
//! The bitmap is written in place only now and then, by a checkpoint; what
//! happened since is in the journal and is replayed at mount.

use crate::node::{CAPACITY, Key, MAX_VALUE, Node, Ptr, le32, le64};
use crate::space::{Bitmap, Ranges};
use crate::sum::crc32c;
use crate::{BLOCK, Device, Error};
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

const MAGIC: &[u8; 8] = b"FODDIFS1";
const VERSION: u32 = 1;
const RECORD: &[u8; 8] = b"FFSJRNL1";
const RECORD_HEADER: usize = 128;
const RANGE: usize = 12;
/// A volume has at least this many blocks (4 MiB).
pub const MIN_BLOCKS: u64 = 1024;
/// Clean nodes kept in memory (4 KiB each on the disk).
const CACHE: usize = 1024;
/// A transaction is committed when it holds this many changed nodes...
const MAX_NODES: usize = 256;
/// ...or ranges of blocks (they must fit in one journal record)...
const MAX_RANGES: usize = 3000;
/// ...or this many blocks of new data (64 MiB).
const MAX_DATA: u64 = 16384;
/// The journal is emptied when less than this is left: more than the
/// largest record.
const JOURNAL_LOW: u64 = 32;
pub const LABEL_MAX: usize = 32;

/// What a commit records besides the blocks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct State {
    pub gener: u64,
    pub root: Ptr,
    pub level: u8,
    pub next_ino: u64,
    /// The newest snapshot's transaction: blocks written up to it belong
    /// to a snapshot and are not freed when the live tree drops them.
    pub held: u64,
    /// A snapshot was deleted and its blocks were not all freed yet.
    pub sweep: bool,
}

impl State {
    const SIZE: usize = 8 + 20 + 8 + 8 + 8;

    fn put(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.gener.to_le_bytes());
        self.root.put(out);
        out.extend_from_slice(&[self.level, self.sweep as u8, 0, 0, 0, 0, 0, 0]);
        out.extend_from_slice(&self.next_ino.to_le_bytes());
        out.extend_from_slice(&self.held.to_le_bytes());
    }

    fn get(b: &[u8]) -> State {
        State {
            gener: le64(b, 0),
            root: Ptr::get(&b[8..]),
            level: b[28],
            sweep: b[29] != 0,
            next_ino: le64(b, 36),
            held: le64(b, 44),
        }
    }
}

/// The fixed facts about a volume, and the last checkpoint.
#[derive(Clone, Debug)]
pub struct Super {
    pub id: [u8; 16],
    /// Key of the names' hashes.
    pub hash_key: [u8; 16],
    pub label: Vec<u8>,
    pub blocks: u64,
    pub journal: (u64, u64),
    pub bitmap: (u64, u64),
    /// First block after the bitmap.
    pub first: u64,
    state: State,
}

impl Super {
    pub fn layout(blocks: u64, id: [u8; 16], hash_key: [u8; 16], label: &str) -> Super {
        let journal = (blocks / 128).clamp(64, 2048);
        let bitmap = Bitmap::disk_blocks(blocks);
        let mut end = label.len().min(LABEL_MAX);
        while !label.is_char_boundary(end) {
            end -= 1;
        }
        Super {
            id,
            hash_key,
            label: label.as_bytes()[..end].to_vec(),
            blocks,
            journal: (2, journal),
            bitmap: (2 + journal, bitmap),
            first: 2 + journal + bitmap,
            state: State {
                gener: 1,
                root: Ptr::default(),
                level: 0,
                next_ino: crate::FIRST_INO,
                held: 0,
                sweep: false,
            },
        }
    }

    /// The superblock: everything is in its first sector, which a disk
    /// writes whole.
    fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(BLOCK);
        b.extend_from_slice(MAGIC);
        b.extend_from_slice(&VERSION.to_le_bytes());
        b.extend_from_slice(&(BLOCK as u32).to_le_bytes());
        b.extend_from_slice(&self.id);
        b.extend_from_slice(&self.hash_key);
        for v in
            [self.blocks, self.journal.0, self.journal.1, self.bitmap.0, self.bitmap.1, self.first]
        {
            b.extend_from_slice(&v.to_le_bytes());
        }
        self.state.put(&mut b);
        b.push(self.label.len() as u8);
        b.extend_from_slice(&self.label);
        b.resize(504, 0);
        let crc = crc32c(&b);
        b.extend_from_slice(&crc.to_le_bytes());
        b.resize(BLOCK, 0);
        b
    }

    /// Reads a superblock; `None` when `b` holds none.
    pub fn decode(b: &[u8]) -> Option<Super> {
        if b.len() < 512 || &b[..8] != MAGIC || crc32c(&b[..504]) != le32(b, 504) {
            return None;
        }
        if le32(b, 8) != VERSION || le32(b, 12) != BLOCK as u32 {
            return None;
        }
        let v = |i: usize| le64(b, 48 + i * 8);
        let s = Super {
            id: b[16..32].try_into().unwrap(),
            hash_key: b[32..48].try_into().unwrap(),
            blocks: v(0),
            journal: (v(1), v(2)),
            bitmap: (v(3), v(4)),
            first: v(5),
            state: State::get(&b[96..]),
            label: {
                let at = 96 + State::SIZE;
                let n = (b[at] as usize).min(LABEL_MAX);
                b[at + 1..at + 1 + n].to_vec()
            },
        };
        // The layout follows from the size: anything else is damage.
        let want = Super::layout(s.blocks.max(MIN_BLOCKS), s.id, s.hash_key, "");
        let ok = s.blocks >= MIN_BLOCKS
            && s.blocks <= crate::MAX_BLOCKS
            && (s.journal, s.bitmap, s.first) == (want.journal, want.bitmap, want.first);
        ok.then_some(s)
    }

    pub fn label(&self) -> &str {
        core::str::from_utf8(&self.label).unwrap_or("")
    }
}

pub struct Store<D: Device> {
    pub dev: D,
    pub sb: Super,
    /// The state being changed; `gener` is the open transaction.
    pub now: State,
    committed: State,
    /// Nodes of the open transaction, by block.
    dirty: BTreeMap<u64, Node>,
    cache: BTreeMap<u64, (Ptr, Node)>,
    pub space: Bitmap,
    /// Blocks the open transaction took, and committed ones it let go
    /// (they stay as they are until it is committed).
    fresh: Ranges,
    dropped: Ranges,
    data_written: u64,
    changed: bool,
    /// Next free block of the journal.
    journal_at: u64,
    node_hint: u64,
    data_hint: u64,
    /// Writing failed: what is on the disk is still good, but nothing more
    /// is written.
    pub failed: bool,
    /// Transactions taken from the journal when the volume was opened.
    pub replayed: u64,
}

impl<D: Device> Store<D> {
    /// Makes an empty volume on the device.
    pub fn format(mut dev: D, id: [u8; 16], key: [u8; 16], label: &str) -> Result<D, Error> {
        let blocks = dev.blocks();
        if !(MIN_BLOCKS..=crate::MAX_BLOCKS).contains(&blocks) {
            return Err(Error::Invalid);
        }
        let sb = Super::layout(blocks, id, key, label);
        // Neither the old volume nor half of the new one may be found.
        dev.write(0, &[0; BLOCK])?;
        dev.write(1, &[0; BLOCK])?;
        dev.flush()?;
        let mut space = Bitmap::new(blocks);
        space.set(0, sb.first, true);
        space.all_dirty();
        let root = sb.first;
        let now = sb.state;
        let mut s = Store::with(dev, sb, space);
        s.now = now;
        s.now.root = Ptr { block: root, gener: now.gener, crc: 0 };
        s.space.set(root, 1, true);
        s.dirty.insert(root, Node::default());
        // The first state goes straight to the superblocks.
        s.write_nodes()?;
        s.sb.state = s.now;
        s.write_bitmap()?;
        s.dev.flush()?;
        let b = s.sb.encode();
        s.dev.write(1, &b)?;
        s.dev.write(0, &b)?;
        s.dev.flush()?;
        Ok(s.dev)
    }

    fn with(dev: D, sb: Super, space: Bitmap) -> Store<D> {
        let first = sb.first;
        // File data starts a little further on, so that nodes stay
        // together near the start.
        let data_hint = first + (sb.blocks - first) / 32;
        Store {
            dev,
            now: sb.state,
            committed: sb.state,
            sb,
            dirty: BTreeMap::new(),
            cache: BTreeMap::new(),
            space,
            fresh: Ranges::default(),
            dropped: Ranges::default(),
            data_written: 0,
            changed: false,
            journal_at: 0,
            node_hint: first,
            data_hint,
            failed: false,
            replayed: 0,
        }
    }

    /// Reads the superblocks of a device.
    pub fn probe(dev: &mut D) -> Result<Super, Error> {
        let mut b = vec![0u8; BLOCK];
        let mut found: Option<Super> = None;
        let mut failure = None;
        for i in 0..2 {
            match dev.read(i, &mut b) {
                Ok(()) => {
                    if let Some(s) = Super::decode(&b)
                        && found.as_ref().is_none_or(|f| f.state.gener < s.state.gener)
                    {
                        found = Some(s);
                    }
                }
                Err(e) => failure = Some(e),
            }
        }
        let sb = found.ok_or(failure.unwrap_or(Error::NotFoddiFs))?;
        if sb.blocks > dev.blocks() { Err(Error::Corrupt) } else { Ok(sb) }
    }

    /// Opens the volume: reads the last checkpoint and replays the
    /// journal. The flag tells that the bitmap was damaged and has to be
    /// made again from the trees.
    pub fn open(mut dev: D) -> Result<(Store<D>, bool), Error> {
        let sb = Store::probe(&mut dev)?;
        let mut space = Bitmap::new(sb.blocks);
        let mut damaged = false;
        let mut buf = vec![0u8; 16 * BLOCK];
        let mut i = 0;
        while i < sb.bitmap.1 {
            let n = 16.min(sb.bitmap.1 - i);
            let data = &mut buf[..n as usize * BLOCK];
            dev.read(sb.bitmap.0 + i, data)?;
            for (k, b) in data.chunks_exact(BLOCK).enumerate() {
                damaged |= !space.decode(i as u32 + k as u32, b);
            }
            i += n;
        }
        let mut s = Store::with(dev, sb, space);
        s.replay()?;
        s.now = s.committed;
        s.now.gener += 1;
        Ok((s, damaged))
    }

    fn replay(&mut self) -> Result<(), Error> {
        let (start, len) = self.sb.journal;
        let mut block = vec![0u8; BLOCK];
        while self.journal_at < len {
            self.dev.read(start + self.journal_at, &mut block)?;
            let (sets, clears) = (le32(&block, 88) as u64, le32(&block, 92) as u64);
            let bytes = RECORD_HEADER as u64 + (sets + clears) * RANGE as u64;
            let count = bytes.div_ceil(BLOCK as u64);
            if &block[..8] != RECORD
                || block[8..24] != self.sb.id
                || le64(&block, 32) != self.committed.gener + 1
                || count > len - self.journal_at
            {
                break;
            }
            let mut record = vec![0u8; count as usize * BLOCK];
            self.dev.read(start + self.journal_at, &mut record)?;
            let crc = le32(&record, 24);
            record[24..28].fill(0);
            if crc32c(&record) != crc {
                break;
            }
            for (i, r) in record[RECORD_HEADER..bytes as usize].chunks_exact(RANGE).enumerate() {
                let (at, n) = (le64(r, 0), le32(r, 8) as u64);
                if at < self.sb.first || at.checked_add(n).is_none_or(|e| e > self.sb.blocks) {
                    return Err(Error::Corrupt);
                }
                self.space.set(at, n, (i as u64) < sets);
            }
            self.committed = State::get(&record[32..]);
            self.journal_at += count;
            self.replayed += 1;
        }
        Ok(())
    }

    /// Tests: look for free blocks from the start again, so that those just
    /// let go would be the first taken.
    #[cfg(test)]
    pub fn rewind(&mut self) {
        (self.node_hint, self.data_hint) = (self.sb.first, self.sb.first);
    }

    /// The state of the last commit.
    pub fn committed(&self) -> State {
        self.committed
    }

    pub fn is_changed(&self) -> bool {
        self.changed
    }

    /// Marks the state as changed, so the next commit writes it.
    pub fn touch(&mut self) {
        self.changed = true;
    }

    /// Whether the open transaction has grown enough to be committed.
    pub fn is_full(&self) -> bool {
        self.dirty.len() >= MAX_NODES
            || self.fresh.count() + self.dropped.count() >= MAX_RANGES
            || self.data_written >= MAX_DATA
    }

    /// Blocks free now, and those that will be after the next commit.
    pub fn free_blocks(&self) -> (u64, u64) {
        (self.space.free(), self.space.free() + self.dropped.blocks())
    }

    // Blocks.

    fn take(&mut self, start: u64, len: u64) {
        self.space.set(start, len, true);
        self.fresh.add(start, len);
        self.changed = true;
    }

    fn take_node(&mut self) -> Result<u64, Error> {
        let (b, _) = self.space.find(self.node_hint, 1).ok_or(Error::NoSpace)?;
        self.node_hint = b + 1;
        self.take(b, 1);
        self.cache.remove(&b);
        Ok(b)
    }

    /// A run of at most `want` blocks for file data.
    pub fn take_data(&mut self, want: u64) -> Result<(u64, u64), Error> {
        let (s, n) = self.space.find(self.data_hint, want).ok_or(Error::NoSpace)?;
        self.data_hint = s + n;
        self.take(s, n);
        self.data_written += n;
        for b in s..s + n {
            self.cache.remove(&b);
        }
        Ok((s, n))
    }

    /// The live tree no longer uses these blocks, written by transaction
    /// `gener`.
    pub fn release(&mut self, start: u64, len: u64, gener: u64) {
        self.changed = true;
        if gener == self.now.gener {
            // Never committed: free at once.
            self.space.set(start, len, false);
            self.fresh.cut(start, len);
        } else if gener > self.now.held {
            self.dropped.add(start, len);
        }
    }

    /// Frees blocks of deleted snapshots at the next commit.
    pub fn release_swept(&mut self, start: u64, len: u64) {
        self.changed = true;
        self.dropped.add(start, len);
    }

    // Transactions.

    /// Drops the open transaction: back to the last commit.
    pub fn abort(&mut self) {
        let fresh: Vec<(u64, u64)> = self.fresh.iter().collect();
        for (s, n) in fresh {
            self.space.set(s, n, false);
        }
        self.reset();
        let gener = self.now.gener;
        self.now = State { gener, ..self.committed };
    }

    fn reset(&mut self) {
        self.fresh.clear();
        self.dropped.clear();
        self.dirty.clear();
        self.data_written = 0;
        self.changed = false;
    }

    pub fn commit(&mut self) -> Result<(), Error> {
        if self.failed {
            return Err(Error::ReadOnly);
        }
        if !self.changed {
            return Ok(());
        }
        let r = self.commit_inner();
        if r.is_err() {
            // Whether the record reached the disk is not known, so nothing
            // may be written after it.
            self.failed = true;
        }
        r
    }

    fn commit_inner(&mut self) -> Result<(), Error> {
        self.write_nodes()?;
        self.dev.flush()?;
        let mut record = Vec::with_capacity(BLOCK);
        record.extend_from_slice(RECORD);
        record.extend_from_slice(&self.sb.id);
        record.resize(32, 0);
        self.now.put(&mut record);
        debug_assert!(record.len() <= 88);
        record.resize(88, 0);
        // Lengths are 32 bits: longer ranges are cut.
        let pieces = |r: &Ranges| {
            let mut out = Vec::new();
            for (mut s, mut n) in r.iter() {
                while n > 0 {
                    let k = n.min(1 << 31);
                    out.push((s, k as u32));
                    s += k;
                    n -= k;
                }
            }
            out
        };
        let (sets, clears) = (pieces(&self.fresh), pieces(&self.dropped));
        record.extend_from_slice(&(sets.len() as u32).to_le_bytes());
        record.extend_from_slice(&(clears.len() as u32).to_le_bytes());
        record.resize(RECORD_HEADER, 0);
        for (s, n) in sets.iter().chain(&clears) {
            record.extend_from_slice(&s.to_le_bytes());
            record.extend_from_slice(&n.to_le_bytes());
        }
        record.resize(record.len().next_multiple_of(BLOCK), 0);
        let crc = crc32c(&record);
        record[24..28].copy_from_slice(&crc.to_le_bytes());
        let count = (record.len() / BLOCK) as u64;
        if count > self.sb.journal.1 - self.journal_at {
            return Err(Error::NoSpace);
        }
        self.dev.write(self.sb.journal.0 + self.journal_at, &record)?;
        self.dev.flush()?;
        // Committed.
        self.journal_at += count;
        self.committed = self.now;
        let dropped: Vec<(u64, u64)> = self.dropped.iter().collect();
        for (s, n) in dropped {
            self.space.set(s, n, false);
            // Nodes among them are gone.
            let gone: Vec<u64> = self.cache.range(s..s + n).map(|(&b, _)| b).collect();
            for b in gone {
                self.cache.remove(&b);
            }
        }
        self.reset();
        self.now.gener += 1;
        if self.sb.journal.1 - self.journal_at < JOURNAL_LOW {
            self.checkpoint()?;
        }
        Ok(())
    }

    /// Writes the bitmap and the state in place, so that the journal can
    /// start again. Only between transactions.
    pub fn checkpoint(&mut self) -> Result<(), Error> {
        debug_assert!(!self.changed);
        if self.committed.gener == self.sb.state.gener {
            return Ok(());
        }
        self.write_bitmap()?;
        self.dev.flush()?;
        self.sb.state = self.committed;
        // The two copies take turns, so one is always whole.
        let b = self.sb.encode();
        self.dev.write(self.committed.gener % 2, &b)?;
        self.dev.flush()?;
        self.journal_at = 0;
        Ok(())
    }

    fn write_bitmap(&mut self) -> Result<(), Error> {
        for i in self.space.dirty() {
            let b = self.space.encode(i);
            self.dev.write(self.sb.bitmap.0 + i as u64, &b)?;
        }
        self.space.written();
        Ok(())
    }

    fn write_nodes(&mut self) -> Result<(), Error> {
        let mut out = BTreeMap::new();
        let mut root = self.now.root;
        self.seal(&mut root, &mut out)?;
        self.now.root = root;
        debug_assert!(self.dirty.is_empty(), "nodes nobody points to");
        // Neighbours go in one request.
        let mut run: (u64, Vec<u8>) = (0, Vec::new());
        for (block, data) in out {
            let next = run.0 + (run.1.len() / BLOCK) as u64;
            if !run.1.is_empty() && (next != block || run.1.len() >= 16 * BLOCK) {
                self.dev.write(run.0, &run.1)?;
                run.1.clear();
            }
            if run.1.is_empty() {
                run.0 = block;
            }
            run.1.extend_from_slice(&data);
        }
        if !run.1.is_empty() {
            self.dev.write(run.0, &run.1)?;
        }
        Ok(())
    }

    /// Encodes the changed nodes below `ptr`, children first, so that each
    /// pointer gets the checksum of what it points to.
    fn seal(&mut self, ptr: &mut Ptr, out: &mut BTreeMap<u64, Vec<u8>>) -> Result<(), Error> {
        let Some(mut node) = self.dirty.remove(&ptr.block) else { return Ok(()) };
        for (_, kid) in node.kids.iter_mut() {
            if kid.gener == ptr.gener {
                self.seal(kid, out)?;
            }
        }
        let data = node.encode(ptr.block, ptr.gener);
        ptr.crc = crc32c(&data);
        out.insert(ptr.block, data);
        self.cache.insert(ptr.block, (*ptr, node));
        Ok(())
    }

    // The tree.

    /// Lets go of nodes that were only read. Between operations.
    pub fn trim_cache(&mut self) {
        while self.cache.len() > CACHE {
            // Any victim will do; low blocks are mostly older nodes.
            self.cache.pop_first();
        }
    }

    /// The node at `ptr`, `level` levels above the leaves.
    pub fn node(&mut self, ptr: Ptr, level: u8) -> Result<&Node, Error> {
        if self.dirty.contains_key(&ptr.block) {
            let node = &self.dirty[&ptr.block];
            return if node.level != level { Err(Error::Corrupt) } else { Ok(node) };
        }
        if self.cache.get(&ptr.block).is_none_or(|(p, _)| *p != ptr) {
            if ptr.block < self.sb.first || ptr.block >= self.sb.blocks {
                return Err(Error::Corrupt);
            }
            let mut b = vec![0u8; BLOCK];
            self.dev.read(ptr.block, &mut b)?;
            let node = Node::decode(&b, &ptr)?;
            self.cache.insert(ptr.block, (ptr, node));
        }
        let node = &self.cache[&ptr.block].1;
        if node.level != level { Err(Error::Corrupt) } else { Ok(node) }
    }

    pub fn live(&self) -> (Ptr, u8) {
        (self.now.root, self.now.level)
    }

    pub fn get(&mut self, tree: (Ptr, u8), key: &Key) -> Result<Option<Vec<u8>>, Error> {
        let (mut ptr, mut level) = tree;
        loop {
            let node = self.node(ptr, level)?;
            if level == 0 {
                let at = node.items.binary_search_by(|(k, _)| k.cmp(key));
                return Ok(at.ok().map(|i| node.items[i].1.clone()));
            }
            ptr = node.kids[node.child_for(key)].1;
            level -= 1;
        }
    }

    /// The first item at or after `key`.
    pub fn next(&mut self, t: (Ptr, u8), key: &Key) -> Result<Option<(Key, Vec<u8>)>, Error> {
        let node = self.node(t.0, t.1)?;
        if t.1 == 0 {
            let at = node.items.partition_point(|(k, _)| k < key);
            return Ok(node.items.get(at).cloned());
        }
        let mut i = node.child_for(key);
        loop {
            let Some(&(_, kid)) = self.node(t.0, t.1)?.kids.get(i) else { return Ok(None) };
            if let Some(found) = self.next((kid, t.1 - 1), key)? {
                return Ok(Some(found));
            }
            i += 1;
        }
    }

    /// The last item at or before `key`.
    pub fn prev(&mut self, t: (Ptr, u8), key: &Key) -> Result<Option<(Key, Vec<u8>)>, Error> {
        let node = self.node(t.0, t.1)?;
        if t.1 == 0 {
            let at = node.items.partition_point(|(k, _)| k <= key);
            return Ok(at.checked_sub(1).map(|i| node.items[i].clone()));
        }
        let mut i = node.child_for(key);
        loop {
            let kid = self.node(t.0, t.1)?.kids[i].1;
            if let Some(found) = self.prev((kid, t.1 - 1), key)? {
                return Ok(Some(found));
            }
            if i == 0 {
                return Ok(None);
            }
            i -= 1;
        }
    }

    /// Takes the node at `ptr` out to change it: the open transaction's
    /// own copy, made now if need be. It goes back with [`Store::put_back`].
    fn own(&mut self, ptr: Ptr, level: u8) -> Result<(Ptr, Node), Error> {
        if let Some(n) = self.dirty.remove(&ptr.block) {
            return Ok((ptr, n));
        }
        let node = self.node(ptr, level)?.clone();
        let block = self.take_node()?;
        self.release(ptr.block, 1, ptr.gener);
        Ok((Ptr { block, gener: self.now.gener, crc: 0 }, node))
    }

    fn put_back(&mut self, ptr: Ptr, node: Node) {
        self.dirty.insert(ptr.block, node);
    }

    fn new_node(&mut self, node: Node) -> Result<Ptr, Error> {
        let ptr = Ptr { block: self.take_node()?, gener: self.now.gener, crc: 0 };
        self.dirty.insert(ptr.block, node);
        Ok(ptr)
    }

    /// Adds or replaces an item of the live tree.
    pub fn put(&mut self, key: Key, value: Vec<u8>) -> Result<(), Error> {
        if value.len() > MAX_VALUE {
            return Err(Error::TooBig);
        }
        let (root, level) = self.live();
        let (ptr, split) = self.put_at(root, level, key, value)?;
        self.now.root = ptr;
        if let Some((k, right)) = split {
            let kids = vec![(Key::new(0, 0, 0), ptr), (k, right)];
            self.now.level += 1;
            self.now.root =
                self.new_node(Node { level: self.now.level, kids, ..Node::default() })?;
        }
        Ok(())
    }

    #[allow(clippy::type_complexity)]
    fn put_at(
        &mut self,
        ptr: Ptr,
        level: u8,
        key: Key,
        value: Vec<u8>,
    ) -> Result<(Ptr, Option<(Key, Ptr)>), Error> {
        let (ptr, mut node) = self.own(ptr, level)?;
        let mut appended = false;
        if level == 0 {
            match node.items.binary_search_by(|(k, _)| k.cmp(&key)) {
                Ok(i) => node.items[i].1 = value,
                Err(i) => {
                    appended = i == node.items.len();
                    node.items.insert(i, (key, value));
                }
            }
        } else {
            let i = node.child_for(&key);
            if key < node.kids[0].0 {
                node.kids[0].0 = key;
            }
            let (kid, split) = self.put_at(node.kids[i].1, level - 1, key, value)?;
            node.kids[i].1 = kid;
            if let Some(new) = split {
                appended = i + 1 == node.kids.len();
                node.kids.insert(i + 1, new);
            }
        }
        let split = if node.bytes() > CAPACITY {
            let (k, upper) = node.split(appended);
            Some((k, self.new_node(upper)?))
        } else {
            None
        };
        self.put_back(ptr, node);
        Ok((ptr, split))
    }

    /// Removes an item of the live tree; false if there was none.
    pub fn delete(&mut self, key: &Key) -> Result<bool, Error> {
        if self.get(self.live(), key)?.is_none() {
            return Ok(false);
        }
        let (root, level) = self.live();
        match self.delete_at(root, level, key)? {
            Some(p) => self.now.root = p,
            None => {
                self.now.level = 0;
                self.now.root = self.new_node(Node::default())?;
            }
        }
        // A root with one child is not needed.
        while self.now.level > 0 {
            let (root, level) = self.live();
            let node = self.node(root, level)?;
            if node.kids.len() > 1 {
                break;
            }
            let kid = node.kids[0].1;
            self.dirty.remove(&root.block);
            self.release(root.block, 1, root.gener);
            self.now.root = kid;
            self.now.level -= 1;
        }
        Ok(true)
    }

    /// Removes `key` below `ptr`; `None` when nothing is left there.
    fn delete_at(&mut self, ptr: Ptr, level: u8, key: &Key) -> Result<Option<Ptr>, Error> {
        let (ptr, mut node) = self.own(ptr, level)?;
        if level == 0 {
            node.items.retain(|(k, _)| k != key);
        } else {
            let i = node.child_for(key);
            match self.delete_at(node.kids[i].1, level - 1, key)? {
                Some(kid) => {
                    node.kids[i].1 = kid;
                    self.join(&mut node, i, level - 1)?;
                }
                None => {
                    node.kids.remove(i);
                }
            }
        }
        if node.is_empty() {
            self.release(ptr.block, 1, ptr.gener);
            return Ok(None);
        }
        self.put_back(ptr, node);
        Ok(Some(ptr))
    }

    /// Joins child `i` with a neighbour when it got small and both fit in
    /// one node.
    fn join(&mut self, node: &mut Node, i: usize, level: u8) -> Result<(), Error> {
        let size = self.node(node.kids[i].1, level)?.bytes();
        if size > CAPACITY / 4 || node.kids.len() < 2 {
            return Ok(());
        }
        let left = if i > 0 { i - 1 } else { i };
        let (a, b) = (node.kids[left].1, node.kids[left + 1].1);
        let other = if i > 0 { a } else { b };
        // A neighbour that cannot be read is left alone.
        let Ok(o) = self.node(other, level) else { return Ok(()) };
        if o.bytes() + size > CAPACITY * 3 / 4 {
            return Ok(());
        }
        let mut upper = self.node(b, level)?.clone();
        let bound = node.kids[left + 1].0;
        let (ptr, mut lower) = self.own(a, level)?;
        if let Some(first) = upper.kids.first_mut() {
            // Its first child also held keys below its own bound.
            first.0 = bound;
        }
        lower.items.append(&mut upper.items);
        lower.kids.append(&mut upper.kids);
        self.put_back(ptr, lower);
        self.dirty.remove(&b.block);
        self.release(b.block, 1, b.gener);
        node.kids[left].1 = ptr;
        node.kids.remove(left + 1);
        Ok(())
    }
}
