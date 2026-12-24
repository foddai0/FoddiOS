//! Host tests: an in-memory store, source and sink.

extern crate std;

use crate::blob::{self, Kind};
use crate::chunker::{Chunker, Params};
use crate::keys::{self, KeyKind, Keys};
use crate::plan::{self, DestKind, DestOutcome, Plan, Schedule};
use crate::replicate::{mirror, replicate};
use crate::repo::{BackupOptions, KeyCache, Repository};
use crate::retention::{Policy, select, year_month};
use crate::store::{MemStore, Store};
use crate::tree::{Entry, EntryKind, Sink, Source, Tree};
use crate::webdav;
use crate::*;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

const SMALL: Params = Params { min: 256, avg: 1024, max: 4096 };
const PACK: u32 = 1 << 16;
const ITER: u32 = 1000;

/// A deterministic random source (ChaCha20 keystream).
struct TestRng(u32);
impl Rng for TestRng {
    fn fill(&mut self, out: &mut [u8]) {
        out.iter_mut().for_each(|b| *b = 0);
        foddi_crypto::chacha::chacha20_xor(&[7u8; 32], self.0, &[0u8; 12], out);
        self.0 = self.0.wrapping_add(1 + out.len() as u32 / 64);
    }
}

fn data(seed: u8, n: usize) -> Vec<u8> {
    let mut v = vec![0u8; n];
    foddi_crypto::chacha::chacha20_xor(&[seed; 32], 0, &[1u8; 12], &mut v);
    v
}

/// Files in memory: path -> contents, folders implied by the paths.
#[derive(Default, Clone)]
struct MemFs {
    files: BTreeMap<String, (Vec<u8>, u64)>,
    dirs: BTreeMap<String, ()>,
    reads: usize,
    unreadable: Vec<String>,
}

impl MemFs {
    fn add(&mut self, path: &str, contents: Vec<u8>, mtime: u64) {
        let mut p = String::new();
        let parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        for part in &parts[..parts.len() - 1] {
            p.push('/');
            p.push_str(part);
            self.dirs.insert(p.clone(), ());
        }
        self.files.insert(path.to_string(), (contents, mtime));
    }
}

fn parent_of(p: &str) -> &str {
    &p[..p.rfind('/').unwrap_or(0)]
}

