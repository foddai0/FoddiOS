use super::*;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// What a write or flush did, for power cuts.
#[derive(Clone)]
enum Event {
    Write(u64, Vec<u8>),
    Flush,
}

/// A sparse disk in memory that can keep a log of what was written.
#[derive(Clone)]
struct Mem {
    blocks: u64,
    data: Rc<RefCell<BTreeMap<u64, Vec<u8>>>>,
    log: Rc<RefCell<Option<Vec<Event>>>>,
    /// Writes left until the disk fails.
    fail_after: Rc<RefCell<Option<u64>>>,
}

impl Mem {
    fn new(blocks: u64) -> Mem {
        Mem { blocks, data: Rc::default(), log: Rc::default(), fail_after: Rc::default() }
    }

    fn with(blocks: u64, data: BTreeMap<u64, Vec<u8>>) -> Mem {
        let m = Mem::new(blocks);
        *m.data.borrow_mut() = data;
        m
    }
}

impl Device for Mem {
    fn blocks(&self) -> u64 {
        self.blocks
    }

    fn read(&mut self, block: u64, out: &mut [u8]) -> Result<(), Error> {
        assert!(block + (out.len() / BLOCK) as u64 <= self.blocks);
        let data = self.data.borrow();
        for (i, b) in out.chunks_exact_mut(BLOCK).enumerate() {
            match data.get(&(block + i as u64)) {
                Some(d) => b.copy_from_slice(d),
                None => b.fill(0),
            }
        }
        Ok(())
    }

