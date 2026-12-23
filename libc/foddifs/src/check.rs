//! Walking everything: finding the blocks in use, and checking a volume.

use crate::node::{Key, Ptr};
use crate::space::Bitmap;
use crate::sum::crc32c;
use crate::volume::{
    DIRENT, EXTENT, Extent, INODE, Inode, ORPHAN, ORPHAN_INO, SNAP_INO, SNAPSHOT, Snapshot, Volume,
    names_decode,
};
use crate::{BLOCK, Device, Error, ROOT_INO};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Problems listed in a report at most.
const MAX_PROBLEMS: usize = 100;

/// What [`Volume::check`] found.
#[derive(Default, Debug)]
pub struct Report {
    /// Files and directories of the live tree.
    pub files: u64,
    pub directories: u64,
    pub snapshots: u64,
    /// Blocks in use (structures, nodes and data, snapshots included).
    pub blocks: u64,
    /// Blocks marked used that nothing uses: lost space, not damage.
    pub leaked: u64,
    /// What is wrong, in plain words; empty for a sound volume.
    pub problems: Vec<String>,
}

impl Report {
    fn problem(&mut self, text: String) {
        if self.problems.len() < MAX_PROBLEMS {
            self.problems.push(text);
        }
    }
}

/// What the check knows about an inode.
#[derive(Default)]
struct Seen {
    inode: Option<Inode>,
    /// Names that lead to it, and the directory of the last one.
    names: u64,
    dir: u64,
    entries: u64,
    data_end: u64,
    orphan: bool,
}

impl<D: Device> Volume<D> {
    /// The roots of the live tree and of every snapshot.
    fn roots(&self) -> Vec<(Ptr, u8)> {
        let mut r = vec![self.store.live()];
        r.extend(self.snapshots.iter().map(|s| s.root));
        r
    }

    /// The blocks in use, found by walking every tree.
    pub(crate) fn mark(&mut self) -> Result<Bitmap, Error> {
        let mut marks = Bitmap::new(self.store.sb.blocks);
        marks.set(0, self.store.sb.first, true);
        for root in self.roots() {
            self.mark_tree(root, &mut marks)?;
        }
        Ok(marks)
    }

    fn mark_tree(&mut self, (ptr, level): (Ptr, u8), marks: &mut Bitmap) -> Result<(), Error> {
        if ptr.block >= self.store.sb.blocks {
            return Err(Error::Corrupt);
        }
        if marks.used(ptr.block) {
            // Shared with a tree walked before, and so all below it.
            return Ok(());
        }
        marks.set(ptr.block, 1, true);
        self.store.trim_cache();
        let node = self.store.node(ptr, level)?;
        let kids: Vec<Ptr> = node.kids.iter().map(|k| k.1).collect();
        let mut runs = Vec::new();
        for (_, v) in node.items.iter().filter(|(k, _)| k.kind == EXTENT) {
            let e = Extent::decode(v)?;
            runs.push((e.block, e.len()));
        }
        for (s, n) in runs {
            if s.checked_add(n).is_none_or(|e| e > self.store.sb.blocks) {
                return Err(Error::Corrupt);
            }
            marks.set(s, n, true);
        }
        for kid in kids {
            self.mark_tree((kid, level - 1), marks)?;
        }
        Ok(())
    }

    /// Checks the whole volume, with the contents of files if `data` is
    /// set. Changes nothing but commits what is open.
    pub fn check(&mut self, data: bool) -> Result<Report, Error> {
        self.store.commit()?;
        let mut report = Report { snapshots: self.snapshots.len() as u64, ..Report::default() };
        let mut all = Bitmap::new(self.store.sb.blocks);
        all.set(0, self.store.sb.first, true);
        for (i, root) in self.roots().into_iter().enumerate() {
            // Within one tree every block has one user.
            let mut own = Bitmap::new(self.store.sb.blocks);
            own.set(0, self.store.sb.first, true);
            let mut seen = BTreeMap::new();
            let mut last = None;
            self.check_node(root, &mut own, &mut seen, &mut last, data, &mut report);
            for (s, n) in own.used_but_not(&all, usize::MAX) {
                all.set(s, n, true);
            }
            self.check_inodes(&seen, i == 0, &mut report);
        }
        for (s, n) in all.used_but_not(&self.store.space, usize::MAX) {
            report.problem(format!("{n} blocks from {s} are in use but marked free"));
        }
        let leaks = self.store.space.used_but_not(&all, usize::MAX);
        report.leaked = leaks.iter().map(|r| r.1).sum();
        report.blocks = self.store.sb.blocks - all.free();
        Ok(report)
    }

