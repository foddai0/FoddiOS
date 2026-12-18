//! The registry: a tree of keys holding named values, kept in files.
//!
//! Each hive is one file in FoddiOS's own format under
//! `C:\FoddiOS\Registry` (`user.reg` for HKEY_CURRENT_USER, `machine.reg`
//! for HKEY_LOCAL_MACHINE), so programs see their settings again after a
//! restart and other processes see them too. A hive is read again from
//! its file before each operation and written back after each change
//! (the whole file). Processes take turns through a named mutex of the
//! winobj server (`hive_lock`), so a change is never lost to another
//! process writing the same hive, and nobody reads a hive half written.
//! Without a disk the registry lives in memory, per process.
//!
//! A few values that programs commonly read about the system are built
//! in (see `defaults`); they can be read but not changed.
//!
//! File format (little-endian): the magic `FODREG1\0`, then the root key.
//! A key is its name (u32 length + UTF-8), its values (u32 count, each a
//! name, a u32 type and the data as u32 length + bytes) and its subkeys
//! (u32 count, each a key). String data is stored as Windows stores it,
//! in UTF-16 with a terminating NUL.

use crate::files;
use alloc::string::String;
use alloc::vec::Vec;

pub const REG_SZ: u32 = 1;
pub const REG_EXPAND_SZ: u32 = 2;
pub const REG_BINARY: u32 = 3;
pub const REG_DWORD: u32 = 4;
pub const REG_MULTI_SZ: u32 = 7;
pub const REG_QWORD: u32 = 11;

#[derive(Clone)]
pub struct Value {
    pub name: String,
    pub kind: u32,
    pub data: Vec<u8>,
}

#[derive(Clone, Default)]
pub struct Key {
    pub name: String,
    pub values: Vec<Value>,
    pub subkeys: Vec<Key>,
}

impl Key {
    fn new(name: &str) -> Key {
        Key { name: name.into(), ..Key::default() }
    }

    pub fn subkey(&self, name: &str) -> Option<&Key> {
        self.subkeys.iter().find(|k| k.name.eq_ignore_ascii_case(name))
    }

    fn subkey_mut(&mut self, name: &str) -> Option<&mut Key> {
        self.subkeys.iter_mut().find(|k| k.name.eq_ignore_ascii_case(name))
    }

    pub fn value(&self, name: &str) -> Option<&Value> {
        self.values.iter().find(|v| v.name.eq_ignore_ascii_case(name))
    }

    /// The key at `path` below this one.
    pub fn find(&self, path: &[String]) -> Option<&Key> {
        path.iter().try_fold(self, |k, part| k.subkey(part))
    }

    fn find_mut(&mut self, path: &[String]) -> Option<&mut Key> {
        path.iter().try_fold(self, |k, part| k.subkey_mut(part))
    }
}

/// The hives FoddiOS keeps.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Hive {
    CurrentUser,
    LocalMachine,
}

