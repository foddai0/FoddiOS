//! A repository: configuration, keys, packs and their index, trees and
//! snapshots; backing up and restoring.

use crate::blob::{self, Kind};
use crate::chunker::{Chunker, Params};
use crate::codec::{Reader, Writer};
use crate::keys::{self, KeyKind, Keys};
use crate::store::{Store, base_name};
use crate::tree::{Content, EntryKind, Node, Sink, Source, Tree, join, valid_name};
use crate::{Error, Id, Rng, hex, parse_hex, sha256};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

pub const CONFIG: &str = "config";
const CONFIG_MAGIC: &[u8; 4] = b"FDBC";
const PACK_MAGIC: &[u8; 4] = b"FDBP";
const FORMAT: u8 = 1;
/// Packs are closed once they reach this size (16 MiB).
pub const DEFAULT_PACK_SIZE: u32 = 16 << 20;
/// What on a volume is always left out of backups: the backup plans and
/// credentials, and the keys that only make sense on this machine (the AI
/// agents' keys and the apps' secrets with the key that opens them, sealed or
/// not (ADR-0096), the web panel's and the remote desktop's).
pub const NEVER: [&str; 15] = [
    "FoddiOS/backup",
    "FoddiOS/device-key",
    "FoddiOS/user-keys",
    "FoddiOS/user-keys.new",
    "FoddiOS/user-keys.copy",
    "FoddiOS/files-key",
    "FoddiOS/files-key.new",
    "FoddiOS/files-key.copy",
    "FoddiOS/secrets",
    "FoddiOS/agent-keys.bin",
    "FoddiOS/agent-keys",
    "FoddiOS/claude-key",
    "FoddiOS/tls",
    "FoddiOS/remote-tls",
    SYSTEM_RESTORED,
];
/// The system's folder on a volume, which AI agents' file tools, network
/// shares and Windows programs may not open.
const SYSTEM: &str = "FoddiOS";
/// Where a restore of everything puts the copies of what was in it.
pub const SYSTEM_RESTORED: &str = "FoddiOS/restored";
/// The folder for restored files, in the user's folder (`Users/<name>/`) or,
/// before version 1.2, at the root of the disk. Left out of backups: it only
/// holds copies of what is in them.
pub const RESTORED: &str = "Restored backups";
/// Paths of files that could not be read, kept per run for the report.
const MAX_REPORTED: usize = 16;

impl<T: Store + ?Sized> Store for &mut T {
    fn put(&mut self, name: &str, data: &[u8]) -> Result<(), Error> {
        (**self).put(name, data)
    }
    fn get(&mut self, name: &str) -> Result<Vec<u8>, Error> {
        (**self).get(name)
    }
    fn get_range(&mut self, name: &str, offset: u64, len: usize) -> Result<Vec<u8>, Error> {
        (**self).get_range(name, offset, len)
    }
    fn list(&mut self, prefix: &str) -> Result<Vec<String>, Error> {
        (**self).list(prefix)
    }
    fn delete(&mut self, name: &str) -> Result<(), Error> {
        (**self).delete(name)
    }
}

/// The repository's plain settings, in the `config` object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// Random; every destination of a plan has the same one.
    pub repo_id: Id,
    pub chunk: Params,
    pub pack_size: u32,
}

impl Config {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.raw(CONFIG_MAGIC).u8(FORMAT).id(&self.repo_id);
        w.u32(self.chunk.min).u32(self.chunk.avg).u32(self.chunk.max).u32(self.pack_size);
        w.buf
    }

    pub fn decode(data: &[u8]) -> Result<Config, Error> {
        let mut r = Reader::new(data);
        if r.raw(4)? != CONFIG_MAGIC {
            return Err(Error::Corrupt("not a FoddiOS backup"));
        }
        if r.u8()? != FORMAT {
            return Err(Error::Unsupported("backup format version"));
        }
        let repo_id = r.id()?;
        let chunk = Params { min: r.u32()?, avg: r.u32()?, max: r.u32()? };
        let pack_size = r.u32()?;
        r.end()?;
        if !chunk.valid() || !(1 << 16..=1 << 30).contains(&pack_size) {
            return Err(Error::Corrupt("config parameters"));
        }
        Ok(Config { repo_id, chunk, pack_size })
    }
}

/// Where a blob is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Location {
    pub pack: Id,
    pub kind: Kind,
    pub offset: u32,
    pub len: u32,
}

/// A pack and the blobs in it, as an index lists them.
pub type PackBlobs = (Id, Vec<(Id, Location)>);