    fn write(&mut self, block: u64, bytes: &[u8]) -> Result<(), Error> {
        assert!(bytes.len().is_multiple_of(BLOCK));
        assert!(block + (bytes.len() / BLOCK) as u64 <= self.blocks);
        if let Some(n) = self.fail_after.borrow_mut().as_mut() {
            if *n == 0 {
                return Err(Error::Io);
            }
            *n -= 1;
        }
        for (i, b) in bytes.chunks_exact(BLOCK).enumerate() {
            self.data.borrow_mut().insert(block + i as u64, b.to_vec());
            if let Some(log) = self.log.borrow_mut().as_mut() {
                log.push(Event::Write(block + i as u64, b.to_vec()));
            }
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), Error> {
        if let Some(log) = self.log.borrow_mut().as_mut() {
            log.push(Event::Flush);
        }
        Ok(())
    }

    fn trim(&mut self, block: u64, count: u64) -> Result<(), Error> {
        let mut data = self.data.borrow_mut();
        let gone: Vec<u64> = data.range(block..block + count).map(|(&b, _)| b).collect();
        for b in gone {
            data.remove(&b);
        }
        Ok(())
    }
}

/// A small generator, so that failures repeat.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

fn volume(blocks: u64) -> (Mem, Volume<Mem>) {
    let m = Mem::new(blocks);
    let v = Volume::format(m.clone(), [7; 32], "Prova", 1000).unwrap();
    (m, v)
}

fn sound<D: Device>(v: &mut Volume<D>) {
    let r = v.check(true).unwrap();
    assert!(r.problems.is_empty(), "{:#?}", r.problems);
    assert_eq!(r.leaked, 0, "leaked blocks");
}

fn write_all<D: Device>(v: &mut Volume<D>, h: Handle, mut at: u64, mut data: &[u8]) {
    while !data.is_empty() {
        let (n, _) = v.write(h, at, data).unwrap();
        at += n as u64;
        data = &data[n..];
    }
}

fn contents<D: Device>(v: &mut Volume<D>, h: Handle) -> Vec<u8> {
    let mut out = vec![0; v.stat(h).unwrap().size as usize];
    let mut at = 0;
    while at < out.len() {
        let end = out.len().min(at + 65536);
        at += v.read(h, at as u64, &mut out[at..end]).unwrap();
    }
    out
}

fn file<D: Device>(v: &mut Volume<D>, path: &str, data: &[u8]) -> Handle {
    let h = v.create(path, false, 0o644, 0, 0).unwrap();
    write_all(v, h, 0, data);
    h
}

fn list<D: Device>(v: &mut Volume<D>, path: &str) -> Vec<String> {
    let dir = v.lookup(path).unwrap();
    let mut cursor = Cursor::default();
    let mut names = Vec::new();
    while let Some((e, next)) = v.next_entry(dir, cursor).unwrap() {
        names.push(e.name);
        cursor = next;
    }
    names.sort();
    names
}

#[test]
fn files_and_directories() {
    let (m, mut v) = volume(4096);
    assert_eq!(v.label(), "Prova");
    let h = file(&mut v, "Ciao.txt", b"ciao mondo");
    assert_eq!(v.lookup("/CIAO.TXT").unwrap(), h);
    assert_eq!(v.create("ciao.TXT", false, 0o644, 0, 0), Err(Error::Exists));
    v.create("Documenti", true, 0o755, 0, 0).unwrap();
    v.create("Documenti/Lettere", true, 0o755, 0, 0).unwrap();
    v.rename("Ciao.txt", "Documenti/Lettere/ciao.txt").unwrap();
    assert_eq!(v.lookup("Ciao.txt"), Err(Error::NotFound));
    assert_eq!(v.lookup("documenti/lettere/CIAO.txt").unwrap(), h);
    // Only the case changes.
    v.rename("Documenti", "documenti").unwrap();
    assert_eq!(list(&mut v, ""), ["documenti"]);
    assert_eq!(v.rename("documenti", "documenti/Lettere/x"), Err(Error::Invalid));
    assert_eq!(v.remove("documenti").unwrap_err(), Error::NotEmpty);
    assert_eq!(v.create("a/b", false, 0, 0, 0), Err(Error::NotFound));
    assert_eq!(v.create("a:b", false, 0, 0, 0), Err(Error::Invalid));
    assert_eq!(v.create(".snapshots", true, 0, 0, 0), Err(Error::Exists));
    sound(&mut v);
    v.unmount().unwrap();
    let mut v = Volume::mount(m.clone(), 2000).unwrap();
    assert_eq!(contents(&mut v, h), b"ciao mondo");
    v.remove("documenti/lettere/ciao.txt").unwrap();
    v.remove("documenti/lettere").unwrap();
    v.remove("documenti").unwrap();
    assert!(list(&mut v, "").is_empty());
    sound(&mut v);
}

#[test]
fn writes_match_a_model() {
    let (m, mut v) = volume(8192);
    let mut rng = Rng(42);
    let h = v.create("f", false, 0o644, 0, 0).unwrap();
    let mut model: Vec<u8> = Vec::new();
    for step in 0..1500 {
        match rng.below(12) {
            0 => {
                let size = rng.below(600_000);
                v.truncate(h, size).unwrap();
                model.resize(size as usize, 0);
            }
            1 => v.sync().unwrap(),
            2 if step % 5 == 0 => {
                v.unmount().unwrap();
                v = Volume::mount(m.clone(), 1).unwrap();
            }
            _ => {
                let at = rng.below(500_000) as usize;
                let len = 1 + rng.below(if step % 3 == 0 { 70_000 } else { 300 }) as usize;
                let data = rng.bytes(len);
                model.resize(model.len().max(at + len), 0);
                model[at..at + len].copy_from_slice(&data);
                write_all(&mut v, h, at as u64, &data);
            }
        }
        if step % 100 == 0 {
            assert!(contents(&mut v, h) == model, "step {step}");
            sound(&mut v);
        }
    }
    assert!(contents(&mut v, h) == model);
}

#[test]
fn many_names() {
    let (m, mut v) = volume(16384);
    v.create("d", true, 0o755, 0, 0).unwrap();
    for i in 0..5000 {
        file(&mut v, &format!("d/File numero {i}.txt"), format!("{i}").as_bytes());
    }
    assert_eq!(list(&mut v, "d").len(), 5000);
    sound(&mut v);
    v.unmount().unwrap();
    let mut v = Volume::mount(m, 1).unwrap();
    for i in (0..5000).rev() {
        let h = v.lookup(&format!("d/file NUMERO {i}.txt")).unwrap();
        if i % 500 == 0 {
            assert_eq!(contents(&mut v, h), format!("{i}").as_bytes());
        }
        v.remove(&format!("d/File numero {i}.txt")).unwrap();
        if i % 1000 == 0 {
            sound(&mut v);
        }
    }
    assert!(list(&mut v, "d").is_empty());
    v.remove("d").unwrap();
    v.sync().unwrap();
    let r = v.check(true).unwrap();
    // One node is left of the tree.
    assert_eq!(r.blocks, v.store.sb.first + 1);
}

#[test]
fn snapshots() {
    let (m, mut v) = volume(8192);
    let old = Rng(1).bytes(300_000);
    let h = file(&mut v, "a.bin", &old);
    file(&mut v, "gone.txt", b"still here");
    let free = v.space().1;
    v.create_snapshot("prima").unwrap();
    assert_eq!(v.create_snapshot("PRIMA").unwrap_err(), Error::Exists);
    assert!(free - v.space().1 < 100_000, "a snapshot takes no space");
    let new = Rng(2).bytes(50_000);
    write_all(&mut v, h, 100_000, &new);
    v.remove("gone.txt").unwrap();
    v.create_snapshot("dopo").unwrap();
    v.truncate(h, 10).unwrap();
    sound(&mut v);
    v.unmount().unwrap();
    let mut v = Volume::mount(m, 1).unwrap();
    let read = |v: &mut Volume<Mem>, p: &str| {
        let h = v.lookup(p).unwrap();
        contents(v, h)
    };
    assert!(read(&mut v, ".snapshots/prima/a.bin") == old);
    assert_eq!(read(&mut v, ".snapshots/prima/gone.txt"), b"still here");
    assert_eq!(v.lookup(".snapshots/dopo/gone.txt"), Err(Error::NotFound));
    let mut mixed = old.clone();
    mixed[100_000..150_000].copy_from_slice(&new);
    assert!(read(&mut v, ".snapshots/dopo/a.bin") == mixed);
    let s = v.lookup(".snapshots/prima/a.bin").unwrap();
    assert_eq!(v.write(s, 0, b"x"), Err(Error::ReadOnly));
    assert_eq!(v.create(".snapshots/prima/n", false, 0, 0, 0), Err(Error::ReadOnly));
    // Back and forth: every snapshot stays.
    v.restore_snapshot("prima").unwrap();
    assert!(read(&mut v, "a.bin") == old);
    assert_eq!(read(&mut v, "gone.txt"), b"still here");
    sound(&mut v);
    v.restore_snapshot("dopo").unwrap();
    assert!(read(&mut v, "a.bin") == mixed);
    sound(&mut v);
    v.delete_snapshot("prima").unwrap();
    assert!(read(&mut v, ".snapshots/dopo/a.bin") == mixed);
    sound(&mut v);
    v.delete_snapshot("dopo").unwrap();
    assert!(read(&mut v, "a.bin") == mixed);
    sound(&mut v);
    v.remove("a.bin").unwrap();
    v.remove("gone.txt").unwrap_err();
    sound(&mut v);
}

#[test]
fn a_full_volume_can_be_emptied() {
    let (_, mut v) = volume(2048);
    let block = vec![5u8; 65536];
    let mut n = 0;
    'fill: loop {
        let h = match v.create(&format!("f{n}"), false, 0o644, 0, 0) {
            Ok(h) => h,
            Err(e) => {
                assert_eq!(e, Error::NoSpace);
                break;
            }
        };
        n += 1;
        for i in 0..8 {
            if let Err(e) = v.write(h, i * 65536, &block) {
                assert_eq!(e, Error::NoSpace);
                break 'fill;
            }
        }
    }
    assert!(n > 5);
    // Everything is held by a snapshot: removing files frees nothing, but
    // the snapshot can go.
    while v.create_snapshot("s").is_err() {
        n -= 1;
        v.remove(&format!("f{n}")).unwrap();
        v.sync().unwrap();
    }
    for i in 0..n {
        let _ = v.remove(&format!("f{i}"));
    }
    v.delete_snapshot("s").unwrap();
    sound(&mut v);
    for name in list(&mut v, "") {
        v.remove(&name).unwrap();
    }
    v.sync().unwrap();
    let (total, free) = v.space();
    assert!(total - free <= 2 * BLOCK as u64, "{total} {free}");
}