    fn check_node(
        &mut self,
        (ptr, level): (Ptr, u8),
        own: &mut Bitmap,
        seen: &mut BTreeMap<u64, Seen>,
        last: &mut Option<Key>,
        data: bool,
        report: &mut Report,
    ) {
        self.store.trim_cache();
        let node = match self.store.node(ptr, level) {
            Ok(n) => n.clone(),
            Err(e) => {
                report.problem(format!("node {}: {e:?}", ptr.block));
                return;
            }
        };
        if own.used(ptr.block) {
            report.problem(format!("node {} is used twice", ptr.block));
            return;
        }
        own.set(ptr.block, 1, true);
        for (i, &(bound, kid)) in node.kids.iter().enumerate() {
            if i > 0 && last.is_some_and(|l| l >= bound) {
                report.problem(format!("node {}: child {i} out of order", ptr.block));
            }
            if kid.gener > ptr.gener {
                report.problem(format!("node {}: child {i} is newer", ptr.block));
            }
            self.check_node((kid, level - 1), own, seen, last, data, report);
        }
        for (key, value) in &node.items {
            if last.is_some_and(|l| l >= *key) {
                report.problem(format!("node {}: {key:?} out of order", ptr.block));
            }
            *last = Some(*key);
            if self.check_item(key, value, own, seen, data, report).is_err() {
                report.problem(format!("node {}: {key:?} is damaged", ptr.block));
            }
        }
    }

    fn check_item(
        &mut self,
        key: &Key,
        value: &[u8],
        own: &mut Bitmap,
        seen: &mut BTreeMap<u64, Seen>,
        data: bool,
        report: &mut Report,
    ) -> Result<(), Error> {
        match key.kind {
            INODE => seen.entry(key.ino).or_default().inode = Some(Inode::decode(value)?),
            DIRENT => {
                let names = names_decode(value)?;
                seen.entry(key.ino).or_default().entries += names.len() as u64;
                for (ino, name) in names {
                    if self.hash(&name) != key.off {
                        report
                            .problem(format!("a name of inode {ino} is filed under another name"));
                    }
                    let s = seen.entry(ino).or_default();
                    s.names += 1;
                    s.dir = key.ino;
                }
            }
            EXTENT => {
                let e = Extent::decode(value)?;
                let ino = key.ino;
                let s = seen.entry(ino).or_default();
                if s.data_end > key.off {
                    report.problem(format!("inode {ino}: data overlaps at block {}", key.off));
                }
                s.data_end = key.off + e.len();
                if e.block.checked_add(e.len()).is_none_or(|x| x > self.store.sb.blocks) {
                    return Err(Error::Corrupt);
                }
                if (e.block..e.block + e.len()).any(|b| own.used(b)) {
                    report.problem(format!("inode {ino}: block {} is used twice", e.block));
                }
                own.set(e.block, e.len(), true);
                if data {
                    let mut b = vec![0u8; e.sums.len() * BLOCK];
                    self.store.dev.read(e.block, &mut b)?;
                    if b.chunks_exact(BLOCK).zip(&e.sums).any(|(b, &s)| crc32c(b) != s) {
                        report.problem(format!("inode {ino}: damaged data near {}", key.off));
                    }
                }
            }
            SNAPSHOT if key.ino == SNAP_INO => drop(Snapshot::decode(key.off, value)?),
            ORPHAN if key.ino == ORPHAN_INO => seen.entry(key.off).or_default().orphan = true,
            _ => return Err(Error::Corrupt),
        }
        Ok(())
    }

    fn check_inodes(&mut self, seen: &BTreeMap<u64, Seen>, live: bool, report: &mut Report) {
        for (&ino, s) in seen {
            let Some(inode) = &s.inode else {
                report.problem(format!("inode {ino} is missing"));
                continue;
            };
            let names = if ino == ROOT_INO || s.orphan { 0 } else { 1 };
            if s.names != names {
                report.problem(format!("inode {ino} has {} names", s.names));
            }
            if inode.is_dir() {
                if s.entries != inode.size && !s.orphan {
                    report.problem(format!("directory {ino}: wrong number of entries"));
                }
                if ino != ROOT_INO && !s.orphan && inode.parent != s.dir {
                    report.problem(format!("directory {ino}: wrong parent"));
                }
            } else if s.data_end > inode.size.div_ceil(BLOCK as u64) || s.entries > 0 {
                report.problem(format!("file {ino}: data past its end"));
            }
            if live {
                *(if inode.is_dir() { &mut report.directories } else { &mut report.files }) += 1;
            }
        }
        if !seen.contains_key(&ROOT_INO) {
            report.problem("no root directory".into());
        }
    }
}