impl Hive {
    fn file(self) -> &'static str {
        match self {
            Hive::CurrentUser => "C:\\FoddiOS\\Registry\\user.reg",
            Hive::LocalMachine => "C:\\FoddiOS\\Registry\\machine.reg",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// Splits "A\\B\\\\C" into ["A", "B", "C"].
pub fn split(path: &str) -> Vec<String> {
    path.split('\\').filter(|p| !p.is_empty()).map(String::from).collect()
}

// ---- Built-in values -------------------------------------------------------

fn utf16z(s: &str) -> Vec<u8> {
    s.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes).collect()
}

/// Values every Windows system has, read-only.
fn defaults(hive: Hive) -> Key {
    let mut root = Key::new("");
    if hive == Hive::LocalMachine {
        let mut cv = Key::new("CurrentVersion");
        let text = |name: &str, s: &str| Value { name: name.into(), kind: REG_SZ, data: utf16z(s) };
        let dword = |name: &str, n: u32| Value {
            name: name.into(),
            kind: REG_DWORD,
            data: n.to_le_bytes().into(),
        };
        cv.values = alloc::vec![
            text("ProductName", "FoddiOS"),
            text("CurrentVersion", "6.3"),
            text("CurrentBuild", "19045"),
            text("CurrentBuildNumber", "19045"),
            dword("CurrentMajorVersionNumber", 10),
            dword("CurrentMinorVersionNumber", 0),
            // Windows 10 22H2, as `RtlGetVersion` says (`api/version.rs`).
            text("DisplayVersion", "22H2"),
            text("ReleaseId", "2009"),
            dword("UBR", 0),
            // Programs that want to know they run on FoddiOS look here.
            text("FoddiOS", "Windows subsystem of FoddiOS (winrun)"),
            text("EditionID", "Core"),
            text("InstallationType", "Client"),
            text("SystemRoot", "C:\\Windows"),
        ];
        let mut nt = Key::new("Windows NT");
        nt.subkeys.push(cv);
        let mut microsoft = Key::new("Microsoft");
        microsoft.subkeys.push(nt);
        let mut software = Key::new("SOFTWARE");
        software.subkeys.push(microsoft);
        root.subkeys.push(software);
    }
    root
}

/// Adds the built-in keys and values to a hive read from its file.
fn merge(into: &mut Key, from: &Key) {
    for v in &from.values {
        if into.value(&v.name).is_none() {
            into.values.push(v.clone());
        }
    }
    for k in &from.subkeys {
        match into.subkey_mut(&k.name) {
            Some(existing) => merge(existing, k),
            None => into.subkeys.push(k.clone()),
        }
    }
}

/// Whether a value or key at `path` is built in (and cannot change).
fn built_in(hive: Hive, path: &[String], value: Option<&str>) -> bool {
    let d = defaults(hive);
    match (d.find(path), value) {
        (Some(k), Some(v)) => k.value(v).is_some(),
        (Some(_), None) => !path.is_empty(),
        (None, _) => false,
    }
}

// ---- Files -----------------------------------------------------------------

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn bytes(&mut self, n: usize) -> Option<&[u8]> {
        let b = self.data.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(b)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.bytes(4)?.try_into().ok()?))
    }

    fn blob(&mut self) -> Option<Vec<u8>> {
        let n = self.u32()? as usize;
        self.bytes(n).map(<[u8]>::to_vec)
    }

    fn text(&mut self) -> Option<String> {
        String::from_utf8(self.blob()?).ok()
    }

    fn key(&mut self, depth: u32) -> Option<Key> {
        if depth > 512 {
            return None;
        }
        let mut k = Key::new(&self.text()?);
        for _ in 0..self.u32()? {
            let name = self.text()?;
            let kind = self.u32()?;
            k.values.push(Value { name, kind, data: self.blob()? });
        }
        for _ in 0..self.u32()? {
            k.subkeys.push(self.key(depth + 1)?);
        }
        Some(k)
    }
}

const MAGIC: &[u8; 8] = b"FODREG1\0";

fn encode(k: &Key, out: &mut Vec<u8>) {
    let blob = |out: &mut Vec<u8>, b: &[u8]| {
        out.extend_from_slice(&(b.len() as u32).to_le_bytes());
        out.extend_from_slice(b);
    };
    blob(out, k.name.as_bytes());
    out.extend_from_slice(&(k.values.len() as u32).to_le_bytes());
    for v in &k.values {
        blob(out, v.name.as_bytes());
        out.extend_from_slice(&v.kind.to_le_bytes());
        blob(out, &v.data);
    }
    out.extend_from_slice(&(k.subkeys.len() as u32).to_le_bytes());
    for s in &k.subkeys {
        encode(s, out);
    }
}

/// Hives kept in memory when there is no disk, by `Hive::index`.
static mut MEMORY: [Option<Key>; 2] = [None, None];

fn memory() -> &'static mut [Option<Key>; 2] {
    // SAFETY: only touched under the winrun lock.
    unsafe { &mut *core::ptr::addr_of_mut!(MEMORY) }
}

/// The hive as stored (without built-in values).
fn read(hive: Hive) -> Key {
    if let Some(k) = &memory()[hive.index()] {
        return k.clone();
    }
    let parsed = files::read_all(hive.file()).ok().and_then(|data| {
        let mut r = Reader { data: &data, at: 0 };
        (r.bytes(8)? == MAGIC).then_some(())?;
        r.key(0)
    });
    parsed.unwrap_or_else(|| Key::new(""))
}

/// Saves a hive; without a disk it stays in memory.
fn write(hive: Hive, root: &Key) {
    let mut out = MAGIC.to_vec();
    encode(root, &mut out);
    // Either may exist already.
    let _ = files::create_dir("C:\\FoddiOS");
    let _ = files::create_dir("C:\\FoddiOS\\Registry");
    let stored = files::open(hive.file(), false, true, files::CREATE_ALWAYS).and_then(|(h, _)| {
        let r = files::file(h).ok_or(5).and_then(|f| f.write(&out));
        files::close(h);
        r
    });
    if stored.is_err() {
        memory()[hive.index()] = Some(root.clone());
    }
}

// ---- Taking turns between processes ---------------------------------------------

/// The winobj mutex of the registry, plus one (0: not opened yet, or no
/// winobj). Object ids start at 0, so the id itself cannot be the mark.
static LOCK_ID: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// How deep this process is inside `hive_lock` (calls nest).
static LOCK_DEPTH: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Holds the registry's cross-process mutex until dropped. Callers hold
/// the winrun lock, so one thread of the process at a time gets here and
/// a depth count makes nested calls cheap.
pub struct Turn {
    /// The mutex's id, or `None` without winobj.
    id: Option<u64>,
}