#[test]
fn damage_is_reported() {
    let (m, mut v) = volume(4096);
    let data = Rng(9).bytes(40_000);
    let h = file(&mut v, "a", &data);
    let other = file(&mut v, "b", b"fine");
    v.sync().unwrap();
    let at = {
        let d = m.data.borrow();
        *d.iter().find(|(_, b)| b[..] == data[8192..12288]).unwrap().0
    };
    m.data.borrow_mut().get_mut(&at).unwrap()[77] ^= 1;
    let mut out = [0u8; 4096];
    assert_eq!(v.read(h, 8192, &mut out), Err(Error::Corrupt));
    assert_eq!(v.read(h, 4096, &mut out), Ok(4096));
    assert_eq!(contents(&mut v, other), b"fine");
    assert_eq!(v.check(true).unwrap().problems.len(), 1);
    // A damaged free space map is made again.
    v.unmount().unwrap();
    let map = Super::decode(&m.data.borrow()[&0]).unwrap().bitmap.0;
    m.data.borrow_mut().get_mut(&map).unwrap()[40] ^= 0xff;
    let mut v = Volume::mount(m.clone(), 1).unwrap();
    write_all(&mut v, h, 8192, &data[8192..12288]);
    assert!(contents(&mut v, h) == data);
    sound(&mut v);
    // Either superblock is enough.
    v.unmount().unwrap();
    m.data.borrow_mut().get_mut(&0).unwrap()[50] ^= 1;
    assert!(Volume::mount(m.clone(), 1).is_ok());
    m.data.borrow_mut().get_mut(&1).unwrap()[50] ^= 1;
    assert_eq!(Volume::mount(m, 1).err(), Some(Error::NotFoddiFs));
}