/// The object name of a pack.
pub fn pack_name(id: &Id) -> String {
    let h = hex(id);
    format!("data/{}/{}", &h[..2], h)
}

/// The id in an object name such as `data/ab/<hex>` or `index/<hex>`.
pub fn name_id(name: &str) -> Option<Id> {
    parse_hex(base_name(name))
}

/// How far back (seconds) a clock correction may go without a new snapshot
/// taking its place before the last one.
const CLOCK_SLACK: u64 = 60;

/// One backup run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// Seconds since 1970 (UTC).
    pub time: u64,
    pub host: String,
    /// The folders backed up, as given.
    pub paths: Vec<String>,
    /// The root tree: one folder entry per path, named by its last part.
    pub tree: Id,
    /// The snapshot this run compared against, if any.
    pub parent: Option<Id>,
    pub stats: Stats,
}

/// What a backup run saw and stored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stats {
    pub files: u64,
    pub dirs: u64,
    /// Bytes in all files.
    pub bytes: u64,
    /// Plain bytes of chunks that were new.
    pub added: u64,
    /// Files or folders that could not be read and were left out.
    pub errors: u64,
    /// The first of them.
    pub skipped: Vec<String>,
}

impl Snapshot {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u64(self.time).str(&self.host).u32(self.paths.len() as u32);
        for p in &self.paths {
            w.str(p);
        }
        w.id(&self.tree);
        match &self.parent {
            Some(p) => w.u8(1).id(p),
            None => w.u8(0),
        };
        let s = &self.stats;
        w.u64(s.files)
            .u64(s.dirs)
            .u64(s.bytes)
            .u64(s.added)
            .u64(s.errors)
            .u32(s.skipped.len() as u32);
        for p in &s.skipped {
            w.str(p);
        }
        w.buf
    }

    pub fn decode(data: &[u8]) -> Result<Snapshot, Error> {
        let mut r = Reader::new(data);
        let time = r.u64()?;
        let host = r.str()?;
        let mut paths = Vec::new();
        for _ in 0..r.count(4)? {
            paths.push(r.str()?);
        }
        let tree = r.id()?;
        let parent = match r.u8()? {
            0 => None,
            1 => Some(r.id()?),
            _ => return Err(Error::Corrupt("snapshot parent")),
        };
        let mut stats = Stats {
            files: r.u64()?,
            dirs: r.u64()?,
            bytes: r.u64()?,
            added: r.u64()?,
            errors: r.u64()?,
            skipped: Vec::new(),
        };
        for _ in 0..r.count(4)? {
            stats.skipped.push(r.str()?);
        }
        r.end()?;
        Ok(Snapshot { time, host, paths, tree, parent, stats })
    }
}

/// What to back up.
#[derive(Clone, Copy)]
pub struct BackupOptions<'a> {
    /// Absolute folder paths; their last parts must differ.
    pub paths: &'a [&'a str],
    /// Paths left out with everything below them.
    pub exclude: &'a [&'a str],
    pub host: &'a str,
    /// Seconds since 1970 (UTC).
    pub time: u64,
}

/// What a restore wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestoreStats {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
}

#[derive(Default)]
struct PackWriter {
    data: Vec<u8>,
    entries: Vec<(Kind, Id, u32, u32)>,
}

/// An unlocked repository on one store.
/// Keys of the last repository opened with [`Repository::open_cached`].
#[derive(Default)]
pub struct KeyCache {
    entry: Option<(Id, Keys)>,
}

impl KeyCache {
    /// Forgets the keys (they are wiped).
    pub fn clear(&mut self) {
        self.entry = None;
    }
}

/// What a cached key is good for: the config, the key files and the
/// password, hashed together.
fn cache_tag<S: Store>(store: &mut S, config: &[u8], password: &str) -> Result<Id, Error> {
    let mut names = store.list("keys/")?;
    names.sort();
    let mut tag = config.to_vec();
    for n in &names {
        tag.extend_from_slice(n.as_bytes());
        tag.push(b'\n');
    }
    tag.extend_from_slice(password.as_bytes());
    let id = sha256(&tag);
    foddi_crypto::wipe(&mut tag);
    Ok(id)
}

pub struct Repository<S: Store> {
    pub store: S,
    keys: Keys,
    config: Config,
    chunker: Chunker,
    index: BTreeMap<Id, Location>,
    pack: PackWriter,
    pending: BTreeSet<Id>,
    /// Packs written since the last index was saved, with their blobs.
    unsaved: Vec<PackBlobs>,
}

