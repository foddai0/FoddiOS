//! Maintenance (ADR-0048): fragmentation analysis and defragmentation.
//!
//! Both walk the directory tree from the root. A file is fragmented when
//! its clusters are not one run (each cluster followed by the next one).
//! Defragmenting a file copies its clusters into a free run that is big
//! enough, links the run into a chain, points the directory entry at it,
//! and only then frees the old chain: a crash in between leaves at worst
//! clusters that belong to no file (which `fsck.fat` reclaims), never a
//! damaged file. Directories are not moved. An encrypted file is encrypted
//! anew on the way, since the cipher depends on the sector; before the
//! sign-in it stays where it is.

use crate::cluster_buf;
use crate::dir::{self, Node, Slot};
use crate::volume::Volume;
use alloc::vec::Vec;
use libfoddi::fs::Fragmentation;
use libfoddi::syscall::EIO;

/// Directories waiting to be walked, at most.
const MAX_PENDING: usize = 512;
/// Entries read from a directory before they are looked at.
const BATCH: usize = 32;

/// One file met in the walk.
#[derive(Clone, Copy)]
pub struct File {
    pub first: u32,
    pub entry: Slot,
    pub encrypted: bool,
}

/// The run structure of a file's chain: (clusters, runs). `EIO` for a
/// broken chain.
pub fn runs(vol: &mut Volume, first: u32) -> Result<(u32, u32), i64> {
    let mut clusters = 0u32;
    let mut runs = 0u32;
    let mut prev: Option<u32> = None;
    let mut c = Some(first);
    while let Some(cur) = c {
        if !vol.valid(cur) || clusters > vol.cluster_count {
            return Err(EIO);
        }
        if prev != Some(cur.wrapping_sub(1)) {
            runs += 1;
        }
        clusters += 1;
        prev = Some(cur);
        c = vol.next(cur)?;
    }
    Ok((clusters, runs))
}

/// Calls `visit` for every file with data in the volume. `visit` returns
/// false to stop the walk.
pub fn walk(vol: &mut Volume, mut visit: impl FnMut(&mut Volume, File) -> bool) -> Result<(), i64> {
    let mut pending = [0u32; MAX_PENDING];
    let mut count = 1;
    pending[0] = vol.root_cluster;
    while count > 0 {
        count -= 1;
        let dir = pending[count];
        let mut skip = 0usize;
        loop {
            let mut batch = [None::<Node>; BATCH];
            let mut got = 0;
            let mut index = 0usize;
            dir::scan_dir(vol, dir, |f| {
                if index >= skip && got < BATCH {
                    batch[got] = Some(f.node);
                    got += 1;
                }
                index += 1;
                got == BATCH
            })?;
            for node in batch.iter().flatten() {
                if node.is_dir {
                    if vol.valid(node.cluster) && count < MAX_PENDING {
                        pending[count] = node.cluster;
                        count += 1;
                    }
                } else if node.cluster != 0 && node.size > 0 {
                    let Some(entry) = node.entry else { continue };
                    if !visit(vol, File { first: node.cluster, entry, encrypted: node.encrypted }) {
                        return Ok(());
                    }
                }
            }
            if got < BATCH {
                break;
            }
            skip += BATCH;
        }
    }
    Ok(())
}

/// Calls `visit` for every file, also empty ones, of the directory at
/// `first` and all below it, until it returns false.
pub fn each_file(
    vol: &mut Volume,
    first: u32,
    visit: &mut dyn FnMut(&Node) -> bool,
) -> Result<(), i64> {
    let mut pending = Vec::new();
    pending.push(first);
    let mut seen = 0;
    while let Some(dir) = pending.pop() {
        seen += 1;
        if seen > vol.cluster_count {
            return Err(EIO); // a loop
        }
        let stopped = dir::scan_dir(vol, dir, |f| {
            if f.node.is_dir {
                if f.node.cluster != 0 {
                    pending.push(f.node.cluster);
                }
                return false;
            }
            !visit(&f.node)
        })?;
        if stopped.is_some() {
            break;
        }
    }
    Ok(())
}

pub fn analyze(vol: &mut Volume) -> Result<Fragmentation, i64> {
    let mut f = Fragmentation::default();
    walk(vol, |vol, file| {
        if let Ok((clusters, runs)) = runs(vol, file.first) {
            f.files += 1;
            f.runs += runs as u64;
            f.clusters += clusters as u64;
            if runs > 1 {
                f.fragmented += 1;
                f.fragmented_clusters += clusters as u64;
            }
        }
        true
    })?;
    f.free_runs = vol.free_runs()?;
    Ok(f)
}

/// Moves one file into a free run of `clusters` clusters. Returns the new
/// first cluster, or `None` when no run is big enough.
fn move_file(vol: &mut Volume, file: File, clusters: u32) -> Result<Option<u32>, i64> {
    let Some(target) = vol.find_free_run(clusters)? else { return Ok(None) };
    let n = vol.cluster_bytes();
    let buf = cluster_buf();
    let mut c = Some(file.first);
    let mut i = 0;
    while let Some(cur) = c {
        if i == clusters {
            return Err(EIO);
        }
        vol.read_cluster(cur, buf)?;
        if file.encrypted {
            vol.crypt(cur, &mut buf[..n], false)?;
            vol.crypt(target + i, &mut buf[..n], true)?;
        }
        vol.write_cluster(target + i, &buf[..n])?;
        i += 1;
        c = vol.next(cur)?;
    }
    vol.link_run(target, clusters)?;
    dir::set_first_cluster(vol, file.entry, target)?;
    vol.free_chain(file.first)?;
    Ok(Some(target))
}

/// The outcome of one defragmentation call.
#[derive(Default)]
pub struct Step {
    pub moved: u64,
    pub left: u64,
    pub no_room: u64,
}

/// Defragments up to `limit` files. `moved(entry, first)` is called for
/// each file moved, so open handles follow it.
pub fn defrag(vol: &mut Volume, limit: u64, mut moved: impl FnMut(Slot, u32)) -> Result<Step, i64> {
    let mut step = Step::default();
    let mut error = None;
    walk(vol, |vol, file| {
        let Ok((clusters, runs)) = runs(vol, file.first) else { return true };
        if runs <= 1 || (file.encrypted && vol.key.is_none()) {
            return true;
        }
        if step.moved >= limit {
            step.left += 1;
            return true;
        }
        match move_file(vol, file, clusters) {
            Ok(Some(first)) => {
                step.moved += 1;
                moved(file.entry, first);
            }
            Ok(None) => step.no_room += 1,
            Err(e) => {
                error = Some(e);
                return false;
            }
        }
        true
    })?;
    match error {
        Some(e) => Err(e),
        None => Ok(step),
    }
}