#[test]
fn damaged_volumes_never_panic() {
    let (m, mut v) = volume(1024);
    for i in 0..60 {
        file(&mut v, &format!("file {i}"), &Rng(i + 1).bytes(5000));
    }
    v.create_snapshot("s").unwrap();
    v.unmount().unwrap();
    let good = m.data.borrow().clone();
    let used: Vec<u64> = good.keys().copied().collect();
    let mut rng = Rng(77);
    for _ in 0..400 {
        let mut bad = good.clone();
        for _ in 0..1 + rng.below(4) {
            let b = used[rng.below(used.len() as u64) as usize];
            let i = rng.below(BLOCK as u64) as usize;
            bad.get_mut(&b).unwrap()[i] ^= 1 << rng.below(8);
        }
        if let Ok(mut v) = Volume::mount(Mem::with(1024, bad), 1) {
            let _ = v.check(true);
            let _ = v.create("new", false, 0, 0, 0);
            let _ = v.remove("file 3");
            let _ = v.sync();
        }
    }
}

#[test]
fn a_failing_disk_keeps_the_last_commit() {
    let (m, mut v) = volume(4096);
    let h = file(&mut v, "a", b"one");
    v.sync().unwrap();
    for n in 0..6 {
        *m.fail_after.borrow_mut() = Some(n);
        let r = v.write(h, 0, &[b'0' + n as u8; 3]).and_then(|_| v.sync());
        *m.fail_after.borrow_mut() = None;
        drop(v);
        v = Volume::mount(m.clone(), 1).unwrap();
        sound(&mut v);
        if r.is_ok() {
            assert_eq!(contents(&mut v, h), [b'0' + n as u8; 3]);
        }
    }
}

#[test]
fn lost_changes_are_reported() {
    let (m, mut v) = volume(4096);
    let h = file(&mut v, "a", b"one");
    v.sync().unwrap();
    v.write(h, 0, b"two").unwrap();
    *m.fail_after.borrow_mut() = Some(0);
    assert_eq!(v.write(h, 9000, b"x"), Err(Error::Io));
    *m.fail_after.borrow_mut() = None;
    assert_eq!(v.sync(), Err(Error::Io));
    assert_eq!(contents(&mut v, h), b"one");
    v.sync().unwrap();
    sound(&mut v);
}

#[test]
fn permissions() {
    let (m, mut v) = volume(4096);
    let h = v.create("a", false, 0o640, 10, 20).unwrap();
    let access = vec![
        Access { group: false, id: 30, rights: 6 },
        Access { group: true, id: 40, rights: 4 },
        Access { group: false, id: 31, rights: 0 },
    ];
    v.set_attributes(h, &Attributes { access: Some(access), ..Default::default() }).unwrap();
    v.unmount().unwrap();
    let mut v = Volume::mount(m, 1).unwrap();
    let i = v.stat(h).unwrap();
    assert_eq!((i.mode(), i.owner, i.group), (0o640, 10, 20));
    let may = |id, groups: &[u32], rights| {
        i.rights(&User { id, groups, administrator: false }) & rights == rights
    };
    assert!(may(10, &[], 6) && !may(10, &[], 1));
    assert!(may(11, &[20], 4) && !may(11, &[20], 2) && !may(11, &[], 4));
    assert!(may(30, &[], 6) && may(12, &[40], 4) && !may(12, &[40], 2));
    // Named with no rights: kept out though the group may read.
    assert!(!may(31, &[20, 40], 4));
    assert_eq!(i.rights(&User { id: 99, groups: &[], administrator: true }), 7);
}