/// The last part of a path (`/disk/Documents` → `Documents`).
fn last_part(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

/// Whether `path` is one of `exclude` or below it. Letter case does not
/// count, as on the FAT volumes the files come from.
fn excluded(path: &str, exclude: &[&str]) -> bool {
    let p = path.as_bytes();
    exclude.iter().any(|e| {
        let e = e.trim_end_matches('/').as_bytes();
        p.len() >= e.len()
            && p[..e.len()].eq_ignore_ascii_case(e)
            && (p.len() == e.len() || p[e.len()] == b'/')
    })
}

/// Whether `path` is the folder for restored files of the disk.
fn restored(path: &str) -> bool {
    let is = |part: Option<&str>, name: &str| part.is_some_and(|p| p.eq_ignore_ascii_case(name));
    let Some(inside) = path.strip_prefix("/disk/") else { return false };
    let mut parts = inside.split('/');
    let mut last = parts.next();
    if is(last, "Users") {
        parts.next();
        last = parts.next();
    }
    is(last, RESTORED) && parts.next().is_none()
}

impl<S: Store> Repository<S> {
    /// Makes a new repository on an empty store. Returns it unlocked, and
    /// the recovery code that also opens it (shown to the user once).
    pub fn init(
        mut store: S,
        passphrase: &str,
        iterations: u32,
        chunk: Params,
        pack_size: u32,
        rng: &mut dyn Rng,
    ) -> Result<(Self, String), Error> {
        match store.get(CONFIG) {
            Ok(_) => return Err(Error::Exists),
            Err(Error::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
        let config = Config { repo_id: random_id(rng), chunk, pack_size };
        Config::decode(&config.encode())?;
        let mut secret = [0u8; 32];
        rng.fill(&mut secret);
        let code = keys::new_recovery_code(rng);
        let normalized = keys::normalize_recovery_code(&code);
        for (pass, kind) in
            [(passphrase, KeyKind::Passphrase), (normalized.as_str(), KeyKind::RecoveryCode)]
        {
            let file = keys::wrap(&secret, pass.as_bytes(), kind, iterations, rng);
            store.put(&format!("keys/{}", hex(&sha256(&file))), &file)?;
        }
        // The config last: a store with a config is a complete repository.
        store.put(CONFIG, &config.encode())?;
        let keys = Keys::derive(&secret);
        foddi_crypto::wipe(&mut secret);
        Ok((Self::with(store, keys, config), code))
    }

    /// Opens a repository with its passphrase or its recovery code.
    pub fn open(mut store: S, password: &str) -> Result<Self, Error> {
        let config = Config::decode(&store.get(CONFIG)?)?;
        let mut names = store.list("keys/")?;
        names.sort();
        let mut secret = None;
        for name in names {
            let file = store.get(&name)?;
            let Ok(kind) = keys::kind_of(&file) else { continue };
            let pass = match kind {
                KeyKind::Passphrase => String::from(password),
                KeyKind::RecoveryCode => keys::normalize_recovery_code(password),
            };
            match keys::unwrap(&file, pass.as_bytes()) {
                Ok(s) => {
                    secret = Some(s);
                    break;
                }
                Err(Error::WrongKey | Error::Corrupt(_) | Error::Unsupported(_)) => {}
                Err(e) => return Err(e),
            }
        }
        let mut secret = secret.ok_or(Error::WrongKey)?;
        let keys = Keys::derive(&secret);
        foddi_crypto::wipe(&mut secret);
        let mut repo = Self::with(store, keys, config);
        repo.load_index()?;
        Ok(repo)
    }

    /// Like [`Repository::open`], but reuses the keys in `cache` when the
    /// store holds the same config and key files and `password` is the
    /// same, so the passphrase is not stretched again (a few seconds on
    /// slow machines). Replicas share one cache entry: they are copies.
    pub fn open_cached(mut store: S, password: &str, cache: &mut KeyCache) -> Result<Self, Error> {
        let raw = store.get(CONFIG)?;
        let tag = cache_tag(&mut store, &raw, password)?;
        if let Some((t, keys)) = &cache.entry
            && *t == tag
        {
            let mut repo = Self::with(store, keys.clone(), Config::decode(&raw)?);
            repo.load_index()?;
            return Ok(repo);
        }
        let repo = Self::open(store, password)?;
        cache.entry = Some((tag, repo.keys.clone()));
        Ok(repo)
    }

    /// Puts this repository's keys in `cache` for `password` (right after
    /// [`Repository::init`], which already stretched it).
    pub fn remember_keys(&mut self, password: &str, cache: &mut KeyCache) -> Result<(), Error> {
        let raw = self.store.get(CONFIG)?;
        let tag = cache_tag(&mut self.store, &raw, password)?;
        cache.entry = Some((tag, self.keys.clone()));
        Ok(())
    }

    fn with(store: S, keys: Keys, config: Config) -> Self {
        let chunker = Chunker::new(&keys.chunker, config.chunk);
        Repository {
            store,
            keys,
            config,
            chunker,
            index: BTreeMap::new(),
            pack: PackWriter::default(),
            pending: BTreeSet::new(),
            unsaved: Vec::new(),
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn keys(&self) -> &Keys {
        &self.keys
    }

    /// Every blob and where it is.
    pub fn index(&self) -> &BTreeMap<Id, Location> {
        &self.index
    }

    /// Replaces the passphrase: a new key file, then the old passphrase
    /// key files are removed (the recovery code keeps working).
    pub fn change_passphrase(
        &mut self,
        old: &str,
        new: &str,
        iterations: u32,
        rng: &mut dyn Rng,
    ) -> Result<(), Error> {
        let mut old_files = Vec::new();
        let mut secret = None;
        for name in self.store.list("keys/")? {
            let file = self.store.get(&name)?;
            if keys::kind_of(&file) != Ok(KeyKind::Passphrase) {
                continue;
            }
            if let Ok(s) = keys::unwrap(&file, old.as_bytes()) {
                secret = Some(s);
            }
            old_files.push(name);
        }
        let mut secret = secret.ok_or(Error::WrongKey)?;
        let file = keys::wrap(&secret, new.as_bytes(), KeyKind::Passphrase, iterations, rng);
        foddi_crypto::wipe(&mut secret);
        let name = format!("keys/{}", hex(&sha256(&file)));
        self.store.put(&name, &file)?;
        for old in old_files {
            self.store.delete(&old)?;
        }
        Ok(())
    }

    // ------------------------------------------------------------ index

    /// Reads every index object.
    pub fn load_index(&mut self) -> Result<(), Error> {
        self.index.clear();
        for name in self.store.list("index/")? {
            let Some(id) = name_id(&name) else { continue };
            for (pack, blobs) in self.read_index(&name, &id)? {
                for (blob, mut loc) in blobs {
                    loc.pack = pack;
                    self.index.insert(blob, loc);
                }
            }
        }
        Ok(())
    }

    /// One index object: its packs and their blobs.
    pub fn read_index(&mut self, name: &str, id: &Id) -> Result<Vec<PackBlobs>, Error> {
        let data = self.store.get(name)?;
        if sha256(&data) != *id {
            return Err(Error::Corrupt("index object does not match its name"));
        }
        let plain = blob::open(&self.keys, Kind::Index, &[], &data)?;
        let mut r = Reader::new(&plain);
        let mut out = Vec::new();
        for _ in 0..r.count(36)? {
            let pack = r.id()?;
            let mut blobs = Vec::new();
            for _ in 0..r.count(41)? {
                let kind = Kind::from_u8(r.u8()?).ok_or(Error::Corrupt("blob kind"))?;
                let blob = r.id()?;
                let offset = r.u32()?;
                let len = r.u32()?;
                blobs.push((blob, Location { pack, kind, offset, len }));
            }
            out.push((pack, blobs));
        }
        r.end()?;
        Ok(out)
    }

    /// Writes an index object for `packs`; returns its name.
    pub(crate) fn write_index(
        &mut self,
        packs: &[(Id, Vec<(Id, Location)>)],
        rng: &mut dyn Rng,
    ) -> Result<String, Error> {
        let mut w = Writer::new();
        w.u32(packs.len() as u32);
        for (pack, blobs) in packs {
            w.id(pack).u32(blobs.len() as u32);
            for (id, loc) in blobs {
                w.u8(loc.kind as u8).id(id).u32(loc.offset).u32(loc.len);
            }
        }
        let sealed = blob::seal(&self.keys, Kind::Index, &[], &w.buf, rng);
        let name = format!("index/{}", hex(&sha256(&sealed)));
        self.store.put(&name, &sealed)?;
        Ok(name)
    }

    /// Closes the open pack and writes an index for the packs not yet in
    /// one. Everything stored so far is then reachable after a crash.
    pub fn flush(&mut self, rng: &mut dyn Rng) -> Result<(), Error> {
        self.close_pack(rng)?;
        if !self.unsaved.is_empty() {
            let packs = core::mem::take(&mut self.unsaved);
            self.write_index(&packs, rng)?;
        }
        Ok(())
    }

    // ------------------------------------------------------------ packs

    /// Takes a blob out of the in-memory index (prune).
    pub(crate) fn forget(&mut self, id: &Id) {
        self.index.remove(id);
    }

    /// Takes every blob of a pack out of the in-memory index (prune).
    pub(crate) fn forget_pack(&mut self, pack: &Id) {
        self.index.retain(|_, l| l.pack != *pack);
    }

    /// Stores a blob unless one with this id exists; true if it was new.
    pub(crate) fn add_blob(
        &mut self,
        kind: Kind,
        id: Id,
        plain: &[u8],
        rng: &mut dyn Rng,
    ) -> Result<bool, Error> {
        if self.index.contains_key(&id) || self.pending.contains(&id) {
            return Ok(false);
        }
        let sealed = blob::seal(&self.keys, kind, &id, plain, rng);
        self.add_sealed(kind, id, &sealed, rng)?;
        Ok(true)
    }

    /// Adds an already sealed blob to the open pack (prune copies blobs
    /// between packs without opening them).
    pub(crate) fn add_sealed(
        &mut self,
        kind: Kind,
        id: Id,
        sealed: &[u8],
        rng: &mut dyn Rng,
    ) -> Result<(), Error> {
        let offset = self.pack.data.len() as u32;
        self.pack.data.extend_from_slice(sealed);
        self.pack.entries.push((kind, id, offset, sealed.len() as u32));
        self.pending.insert(id);
        if self.pack.data.len() >= self.config.pack_size as usize {
            self.close_pack(rng)?;
        }
        Ok(())
    }

    fn close_pack(&mut self, rng: &mut dyn Rng) -> Result<(), Error> {
        if self.pack.entries.is_empty() {
            return Ok(());
        }
        let pw = core::mem::take(&mut self.pack);
        let mut w = Writer::new();
        w.raw(PACK_MAGIC).u32(pw.entries.len() as u32);
        for (kind, id, off, len) in &pw.entries {
            w.u8(*kind as u8).id(id).u32(*off).u32(*len);
        }
        let header = blob::seal(&self.keys, Kind::PackHeader, &[], &w.buf, rng);
        let mut data = pw.data;
        data.extend_from_slice(&header);
        data.extend_from_slice(&(header.len() as u32).to_le_bytes());
        let pack = sha256(&data);
        self.store.put(&pack_name(&pack), &data)?;
        let mut blobs = Vec::with_capacity(pw.entries.len());
        for (kind, id, offset, len) in pw.entries {
            let loc = Location { pack, kind, offset, len };
            self.index.insert(id, loc);
            self.pending.remove(&id);
            blobs.push((id, loc));
        }
        self.unsaved.push((pack, blobs));
        Ok(())
    }

    /// The blobs a pack's own header lists (used by `check` and to rebuild
    /// a lost index).
    pub fn read_pack_header(&self, data: &[u8]) -> Result<Vec<(Kind, Id, u32, u32)>, Error> {
        if data.len() < 4 {
            return Err(Error::Corrupt("pack too short"));
        }
        let hl = u32::from_le_bytes([
            data[data.len() - 4],
            data[data.len() - 3],
            data[data.len() - 2],
            data[data.len() - 1],
        ]) as usize;
        let start = data.len().checked_sub(4 + hl).ok_or(Error::Corrupt("pack header length"))?;
        let plain = blob::open(&self.keys, Kind::PackHeader, &[], &data[start..data.len() - 4])?;
        let mut r = Reader::new(&plain);
        if r.raw(4)? != PACK_MAGIC {
            return Err(Error::Corrupt("pack header"));
        }
        let mut out = Vec::new();
        for _ in 0..r.count(41)? {
            let kind = Kind::from_u8(r.u8()?).ok_or(Error::Corrupt("blob kind"))?;
            let id = r.id()?;
            let off = r.u32()?;
            let len = r.u32()?;
            if off as usize + len as usize > start {
                return Err(Error::Corrupt("blob outside its pack"));
            }
            out.push((kind, id, off, len));
        }
        r.end()?;
        Ok(out)
    }

    /// Reads and opens one blob.
    pub fn read_blob(&mut self, kind: Kind, id: &Id) -> Result<Vec<u8>, Error> {
        let loc = *self.index.get(id).ok_or(Error::Corrupt("blob missing from the index"))?;
        if loc.kind != kind {
            return Err(Error::Corrupt("blob of the wrong kind"));
        }
        let sealed =
            self.store.get_range(&pack_name(&loc.pack), loc.offset as u64, loc.len as usize)?;
        if sealed.len() != loc.len as usize {
            return Err(Error::Corrupt("short read of a pack"));
        }
        blob::open(&self.keys, kind, id, &sealed)
    }

    // ------------------------------------------------------------ trees and snapshots

    pub fn save_tree(&mut self, tree: &Tree, rng: &mut dyn Rng) -> Result<Id, Error> {
        let plain = tree.encode();
        let id = self.keys.blob_id(&plain);
        self.add_blob(Kind::Tree, id, &plain, rng)?;
        Ok(id)
    }

    pub fn load_tree(&mut self, id: &Id) -> Result<Tree, Error> {
        Tree::decode(&self.read_blob(Kind::Tree, id)?)
    }

    /// Every snapshot, oldest first.
    pub fn snapshots(&mut self) -> Result<Vec<(Id, Snapshot)>, Error> {
        let mut out = Vec::new();
        for name in self.store.list("snapshots/")? {
            let Some(id) = name_id(&name) else { continue };
            out.push((id, self.load_snapshot(&id)?));
        }
        out.sort_by_key(|a| (a.1.time, a.0));
        Ok(out)
    }

    pub fn load_snapshot(&mut self, id: &Id) -> Result<Snapshot, Error> {
        let data = self.store.get(&format!("snapshots/{}", hex(id)))?;
        if sha256(&data) != *id {
            return Err(Error::Corrupt("snapshot does not match its name"));
        }
        Snapshot::decode(&blob::open(&self.keys, Kind::Snapshot, &[], &data)?)
    }

    fn save_snapshot(&mut self, snap: &Snapshot, rng: &mut dyn Rng) -> Result<Id, Error> {
        self.flush(rng)?;
        let sealed = blob::seal(&self.keys, Kind::Snapshot, &[], &snap.encode(), rng);
        let id = sha256(&sealed);
        self.store.put(&format!("snapshots/{}", hex(&id)), &sealed)?;
        Ok(id)
    }

    // ------------------------------------------------------------ backup

    /// Backs up `opts.paths` and saves a snapshot. Files whose size and
    /// time match the latest snapshot of the same host and paths are not
    /// read again. Files and folders the source cannot read are left out
    /// and counted; store errors end the run.
    pub fn backup(
        &mut self,
        source: &mut dyn Source,
        opts: &BackupOptions,
        rng: &mut dyn Rng,
    ) -> Result<(Id, Snapshot), Error> {
        let mut names: Vec<&str> = opts.paths.iter().map(|p| last_part(p)).collect();
        names.sort_unstable();
        if names.is_empty()
            || names.iter().any(|n| !valid_name(n))
            || names.windows(2).any(|w| w[0] == w[1])
        {
            return Err(Error::Unsupported("backup paths must be folders with different names"));
        }
        let paths: Vec<String> = opts.paths.iter().map(|p| String::from(*p)).collect();
        let parent = self
            .snapshots()?
            .into_iter()
            .rev()
            .find(|(_, s)| s.host == opts.host && s.paths == paths)
            .map(|(id, s)| (id, s.tree, s.time));
        // Snapshots are ordered by time: a run in the same second as the
        // last one, or after the clock was set back a little, still counts
        // as the newer of the two.
        let time = match parent {
            Some((_, _, last)) if last >= opts.time && last - opts.time <= CLOCK_SLACK => last + 1,
            _ => opts.time,
        };
        let parent_root = match parent {
            Some((_, tree, _)) => self.load_tree(&tree).ok(),
            None => None,
        };
        // The machine's own credentials never go into a backup, whatever
        // the plan says: they are at the top of the volume a source is on.
        let volume = |p: &str| match p.trim_start_matches('/').split_once('/') {
            Some((v, _)) => format!("/{v}"),
            None => String::from(p),
        };
        let state: Vec<String> = opts
            .paths
            .iter()
            .flat_map(|p| NEVER.iter().map(|n| join(&volume(p.trim_end_matches('/')), n)))
            .collect();
        let mut exclude: Vec<&str> = opts.exclude.to_vec();
        exclude.extend(state.iter().map(String::as_str));
        let opts = &BackupOptions { exclude: &exclude, ..*opts };
        let mut stats = Stats::default();
        let mut root = Tree::default();
        for path in opts.paths {
            let name = last_part(path);
            let prev =
                parent_root.as_ref().and_then(|t| t.find(name)).and_then(|n| match n.content {
                    Content::Dir(t) => Some(t),
                    Content::File(_) => None,
                });
            let Some(id) =
                self.backup_dir(source, path.trim_end_matches('/'), prev, opts, &mut stats, rng)?
            else {
                continue;
            };
            root.nodes.push(Node {
                name: String::from(name),
                size: 0,
                mtime: 0,
                content: Content::Dir(id),
            });
        }
        root.nodes.sort_by(|a, b| a.name.cmp(&b.name));
        let tree = self.save_tree(&root, rng)?;
        let snap = Snapshot {
            time,
            host: String::from(opts.host),
            paths,
            tree,
            parent: parent.map(|(id, ..)| id),
            stats,
        };
        let id = self.save_snapshot(&snap, rng)?;
        Ok((id, snap))
    }

    fn skip(stats: &mut Stats, path: &str) {
        stats.errors += 1;
        if stats.skipped.len() < MAX_REPORTED {
            stats.skipped.push(String::from(path));
        }
    }

    fn backup_dir(
        &mut self,
        source: &mut dyn Source,
        path: &str,
        prev: Option<Id>,
        opts: &BackupOptions,
        stats: &mut Stats,
        rng: &mut dyn Rng,
    ) -> Result<Option<Id>, Error> {
        let mut entries = match source.list(path) {
            Ok(e) => e,
            Err(Error::Io(_) | Error::NotFound(_)) => {
                Self::skip(stats, path);
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        entries.dedup_by(|a, b| a.name == b.name);
        let prev = match prev {
            Some(id) => self.load_tree(&id).ok(),
            None => None,
        };
        stats.dirs += 1;
        let mut tree = Tree::default();
        for e in entries {
            let child = join(path, &e.name);
            if !valid_name(&e.name) || excluded(&child, opts.exclude) || restored(&child) {
                continue;
            }
            let old = prev.as_ref().and_then(|t| t.find(&e.name));
            match e.kind {
                EntryKind::Dir => {
                    let sub = old.and_then(|n| match n.content {
                        Content::Dir(t) => Some(t),
                        Content::File(_) => None,
                    });
                    if let Some(id) = self.backup_dir(source, &child, sub, opts, stats, rng)? {
                        tree.nodes.push(Node {
                            name: e.name,
                            size: 0,
                            mtime: e.mtime,
                            content: Content::Dir(id),
                        });
                    }
                }
                EntryKind::File => {
                    let unchanged = old.and_then(|n| match &n.content {
                        Content::File(c)
                            if n.size == e.size && n.mtime == e.mtime && e.mtime != 0 =>
                        {
                            Some(c.clone())
                        }
                        _ => None,
                    });
                    let chunks = match unchanged {
                        Some(c) if c.iter().all(|id| self.index.contains_key(id)) => c,
                        _ => match self.backup_file(source, &child, stats, rng)? {
                            Some(c) => c,
                            None => continue,
                        },
                    };
                    stats.files += 1;
                    stats.bytes += e.size;
                    tree.nodes.push(Node {
                        name: e.name,
                        size: e.size,
                        mtime: e.mtime,
                        content: Content::File(chunks),
                    });
                }
            }
        }
        Ok(Some(self.save_tree(&tree, rng)?))
    }

    fn backup_file(
        &mut self,
        source: &mut dyn Source,
        path: &str,
        stats: &mut Stats,
        rng: &mut dyn Rng,
    ) -> Result<Option<Vec<Id>>, Error> {
        let max = self.chunker.params().max as usize;
        let mut buf: Vec<u8> = Vec::with_capacity(max);
        let mut offset = 0u64;
        let mut eof = false;
        let mut chunks = Vec::new();
        loop {
            while !eof && buf.len() < max {
                let old = buf.len();
                buf.resize(max, 0);
                match source.read(path, offset, &mut buf[old..]) {
                    Ok(n) => {
                        buf.truncate(old + n);
                        offset += n as u64;
                        eof = n == 0;
                    }
                    Err(Error::Io(_) | Error::NotFound(_)) => {
                        Self::skip(stats, path);
                        return Ok(None);
                    }
                    Err(e) => return Err(e),
                }
            }
            if buf.is_empty() {
                break;
            }
            let n = self.chunker.cut(&buf);
            let id = self.keys.blob_id(&buf[..n]);
            if self.add_blob(Kind::Data, id, &buf[..n], rng)? {
                stats.added += n as u64;
            }
            chunks.push(id);
            buf.drain(..n);
        }
        Ok(Some(chunks))
    }

    // ------------------------------------------------------------ restore

    /// The entries of a folder inside a snapshot (`""` is the root, then
    /// names separated by `/`).
    pub fn list(&mut self, snapshot: &Id, path: &str) -> Result<Vec<Node>, Error> {
        match self.lookup(snapshot, path)? {
            Some(Node { content: Content::Dir(t), .. }) => Ok(self.load_tree(&t)?.nodes),
            Some(_) => Err(Error::Unsupported("not a folder")),
            None => {
                let snap = self.load_snapshot(snapshot)?;
                Ok(self.load_tree(&snap.tree)?.nodes)
            }
        }
    }

    /// The node at `path` in a snapshot; `None` for the root.
    fn lookup(&mut self, snapshot: &Id, path: &str) -> Result<Option<Node>, Error> {
        let snap = self.load_snapshot(snapshot)?;
        let mut tree = self.load_tree(&snap.tree)?;
        let mut node = None;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            if let Some(Node { content: Content::File(_), .. }) = node {
                return Err(Error::NotFound(String::from(path)));
            }
            if let Some(Node { content: Content::Dir(t), .. }) = &node {
                tree = self.load_tree(t)?;
            }
            node =
                Some(tree.find(part).cloned().ok_or_else(|| Error::NotFound(String::from(path)))?);
        }
        Ok(node)
    }

    /// Restores `path` of a snapshot (a file, a folder, or `""` for
    /// everything) into the folder `target`, keeping its name.
    pub fn restore(
        &mut self,
        snapshot: &Id,
        path: &str,
        sink: &mut dyn Sink,
        target: &str,
    ) -> Result<RestoreStats, Error> {
        let mut stats = RestoreStats::default();
        sink.create_dir(target)?;
        match self.lookup(snapshot, path)? {
            Some(node) => self.restore_node(&node, sink, target, &mut stats)?,
            None => {
                let snap = self.load_snapshot(snapshot)?;
                for node in self.load_tree(&snap.tree)?.nodes {
                    self.restore_node(&node, sink, target, &mut stats)?;
                }
            }
        }
        Ok(stats)
    }

    /// Restores everything in a snapshot into `target`, but what was in the
    /// system's folder on `/disk` (calendars, mail accounts, logs) into
    /// `system`, which is only made when there is some. Returns what went
    /// into each.
    pub fn restore_all(
        &mut self,
        snapshot: &Id,
        sink: &mut dyn Sink,
        target: &str,
        system: &str,
    ) -> Result<(RestoreStats, RestoreStats), Error> {
        let (mut user, mut apart) = (RestoreStats::default(), RestoreStats::default());
        sink.create_dir(target)?;
        let snap = self.load_snapshot(snapshot)?;
        for node in self.load_tree(&snap.tree)?.nodes {
            let path = snap.paths.iter().find(|p| last_part(p) == node.name);
            let path = path.map_or("", |p| p.trim_matches('/'));
            let mut parts = path.split('/');
            let on_disk = parts.next() == Some("disk");
            match (on_disk, parts.next(), &node.content) {
                (true, Some(top), _) if top.eq_ignore_ascii_case(SYSTEM) => {
                    sink.create_dir(system)?;
                    self.restore_node(&node, sink, system, &mut apart)?;
                }
                (true, None, Content::Dir(tree)) => {
                    let dir = join(target, &node.name);
                    sink.create_dir(&dir)?;
                    user.dirs += 1;
                    for child in self.load_tree(tree)?.nodes {
                        if child.name.eq_ignore_ascii_case(SYSTEM) {
                            sink.create_dir(system)?;
                            self.restore_node(&child, sink, system, &mut apart)?;
                        } else {
                            self.restore_node(&child, sink, &dir, &mut user)?;
                        }
                    }
                }
                _ => self.restore_node(&node, sink, target, &mut user)?,
            }
        }
        Ok((user, apart))
    }

    fn restore_node(
        &mut self,
        node: &Node,
        sink: &mut dyn Sink,
        dir: &str,
        stats: &mut RestoreStats,
    ) -> Result<(), Error> {
        if !valid_name(&node.name) {
            return Err(Error::Corrupt("bad name in a tree"));
        }
        let path = join(dir, &node.name);
        match &node.content {
            Content::Dir(t) => {
                sink.create_dir(&path)?;
                stats.dirs += 1;
                for child in self.load_tree(t)?.nodes {
                    self.restore_node(&child, sink, &path, stats)?;
                }
            }
            Content::File(chunks) => {
                sink.create_file(&path)?;
                let mut size = 0u64;
                for id in chunks {
                    let data = self.read_blob(Kind::Data, id)?;
                    size += data.len() as u64;
                    sink.append(&path, &data)?;
                }
                if size != node.size {
                    return Err(Error::Corrupt("restored file has the wrong size"));
                }
                stats.files += 1;
                stats.bytes += size;
            }
        }
        if node.mtime != 0 {
            sink.set_mtime(&path, node.mtime)?;
        }
        Ok(())
    }
}

fn random_id(rng: &mut dyn Rng) -> Id {
    let mut id = [0u8; 32];
    rng.fill(&mut id);
    id
}
