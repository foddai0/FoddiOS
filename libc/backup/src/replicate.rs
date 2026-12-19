//! Keeping several destinations in line. All destinations of a plan hold
//! the same repository; replication copies the objects one lacks from
//! another, checking each against its name. It needs no key: the objects
//! stay sealed.
//!
//! Objects are copied keys first, then packs, indexes and snapshots, and
//! the config last, so a destination never has a snapshot whose data is
//! missing, and an interrupted copy is completed by the next one.
//!
//! A run of a plan ([`crate::plan::run`]) writes to the first destination
//! it can reach, pulls into it whatever the others have that it lacks (a
//! snapshot written while it was away), prunes it, and then mirrors it to
//! the others, so only one destination is ever pruned and the others
//! become exact copies of it.

use crate::repo::{CONFIG, Config};
use crate::store::Store;
use crate::{Error, parse_hex, sha256};
use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReplicateStats {
    pub copied: u64,
    pub bytes: u64,
}

/// Whether a name is one of ours, and the id it carries.
fn valid(name: &str) -> Option<[u8; 32]> {
    let mut parts = name.split('/');
    let first = parts.next()?;
    let (id, extra) = match first {
        "keys" | "index" | "snapshots" => (parts.next()?, None),
        "data" => {
            let dir = parts.next()?;
            (parts.next()?, Some(dir))
        }
        _ => return None,
    };
    if parts.next().is_some() {
        return None;
    }
    let parsed = parse_hex(id)?;
    if id.bytes().any(|c| c.is_ascii_uppercase()) || extra.is_some_and(|d| d != &id[..2]) {
        return None;
    }
    Some(parsed)
}

fn config_of(store: &mut dyn Store) -> Result<Option<Config>, Error> {
    match store.get(CONFIG) {
        Ok(c) => Ok(Some(Config::decode(&c)?)),
        Err(Error::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Copies to `dst` every object of `src` it does not have. `dst` must be
/// empty or hold the same repository.
pub fn replicate(src: &mut dyn Store, dst: &mut dyn Store) -> Result<ReplicateStats, Error> {
    let src_config = config_of(src)?.ok_or(Error::NotFound(String::from(CONFIG)))?;
    let dst_config = config_of(dst)?;
    if dst_config.is_some_and(|c| c.repo_id != src_config.repo_id) {
        return Err(Error::Unsupported("the destination holds another backup"));
    }
    let mut stats = ReplicateStats::default();
    for prefix in ["keys/", "data/", "index/", "snapshots/"] {
        let have: BTreeSet<String> = dst.list(prefix)?.into_iter().collect();
        let mut want: Vec<String> =
            src.list(prefix)?.into_iter().filter(|n| !have.contains(n)).collect();
        want.sort();
        for name in want {
            let Some(id) = valid(&name) else { continue };
            let data = src.get(&name)?;
            if sha256(&data) != id {
                return Err(Error::Corrupt("an object of the source does not match its name"));
            }
            dst.put(&name, &data)?;
            stats.copied += 1;
            stats.bytes += data.len() as u64;
        }
    }
    if dst_config.is_none() {
        dst.put(CONFIG, &src.get(CONFIG)?)?;
        stats.copied += 1;
    }
    Ok(stats)
}

/// Makes `dst` hold exactly what `src` holds: copies what it lacks, then
/// deletes what `src` no longer has (snapshots first, keys last). Used
/// after a run to bring the replicas in line with the destination that was
/// written and pruned.
pub fn mirror(src: &mut dyn Store, dst: &mut dyn Store) -> Result<(ReplicateStats, u64), Error> {
    let stats = replicate(src, dst)?;
    let mut deleted = 0;
    for prefix in ["snapshots/", "index/", "data/", "keys/"] {
        let keep: BTreeSet<String> = src.list(prefix)?.into_iter().collect();
        for name in dst.list(prefix)? {
            if !keep.contains(&name) && valid(&name).is_some() {
                dst.delete(&name)?;
                deleted += 1;
            }
        }
    }
    Ok((stats, deleted))
}