#[test]
fn permissions_along_a_path() {
    const AS_ABOVE: Attributes =
        Attributes { owner: None, group: None, mode: Some(0o777), modified: None, access: None };
    let own = |access: Vec<Access>| Attributes {
        mode: Some(OWN | 0o700),
        access: Some(access),
        ..Default::default()
    };
    let user = |id| User { id, groups: &[], administrator: false };
    let (anna, bruno) = (user(10), user(11));
    let may = |id, rights| Access { group: false, id, rights };
    let (_, mut v) = volume(4096);
    for d in ["family", "family/anna", "family/anna/letters", "open"] {
        v.create(d, true, 0o755, 0, 0).unwrap();
    }
    v.create("family/anna/letters/one", false, 0o644, 0, 0).unwrap();
    v.create("open/two", false, 0o600, 0, 0).unwrap();
    let rights = |v: &mut Volume<Mem>, p: &str, u: &User| v.walk(p, Some(u)).map(|(_, r)| r);

    // As made, nothing has permissions of its own: all open.
    assert_eq!(rights(&mut v, "open/two", &bruno), Ok(7));
    assert_eq!(rights(&mut v, "family/anna/letters/one", &bruno), Ok(7));
    v.create_snapshot("before").unwrap();

    // Bruno may only look into `family`, and `anna` in it is Anna's.
    let family = v.lookup("family").unwrap();
    v.set_attributes(family, &own(vec![may(10, 5), may(11, 5)])).unwrap();
    let hers = v.lookup("family/anna").unwrap();
    v.set_attributes(hers, &own(vec![may(10, 7)])).unwrap();
    assert_eq!(rights(&mut v, "family", &bruno), Ok(5));
    assert_eq!(rights(&mut v, "family/anna", &bruno), Ok(0));
    assert_eq!(rights(&mut v, "family/anna/letters", &bruno), Err(Error::Denied));
    assert_eq!(rights(&mut v, "family/anna/missing", &bruno), Err(Error::Denied));
    assert_eq!(rights(&mut v, "family/anna/letters/one", &anna), Ok(7));
    assert_eq!(rights(&mut v, "family", &user(12)), Ok(0));
    let boss = User { administrator: true, ..bruno };
    assert_eq!(rights(&mut v, "family/anna/letters/one", &boss), Ok(7));
    assert!(v.lookup("family/anna/letters/one").is_ok());

    // Changing names takes the directory and the thing itself.
    assert_eq!(v.may_change("family/new", &anna), Err(Error::Denied));
    assert_eq!(v.may_change("family/anna", &anna), Err(Error::Denied));
    assert_eq!(v.may_change("family/anna/new", &anna), Ok(()));
    assert_eq!(v.may_change("family/anna/letters", &bruno), Err(Error::Denied));
    assert_eq!(v.may_change("open/two", &bruno), Ok(()));
    let two = v.lookup("open/two").unwrap();
    v.set_attributes(two, &own(vec![may(11, 4)])).unwrap();
    assert_eq!(v.may_change("open/two", &bruno), Err(Error::Denied));
    assert_eq!(v.may_change("family", &bruno), Err(Error::Denied));

    // What was closed since is closed in the snapshot too.
    assert_eq!(rights(&mut v, ".snapshots/before/family/anna", &bruno), Ok(0));
    let old = ".snapshots/before/family/anna/letters/one";
    assert_eq!(rights(&mut v, old, &bruno), Err(Error::Denied));
    // `family` lets Anna only read, then as now.
    assert_eq!(rights(&mut v, old, &anna), Ok(5));
    assert_eq!(rights(&mut v, ".snapshots/before/open/two", &anna), Ok(0));

    // Permissions kept by a mount, opened again, and closed in a snapshot
    // although open today.
    v.create_snapshot("closed").unwrap();
    let m = v.unmount().unwrap();
    let mut v = Volume::mount(m, 1).unwrap();
    assert_eq!(rights(&mut v, "family/anna/letters", &bruno), Err(Error::Denied));
    v.set_attributes(hers, &AS_ABOVE).unwrap();
    v.set_attributes(family, &AS_ABOVE).unwrap();
    assert_eq!(rights(&mut v, "family/anna/letters/one", &bruno), Ok(7));
    assert_eq!(
        rights(&mut v, ".snapshots/closed/family/anna/letters/one", &bruno),
        Err(Error::Denied)
    );
    assert_eq!(rights(&mut v, old, &bruno), Ok(7));
}