pub fn hive_lock() -> Turn {
    use core::sync::atomic::Ordering::Relaxed;
    if LOCK_DEPTH.fetch_add(1, Relaxed) > 0 {
        return Turn { id: LOCK_ID.load(Relaxed).checked_sub(1) };
    }
    let mut id = LOCK_ID.load(Relaxed).checked_sub(1);
    if id.is_none() {
        id = crate::named::create(libfoddi::winobj::KIND_MUTEX, "FoddiOS registry", [0; 3], None)
            .ok()
            .map(|f| f.id);
        LOCK_ID.store(id.map_or(0, |i| i + 1), Relaxed);
    }
    if let Some(id) = id {
        let me = crate::threads::current_id();
        // Wait for the other process's change (a few milliseconds).
        let mut pause = 1;
        loop {
            match crate::named::try_wait(&[id], false, me) {
                Ok(Some(_)) => break,
                Ok(None) => {
                    // Keeps the winrun lock: other threads of this process
                    // would only queue behind this one.
                    libfoddi::syscall::sleep_ms(pause);
                    pause = (pause * 2).min(16);
                }
                Err(_) => break,
            }
        }
    }
    Turn { id }
}

impl Drop for Turn {
    fn drop(&mut self) {
        use core::sync::atomic::Ordering::Relaxed;
        if LOCK_DEPTH.fetch_sub(1, Relaxed) == 1
            && let Some(id) = self.id
        {
            crate::named::release_mutex(id, crate::threads::current_id());
        }
    }
}

// ---- Operations --------------------------------------------------------------

/// Registry errors (Windows error codes).
pub const NOT_FOUND: u32 = 2;
pub const ACCESS_DENIED: u32 = 5;

/// The hive with its built-in values, for reading.
pub fn view(hive: Hive) -> Key {
    let _turn = hive_lock();
    let mut root = read(hive);
    merge(&mut root, &defaults(hive));
    root
}

/// Runs `f` on the key at `path` (created when `create`), then saves the
/// hive. Built-in keys cannot be created into the file.
pub fn change<R>(
    hive: Hive,
    path: &[String],
    create: bool,
    f: impl FnOnce(&mut Key) -> Result<R, u32>,
) -> Result<R, u32> {
    let _turn = hive_lock();
    let mut root = read(hive);
    let mut k = &mut root;
    for part in path {
        if k.subkey(part).is_none() {
            if !create && view(hive).find(path).is_none() {
                return Err(NOT_FOUND);
            }
            k.subkeys.push(Key::new(part));
        }
        k = k.subkey_mut(part).ok_or(NOT_FOUND)?;
    }
    let r = f(k)?;
    write(hive, &root);
    Ok(r)
}

/// Creates the key at `path`; returns whether it existed.
pub fn create(hive: Hive, path: &[String]) -> Result<bool, u32> {
    if view(hive).find(path).is_some() {
        return Ok(true);
    }
    change(hive, path, true, |_| Ok(false))
}

pub fn set_value(hive: Hive, path: &[String], v: Value) -> Result<(), u32> {
    if built_in(hive, path, Some(&v.name)) {
        return Err(ACCESS_DENIED);
    }
    change(hive, path, false, |k| {
        match k.values.iter_mut().find(|old| old.name.eq_ignore_ascii_case(&v.name)) {
            Some(old) => *old = v,
            None => k.values.push(v),
        }
        Ok(())
    })
}

pub fn delete_value(hive: Hive, path: &[String], name: &str) -> Result<(), u32> {
    if built_in(hive, path, Some(name)) {
        return Err(ACCESS_DENIED);
    }
    change(hive, path, false, |k| {
        let before = k.values.len();
        k.values.retain(|v| !v.name.eq_ignore_ascii_case(name));
        if k.values.len() == before { Err(NOT_FOUND) } else { Ok(()) }
    })
}

/// Deletes the key at `path`: only if it has no subkeys, unless `tree`.
pub fn delete_key(hive: Hive, path: &[String], tree: bool) -> Result<(), u32> {
    let Some((last, parent)) = path.split_last() else { return Err(ACCESS_DENIED) };
    if built_in(hive, path, None) {
        return Err(ACCESS_DENIED);
    }
    let _turn = hive_lock();
    let mut root = read(hive);
    let p = root.find_mut(parent).ok_or(NOT_FOUND)?;
    let i = p.subkeys.iter().position(|k| k.name.eq_ignore_ascii_case(last)).ok_or(NOT_FOUND)?;
    if !tree && !p.subkeys[i].subkeys.is_empty() {
        return Err(ACCESS_DENIED);
    }
    p.subkeys.remove(i);
    write(hive, &root);
    Ok(())
}
