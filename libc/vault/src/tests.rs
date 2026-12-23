use crate::keyfile::{FILE, KeyFile};
use crate::secrets::{COUNT_MAX, FILE_MAX, NAME_MAX, Secrets, VALUE_MAX, app_key};
use crate::*;
use alloc::string::String;
use std::collections::BTreeMap;
use std::io::Read;

/// Cheap enough for tests.
const COST: Cost = Cost { memory: 8, passes: 1, lanes: 1 };

/// Random bytes of this run: no key or password is written in the
/// repository.
fn random(out: &mut [u8]) {
    std::fs::File::open("/dev/urandom").unwrap().read_exact(out).unwrap();
}

fn word() -> String {
    let mut raw = [0u8; 12];
    random(&mut raw);
    raw.iter().map(|b| (b'a' + b % 26) as char).collect()
}

fn key() -> [u8; KEY] {
    let mut k = [0; KEY];
    random(&mut k);
    k
}

/// A disk in memory that loses power after a number of writes.
#[derive(Clone, Default)]
struct Disk {
    files: BTreeMap<String, Vec<u8>>,
    /// Changes left before the power goes; a cut write leaves half a file.
    left: Option<usize>,
    missing: bool,
}

impl Disk {
    /// Whether the next change still happens, and whether it is the one
    /// that is cut.
    fn step(&mut self) -> (bool, bool) {
        match self.left.as_mut() {
            None => (true, false),
            Some(0) => (false, false),
            Some(n) => {
                *n -= 1;
                (true, *n == 0)
            }
        }
    }
}