/// A deterministic mix of operations; calls `synced` after each sync.
fn workload(v: &mut Volume<Mem>, steps: u64, mut synced: impl FnMut(&mut Volume<Mem>, bool)) {
    let mut rng = Rng(1234);
    // Whether something else than a sync committed since the last one.
    let mut other = false;
    for _ in 0..steps {
        v.store.rewind();
        let name = format!("f{}", rng.below(12));
        match rng.below(10) {
            0 => drop(v.remove(&name)),
            1 => drop(v.rename(&name, &format!("d/f{}", rng.below(12)))),
            2 => {
                other = true;
                let s = format!("s{}", rng.below(2));
                if v.create_snapshot(&s).is_err() {
                    v.delete_snapshot(&s).unwrap();
                }
            }
            3 => {
                if let Ok(h) = v.lookup(&name) {
                    v.truncate(h, rng.below(30_000)).unwrap();
                }
            }
            _ => {
                let h = match v.lookup(&name) {
                    Ok(h) => h,
                    Err(_) => v.create(&name, false, 0o644, 0, 0).unwrap(),
                };
                let n = 1 + rng.below(20_000) as usize;
                let at = rng.below(40_000);
                let data = rng.bytes(n);
                v.write(h, at, &data).unwrap();
            }
        }
        if rng.below(3) == 0 {
            v.sync().unwrap();
            synced(v, other);
            other = false;
        }
    }
}

/// Every file of the live tree and of the snapshots with its contents.
fn everything(v: &mut Volume<Mem>) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut dirs = vec![String::new()];
    for s in v.snapshots().to_vec() {
        dirs.push(format!(".snapshots/{}", s.name));
    }
    while let Some(d) = dirs.pop() {
        for name in list(v, &d) {
            let path = format!("{d}/{name}");
            let h = v.lookup(&path).unwrap();
            if v.stat(h).unwrap().is_dir() {
                dirs.push(path);
            } else {
                let c = contents(v, h);
                out.insert(path, c);
            }
        }
    }
    out
}

/// The power goes away after every single write, with any part of the
/// writes since the last flush on the disk: the volume must always open,
/// be sound and hold at least what the last sync had made permanent.
#[test]
fn power_cuts() {
    const BLOCKS: u64 = 1024;
    let (m, mut v) = volume(BLOCKS);
    v.create("d", true, 0o755, 0, 0).unwrap();
    v.sync().unwrap();
    let start = m.data.borrow().clone();
    *m.log.borrow_mut() = Some(Vec::new());
    // What the volume held at each sync, by the length of the log.
    let mut states = vec![(0, everything(&mut v), true)];
    let log = m.log.clone();
    workload(&mut v, 260, |v, other| {
        let at = log.borrow().as_ref().unwrap().len();
        states.push((at, everything(v), other));
    });
    let log = m.log.borrow_mut().take().unwrap();
    assert!(log.len() > 1000, "{}", log.len());
    let mut rng = Rng(5);
    let mut safe = start;
    let mut waiting: Vec<(u64, Vec<u8>)> = Vec::new();
    let mut compared = 0;
    for (i, e) in log.iter().enumerate() {
        match e {
            Event::Flush => {
                safe.extend(waiting.drain(..));
            }
            Event::Write(b, d) => waiting.push((*b, d.clone())),
        }
        // Nothing, everything and two random parts of what waits; the
        // last one also with a block of which only some sectors arrived.
        for way in 0..4 {
            let mut disk = safe.clone();
            for (b, d) in &waiting {
                if way == 1 || way > 1 && rng.below(2) == 0 {
                    disk.insert(*b, d.clone());
                } else if way == 3 {
                    let old = disk.entry(*b).or_insert_with(|| vec![0; BLOCK]);
                    for s in 0..8 {
                        if rng.below(2) == 0 {
                            old[s * 512..][..512].copy_from_slice(&d[s * 512..][..512]);
                        }
                    }
                }
            }
            let mut v = Volume::mount(Mem::with(BLOCKS, disk), 1).unwrap();
            if way != 1 || i % 8 == 0 {
                sound(&mut v);
            }
            // Between two syncs it is what one or the other left. (Making
            // or deleting a snapshot commits too: those stretches are
            // only checked for soundness and at their end.)
            let k = states.iter().rposition(|(at, ..)| *at <= i + 1).unwrap();
            let next = states.get(k + 1);
            if states[k].0 == i + 1 || next.is_some_and(|n| !n.2) {
                let now = everything(&mut v);
                let new = states[k].0 < i + 1 && next.is_some_and(|n| now == n.1);
                assert!(new || now == states[k].1, "event {i}, way {way}");
                compared += 1;
            }
        }
    }
    assert!(compared > 1000, "{compared}");
}