impl Source for MemFs {
    fn list(&mut self, path: &str) -> Result<Vec<Entry>, Error> {
        if !self.dirs.contains_key(path) {
            return Err(Error::NotFound(path.to_string()));
        }
        let mut out = Vec::new();
        for d in self.dirs.keys().filter(|d| parent_of(d) == path) {
            out.push(Entry {
                name: d.rsplit('/').next().unwrap().to_string(),
                kind: EntryKind::Dir,
                size: 0,
                mtime: 5,
            });
        }
        for (f, (c, t)) in self.files.iter().filter(|(f, _)| parent_of(f) == path) {
            out.push(Entry {
                name: f.rsplit('/').next().unwrap().to_string(),
                kind: EntryKind::File,
                size: c.len() as u64,
                mtime: *t,
            });
        }
        Ok(out)
    }
    fn read(&mut self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, Error> {
        self.reads += 1;
        if self.unreadable.iter().any(|u| u == path) {
            return Err(Error::Io("denied".to_string()));
        }
        let (c, _) = self.files.get(path).ok_or(Error::NotFound(path.to_string()))?;
        let start = (offset as usize).min(c.len());
        let n = buf.len().min(c.len() - start);
        buf[..n].copy_from_slice(&c[start..start + n]);
        Ok(n)
    }
}

impl Sink for MemFs {
    fn create_dir(&mut self, path: &str) -> Result<(), Error> {
        self.dirs.insert(path.to_string(), ());
        Ok(())
    }
    fn create_file(&mut self, path: &str) -> Result<(), Error> {
        self.files.insert(path.to_string(), (Vec::new(), 0));
        Ok(())
    }
    fn append(&mut self, path: &str, d: &[u8]) -> Result<(), Error> {
        self.files.get_mut(path).ok_or(Error::NotFound(path.to_string()))?.0.extend_from_slice(d);
        Ok(())
    }
    fn set_mtime(&mut self, path: &str, mtime: u64) -> Result<(), Error> {
        if let Some(f) = self.files.get_mut(path) {
            f.1 = mtime;
        }
        Ok(())
    }
}

fn sample() -> MemFs {
    let mut fs = MemFs::default();
    fs.dirs.insert("/disk".to_string(), ());
    fs.add("/disk/readme.txt", b"hello FoddiOS".to_vec(), 1000);
    fs.add("/disk/empty", Vec::new(), 1000);
    fs.add("/disk/Documents/big.bin", data(1, 50_000), 2000);
    fs.add("/disk/Documents/copy.bin", data(1, 50_000), 2001);
    fs.add("/disk/Documents/Work/notes.txt", b"notes".to_vec(), 3000);
    fs.add("/disk/FoddiOS/backup/credentials", b"secret".to_vec(), 3000);
    fs
}

fn opts<'a>(paths: &'a [&'a str], exclude: &'a [&'a str], time: u64) -> BackupOptions<'a> {
    BackupOptions { paths, exclude, host: "test", time }
}

fn new_repo(store: &mut MemStore, rng: &mut TestRng) -> String {
    let (_, code) = Repository::init(&mut *store, "correct horse", ITER, SMALL, PACK, rng).unwrap();
    code
}

/// The files of `fs` below `root`, by path relative to it.
fn files_under(fs: &MemFs, root: &str) -> BTreeMap<String, Vec<u8>> {
    fs.files
        .iter()
        .filter(|(p, _)| p.starts_with(root))
        .map(|(p, (c, _))| (p[root.len()..].to_string(), c.clone()))
        .collect()
}

#[test]
fn hex_round_trip() {
    let id = sha256(b"abc");
    assert_eq!(hex(&id), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!(parse_hex(&hex(&id)), Some(id));
    assert_eq!(parse_hex("xyz"), None);
}

#[test]
fn chunker_is_content_defined() {
    let c = Chunker::new(&[3u8; 32], SMALL);
    let cut_all = |d: &[u8]| {
        let mut out = Vec::new();
        let mut rest = d;
        while !rest.is_empty() {
            let n = c.cut(rest);
            assert!(n <= SMALL.max as usize);
            assert!(n >= SMALL.min as usize || n == rest.len());
            out.push(rest[..n].to_vec());
            rest = &rest[n..];
        }
        out
    };
    let a = data(9, 200_000);
    let chunks = cut_all(&a);
    let avg = a.len() / chunks.len();
    assert!(avg > 600 && avg < 2500, "average chunk {avg}");
    // An insertion near the start changes only the chunks around it.
    let mut b = a.clone();
    b.splice(1000..1000, data(4, 77));
    let after = cut_all(&b);
    let same = after.iter().filter(|x| chunks.contains(x)).count();
    assert!(same + 4 >= chunks.len(), "{same} of {} chunks kept", chunks.len());
    // Another key cuts elsewhere.
    let other = Chunker::new(&[4u8; 32], SMALL);
    assert_ne!(c.cut(&a), other.cut(&a));
}

#[test]
fn key_files() {
    let mut rng = TestRng(1);
    let secret = [9u8; 32];
    let f = keys::wrap(&secret, b"pass", KeyKind::Passphrase, ITER, &mut rng);
    assert_eq!(keys::unwrap(&f, b"pass"), Ok(secret));
    assert_eq!(keys::unwrap(&f, b"Pass"), Err(Error::WrongKey));
    assert_eq!(keys::kind_of(&f), Ok(KeyKind::Passphrase));
    let mut bad = f.clone();
    bad[10] ^= 1;
    assert_eq!(keys::unwrap(&bad, b"pass"), Err(Error::WrongKey));
    assert!(keys::unwrap(&f[..40], b"pass").is_err());

    let code = keys::new_recovery_code(&mut rng);
    assert_eq!(code.len(), 26 + 4);
    let groups: Vec<&str> = code.split('-').collect();
    assert_eq!(groups.iter().map(|g| g.len()).collect::<Vec<_>>(), [5, 5, 5, 5, 6]);
    assert!(code.chars().all(|c| c == '-' || c.is_ascii_uppercase() || ('2'..='7').contains(&c)));
    let typed = code.to_lowercase().replace('-', " ");
    assert_eq!(keys::normalize_recovery_code(&typed), code.replace('-', ""));
    assert_ne!(keys::new_recovery_code(&mut rng), code);
}

#[test]
fn blobs_are_bound_to_kind_and_id() {
    let keys = Keys::derive(&[1u8; 32]);
    let mut rng = TestRng(2);
    let plain = b"chunk bytes";
    let id = keys.blob_id(plain);
    let s = blob::seal(&keys, Kind::Data, &id, plain, &mut rng);
    assert_eq!(s.len(), plain.len() + blob::OVERHEAD);
    assert_eq!(blob::open(&keys, Kind::Data, &id, &s).unwrap(), plain);
    assert!(blob::open(&keys, Kind::Tree, &id, &s).is_err());
    assert!(blob::open(&keys, Kind::Data, &[0u8; 32], &s).is_err());
    let mut t = s.clone();
    t[40] ^= 1;
    assert!(blob::open(&keys, Kind::Data, &id, &t).is_err());
    // The same bytes sealed twice look different.
    assert_ne!(blob::seal(&keys, Kind::Data, &id, plain, &mut rng), s);
    // Plain bytes never appear in the sealed blob.
    let big = data(5, 4096);
    let bid = keys.blob_id(&big);
    let sb = blob::seal(&keys, Kind::Data, &bid, &big, &mut rng);
    assert!(!sb.windows(16).any(|w| w == &big[100..116]));
}

#[test]
fn init_and_open() {
    let mut rng = TestRng(3);
    let mut store = MemStore::default();
    let code = new_repo(&mut store, &mut rng);
    assert!(store.objects.contains_key("config"));
    assert_eq!(store.list("keys/").unwrap().len(), 2);
    assert!(matches!(
        Repository::init(&mut store, "x", ITER, SMALL, PACK, &mut rng),
        Err(Error::Exists)
    ));
    assert!(Repository::open(&mut store, "correct horse").is_ok());
    assert!(Repository::open(&mut store, &code.to_lowercase()).is_ok());
    assert!(matches!(Repository::open(&mut store, "wrong"), Err(Error::WrongKey)));
    assert!(matches!(Repository::open(MemStore::default(), "x"), Err(Error::NotFound(_))));
}

#[test]
fn backup_and_restore() {
    let mut rng = TestRng(4);
    let mut store = MemStore::default();
    new_repo(&mut store, &mut rng);
    let mut fs = sample();
    let mut repo = Repository::open(&mut store, "correct horse").unwrap();
    // No exclusion given: the machine's credentials are left out anyway.
    for name in
        ["device-key", "agent-keys.bin", "agent-keys/1", "claude-key", "tls/key", "remote-tls/key"]
    {
        fs.add(&format!("/disk/FoddiOS/{name}"), b"secret".to_vec(), 3000);
    }
    let (id, snap) = repo.backup(&mut fs, &opts(&["/disk"], &[], 100), &mut rng).unwrap();
    assert_eq!(snap.stats.files, 5);
    assert_eq!(snap.stats.dirs, 4);
    assert_eq!(snap.stats.bytes, 13 + 50_000 * 2 + 5);
    // copy.bin is the same bytes as big.bin: stored once.
    assert!(snap.stats.added < 51_000, "added {}", snap.stats.added);

    let mut out = MemFs::default();
    let r = repo.restore(&id, "", &mut out, "/restore").unwrap();
    assert_eq!(r.files, 5);
    let mut want = files_under(&fs, "/");
    want.retain(|name, _| !name.starts_with("disk/FoddiOS/"));
    let got = files_under(&out, "/restore/");
    assert_eq!(got, want);
    assert_eq!(out.files["/restore/disk/readme.txt"].1, 1000);

    // One file, and one folder.
    let mut one = MemFs::default();
    repo.restore(&id, "disk/Documents/Work/notes.txt", &mut one, "/x").unwrap();
    assert_eq!(one.files["/x/notes.txt"].0, b"notes");
    let mut dir = MemFs::default();
    repo.restore(&id, "disk/Documents", &mut dir, "/y").unwrap();
    assert_eq!(dir.files["/y/Documents/big.bin"].0, data(1, 50_000));
    assert!(matches!(repo.restore(&id, "disk/nothing", &mut dir, "/y"), Err(Error::NotFound(_))));

    let names: Vec<String> = repo.list(&id, "disk").unwrap().into_iter().map(|n| n.name).collect();
    assert_eq!(names, ["Documents", "FoddiOS", "empty", "readme.txt"]);

    // Nothing in the store is readable as plain text.
    for (name, obj) in &store.objects {
        if name != "config" {
            assert!(!obj.windows(5).any(|w| w == b"notes" || w == b"hello"), "{name}");
        }
    }
}

#[test]
fn runs_in_the_same_second_keep_their_order() {
    // Snapshot ids are random, so one pair could be in order by chance.
    for seed in 0..12 {
        let mut rng = TestRng(40 + seed);
        let mut store = MemStore::default();
        new_repo(&mut store, &mut rng);
        let mut fs = sample();
        let mut repo = Repository::open(&mut store, "correct horse").unwrap();
        // The third run comes after the clock was set back a little.
        let ids = [100, 100, 98].map(|t| {
            fs.add("/disk/readme.txt", format!("{seed} {t}").into_bytes(), rng.0 as u64);
            repo.backup(&mut fs, &opts(&["/disk"], &[], t), &mut rng).unwrap().0
        });
        let listed: Vec<_> = repo.snapshots().unwrap().iter().map(|(id, _)| *id).collect();
        assert_eq!(listed, ids);
        repo.prune(&Policy { last: 1, ..Policy::default() }, &mut rng).unwrap();
        assert_eq!(repo.snapshots().unwrap()[0].0, ids[2], "the newest one is kept");
        // A clock that was wrong by far does not carry over.
        repo.backup(&mut fs, &opts(&["/disk"], &[], 7), &mut rng).unwrap();
        assert_eq!(repo.snapshots().unwrap()[0].1.time, 7);
    }
}

#[test]
fn second_run_stores_only_changes() {
    let mut rng = TestRng(5);
    let mut store = MemStore::default();
    new_repo(&mut store, &mut rng);
    let mut fs = sample();
    let mut repo = Repository::open(&mut store, "correct horse").unwrap();
    let (first, _) = repo.backup(&mut fs, &opts(&["/disk"], &[], 100), &mut rng).unwrap();
    fs.reads = 0;
    let (second, s2) = repo.backup(&mut fs, &opts(&["/disk"], &[], 200), &mut rng).unwrap();
    assert_eq!(s2.parent, Some(first));
    assert_eq!(s2.stats.added, 0);
    assert_eq!(fs.reads, 0, "unchanged files must not be read");
    assert_eq!(repo.load_snapshot(&first).unwrap().tree, s2.tree);

    // Change 10 bytes in the middle of a big file.
    let mut big = fs.files["/disk/Documents/big.bin"].0.clone();
    big[25_000..25_010].copy_from_slice(b"0123456789");
    fs.add("/disk/Documents/big.bin", big.clone(), 9000);
    let (third, s3) = repo.backup(&mut fs, &opts(&["/disk"], &[], 300), &mut rng).unwrap();
    assert!(
        s3.stats.added > 0 && s3.stats.added <= 2 * SMALL.max as u64,
        "added {}",
        s3.stats.added
    );

    // Re-opening reads the index from the store.
    drop(repo);
    let mut repo = Repository::open(&mut store, "correct horse").unwrap();
    let mut out = MemFs::default();
    repo.restore(&third, "disk/Documents/big.bin", &mut out, "/r").unwrap();
    assert_eq!(out.files["/r/big.bin"].0, big);
    repo.restore(&second, "disk/Documents/big.bin", &mut out, "/old").unwrap();
    assert_eq!(out.files["/old/big.bin"].0, data(1, 50_000));
    assert_eq!(repo.snapshots().unwrap().len(), 3);
}

#[test]
fn unreadable_files_are_reported_not_fatal() {
    let mut rng = TestRng(6);
    let mut store = MemStore::default();
    new_repo(&mut store, &mut rng);
    let mut fs = sample();
    fs.unreadable.push("/disk/readme.txt".to_string());
    let mut repo = Repository::open(&mut store, "correct horse").unwrap();
    let (_, snap) = repo.backup(&mut fs, &opts(&["/disk", "/missing"], &[], 1), &mut rng).unwrap();
    assert_eq!(snap.stats.errors, 2);
    assert_eq!(snap.stats.skipped, ["/disk/readme.txt", "/missing"]);
    assert_eq!(snap.stats.files, 4);
    assert!(matches!(
        repo.backup(&mut fs, &opts(&["/a/x", "/b/x"], &[], 1), &mut rng),
        Err(Error::Unsupported(_))
    ));
}

#[test]
fn hostile_trees_cannot_escape() {
    let mut t = Tree::default();
    t.nodes.push(crate::tree::Node {
        name: "..".to_string(),
        size: 0,
        mtime: 0,
        content: crate::tree::Content::Dir([0; 32]),
    });
    assert!(Tree::decode(&t.encode()).is_err());
    t.nodes[0].name = "a/b".to_string();
    assert!(Tree::decode(&t.encode()).is_err());
    t.nodes[0].name = "ok".to_string();
    assert!(Tree::decode(&t.encode()).is_ok());
    // A count far larger than the object is refused without allocating.
    assert!(Tree::decode(&[0xff, 0xff, 0xff, 0x7f]).is_err());
}

#[test]
fn retention_rules() {
    assert_eq!(year_month(0), (1970, 1));
    assert_eq!(year_month(59), (1970, 3)); // 1 March 1970
    assert_eq!(year_month(11_016), (2000, 2)); // 29 February 2000
    assert_eq!(year_month(20_804), (2026, 12)); // 17 December 2026
    assert_eq!(year_month(-1), (1969, 12));

    let day = 86_400;
    // One snapshot a day for 60 days, two on the last day.
    let mut times: Vec<u64> = (0..60).map(|d| 20_000 * day + d * day + 3600).collect();
    times.push(20_059 * day + 7200);
    let keep = select(&times, &Policy { last: 2, daily: 7, weekly: 0, monthly: 0, yearly: 0 });
    let kept: Vec<u64> =
        times.iter().zip(&keep).filter(|(_, k)| **k).map(|(t, _)| t / day - 20_000).collect();
    assert_eq!(kept, [53, 54, 55, 56, 57, 58, 59, 59]);
    let keep = select(&times, &Policy { last: 0, daily: 0, weekly: 3, monthly: 2, yearly: 0 });
    assert_eq!(keep.iter().filter(|k| **k).count(), 4);
    assert!(select(&times, &Policy::default()).iter().all(|k| *k));
    assert!(select(&[], &Policy::DEFAULT).is_empty());
}

#[test]
fn prune_frees_space_and_keeps_the_rest_whole() {
    let mut rng = TestRng(7);
    let mut store = MemStore::default();
    new_repo(&mut store, &mut rng);
    let mut fs = sample();
    fs.add("/disk/huge.bin", data(8, 300_000), 50);
    let mut ids = Vec::new();
    {
        let mut repo = Repository::open(&mut store, "correct horse").unwrap();
        ids.push(repo.backup(&mut fs, &opts(&["/disk"], &[], 86_400), &mut rng).unwrap().0);
        fs.files.remove("/disk/huge.bin");
        ids.push(repo.backup(&mut fs, &opts(&["/disk"], &[], 2 * 86_400), &mut rng).unwrap().0);
    }
    let before: usize = store.objects.values().map(|o| o.len()).sum();
    let mut repo = Repository::open(&mut store, "correct horse").unwrap();
    let p = repo.prune(&Policy { last: 1, ..Policy::default() }, &mut rng).unwrap();
    assert_eq!(p.snapshots_removed, 1);
    assert!(p.bytes_freed >= 300_000, "{p:?}");
    let rep = repo.check(true).unwrap();
    assert!(rep.problems.is_empty(), "{:?}", rep.problems);
    let mut out = MemFs::default();
    repo.restore(&ids[1], "", &mut out, "/r").unwrap();
    let mut want = files_under(&fs, "/");
    want.remove("disk/FoddiOS/backup/credentials");
    assert_eq!(files_under(&out, "/r/"), want);
    drop(repo);
    let after: usize = store.objects.values().map(|o| o.len()).sum();
    assert!(after + 290_000 < before, "{before} -> {after}");
    assert_eq!(store.list("index/").unwrap().len(), 1);
    // A second prune with nothing to do changes no pack.
    let packs = store.list("data/").unwrap();
    let mut repo = Repository::open(&mut store, "correct horse").unwrap();
    let p = repo.prune(&Policy { last: 1, ..Policy::default() }, &mut rng).unwrap();
    assert_eq!((p.packs_removed, p.packs_rewritten), (0, 0));
    drop(repo);
    assert_eq!(store.list("data/").unwrap(), packs);
}

#[test]
fn check_finds_damage() {
    let mut rng = TestRng(8);
    let mut store = MemStore::default();
    new_repo(&mut store, &mut rng);
    let mut fs = sample();
    Repository::open(&mut store, "correct horse")
        .unwrap()
        .backup(&mut fs, &opts(&["/disk"], &[], 1), &mut rng)
        .unwrap();
    assert!(
        Repository::open(&mut store, "correct horse")
            .unwrap()
            .check(true)
            .unwrap()
            .problems
            .is_empty()
    );

    let packs = store.list("data/").unwrap();
    let mut flipped = store.clone();
    flipped.objects.get_mut(&packs[0]).unwrap()[60] ^= 1;
    let rep = Repository::open(&mut flipped, "correct horse").unwrap().check(true).unwrap();
    assert!(
        rep.problems.iter().any(|p| p.contains("does not match its name")),
        "{:?}",
        rep.problems
    );

    let mut lost = store.clone();
    lost.objects.remove(&packs[0]);
    let rep = Repository::open(&mut lost, "correct horse").unwrap().check(false).unwrap();
    assert!(rep.problems.iter().any(|p| p.contains("is missing")), "{:?}", rep.problems);
}

#[test]
fn replicas_are_complete_repositories() {
    let mut rng = TestRng(9);
    let mut primary = MemStore::default();
    let code = new_repo(&mut primary, &mut rng);
    let mut fs = sample();
    let (id, _) = Repository::open(&mut primary, "correct horse")
        .unwrap()
        .backup(&mut fs, &opts(&["/disk"], &[], 1), &mut rng)
        .unwrap();

    let mut replica = MemStore::default();
    let s = replicate(&mut primary, &mut replica).unwrap();
    assert_eq!(s.copied as usize, primary.objects.len());
    assert_eq!(replica.objects, primary.objects);
    assert_eq!(replicate(&mut primary, &mut replica).unwrap().copied, 0);
    let mut repo = Repository::open(&mut replica, &code).unwrap();
    let mut out = MemFs::default();
    repo.restore(&id, "disk/readme.txt", &mut out, "/r").unwrap();
    assert_eq!(out.files["/r/readme.txt"].0, b"hello FoddiOS");
    drop(repo);

    // Damaged objects are not copied; another repository is refused.
    let mut damaged = primary.clone();
    let name = damaged.list("snapshots/").unwrap()[0].clone();
    damaged.objects.get_mut(&name).unwrap()[0] ^= 1;
    assert!(matches!(replicate(&mut damaged, &mut MemStore::default()), Err(Error::Corrupt(_))));
    let mut other = MemStore::default();
    new_repo(&mut other, &mut rng);
    assert!(matches!(replicate(&mut primary, &mut other), Err(Error::Unsupported(_))));

    // Mirroring deletes what the source no longer has.
    replica.objects.insert(format!("snapshots/{}", hex(&[1; 32])), b"old".to_vec());
    replica.objects.insert("unrelated.txt".to_string(), b"kept".to_vec());
    let (_, deleted) = mirror(&mut primary, &mut replica).unwrap();
    assert_eq!(deleted, 1);
    assert!(replica.objects.contains_key("unrelated.txt"));
}

#[test]
fn runs_fail_over_and_heal() {
    let mut rng = TestRng(10);
    let (mut a, mut b, mut c) = (MemStore::default(), MemStore::default(), MemStore::default());
    new_repo(&mut a, &mut rng);
    let mut fs = sample();
    let keep = Policy::DEFAULT;
    let day = 86_400;
    let mut cache = KeyCache::default();

    // All three reachable: written to a, mirrored to b and c.
    let r = plan::run(
        &mut [Some(&mut a), Some(&mut b), Some(&mut c)],
        "correct horse",
        &mut cache,
        &mut fs,
        &opts(&["/disk"], &[], day),
        &keep,
        &mut rng,
    )
    .unwrap();
    assert_eq!(r.outcomes[0], DestOutcome::Written);
    assert!(matches!(r.outcomes[1], DestOutcome::Mirrored { .. }));
    assert_eq!(a.objects, b.objects);
    assert_eq!(a.objects, c.objects);

    // The primary is away: the run goes to b; c is mirrored from it.
    fs.add("/disk/new.txt", b"written while a was away".to_vec(), 77);
    let r = plan::run(
        &mut [None, Some(&mut b), Some(&mut c)],
        "correct horse",
        &mut cache,
        &mut fs,
        &opts(&["/disk"], &[], 2 * day),
        &keep,
        &mut rng,
    )
    .unwrap();
    assert_eq!(r.outcomes[..2], [DestOutcome::Unreachable, DestOutcome::Written]);
    assert!(matches!(r.outcomes[2], DestOutcome::Mirrored { copied, .. } if copied > 0));
    assert_ne!(a.objects, b.objects);

    // a is back: it first takes b's snapshot, then all three match.
    let r = plan::run(
        &mut [Some(&mut a), Some(&mut b), Some(&mut c)],
        "correct horse",
        &mut cache,
        &mut fs,
        &opts(&["/disk"], &[], 3 * day),
        &keep,
        &mut rng,
    )
    .unwrap();
    assert_eq!(a.objects, b.objects);
    assert_eq!(a.objects, c.objects);
    let mut repo = Repository::open(&mut c, "correct horse").unwrap();
    assert_eq!(repo.snapshots().unwrap().len(), 3);
    let mut out = MemFs::default();
    repo.restore(&r.snapshot, "disk/new.txt", &mut out, "/r").unwrap();
    assert_eq!(out.files["/r/new.txt"].0, b"written while a was away");
    drop(repo);

    // Nothing reachable, or no repository anywhere.
    assert!(
        plan::run(
            &mut [None, None],
            "correct horse",
            &mut cache,
            &mut fs,
            &opts(&["/disk"], &[], 4 * day),
            &keep,
            &mut rng
        )
        .is_err()
    );
    let mut empty = MemStore::default();
    assert!(matches!(
        plan::run(
            &mut [Some(&mut empty)],
            "correct horse",
            &mut cache,
            &mut fs,
            &opts(&["/disk"], &[], 4 * day),
            &keep,
            &mut rng
        ),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn cached_keys() {
    let mut rng = TestRng(12);
    let mut store = MemStore::default();
    let code = new_repo(&mut store, &mut rng);
    let mut cache = KeyCache::default();
    assert!(Repository::open_cached(&mut store, "correct horse", &mut cache).is_ok());
    assert!(Repository::open_cached(&mut store, "correct horse", &mut cache).is_ok());
    // The cache never opens with another password.
    assert!(matches!(
        Repository::open_cached(&mut store, "wrong", &mut cache),
        Err(Error::WrongKey)
    ));
    assert!(Repository::open_cached(&mut store, &code, &mut cache).is_ok());
    // After a passphrase change the old one stops working, cache or not.
    assert!(Repository::open_cached(&mut store, "correct horse", &mut cache).is_ok());
    Repository::open(&mut store, "correct horse")
        .unwrap()
        .change_passphrase("correct horse", "new one", ITER, &mut rng)
        .unwrap();
    assert!(matches!(
        Repository::open_cached(&mut store, "correct horse", &mut cache),
        Err(Error::WrongKey)
    ));
    assert!(Repository::open_cached(&mut store, "new one", &mut cache).is_ok());
    cache.clear();
    assert!(Repository::open_cached(&mut store, "new one", &mut cache).is_ok());

    // A new repository can fill the cache at once.
    let mut other = MemStore::default();
    let (mut repo, _) =
        Repository::init(&mut other, "fresh pass", ITER, SMALL, PACK, &mut rng).unwrap();
    repo.remember_keys("fresh pass", &mut cache).unwrap();
    drop(repo);
    assert!(Repository::open_cached(&mut other, "fresh pass", &mut cache).is_ok());
}

#[test]
fn restored_files_are_left_out() {
    let mut rng = TestRng(12);
    let mut store = MemStore::default();
    new_repo(&mut store, &mut rng);
    let mut fs = sample();
    let copies = ["/disk/Users/Anna/Restored backups/a.txt", "/disk/restored backups/b.txt"];
    copies.iter().for_each(|p| fs.add(p, b"copy".to_vec(), 1));
    // Only where FoddiOS puts them: a folder of the user's own stays in.
    let own = ["/disk/Users/Anna/Documents/Restored backups/c.txt", "/disk/Users/Anna/d.txt"];
    own.iter().for_each(|p| fs.add(p, b"own".to_vec(), 1));
    let mut repo = Repository::open(&mut store, "correct horse").unwrap();
    let (id, _) = repo.backup(&mut fs, &opts(&["/disk"], &[], 100), &mut rng).unwrap();
    let mut out = MemFs::default();
    repo.restore(&id, "", &mut out, "/new").unwrap();
    let got = files_under(&out, "/new");
    assert!(copies.iter().all(|p| !got.contains_key(*p)), "{:?}", got.keys());
    assert!(own.iter().all(|p| got.contains_key(*p)), "{:?}", got.keys());
}

#[test]
fn the_systems_data_is_restored_apart() {
    let mut rng = TestRng(13);
    let mut store = MemStore::default();
    new_repo(&mut store, &mut rng);
    let mut fs = sample();
    let system = ["/disk/FoddiOS/calendar/a.ics", "/disk/FoddiOS/restored/old/b.ics"];
    let own = ["/disk/Users/Anna/d.txt", "/disk/Users/Anna/FoddiOS/e.txt", "/usb/FoddiOS/f.txt"];
    system.iter().chain(&own).for_each(|p| fs.add(p, b"text".to_vec(), 1));
    let mut repo = Repository::open(&mut store, "correct horse").unwrap();
    let mut restore = |paths: &[&str], time| {
        let (id, _) = repo.backup(&mut fs, &opts(paths, &[], time), &mut rng).unwrap();
        let mut out = MemFs::default();
        let (_, apart) = repo.restore_all(&id, &mut out, "/new", "/apart").unwrap();
        (files_under(&out, "/new"), files_under(&out, "/apart"), apart.files)
    };
    let (user, apart, files) = restore(&["/disk", "/usb"], 100);
    assert!(own.iter().all(|p| user.contains_key(*p)), "{:?}", user.keys());
    assert!(!user.keys().any(|p| p.starts_with("/disk/FoddiOS")), "{:?}", user.keys());
    // Copies of an earlier restore are not backed up.
    assert_eq!(apart.keys().collect::<Vec<_>>(), ["/FoddiOS/calendar/a.ics"]);
    assert_eq!(files, 1);
    // Also when the plan names a folder inside it.
    let (user, apart, _) = restore(&["/disk/FoddiOS/calendar", "/disk/Users"], 200);
    assert!(user.contains_key("/Users/Anna/d.txt") && !user.contains_key("/calendar/a.ics"));
    assert_eq!(apart.keys().collect::<Vec<_>>(), ["/calendar/a.ics"]);
    // Nothing of the system's: no folder for it.
    assert_eq!(restore(&["/disk/Users"], 300).2, 0);
}

#[test]
fn passphrase_change() {
    let mut rng = TestRng(11);
    let mut store = MemStore::default();
    let code = new_repo(&mut store, &mut rng);
    let mut repo = Repository::open(&mut store, "correct horse").unwrap();
    assert!(matches!(
        repo.change_passphrase("nope", "new one", ITER, &mut rng),
        Err(Error::WrongKey)
    ));
    repo.change_passphrase("correct horse", "new one", ITER, &mut rng).unwrap();
    drop(repo);
    assert!(matches!(Repository::open(&mut store, "correct horse"), Err(Error::WrongKey)));
    assert!(Repository::open(&mut store, "new one").is_ok());
    assert!(Repository::open(&mut store, &code).is_ok());
}

#[test]
fn plans() {
    let text = "# my plan\nname System\nsource /disk\nexclude /disk/FoddiOS/backup\nschedule weekly sun 02:30\nkeep last=3 monthly=6\n\
                destination folder /usb/FoddiOS-Backup\ndestination s3 https://s3.example.org/bucket/foddios\n";
    let p = Plan::parse(text).unwrap();
    assert_eq!(p.name, "System");
    assert_eq!(p.schedule, Schedule::Weekly(6, 2, 30));
    assert_eq!(p.keep, Policy { last: 3, monthly: 6, ..Policy::default() });
    assert_eq!(p.destinations[1].kind, DestKind::S3);
    assert_eq!(p.destinations[1].address, "https://s3.example.org/bucket/foddios");
    assert_eq!(Plan::parse(&p.to_text()).unwrap(), p);
    assert_eq!(Plan::parse("source disk\n").unwrap_err().line, 1);
    assert_eq!(Plan::parse("source /d\ndestination ftp x\n").unwrap_err().what, "destination kind");
    assert_eq!(Plan::parse("source /d\n").unwrap_err().what, "no destination");
    assert_eq!(Plan::parse("source /d\nschedule daily 25:00\n").unwrap_err().line, 2);

    // 2026-12-17 is a Thursday; 23:22 UTC is 00:22 on Friday in Rome.
    let now = 1_797_549_720; // 2026-12-17 23:22:00 UTC
    let rome = 3600;
    assert_eq!(Schedule::Daily(2, 30).next_after(now, rome), Some(1_797_557_400)); // 18 Dec 01:30 UTC
    assert_eq!(Schedule::Hourly(0).next_after(now, rome), Some(1_797_552_000));
    assert_eq!(Schedule::Weekly(6, 2, 30).next_after(now, rome), Some(1_797_557_400 + 2 * 86_400));
    assert_eq!(Schedule::Weekly(4, 2, 30).next_after(now, rome), Some(1_797_557_400));
    assert!(Schedule::Daily(2, 30).due(None, now, rome));
    assert!(!Schedule::Daily(2, 30).due(Some(now), now + 3600, rome));
    assert!(Schedule::Daily(2, 30).due(Some(now), now + 3 * 3600, rome));
    assert!(!Schedule::Manual.due(None, now, 0));
}

// ------------------------------------------------------------ WebDAV

/// A WebDAV server in memory that answers like Nextcloud: `d:` prefixes,
/// hrefs as full URLs for some entries, 405 on MKCOL of an existing
/// collection, 409 on a PUT whose parent is missing, Basic auth.
#[derive(Default)]
struct FakeDav {
    files: BTreeMap<String, Vec<u8>>,
    dirs: BTreeSet<String>,
    auth: String,
    requests: Vec<String>,
    no_ranges: bool,
}

impl FakeDav {
    fn new(auth: &str) -> Self {
        let mut d = FakeDav { auth: String::from(auth), ..Default::default() };
        d.dirs.insert(String::from("/"));
        d.dirs.insert(String::from("/dav/"));
        d
    }
    fn parent_ok(&self, path: &str) -> bool {
        let p = path.trim_end_matches('/');
        let parent = &p[..=p.rfind('/').unwrap()];
        self.dirs.contains(parent)
    }
}

fn reply(status: u16, body: &[u8]) -> Result<webdav::Response, Error> {
    Ok(webdav::Response { status, body: body.to_vec() })
}

impl webdav::Http for FakeDav {
    fn request(
        &mut self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<webdav::Response, Error> {
        self.requests.push(format!("{method} {path}"));
        let h = |n: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| *v);
        if h("Authorization") != Some(self.auth.as_str()) {
            return reply(401, b"");
        }
        let path = webdav::percent_decode(path).unwrap();
        match method {
            "MKCOL" => {
                if self.dirs.contains(&path) {
                    reply(405, b"")
                } else if !self.parent_ok(&path) {
                    reply(409, b"")
                } else {
                    self.dirs.insert(path);
                    reply(201, b"")
                }
            }
            "PUT" => {
                if !self.parent_ok(&path) {
                    return reply(409, b"");
                }
                self.files.insert(path, body.to_vec());
                reply(201, b"")
            }
            "MOVE" => {
                let dest = h("Destination").unwrap();
                let dest =
                    webdav::percent_decode(dest.strip_prefix("https://dav.test").unwrap()).unwrap();
                let Some(data) = self.files.remove(&path) else { return reply(404, b"") };
                self.files.insert(dest, data);
                reply(201, b"")
            }
            "GET" => {
                let Some(f) = self.files.get(&path) else { return reply(404, b"") };
                match h("Range").filter(|_| !self.no_ranges) {
                    Some(r) => {
                        let (a, b) = r.strip_prefix("bytes=").unwrap().split_once('-').unwrap();
                        let (a, b): (usize, usize) = (a.parse().unwrap(), b.parse().unwrap());
                        reply(206, &f[a..(b + 1).min(f.len())])
                    }
                    None => reply(200, &f.clone()),
                }
            }
            "DELETE" => {
                if self.files.remove(&path).is_some() {
                    reply(204, b"")
                } else {
                    reply(404, b"")
                }
            }
            "PROPFIND" => {
                assert_eq!(h("Depth"), Some("1"));
                if !self.dirs.contains(&path) {
                    return reply(404, b"");
                }
                let enc = |p: &str| p.replace(' ', "%20");
                let mut x = String::from(
                    "<?xml version=\"1.0\"?>\n<d:multistatus xmlns:d=\"DAV:\" xmlns:oc=\"http://owncloud.org/ns\">",
                );
                let mut entry = |href: String, dir: bool| {
                    let rt = if dir {
                        "<d:resourcetype><d:collection/></d:resourcetype>"
                    } else {
                        "<d:resourcetype/>"
                    };
                    x.push_str(&format!("<d:response><d:href>{href}</d:href><d:propstat><d:prop>{rt}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"));
                };
                entry(enc(&path), true);
                for d in &self.dirs {
                    if d.len() > path.len()
                        && d.starts_with(&path)
                        && !d[path.len()..].trim_end_matches('/').contains('/')
                    {
                        entry(format!("https://dav.test{}", enc(d)), true);
                    }
                }
                for f in self.files.keys() {
                    if f.starts_with(&path) && !f[path.len()..].contains('/') {
                        entry(enc(f), false);
                    }
                }
                x.push_str("</d:multistatus>");
                reply(207, x.as_bytes())
            }
            _ => reply(405, b""),
        }
    }
}

#[test]
fn webdav_helpers() {
    assert_eq!(webdav::base64(b"user:pass"), "dXNlcjpwYXNz");
    assert_eq!(webdav::base64(b"a"), "YQ==");
    assert_eq!(webdav::base64(b"ab"), "YWI=");
    assert_eq!(webdav::split_url("https://h:8443/a/b").unwrap(), ("https://h:8443", "/a/b"));
    assert_eq!(webdav::split_url("https://h").unwrap(), ("https://h", "/"));
    assert!(webdav::split_url("http://h/a").is_err());
    let xml = "<?xml version=\"1.0\"?><D:multistatus xmlns:D=\"DAV:\"><D:response><D:href>/a/</D:href>\
        <D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop></D:propstat></D:response>\
        <D:response><D:href>/a/x&amp;y</D:href><D:propstat><D:prop><D:resourcetype/></D:prop></D:propstat></D:response></D:multistatus>";
    assert_eq!(
        webdav::parse_multistatus(xml).unwrap(),
        [(String::from("/a/"), true), (String::from("/a/x&y"), false)]
    );
}

#[test]
fn webdav_store_holds_a_repository() {
    use crate::webdav::WebDav;
    let mut rng = TestRng(20);
    // A password made for the test run, never written down.
    let mut raw = [0u8; 12];
    rng.fill(&mut raw);
    let dav_pass = hex(&sha256(&raw))[..16].to_string();
    let auth = format!("Basic {}", webdav::base64(format!("user:{dav_pass}").as_bytes()));
    let mut dav =
        WebDav::new(FakeDav::new(&auth), "https://dav.test/dav/My Backups", "user", &dav_pass)
            .unwrap();
    // The base folder itself does not exist yet: MKCOL makes it.
    let (_, code) =
        Repository::init(&mut dav, "correct horse", ITER, SMALL, PACK, &mut rng).unwrap();
    assert_eq!(code.len(), 30);
    let mut fs = sample();
    let mut repo = Repository::open(&mut dav, "correct horse").unwrap();
    let (id, _) = repo.backup(&mut fs, &opts(&["/disk"], &[], 100), &mut rng).unwrap();
    let mut out = MemFs::default();
    repo.restore(&id, "", &mut out, "/r").unwrap();
    let mut want = files_under(&fs, "/");
    want.remove("disk/FoddiOS/backup/credentials");
    assert_eq!(files_under(&out, "/r/"), want);
    assert!(repo.check(true).unwrap().problems.is_empty());
    drop(repo);

    // Nothing is left under a temporary name; objects sit in folders.
    let server = dav.http();
    assert!(server.files.keys().all(|k| !k.contains(".tmp-")), "{:?}", server.files.keys());
    assert!(server.files.keys().any(|k| k.starts_with("/dav/My Backups/data/")));
    assert!(server.files.contains_key("/dav/My Backups/config"));

    // Without range support the store still reads parts of packs.
    server.no_ranges = true;
    let mut repo = Repository::open(&mut dav, "correct horse").unwrap();
    let mut out = MemFs::default();
    repo.restore(&id, "disk/readme.txt", &mut out, "/s").unwrap();
    drop(repo);

    // A replica on WebDAV is a full copy of a local one.
    let mut local = MemStore::default();
    replicate(&mut dav, &mut local).unwrap();
    let mut names = dav.list("").unwrap();
    names.sort();
    assert_eq!(names, local.objects.keys().cloned().collect::<Vec<_>>());
    dav.delete("config").unwrap();
    dav.delete("config").unwrap();
    assert!(matches!(dav.get("config"), Err(Error::NotFound(_))));

    // A wrong password is a clear error, not "not found".
    let mut bad =
        WebDav::new(FakeDav::new(&auth), "https://dav.test/dav/", "user", "nope").unwrap();
    assert!(matches!(bad.get("config"), Err(Error::Io(_))));
}

// ------------------------------------------------------------ S3

/// An S3 bucket in memory: path-style requests, ListObjectsV2 pages of
/// three keys, and a check of the signature's shape and access key.
struct FakeS3 {
    objects: BTreeMap<String, Vec<u8>>,
    key_id: String,
}

impl crate::http::Http for FakeS3 {
    fn request(
        &mut self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<crate::http::Response, Error> {
        let h = |n: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| *v);
        let auth = h("Authorization").unwrap();
        let date = h("x-amz-date").unwrap();
        assert_eq!(date.len(), 16);
        let cred = format!(
            "AWS4-HMAC-SHA256 Credential={}/{}/eu-test-1/s3/aws4_request, ",
            self.key_id,
            &date[..8]
        );
        if !auth.starts_with(&cred) {
            return reply(403, b"<Error><Code>InvalidAccessKeyId</Code></Error>");
        }
        assert_eq!(h("x-amz-content-sha256").unwrap(), crate::s3::sha256_hex(body));
        let (p, query) = path.split_once('?').unwrap_or((path, ""));
        let key = webdav::percent_decode(p.strip_prefix("/backups/").unwrap()).unwrap();
        match method {
            "PUT" => {
                self.objects.insert(key, body.to_vec());
                reply(200, b"")
            }
            "GET" if key.is_empty() => {
                let q: BTreeMap<String, String> = query
                    .split('&')
                    .filter_map(|kv| kv.split_once('='))
                    .map(|(k, v)| (k.to_string(), webdav::percent_decode(v).unwrap()))
                    .collect();
                assert_eq!(q["list-type"], "2");
                let prefix = &q["prefix"];
                let after = q.get("continuation-token").cloned().unwrap_or_default();
                let keys: Vec<&String> = self
                    .objects
                    .keys()
                    .filter(|k| k.starts_with(prefix.as_str()) && **k > after)
                    .collect();
                let page = &keys[..keys.len().min(3)];
                let mut x = String::from("<?xml version=\"1.0\"?><ListBucketResult>");
                for k in page {
                    x.push_str(&format!("<Contents><Key>{k}</Key><Size>1</Size></Contents>"));
                }
                if keys.len() > 3 {
                    x.push_str(&format!(
                        "<IsTruncated>true</IsTruncated><NextContinuationToken>{}</NextContinuationToken>",
                        page[2]
                    ));
                } else {
                    x.push_str("<IsTruncated>false</IsTruncated>");
                }
                x.push_str("</ListBucketResult>");
                reply(200, x.as_bytes())
            }
            "GET" => {
                let Some(f) = self.objects.get(&key) else {
                    return reply(404, b"<Error><Code>NoSuchKey</Code></Error>");
                };
                match h("Range") {
                    Some(r) => {
                        let (a, b) = r.strip_prefix("bytes=").unwrap().split_once('-').unwrap();
                        let (a, b): (usize, usize) = (a.parse().unwrap(), b.parse().unwrap());
                        reply(206, &f[a..(b + 1).min(f.len())])
                    }
                    None => reply(200, &f.clone()),
                }
            }
            "DELETE" => {
                self.objects.remove(&key);
                reply(204, b"")
            }
            _ => reply(405, b""),
        }
    }
}

fn s3_now() -> u64 {
    1_797_000_000
}

#[test]
fn s3_store_holds_a_repository() {
    use crate::s3::S3;
    let mut rng = TestRng(21);
    // Credentials made for the test run, never written down.
    let mut raw = [0u8; 20];
    rng.fill(&mut raw);
    let key_id = hex(&sha256(&raw))[..20].to_uppercase();
    rng.fill(&mut raw);
    let secret = hex(&sha256(&raw));
    let server = FakeS3 { objects: BTreeMap::new(), key_id: key_id.clone() };
    let mut s3 = S3::new(
        server,
        "https://s3.example.test/backups/FoddiOS/pc",
        "eu-test-1",
        &key_id,
        &secret,
        s3_now,
    )
    .unwrap();
    Repository::init(&mut s3, "correct horse", ITER, SMALL, PACK, &mut rng).unwrap();
    let mut fs = sample();
    let mut repo = Repository::open(&mut s3, "correct horse").unwrap();
    let (id, _) = repo.backup(&mut fs, &opts(&["/disk"], &[], 100), &mut rng).unwrap();
    let mut out = MemFs::default();
    repo.restore(&id, "", &mut out, "/r").unwrap();
    let mut want = files_under(&fs, "/");
    want.remove("disk/FoddiOS/backup/credentials");
    assert_eq!(files_under(&out, "/r/"), want);
    assert!(repo.check(true).unwrap().problems.is_empty());
    drop(repo);
    // Every key sits under the prefix; listing spans several pages.
    assert!(s3.http().objects.keys().all(|k| k.starts_with("FoddiOS/pc/")));
    let mut local = MemStore::default();
    replicate(&mut s3, &mut local).unwrap();
    let mut names = s3.list("").unwrap();
    names.sort();
    assert!(names.len() > 3);
    assert_eq!(names, local.objects.keys().cloned().collect::<Vec<_>>());
    assert!(matches!(s3.get("nothing"), Err(Error::NotFound(_))));

    // A wrong access key is a clear error.
    let mut bad = S3::new(
        FakeS3 { objects: BTreeMap::new(), key_id },
        "https://s3.example.test/backups",
        "eu-test-1",
        "OTHER",
        &secret,
        s3_now,
    )
    .unwrap();
    assert!(matches!(bad.get("config"), Err(Error::Io(e)) if e.contains("InvalidAccessKeyId")));

    // Addresses and dates.
    assert_eq!(crate::s3::split_url("https://h:9000/bkp/a/b/").unwrap(), ("h:9000", "bkp", "a/b"));
    assert!(crate::s3::split_url("https://h/Bad_Bucket").is_err());
    assert!(crate::s3::split_url("http://h/bucket").is_err());
    assert_eq!(crate::s3::amz_date(0), "19700101T000000Z");
    assert_eq!(crate::s3::amz_date(951_782_400 + 86_399), "20000229T235959Z");
    assert_eq!(crate::s3::uri_encode("a b/c~", false), "a%20b/c~");
    assert_eq!(crate::s3::uri_encode("a/b", true), "a%2Fb");
}

#[test]
fn the_keys_of_the_computer_are_never_in_a_backup() {
    // FAT does not tell "foddios" from "FoddiOS".
    for (root, system) in [
        ("/disk", "FoddiOS"),
        ("/disk/", "FoddiOS"),
        ("/disk/FoddiOS", "FoddiOS"),
        ("/disk/foddios", "foddios"),
    ] {
        let mut store = MemStore::default();
        let mut rng = TestRng(11);
        new_repo(&mut store, &mut rng);
        let mut fs = sample();
        for k in crate::repo::NEVER.iter().filter_map(|k| k.strip_prefix("FoddiOS/")) {
            // These two are folders.
            let name =
                if matches!(k, "secrets" | "backup") { format!("{k}/one.bin") } else { k.into() };
            fs.add(&format!("/disk/{system}/{name}"), b"key".to_vec(), 3000);
        }
        fs.add(&format!("/disk/{system}/lock"), b"after=10".to_vec(), 3000);
        let mut repo = Repository::open(&mut store, "correct horse").unwrap();
        let (id, _) = repo.backup(&mut fs, &opts(&[root], &[], 100), &mut rng).unwrap();
        let mut out = MemFs::default();
        repo.restore(&id, "", &mut out, "/r").unwrap();
        let folder = format!("{system}/");
        let kept: Vec<&String> = out.files.keys().filter(|p| p.contains(&folder)).collect();
        assert_eq!(kept.len(), 1, "{root}: {kept:?}");
        assert!(kept[0].ends_with("/lock"));
    }
}

#[test]
fn credentials_stay_out_of_a_backup_of_their_folder() {
    let mut rng = TestRng(5);
    let mut store = MemStore::default();
    new_repo(&mut store, &mut rng);
    let mut fs = sample();
    fs.add("/disk/FoddiOS/device-key", b"secret".to_vec(), 3000);
    fs.add("/disk/FoddiOS/settings", b"dark".to_vec(), 3000);
    let mut repo = Repository::open(&mut store, "correct horse").unwrap();
    let (_, snap) = repo.backup(&mut fs, &opts(&["/disk/FoddiOS"], &[], 1), &mut rng).unwrap();
    assert_eq!(snap.stats.files, 1);
}
