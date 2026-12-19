//! Forgetting old snapshots and freeing the space only they used.
//!
//! The order keeps the repository whole if a run stops half way: forget
//! snapshots, write the new packs and the new index, and only then delete
//! the old indexes and packs.

use crate::blob::Kind;
use crate::repo::{Location, PackBlobs, Repository, name_id, pack_name};
use crate::retention::{Policy, select};
use crate::store::Store;
use crate::tree::Content;
use crate::{Error, Id, Rng, hex};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::vec::Vec;

/// A pack with less than this share of used bytes (in percent) is rewritten.
const REWRITE_BELOW: u64 = 70;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PruneStats {
    pub snapshots_removed: u64,
    pub packs_removed: u64,
    pub packs_rewritten: u64,
    /// Bytes of packs deleted, minus the bytes copied into new packs.
    pub bytes_freed: u64,
}

impl<S: Store> Repository<S> {
    /// The ids of every blob that the given snapshots' trees reach.
    pub fn used_blobs(&mut self, roots: &[Id]) -> Result<BTreeSet<Id>, Error> {
        let mut used = BTreeSet::new();
        let mut todo: Vec<Id> = roots.to_vec();
        while let Some(t) = todo.pop() {
            if !used.insert(t) {
                continue;
            }
            for node in self.load_tree(&t)?.nodes {
                match node.content {
                    Content::Dir(sub) => todo.push(sub),
                    Content::File(chunks) => used.extend(chunks),
                }
            }
        }
        Ok(used)
    }

    /// Applies `policy`, then removes what no kept snapshot uses.
    pub fn prune(&mut self, policy: &Policy, rng: &mut dyn Rng) -> Result<PruneStats, Error> {
        self.flush(rng)?;
        let mut stats = PruneStats::default();
        let snaps = self.snapshots()?;
        let times: Vec<u64> = snaps.iter().map(|(_, s)| s.time).collect();
        let keep = select(&times, policy);
        let mut roots = Vec::new();
        for ((id, snap), k) in snaps.iter().zip(keep) {
            if k {
                roots.push(snap.tree);
            } else {
                self.store.delete(&format!("snapshots/{}", hex(id)))?;
                stats.snapshots_removed += 1;
            }
        }
        let used = self.used_blobs(&roots)?;

        // Blobs per pack, from the index.
        let mut packs: BTreeMap<Id, Vec<(Id, Location)>> = BTreeMap::new();
        for (id, loc) in self.index() {
            packs.entry(loc.pack).or_default().push((*id, *loc));
        }
        let mut drop_packs = Vec::new();
        for (pack, blobs) in &packs {
            let total: u64 = blobs.iter().map(|(_, l)| l.len as u64).sum();
            let live: u64 =
                blobs.iter().filter(|(id, _)| used.contains(id)).map(|(_, l)| l.len as u64).sum();
            if live == 0 {
                drop_packs.push(*pack);
                stats.packs_removed += 1;
                stats.bytes_freed += total;
            } else if live * 100 < total * REWRITE_BELOW {
                let data = self.store.get(&pack_name(pack))?;
                for (id, loc) in blobs.iter().filter(|(id, _)| used.contains(id)) {
                    let sealed = data
                        .get(loc.offset as usize..loc.offset as usize + loc.len as usize)
                        .ok_or(Error::Corrupt("blob outside its pack"))?;
                    self.forget(id);
                    self.add_sealed(loc.kind, *id, sealed, rng)?;
                }
                drop_packs.push(*pack);
                stats.packs_rewritten += 1;
                stats.bytes_freed += total - live;
            }
        }
        // Unused blobs in packs that stay are forgotten too.
        let unused: Vec<Id> =
            self.index().keys().filter(|id| !used.contains(*id)).copied().collect();
        for id in &unused {
            self.forget(id);
        }
        for p in &drop_packs {
            self.forget_pack(p);
        }
        self.flush(rng)?;

        // One index for everything that is left, then the old ones go.
        let old_indexes = self.store.list("index/")?;
        let mut by_pack: BTreeMap<Id, Vec<(Id, Location)>> = BTreeMap::new();
        for (id, loc) in self.index() {
            if matches!(loc.kind, Kind::Data | Kind::Tree) {
                by_pack.entry(loc.pack).or_default().push((*id, *loc));
            }
        }
        let all: Vec<PackBlobs> = by_pack.into_iter().collect();
        let new_name = self.write_index(&all, rng)?;
        for name in old_indexes {
            if name != new_name {
                self.store.delete(&name)?;
            }
        }
        // Packs that no index names (dropped ones, and leftovers of runs
        // that stopped before writing their index).
        let live: BTreeSet<Id> = self.index().values().map(|l| l.pack).collect();
        for name in self.store.list("data/")? {
            match name_id(&name) {
                Some(id) if live.contains(&id) => {}
                _ => self.store.delete(&name)?,
            }
        }
        Ok(stats)
    }
}