/// S5's own test, on a disk that keeps only checksums of file data: a 5 GB
/// file is written, with a power cut in the middle.
#[test]
fn five_gigabytes() {
    const SIZE: u64 = 5 << 30;
    const CUT: u64 = (3 << 30) + (33 << 20);
    let pattern = |at: u64, out: &mut [u8]| {
        for (i, w) in out.chunks_exact_mut(8).enumerate() {
            w.copy_from_slice(&(at + i as u64 * 8).wrapping_mul(0x9e37_79b9).to_le_bytes());
        }
    };
    /// File data is a pattern that follows from its first word.
    #[derive(Clone)]
    struct Big(Rc<RefCell<BTreeMap<u64, Vec<u8>>>>);
    impl Device for Big {
        fn blocks(&self) -> u64 {
            (6 << 30) / BLOCK as u64
        }
        fn read(&mut self, block: u64, out: &mut [u8]) -> Result<(), Error> {
            for (i, b) in out.chunks_exact_mut(BLOCK).enumerate() {
                b.fill(0);
                match self.0.borrow().get(&(block + i as u64)) {
                    Some(d) if d.len() == 8 => {
                        let v = u64::from_le_bytes(d[..].try_into().unwrap());
                        for (k, w) in b.chunks_exact_mut(8).enumerate() {
                            let v = v.wrapping_add((k as u64 * 8).wrapping_mul(0x9e37_79b9));
                            w.copy_from_slice(&v.to_le_bytes());
                        }
                    }
                    Some(d) => b.copy_from_slice(d),
                    None => {}
                }
            }
            Ok(())
        }
        fn write(&mut self, block: u64, data: &[u8]) -> Result<(), Error> {
            for (i, b) in data.chunks_exact(BLOCK).enumerate() {
                let w = |k: usize| u64::from_le_bytes(b[k * 8..k * 8 + 8].try_into().unwrap());
                let is_data = w(1).wrapping_sub(w(0)) == 8 * 0x9e37_79b9
                    && w(511).wrapping_sub(w(0)) == 511 * 8 * 0x9e37_79b9;
                let keep = if is_data { b[..8].to_vec() } else { b.to_vec() };
                self.0.borrow_mut().insert(block + i as u64, keep);
            }
            Ok(())
        }
        fn flush(&mut self) -> Result<(), Error> {
            Ok(())
        }
    }
    let disk = Big(Rc::default());
    let mut v = Volume::format(disk.clone(), [3; 32], "", 0).unwrap();
    let h = v.create("grande.bin", false, 0o644, 0, 0).unwrap();
    let mut buf = vec![0u8; 1 << 20];
    let mut at = 0;
    while at < CUT {
        pattern(at, &mut buf);
        at += v.write(h, at, &buf).unwrap().0 as u64;
    }
    // Power cut: what is in memory is gone.
    drop(v);
    let mut v = Volume::mount(disk.clone(), 1).unwrap();
    sound(&mut v);
    at = v.stat(h).unwrap().size;
    assert!(at < CUT && at > CUT - (80 << 20), "{at}");
    while at < SIZE {
        pattern(at, &mut buf);
        at += v.write(h, at, &buf).unwrap().0 as u64;
    }
    v.unmount().unwrap();
    let mut v = Volume::mount(disk, 1).unwrap();
    assert_eq!(v.stat(h).unwrap().size, SIZE);
    let mut want = vec![0u8; 1 << 20];
    for at in (0..SIZE).step_by(1 << 20) {
        assert_eq!(v.read(h, at, &mut buf).unwrap(), 1 << 20);
        pattern(at, &mut want);
        assert!(buf == want, "at {at}");
    }
    sound(&mut v);
    v.remove("grande.bin").unwrap();
    v.sync().unwrap();
    sound(&mut v);
    assert!(v.space().0 - v.space().1 < 100_000);
}
