//! Verifying a repository: that every snapshot can be restored from what
//! the store holds, and optionally that every pack is intact.

use crate::blob::{self, Kind};
use crate::repo::{Repository, name_id, pack_name};
use crate::store::Store;
use crate::tree::Content;
use crate::{Error, Id, hex, sha256};
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckReport {
    pub snapshots: u64,
    pub trees: u64,
    pub packs: u64,
    pub blobs: u64,
    /// Empty when the repository is whole.
    pub problems: Vec<String>,
}

impl<S: Store> Repository<S> {
    /// Checks the structure; with `read_data` also downloads every pack and
    /// opens every blob in it.
    pub fn check(&mut self, read_data: bool) -> Result<CheckReport, Error> {
        let mut rep = CheckReport::default();
        let stored: BTreeSet<Id> =
            self.store.list("data/")?.iter().filter_map(|n| name_id(n)).collect();
        let indexed: BTreeSet<Id> = self.index().values().map(|l| l.pack).collect();
        for p in indexed.difference(&stored) {
            rep.problems.push(format!("pack {} is missing", hex(p)));
        }
        rep.packs = indexed.len() as u64;
        rep.blobs = self.index().len() as u64;

        let mut seen = BTreeSet::new();
        let names = self.store.list("snapshots/")?;
        for name in names {
            let Some(id) = name_id(&name) else { continue };
            rep.snapshots += 1;
            let snap = match self.load_snapshot(&id) {
                Ok(s) => s,
                Err(e) => {
                    rep.problems.push(format!("snapshot {}: {:?}", hex(&id), e));
                    continue;
                }
            };
            let mut todo = Vec::from([snap.tree]);
            while let Some(t) = todo.pop() {
                if !seen.insert(t) {
                    continue;
                }
                rep.trees += 1;
                let tree = match self.load_tree(&t) {
                    Ok(t) => t,
                    Err(e) => {
                        rep.problems.push(format!(
                            "tree {} of snapshot {}: {:?}",
                            hex(&t),
                            hex(&id),
                            e
                        ));
                        continue;
                    }
                };
                for node in tree.nodes {
                    match node.content {
                        Content::Dir(sub) => todo.push(sub),
                        Content::File(chunks) => {
                            for c in chunks {
                                if !self.index().contains_key(&c) {
                                    rep.problems.push(format!(
                                        "chunk {} of {} is missing",
                                        hex(&c),
                                        node.name
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }

        if read_data {
            for pack in indexed.intersection(&stored) {
                let data = self.store.get(&pack_name(pack))?;
                if sha256(&data) != *pack {
                    rep.problems.push(format!("pack {} does not match its name", hex(pack)));
                    continue;
                }
                let header = match self.read_pack_header(&data) {
                    Ok(h) => h,
                    Err(e) => {
                        rep.problems.push(format!("pack {}: {:?}", hex(pack), e));
                        continue;
                    }
                };
                for (kind, id, off, len) in header {
                    let sealed = &data[off as usize..off as usize + len as usize];
                    if !matches!(kind, Kind::Data | Kind::Tree)
                        || blob::open(self.keys(), kind, &id, sealed).is_err()
                    {
                        rep.problems.push(format!(
                            "blob {} in pack {} is damaged",
                            hex(&id),
                            hex(pack)
                        ));
                    }
                }
            }
        }
        Ok(rep)
    }
}