impl Files for Disk {
    fn read(&mut self, name: &str) -> Option<Vec<u8>> {
        self.files.get(name).cloned()
    }
    fn write(&mut self, name: &str, data: &[u8]) -> Result<(), i64> {
        if self.missing {
            return Err(NO_DISK);
        }
        let (go, cut) = self.step();
        if !go {
            return Err(-5);
        }
        let n = if cut { data.len() / 2 } else { data.len() };
        self.files.insert(name.into(), data[..n].to_vec());
        if cut { Err(-5) } else { Ok(()) }
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<(), i64> {
        if !self.step().0 {
            return Err(-5);
        }
        let f = self.files.remove(from).ok_or(-2)?;
        self.files.insert(to.into(), f);
        Ok(())
    }
    fn erase(&mut self, name: &str) -> Result<(), i64> {
        // Two changes: the zeroes, then the removal.
        if !self.step().0 {
            return Err(-5);
        }
        let n = self.files.get(name).ok_or(-2)?.len();
        self.files.insert(name.into(), std::vec![0; n]);
        if !self.step().0 {
            return Err(-5);
        }
        self.files.remove(name);
        Ok(())
    }
    fn random(&mut self, out: &mut [u8]) {
        random(out);
    }
}

fn load(d: &Disk) -> Vault<Disk> {
    Vault::load(Disk { left: None, ..d.clone() }, COST)
}

fn holds(d: &Disk, secret: &[u8]) -> bool {
    d.files.values().any(|f| f.windows(secret.len()).any(|w| w == secret))
}

#[test]
fn a_password_hides_the_key() {
    let (p, wrong, code) = (word(), word(), word());
    let mut v = load(&Disk::default());
    assert!(v.is_open() && !v.has_password());
    let k = v.key().unwrap();
    assert!(holds(&v.files, &k), "without a password the key is on the disk");
    assert_eq!(load(&v.files).key(), Ok(k));
    assert_eq!(v.sign_in(&p), Err(Error::NoPassword));

    v.set_password("", &p, &code).unwrap();
    assert!(v.is_open(), "setting a password does not lock");
    assert_eq!(v.key(), Ok(k));
    assert!(!holds(&v.files, &k) && !holds(&v.files, p.as_bytes()));
    assert!(!holds(&v.files, code.as_bytes()));
    assert_eq!(v.files.files.keys().collect::<Vec<_>>(), [USER_KEYS, USER_KEYS_COPY]);

    let mut v = load(&v.files);
    assert!(v.has_password() && !v.is_open());
    assert_eq!(v.key(), Err(Error::Locked));
    assert_eq!(v.sign_in(&wrong), Err(Error::Wrong));
    assert_eq!(v.sign_in(&code), Err(Error::Wrong), "the code is not a password");
    assert_eq!(v.key(), Err(Error::Locked));
    v.sign_in(&p).unwrap();
    assert_eq!(v.key(), Ok(k));
    // A wrong one later does not lock what is open.
    assert_eq!(v.sign_in(&wrong), Err(Error::Wrong));
    assert_eq!(v.key(), Ok(k));
}

#[test]
fn change_recover_remove() {
    let (p, q, r) = (word(), word(), word());
    let (c1, c2, c3) = (word(), word(), word());
    let mut v = load(&Disk::default());
    let k = v.key().unwrap();
    v.set_password("", &p, &c1).unwrap();
    assert_eq!(v.set_password(&q, &q, &c2), Err(Error::Wrong));
    assert_eq!(v.set_password(&p, "short", &c2), Err(Error::Invalid));
    v.set_password(&p, &q, &c2).unwrap();

    let mut v = load(&v.files);
    assert_eq!(v.sign_in(&p), Err(Error::Wrong));
    assert_eq!(v.recover(&c1, &r, &c3), Err(Error::Wrong), "the old code is gone");
    v.recover(&c2, &r, &c3).unwrap();
    assert_eq!(v.key(), Ok(k));

    let mut v = load(&v.files);
    assert_eq!(v.remove_password(&q), Err(Error::Wrong));
    v.remove_password(&r).unwrap();
    assert!(v.is_open() && !v.has_password());
    assert_eq!(v.files.files.keys().collect::<Vec<_>>(), [DEVICE_KEY]);
    assert_eq!(load(&v.files).key(), Ok(k));
}

/// Cuts the power after every change to the disk: at the next start the
/// key still opens, with the old password (or none) or with the new one.
#[test]
fn power_cuts() {
    let (p, q, code) = (word(), word(), word());
    let mut start = load(&Disk::default());
    let k = start.key().unwrap();
    let plain = start.files.clone();
    start.set_password("", &p, &code).unwrap();
    let locked = start.files.clone();

    type Change<'a> = &'a dyn Fn(&mut Vault<Disk>) -> Result<(), Error>;
    let set = |v: &mut Vault<Disk>| v.set_password("", &p, &code);
    let change = |v: &mut Vault<Disk>| v.set_password(&p, &q, &code);
    let remove = |v: &mut Vault<Disk>| v.remove_password(&p);
    let cases: [(&Disk, Change); 3] = [(&plain, &set), (&locked, &change), (&locked, &remove)];
    for (n, (disk, run)) in cases.into_iter().enumerate() {
        let mut finished = false;
        for cut in 0..16 {
            let mut v = load(disk);
            v.files.left = Some(cut);
            let done = run(&mut v).is_ok();
            // Twice: the repair itself leaves a disk that loads.
            let again = load(&v.files);
            let mut v = load(&again.files);
            if v.has_password() {
                assert!(
                    v.sign_in(&p).is_ok() || v.sign_in(&q).is_ok(),
                    "case {n}, cut {cut}: no password opens the key"
                );
                assert!(!holds(&v.files, &k), "case {n}, cut {cut}: the key is readable");
            } else {
                assert_ne!(n, 1, "a password change never leaves no password");
            }
            assert_eq!(v.key(), Ok(k), "case {n}, cut {cut}");
            assert!(!v.files.files.contains_key(USER_KEYS_NEW), "case {n}, cut {cut}");
            finished |= done;
        }
        assert!(finished, "case {n} never ran to its end");
    }
}

#[test]
fn no_disk_and_damage() {
    let p = word();
    let mut v = load(&Disk { missing: true, ..Disk::default() });
    let k = v.key().unwrap();
    assert_eq!(v.key(), Ok(k), "the same key until the machine is turned off");
    assert_eq!(v.set_password("", &p, &word()), Err(Error::Disk(NO_DISK)));
    assert!(!v.has_password());

    let mut d = Disk::default();
    d.files.insert(DEVICE_KEY.into(), std::vec![1; 7]);
    let mut v = load(&d);
    assert!(v.note.is_some());
    let k = v.key().unwrap();
    assert_eq!(load(&v.files).key(), Ok(k));

    let mut d = Disk::default();
    d.files.insert(USER_KEYS.into(), std::vec![0; FILE]);
    let v = load(&d);
    assert!(v.note.is_some() && !v.has_password());
}

#[test]
fn key_file_bytes() {
    let (k, p, code) = (key(), word(), word());
    let f = KeyFile::make(&k, &p, &code, COST, &mut |b| random(b)).unwrap();
    let bytes = f.to_bytes();
    let back = KeyFile::parse(&bytes).unwrap();
    assert_eq!(back.open_password(&p), Ok(k));
    assert_eq!(back.open_recovery(&code), Ok(k));
    assert_eq!(back.open_recovery(&p), Err(Error::Wrong));
    let other = KeyFile::make(&k, &p, &code, COST, &mut |b| random(b)).unwrap();
    assert_ne!(other.to_bytes()[16..], bytes[16..], "new salts each time");
    // Any changed byte: refused, or it opens with neither or only one.
    for i in 0..FILE {
        let mut bad = bytes;
        bad[i] ^= 1;
        if let Some(f) = KeyFile::parse(&bad) {
            assert!(f.open_password(&p).is_err() || f.open_recovery(&code).is_err(), "byte {i}");
        }
        assert!(KeyFile::parse(&bytes[..i]).is_none());
    }
    // Costs beyond reason are a damaged file, not an endless wait.
    let mut bad = bytes;
    bad[8..12].fill(0xff);
    assert!(KeyFile::parse(&bad).is_none());
}

#[test]
fn passwords() {
    assert!(valid_password("abcdefgh") && valid_password("àèìòùéçñ"));
    assert!(!valid_password("abcdefg") && !valid_password("abcd\nefgh"));
    assert!(!valid_password(&"x".repeat(PASSWORD_MAX + 1)));
}

#[test]
fn app_secrets() {
    let device = key();
    let (k, other) = (app_key(&device, 1), app_key(&device, 2));
    assert_ne!(k, other);
    let (a, b) = (word(), word());
    let mut s = Secrets::default();
    assert!(s.put(b"account/1", a.as_bytes()) && s.put(b"account/2", b"x"));
    assert!(s.put(b"account/2", b.as_bytes()), "replaces");
    let file = s.seal(&k, &mut |b| random(b));
    for secret in [a.as_bytes(), b.as_bytes(), b"account"] {
        assert!(!file.windows(secret.len()).any(|w| w == secret));
    }
    let mut s = Secrets::open(&k, &file).unwrap();
    assert_eq!(s.get(b"account/1"), Some(a.as_bytes()));
    assert_eq!(s.get(b"account/2"), Some(b.as_bytes()));
    assert_eq!(s.get(b"account/3"), None);
    assert!(Secrets::open(&other, &file).is_none(), "another app's key");
    for i in 0..file.len() {
        let mut bad = file.clone();
        bad[i] ^= 1;
        assert!(Secrets::open(&k, &bad).is_none(), "byte {i}");
    }
    assert!(s.delete(b"account/1") && !s.delete(b"account/1") && s.delete(b"account/2"));
    assert!(s.is_empty());

    assert!(!s.put(b"", b"x") && !s.put(&[b'n'; NAME_MAX + 1], b"x"));
    assert!(!s.put(b"n", &[0; VALUE_MAX + 1]));
    for i in 0..COUNT_MAX {
        let mut name = [b'n'; NAME_MAX];
        name[0] = i as u8;
        assert!(s.put(&name, &[7; VALUE_MAX]));
    }
    assert!(!s.put(b"one more", b"x"));
    let file = s.seal(&k, &mut |b| random(b));
    assert_eq!(file.len(), FILE_MAX);
    assert!(Secrets::open(&k, &file).is_some());
}

#[test]
fn the_copy_replaces_a_damaged_file() {
    let (p, q, code) = (word(), word(), word());
    let mut v = load(&Disk::default());
    let k = v.key().unwrap();
    v.set_password("", &p, &code).unwrap();
    for damage in [None, Some(std::vec![0; FILE]), Some(std::vec![1; 9])] {
        let mut d = v.files.clone();
        match damage {
            None => d.files.remove(USER_KEYS),
            Some(bytes) => d.files.insert(USER_KEYS.into(), bytes),
        };
        let mut v = load(&d);
        assert!(v.note.is_some() && v.has_password());
        v.sign_in(&p).unwrap();
        assert_eq!(v.key(), Ok(k));
        assert_eq!(v.files.files[USER_KEYS], v.files.files[USER_KEYS_COPY]);
    }
    // The copy follows a change, and goes with the password.
    v.set_password(&p, &q, &code).unwrap();
    v.files.files.remove(USER_KEYS);
    let mut v = load(&v.files);
    assert_eq!(v.sign_in(&p), Err(Error::Wrong));
    v.remove_password(&q).unwrap();
    assert_eq!(v.files.files.keys().collect::<Vec<_>>(), [DEVICE_KEY]);
}

#[test]
fn files_key() {
    let (device, other) = (key(), key());
    let mut d = Disk::default();
    assert!(files::load(&mut d, &device).unwrap().is_none());
    let k = files::switch(&mut d, &device, true).unwrap().key;
    assert!(!holds(&d, &k));
    let found = files::load(&mut d, &device).unwrap().unwrap();
    assert!(found.on && found.key == k);
    // Under another device key: refused, and nothing is written over it.
    let before = d.files.clone();
    assert_eq!(files::load(&mut d, &other).err(), Some(Error::Wrong));
    assert_eq!(files::switch(&mut d, &other, true).err(), Some(Error::Wrong));
    assert_eq!(d.files, before);
    // A damaged file comes back from the copy.
    d.files.get_mut(files::FILES_KEY).unwrap()[30] ^= 1;
    assert_eq!(files::load(&mut d, &device).unwrap().unwrap().key, k);
    assert_eq!(d.files, before);
    // Off keeps the key, which is needed to change the files back.
    let off = files::switch(&mut d, &device, false).unwrap();
    assert!(!off.on && off.key == k);
}

/// Whatever a power cut leaves, the key of files that may be encrypted is
/// still there.
#[test]
fn files_key_power_cuts() {
    let device = key();
    let mut on = Disk::default();
    let k = files::switch(&mut on, &device, true).unwrap().key;
    let mut finished = false;
    for cut in 0..10 {
        let mut d = Disk { left: Some(cut), ..on.clone() };
        finished |= files::switch(&mut d, &device, false).is_ok();
        let mut d = Disk { left: None, ..d };
        let found = files::load(&mut d, &device).unwrap().expect("a key");
        assert_eq!(found.key, k, "cut {cut}");
        assert!(!d.files.contains_key(files::FILES_KEY_NEW), "cut {cut}");
        assert_eq!(d.files[files::FILES_KEY], d.files[files::FILES_KEY_COPY], "cut {cut}");
        // The first time: no key yet, or one that counts. Half a file does
        // not stop the user from trying again.
        let mut d = Disk { left: Some(cut), ..Disk::default() };
        let made = files::switch(&mut d, &device, true).map(|f| f.key);
        let mut d = Disk { left: None, ..d };
        if let Ok(made) = made {
            assert_eq!(files::load(&mut d, &device).unwrap().unwrap().key, made);
        }
        assert!(files::switch(&mut d, &device, true).is_ok(), "first time, cut {cut}");
    }
    assert!(finished);
}
