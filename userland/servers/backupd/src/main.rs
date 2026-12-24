//! `backupd`: backups of the user's files to the destinations they pick,
//! with replicas (ADR-0058). The repository format, backup, restore,
//! retention and replication are in `foddi-backup`; this service keeps the
//! plan, runs it on its schedule and when asked, and reaches the
//! destinations.
//!
//! Its own files are in `FoddiOS/backup/` on the data disk, which is never
//! backed up:
//!
//! ```text
//! plan         the plan (foddi_backup::plan)
//! passphrase   unlocks the repository for scheduled runs (sealed)
//! state        last=<unix ms> result=<code> snapshots=<n> outcomes=<word>
//!              signin=<destinations that need a new sign-in>
//! secrets      passwords, secret keys and tokens of the network
//!              destinations (sealed)
//! ```
//!
//! The sealed files open with the computer's device key, which `authd`
//! gives (ADR-0096): with a password, only after the user has signed in.
//! Until then nothing runs. Earlier versions had a key of their own in
//! `device-key`; files sealed with it are moved to the computer's key and
//! it is removed.
//!
//! Destinations: folders on FoddiOS volumes (a USB disk, a second disk),
//! WebDAV and S3-compatible storage over HTTPS. In a plan a network
//! destination carries its options after the address
//! (`destination webdav https://host/dav/Backups user=me`,
//! `destination s3 https://endpoint/bucket/prefix region=eu-west-1 key=ID`);
//! the setup request passes their secrets as `secret <n> <value>` lines,
//! which are saved apart from the plan. The cloud drives (Dropbox, Google
//! Drive, OneDrive) are a folder name in the plan
//! (`destination gdrive FoddiOS-Backup`); the user signs in first
//! (`cloud`), and the account's refresh token is the secret.
//!
//! Protocol: `libfoddi::backup`. Capabilities: 0 = vfs (SEND), 1 = its
//! endpoint (RECV), 2 = netd (SEND), 3 = `authd` (SEND, for the device key).

#![no_std]
#![no_main]

extern crate alloc;

mod cloud;
mod heap;
mod net;
mod vfs;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use cloud::Sessions;
use core::fmt::Write;
use foddi_backup::chunker::Params;
use foddi_backup::cloud::{Cloud, Provider, SignIn};
use foddi_backup::keys::DEFAULT_ITERATIONS;
use foddi_backup::plan::{DestKind, DestOutcome, Destination, Plan};
use foddi_backup::repo::{BackupOptions, KeyCache, Repository, SYSTEM_RESTORED};
use foddi_backup::s3::S3;
use foddi_backup::sealed::{self, Under};
use foddi_backup::smb::Smb;
use foddi_backup::store::Store;
use foddi_backup::webdav::WebDav;
use foddi_backup::{Error, Rng};
use libfoddi::auth;
use libfoddi::backup::*;
use libfoddi::fs::Mount;
use libfoddi::ipc::{self, Handle, Message};
use libfoddi::println;
use libfoddi::syscall::{self, EACCES, EAGAIN, EINVAL, EIO, ENOENT, EPERM};
use net::Https;
use vfs::{Files, FolderStore};

libfoddi::entry!(main);

const VFS: Handle = 0;
const ENDPOINT: Handle = 1;
const NETD: Handle = 2;
const AUTHD: Handle = 3;

const DISK_BUF: u64 = 0x1000_0000;
/// Where a request's text object is mapped while it is served.
const TEXT_MAP: u64 = 0x1100_0000;
/// Mount windows of the destinations (16 MiB each) and of the files.
const STORE_BASE: u64 = 0x2000_0000;
const STORE_SPAN: u64 = 0x100_0000;
const FILES_BASE: u64 = 0x3000_0000;

const DIR: &str = "FoddiOS/backup";
const PLAN: &str = "FoddiOS/backup/plan";
const PASSPHRASE: &str = "FoddiOS/backup/passphrase";
/// The key of the sealed files in versions before they used `authd`'s.
const OLD_KEY: &str = "FoddiOS/backup/device-key";
const STATE: &str = "FoddiOS/backup/state";
/// The network destinations' passwords and secret keys, one per line:
/// `<destination number> <secret>`.
const SECRETS: &str = "FoddiOS/backup/secrets";

const TEST_MARK: &str = "backup-test-server";

/// Notifications: the schedule's timer, and `authd`'s word that the user has
/// signed in.
const TICK: u64 = 1 << 0;
const SIGNED_IN: u64 = 1 << 1;

/// The schedule is looked at once a minute.
const TICK_MS: u64 = 60_000;
/// A plan that has never run waits this long after it is set up before the
/// schedule runs it, so the first run is the one the person (or the program
/// that set the plan up) asks for, not a second one started by the timer.
const FIRST_RUN_GRACE_S: u64 = 300;
/// Chunk and pack sizes of new repositories: smaller than the format's
/// defaults, so a run fits in the memory of small machines.
const CHUNKS: Params = Params { min: 256 << 10, avg: 1 << 20, max: 4 << 20 };
const PACK: u32 = 8 << 20;
const HOST: &str = "FoddiOS";

struct KernelRng;
impl Rng for KernelRng {
    fn fill(&mut self, out: &mut [u8]) {
        syscall::random(out);
    }
}

#[derive(Default, Clone, Copy)]
struct State {
    last_ms: u64,
    result: i64,
    snapshots: u64,
    outcomes: u64,
    /// A bit per destination whose account needs a new sign-in.
    signin: u64,
}

struct Backupd {
    disk: Option<Mount>,
    plan: Option<Plan>,
    passphrase: Option<String>,
    /// The passphrase and the secrets wait for the user to sign in.
    locked: bool,
    /// Secrets of the network destinations, by destination number.
    secrets: Vec<(usize, String)>,
    /// The keys of the plan's repository, so the passphrase is stretched
    /// once, not on every request.
    keys: KeyCache,
    state: State,
    /// The accounts of the plan's cloud destinations.
    sessions: Sessions,
    /// The sign-in under way, and the refresh tokens of finished ones that
    /// no plan uses yet.
    signing_in: Option<SignIn>,
    signed_in: Vec<(Provider, String)>,
    /// When the plan was set up in this session, in seconds.
    set_up_at: Option<u64>,
}

/// A destination of any kind.
enum AnyStore {
    Folder(FolderStore),
    WebDav(WebDav<Https>),
    Smb(Smb<net::SmbLink, KernelRng>),
    S3(S3<Https>),
    Cloud(Cloud<net::AnyHost>),
}

impl Store for AnyStore {
    fn put(&mut self, name: &str, data: &[u8]) -> Result<(), Error> {
        match self {
            AnyStore::Folder(s) => s.put(name, data),
            AnyStore::WebDav(s) => s.put(name, data),
            AnyStore::Smb(s) => s.put(name, data),
            AnyStore::S3(s) => s.put(name, data),
            AnyStore::Cloud(s) => s.put(name, data),
        }
    }
    fn get(&mut self, name: &str) -> Result<Vec<u8>, Error> {
        match self {
            AnyStore::Folder(s) => s.get(name),
            AnyStore::WebDav(s) => s.get(name),
            AnyStore::Smb(s) => s.get(name),
            AnyStore::S3(s) => s.get(name),
            AnyStore::Cloud(s) => s.get(name),
        }
    }
    fn get_range(&mut self, name: &str, offset: u64, len: usize) -> Result<Vec<u8>, Error> {
        match self {
            AnyStore::Folder(s) => s.get_range(name, offset, len),
            AnyStore::WebDav(s) => s.get_range(name, offset, len),
            AnyStore::Smb(s) => s.get_range(name, offset, len),
            AnyStore::S3(s) => s.get_range(name, offset, len),
            AnyStore::Cloud(s) => s.get_range(name, offset, len),
        }
    }
    fn list(&mut self, prefix: &str) -> Result<Vec<String>, Error> {
        match self {
            AnyStore::Folder(s) => s.list(prefix),
            AnyStore::WebDav(s) => s.list(prefix),
            AnyStore::Smb(s) => s.list(prefix),
            AnyStore::S3(s) => s.list(prefix),
            AnyStore::Cloud(s) => s.list(prefix),
        }
    }
    fn delete(&mut self, name: &str) -> Result<(), Error> {
        match self {
            AnyStore::Folder(s) => s.delete(name),
            AnyStore::WebDav(s) => s.delete(name),
            AnyStore::Smb(s) => s.delete(name),
            AnyStore::S3(s) => s.delete(name),
            AnyStore::Cloud(s) => s.delete(name),
        }
    }
}

/// The address of a destination without its options (`user=`, `key=`...).
fn address_of(d: &Destination) -> &str {
    d.address.split_whitespace().next().unwrap_or("")
}

/// The value of option `name` in a destination's address.
fn option<'a>(d: &'a Destination, name: &str) -> Option<&'a str> {
    d.address.split_whitespace().skip(1).find_map(|o| o.strip_prefix(name)?.strip_prefix('='))
}

fn parse_secrets(text: &str) -> Vec<(usize, String)> {
    text.lines()
        .filter_map(|l| {
            let (n, v) = l.split_once(' ')?;
            Some((n.parse().ok()?, v.to_string()))
        })
        .collect()
}

fn now_s() -> u64 {
    syscall::time_now_ms() / 1000
}

/// Connects to destination `i` (from 0). A network destination is asked
/// for the repository's config first, so one that cannot be reached is
/// left out of the run (the run then goes to the next one).
fn open_store(
    i: usize,
    d: &Destination,
    secrets: &[(usize, String)],
    sessions: &Sessions,
) -> Result<AnyStore, Error> {
    let secret = secrets.iter().find(|(n, _)| *n == i + 1).map_or("", |(_, v)| v.as_str());
    let url = address_of(d);
    let mut store = match d.kind {
        DestKind::Folder => {
            return FolderStore::open(VFS, STORE_BASE + i as u64 * STORE_SPAN, url)
                .map(AnyStore::Folder);
        }
        DestKind::WebDav => {
            let (origin, _) = foddi_backup::webdav::split_url(url)?;
            let user = option(d, "user").unwrap_or("");
            AnyStore::WebDav(WebDav::new(Https::new(origin)?, url, user, secret)?)
        }
        DestKind::S3 => {
            let (host, _, _) = foddi_backup::s3::split_url(url)?;
            let region = option(d, "region").unwrap_or("us-east-1");
            let key = option(d, "key")
                .ok_or(Error::Unsupported("the S3 destination has no access key"))?;
            AnyStore::S3(S3::new(Https::new(host)?, url, region, key, secret, now_s)?)
        }
        DestKind::Smb => {
            let addr = foddi_backup::smb::split_url(url)?;
            let user = option(d, "user").unwrap_or("");
            let domain = option(d, "domain").unwrap_or("");
            let link = net::SmbLink::connect(addr.host, addr.port)?;
            AnyStore::Smb(Smb::connect(link, KernelRng, &addr, user, domain, secret)?)
        }
        DestKind::Dropbox | DestKind::GoogleDrive | DestKind::OneDrive => {
            let session = sessions
                .get(i + 1)
                .ok_or(Error::Unsupported("this build has no sign-in for this cloud"))?;
            AnyStore::Cloud(Cloud::new(net::AnyHost, session, url)?)
        }
    };
    match store.get("config") {
        Ok(_) | Err(Error::NotFound(_)) => Ok(store),
        Err(e) => Err(e),
    }
}

fn errno(e: &Error) -> i64 {
    match e {
        Error::NotFound(_) => ENOENT,
        Error::WrongKey => EACCES,
        Error::SignIn => EPERM,
        Error::Unsupported(_) => EINVAL,
        _ => EIO,
    }
}

fn read_bytes(m: &mut Mount, path: &str) -> Option<Vec<u8>> {
    let f = m.open(path).ok()?;
    let mut buf = alloc::vec![0u8; f.size.min(64 * 1024) as usize];
    let n = m.read(&f, 0, &mut buf).unwrap_or(0);
    m.close(f);
    buf.truncate(n);
    Some(buf)
}

fn read_text(m: &mut Mount, path: &str) -> Option<String> {
    String::from_utf8(read_bytes(m, path)?).ok()
}

/// Overwrites a file in place before it is removed or replaced, so nothing
/// of it stays in its clusters (not a secure erase: flash disks may keep
/// old blocks).
fn wipe_file(m: &mut Mount, path: &str) {
    if let Ok(mut f) = m.open(path) {
        let zeros = alloc::vec![0u8; f.size.min(64 * 1024) as usize];
        let _ = m.write_all(&mut f, 0, &zeros);
        m.close(f);
    }
}

impl Backupd {
    fn load(&mut self) {
        let Some(m) = self.disk.as_mut() else {
            println!("backupd: no disk, nothing to do");
            return;
        };
        if let Some(text) = read_text(m, PLAN) {
            match Plan::parse(&text) {
                Ok(p) => self.plan = Some(p),
                Err(e) => println!("backupd: plan line {}: {}", e.line, e.what),
            }
        }
        if let Some(text) = read_text(m, STATE) {
            for item in text.split_whitespace() {
                match item.split_once('=') {
                    Some(("last", v)) => self.state.last_ms = v.parse().unwrap_or(0),
                    Some(("result", v)) => self.state.result = v.parse().unwrap_or(0),
                    Some(("snapshots", v)) => self.state.snapshots = v.parse().unwrap_or(0),
                    Some(("outcomes", v)) => self.state.outcomes = v.parse().unwrap_or(0),
                    Some(("signin", v)) => self.state.signin = v.parse().unwrap_or(0),
                    _ => {}
                }
            }
        }
    }

    /// Reads the passphrase and the destinations' secrets, or notes that
    /// they wait for the user to sign in.
    fn load_secrets(&mut self) {
        if self.disk.is_none() {
            return;
        }
        let mut key = match auth::device_key(AUTHD) {
            Ok(k) => k,
            Err(e) => {
                self.locked = e == EAGAIN;
                if !self.locked {
                    println!("backupd: no device key: error {e}");
                }
                return;
            }
        };
        self.locked = false;
        self.finish_save(&key, PASSPHRASE);
        self.finish_save(&key, SECRETS);
        self.passphrase = self.read_sealed(&key, PASSPHRASE);
        if let Some(mut t) = self.read_sealed(&key, SECRETS) {
            self.secrets = parse_secrets(&t);
            cloud::wipe(&mut t);
        }
        // Only when nothing needs the old key any more.
        if self.sealed_with(&key, PASSPHRASE) && self.sealed_with(&key, SECRETS) {
            if let Some(mut old) = self.old_key() {
                foddi_crypto::wipe(&mut old);
                println!("backupd: its own key is not needed any more and is removed");
            }
            self.remove_file(OLD_KEY);
        }
        foddi_crypto::wipe(&mut key);
        if let Some(p) = self.plan.as_ref() {
            self.sessions = Sessions::new(p, &self.secrets);
        }
    }

    /// Whether the file `path` opens with `key`, or is not there.
    fn sealed_with(&mut self, key: &[u8; 32], path: &str) -> bool {
        let Some(m) = self.disk.as_mut() else { return false };
        match m.open(path) {
            Ok(f) => m.close(f),
            Err(e) => return e == ENOENT,
        }
        let Some(mut text) = read_bytes(m, path).and_then(|b| sealed::open(key, path, &b)) else {
            return false;
        };
        cloud::wipe(&mut text);
        true
    }

    /// The key that sealed the files in earlier versions.
    fn old_key(&mut self) -> Option<[u8; 32]> {
        let mut saved = read_bytes(self.disk.as_mut()?, OLD_KEY)?;
        let key = saved.as_slice().try_into().ok();
        foddi_crypto::wipe(&mut saved);
        key
    }

    /// Reads a sealed file. One in plain text or under the old key, from
    /// earlier versions, is sealed with `key` now.
    fn read_sealed(&mut self, key: &[u8; 32], path: &str) -> Option<String> {
        let mut bytes = read_bytes(self.disk.as_mut()?, path)?;
        let mut old = self.old_key();
        let found = sealed::open_any(key, old.as_ref(), path, &bytes);
        if let Some(k) = old.as_mut() {
            foddi_crypto::wipe(k);
        }
        let was = match found {
            Some((_, Under::Key)) => None,
            Some((_, Under::OldKey)) => Some("under its own key"),
            Some((_, Under::Nothing)) => Some("plain text"),
            None if bytes.is_empty() => return None,
            None => {
                println!("backupd: {path} cannot be opened: set the backup up again");
                return None;
            }
        };
        foddi_crypto::wipe(&mut bytes);
        let (text, _) = found?;
        if let Some(was) = was {
            match self.save_sealed(path, &text) {
                Ok(()) => println!("backupd: {path} was {was} and is now encrypted"),
                Err(e) => println!("backupd: cannot encrypt {path}: error {e}"),
            }
        }
        Some(text)
    }

    /// Saves `text` sealed in place of what was there. The new file is
    /// written and read back beside the old one first, so a power cut leaves
    /// one that opens ([`Self::finish_save`]).
    fn save_sealed(&mut self, path: &str, text: &str) -> Result<(), i64> {
        let mut key = auth::device_key(AUTHD)?;
        let file = sealed::seal(&key, path, text, &mut KernelRng);
        foddi_crypto::wipe(&mut key);
        let new = format!("{path}.new");
        self.save(&new, &file)?;
        let m = self.disk.as_mut().ok_or(ENOENT)?;
        if read_bytes(m, &new).as_deref() != Some(file.as_slice()) {
            let _ = m.remove(&new);
            return Err(EIO);
        }
        self.remove_file(path);
        self.disk.as_mut().ok_or(ENOENT)?.rename(&new, path)
    }

    /// Ends a save that a power cut stopped: the new file counts if it was
    /// written whole, that is if it opens with `key`.
    fn finish_save(&mut self, key: &[u8; 32], path: &str) {
        let new = format!("{path}.new");
        let Some(m) = self.disk.as_mut() else { return };
        let Some(file) = read_bytes(m, &new) else { return };
        if let Some(mut text) = sealed::open(key, path, &file) {
            cloud::wipe(&mut text);
            self.remove_file(path);
            if let Some(m) = self.disk.as_mut() {
                let _ = m.rename(&new, path);
            }
        } else {
            let _ = m.remove(&new);
        }
    }

    fn save(&mut self, path: &str, data: &[u8]) -> Result<(), i64> {
        let m = self.disk.as_mut().ok_or(ENOENT)?;
        for dir in ["FoddiOS", DIR] {
            if let Ok(f) = m.create(dir, true) {
                m.close(f);
            }
        }
        m.save(path, data)
    }

    /// Forgets the destinations' secrets, here and on the disk.
    fn drop_secrets(&mut self) {
        for (_, v) in self.secrets.iter_mut() {
            cloud::wipe(v);
        }
        self.secrets.clear();
        self.remove_file(SECRETS);
    }

    fn remove_file(&mut self, path: &str) {
        if let Some(m) = self.disk.as_mut() {
            wipe_file(m, path);
            let _ = m.remove(path);
        }
    }

    fn save_secrets(&mut self) -> Result<(), i64> {
        if self.secrets.is_empty() {
            return Ok(());
        }
        let mut t = String::new();
        for (n, v) in &self.secrets {
            let _ = writeln!(t, "{n} {v}");
        }
        let r = self.save_sealed(SECRETS, &t);
        cloud::wipe(&mut t);
        r
    }

    /// Saves the refresh tokens that a provider replaced.
    fn keep_renewed(&mut self) {
        if self.sessions.renewed(&mut self.secrets)
            && let Err(e) = self.save_secrets()
        {
            println!("backupd: cannot save the account's new token: error {e}");
        }
    }

    fn save_state(&mut self) {
        let s = self.state;
        let text = format!(
            "last={} result={} snapshots={} outcomes={} signin={}\n",
            s.last_ms, s.result, s.snapshots, s.outcomes, s.signin
        );
        if let Err(e) = self.save(STATE, text.as_bytes()) {
            println!("backupd: cannot save the state: error {e}");
        }
    }

    /// Connects to every destination of the plan that can be reached now.
    fn stores(
        plan: &Plan,
        secrets: &[(usize, String)],
        sessions: &Sessions,
    ) -> Vec<Option<AnyStore>> {
        plan.destinations
            .iter()
            .enumerate()
            .map(|(i, d)| match open_store(i, d, secrets, sessions) {
                Ok(s) => Some(s),
                Err(e) => {
                    println!(
                        "backupd: destination {} ({}) cannot be reached: {:?}",
                        i + 1,
                        // The kind only: errors go to the journal, which an
                        // AI service may read to diagnose a problem.
                        d.kind.name(),
                        e
                    );
                    None
                }
            })
            .collect()
    }

    fn setup(&mut self, text: &str, out: &mut String, reply: &mut Message) -> Result<(), i64> {
        let (pass, rest) = text.split_once('\n').ok_or(EINVAL)?;
        if pass.len() < 8 {
            return Err(EINVAL);
        }
        // Before anything is made: the passphrase could not be kept.
        if self.locked {
            return Err(EAGAIN);
        }
        // `secret <n> <value>` lines carry the network destinations'
        // passwords; they are kept apart from the plan.
        let mut secrets = Vec::new();
        let mut plan_text = String::new();
        for line in rest.lines() {
            match line.strip_prefix("secret ").and_then(|r| r.split_once(' ')) {
                Some((n, v)) => {
                    secrets.push((n.parse::<usize>().map_err(|_| EINVAL)?, v.to_string()))
                }
                None => {
                    plan_text.push_str(line);
                    plan_text.push('\n');
                }
            }
        }
        let plan = Plan::parse(&plan_text).map_err(|e| {
            println!("backupd: plan line {}: {}", e.line, e.what);
            EINVAL
        })?;
        // A cloud drive without a secret of its own uses the account the
        // user has just signed in to.
        for (i, d) in plan.destinations.iter().enumerate() {
            if let Some(p) = Provider::of(d.kind)
                && !secrets.iter().any(|(n, _)| *n == i + 1)
            {
                let Some((_, token)) = self.signed_in.iter().find(|(q, _)| *q == p) else {
                    println!("backupd: destination {}: no account signed in", i + 1);
                    return Err(EPERM);
                };
                secrets.push((i + 1, token.clone()));
            }
        }
        let sessions = Sessions::new(&plan, &secrets);
        let first = &plan.destinations[0];
        let store = open_store(0, first, &secrets, &sessions).map_err(|e| {
            println!("backupd: destination 1 ({}): {:?}", first.kind.name(), e);
            errno(&e)
        })?;
        match Repository::init(store, pass, DEFAULT_ITERATIONS, CHUNKS, PACK, &mut KernelRng) {
            Ok((mut repo, code)) => {
                self.keys.clear();
                let _ = repo.remember_keys(pass, &mut self.keys);
                println!("backupd: new backup made in {}", address_of(first));
                out.push_str(&code);
            }
            Err(Error::Exists) => {
                let store = open_store(0, first, &secrets, &sessions).map_err(|e| errno(&e))?;
                self.keys.clear();
                Repository::open_cached(store, pass, &mut self.keys).map_err(|e| errno(&e))?;
                println!("backupd: joined the backup in {}", address_of(first));
            }
            Err(e) => {
                println!("backupd: setup failed: {:?}", e);
                return Err(errno(&e));
            }
        }
        sessions.renewed(&mut secrets);
        // Accounts that only the old plan used, or that were signed in to
        // and not chosen.
        let mut unused = self.accounts();
        unused.retain(|(p, _)| !plan.destinations.iter().any(|d| Provider::of(d.kind) == Some(*p)));
        self.save(PLAN, plan.to_text().as_bytes())?;
        self.save_sealed(PASSPHRASE, pass)?;
        self.drop_secrets();
        self.secrets = secrets;
        self.save_secrets()?;
        self.sessions = sessions;
        self.drop_signed_in();
        println!("backupd: plan '{}' with {} destination(s)", plan.name, plan.destinations.len());
        self.plan = Some(plan);
        self.passphrase = Some(pass.to_string());
        self.state = State::default();
        self.save_state();
        self.set_up_at = Some(syscall::time_now_ms() / 1000);
        reply.data[1] = cloud::close(unused);
        Ok(())
    }

    fn run(&mut self, reply: &mut Message) -> Result<(), i64> {
        if self.locked {
            return Err(EAGAIN);
        }
        let (Some(plan), Some(pass)) = (self.plan.clone(), self.passphrase.clone()) else {
            return Err(ENOENT);
        };
        let mut stores = Self::stores(&plan, &self.secrets, &self.sessions);
        let mut refs: Vec<Option<&mut dyn Store>> =
            stores.iter_mut().map(|s| s.as_mut().map(|x| x as &mut dyn Store)).collect();
        let paths: Vec<&str> = plan.sources.iter().map(String::as_str).collect();
        let exclude: Vec<&str> = plan.exclude.iter().map(String::as_str).collect();
        let opts = BackupOptions {
            paths: &paths,
            exclude: &exclude,
            host: HOST,
            time: syscall::time_now_ms() / 1000,
        };
        let mut files = Files::new(VFS, FILES_BASE);
        let result = foddi_backup::plan::run(
            &mut refs,
            &pass,
            &mut self.keys,
            &mut files,
            &opts,
            &plan.keep,
            &mut KernelRng,
        );
        files.finish();
        drop(files);
        self.state.last_ms = syscall::time_now_ms();
        let r = match result {
            Ok(rep) => {
                let mut word = 0u64;
                for (i, o) in rep.outcomes.iter().enumerate().take(32) {
                    let code = match o {
                        DestOutcome::Unreachable => OUT_UNREACHABLE,
                        DestOutcome::Written => OUT_WRITTEN,
                        DestOutcome::Mirrored { .. } => OUT_MIRRORED,
                        DestOutcome::Failed(e) => {
                            println!("backupd: destination {}: {:?}", i + 1, e);
                            OUT_FAILED
                        }
                    };
                    word |= code << (2 * i);
                }
                drop(refs);
                let snapshots = stores
                    .iter_mut()
                    .zip(&rep.outcomes)
                    .find(|(_, o)| **o == DestOutcome::Written)
                    .and_then(|(s, _)| s.as_mut())
                    .map(|s| s.list("snapshots/").map(|l| l.len()).unwrap_or(0))
                    .unwrap_or(0);
                let s = &rep.stats;
                println!(
                    "backupd: backup done: {} files, {} bytes, {} new, {} left out, {} snapshot(s), {} freed",
                    s.files, s.bytes, s.added, s.errors, snapshots, rep.prune.bytes_freed
                );
                for p in &s.skipped {
                    println!("backupd: left out {p}");
                }
                reply.data[1..6].copy_from_slice(&[s.files, s.bytes, s.added, s.errors, word]);
                self.state.snapshots = snapshots as u64;
                self.state.outcomes = word;
                Ok(())
            }
            Err(e) => {
                println!("backupd: backup failed: {:?}", e);
                Err(errno(&e))
            }
        };
        self.state.result = r.err().unwrap_or(0);
        self.state.signin = self.sessions.refused();
        self.keep_renewed();
        self.save_state();
        r
    }

    /// A repository on the first destination that can be reached.
    fn open_any(&mut self) -> Result<Repository<AnyStore>, i64> {
        if self.locked {
            return Err(EAGAIN);
        }
        let (Some(plan), Some(pass)) = (self.plan.as_ref(), self.passphrase.as_ref()) else {
            return Err(ENOENT);
        };
        let mut last = ENOENT;
        for s in Self::stores(plan, &self.secrets, &self.sessions).into_iter().flatten() {
            match Repository::open_cached(s, pass, &mut self.keys) {
                Ok(r) => return Ok(r),
                Err(e) => last = errno(&e),
            }
        }
        Err(last)
    }

    fn snapshots(&mut self, out: &mut String) -> Result<(), i64> {
        let mut repo = self.open_any()?;
        for (_, s) in repo.snapshots().map_err(|e| errno(&e))? {
            let _ = writeln!(
                out,
                "{} {} {} {}",
                s.time * 1000,
                s.stats.files,
                s.stats.bytes,
                s.stats.errors
            );
        }
        Ok(())
    }

    fn restore(&mut self, text: &str, reply: &mut Message) -> Result<(), i64> {
        let mut lines = text.split('\n');
        let index: usize = lines.next().and_then(|l| l.trim().parse().ok()).ok_or(EINVAL)?;
        let path = lines.next().ok_or(EINVAL)?.trim();
        let target = lines.next().ok_or(EINVAL)?.trim();
        if vfs::split(target).is_none() {
            return Err(EINVAL);
        }
        let mut repo = self.open_any()?;
        let snaps = repo.snapshots().map_err(|e| errno(&e))?;
        let (id, _) = snaps.get(index).ok_or(ENOENT)?;
        let mut files = Files::new(VFS, FILES_BASE);
        let r = if path.is_empty() {
            // The copies of the system's data stay where neither AI agents
            // nor network shares can read them, like the originals.
            let name = target.trim_end_matches('/').rsplit('/').next().unwrap_or("");
            let system = alloc::format!("/disk/{SYSTEM_RESTORED}/{name}");
            repo.restore_all(id, &mut files, target, &system)
        } else {
            repo.restore(id, path, &mut files, target).map(|st| (st, Default::default()))
        };
        files.finish();
        match r {
            Ok((st, system)) => {
                // Without the folder: its path has the user's name.
                println!("backupd: restored {} files, {} bytes", st.files, st.bytes);
                reply.data[1] = st.files;
                reply.data[2] = st.bytes;
                if system.files > 0 {
                    println!("backupd: restored {} files of the system", system.files);
                    reply.data[3] = system.files;
                }
                Ok(())
            }
            Err(e) => {
                println!("backupd: restore failed: {:?}", e);
                Err(errno(&e))
            }
        }
    }

    fn status(&self, reply: &mut Message) {
        let s = self.state;
        let state = if self.plan.is_some() && (self.passphrase.is_some() || self.locked) {
            STATE_READY
        } else {
            STATE_NO_PLAN
        };
        let n = self.plan.as_ref().map_or(0, |p| p.destinations.len() as u64);
        reply.data = [state, s.snapshots, s.last_ms, s.result as u64, n, s.outcomes];
    }

    fn due(&self) -> bool {
        let Some(plan) = self.plan.as_ref() else { return false };
        if self.passphrase.is_none() {
            return false;
        }
        let now = syscall::time_now_ms() / 1000;
        // Before the clock is set from the network it may be years off.
        if now < 1_700_000_000 {
            return false;
        }
        let zone = foddi_locale::time::Zone::from_id(syscall::time_zone());
        let offset = zone.offset_at(now as i64);
        let last = (self.state.last_ms != 0).then_some(self.state.last_ms / 1000);
        if last.is_none() && self.set_up_at.is_some_and(|t| now < t + FIRST_RUN_GRACE_S) {
            return false;
        }
        plan.schedule.due(last, now, offset)
    }

    fn request(&mut self, msg: &Message, text: &mut [u8], reply: &mut Message) -> Result<(), i64> {
        let n = (msg.data[0] as usize).min(text.len());
        let input = core::str::from_utf8(&text[..n]).map_err(|_| EINVAL)?.to_string();
        let mut out = String::new();
        match msg.label {
            BK_STATUS => {}
            BK_SETUP => self.setup(&input, &mut out, reply)?,
            BK_RUN => self.run(reply)?,
            BK_SNAPSHOTS => self.snapshots(&mut out)?,
            BK_RESTORE => self.restore(&input, reply)?,
            BK_PLAN => {
                if let Some(p) = self.plan.as_ref() {
                    out = p.to_text();
                }
            }
            BK_CLOUDS => {
                reply.data[1] = cloud::available();
                reply.data[2] = self.state.signin;
            }
            BK_SIGNIN => self.sign_in(input.trim(), &mut out, reply)?,
            BK_SIGNIN_POLL => self.sign_in_poll(&input, reply)?,
            BK_SIGNIN_CANCEL => {
                self.signing_in = None;
                reply.data[1] = self.cancel_signed_in();
            }
            BK_FORGET => {
                self.signing_in = None;
                let accounts = self.accounts();
                self.drop_signed_in();
                self.sessions = Sessions::default();
                self.state.signin = 0;
                self.plan = None;
                self.keys.clear();
                if let Some(mut p) = self.passphrase.take() {
                    cloud::wipe(&mut p);
                }
                self.drop_secrets();
                for path in [PASSPHRASE, OLD_KEY, PLAN] {
                    self.remove_file(path);
                }
                // A save that failed half way may have left these.
                for path in [PASSPHRASE, SECRETS] {
                    self.remove_file(&format!("{path}.new"));
                }
                println!("backupd: plan forgotten");
                // Last, because the network may be slow or away.
                reply.data[1] = cloud::close(accounts);
            }
            _ => return Err(EINVAL),
        }
        // The request may hold the passphrase: clear it before the reply.
        text[..n].fill(0);
        let len = out.len().min(text.len());
        text[..len].copy_from_slice(&out.as_bytes()[..len]);
        reply.data[0] = len as u64;
        Ok(())
    }
}

fn main() -> i32 {
    // The stand-in servers of the boot tests (test DNS, root and cloud
    // drives): start argument 0 in the network boot test, or a mark on the
    // disk. Never in a release.
    let [arg, ..] = libfoddi::start_args();
    let mut disk = Mount::connect(VFS, "disk", DISK_BUF).ok();
    let marked = disk.as_mut().is_some_and(|m| m.open(TEST_MARK).map(|f| m.close(f)).is_ok());
    net::init(NETD, (arg == 1 || marked) && option_env!("FODDIOS_RELEASE").is_none());
    let mut b = Backupd {
        disk,
        plan: None,
        passphrase: None,
        locked: false,
        secrets: Vec::new(),
        keys: KeyCache::default(),
        state: State::default(),
        sessions: Sessions::default(),
        signing_in: None,
        signed_in: Vec::new(),
        set_up_at: None,
    };
    b.load();
    let timer = ipc::notify_create().and_then(|n| ipc::notify_bind(ENDPOINT, n).map(|_| n));
    let Ok(timer) = timer else {
        println!("backupd: cannot set up the timer");
        return 1;
    };
    // Before the secrets are read, so that no sign-in is missed.
    if let Err(e) = auth::watch(AUTHD, timer, SIGNED_IN) {
        println!("backupd: no word of the sign-in: error {e}");
    }
    b.load_secrets();
    match &b.plan {
        Some(p) => println!(
            "backupd: ready, plan '{}' with {} destination(s){}",
            p.name,
            p.destinations.len(),
            if b.locked { ", waiting for the user to sign in" } else { "" }
        ),
        None => println!("backupd: ready, no plan"),
    }
    let _ = ipc::notify_after(timer, TICK, TICK_MS);
    let mut msg = Message::new(0);
    loop {
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == ipc::NOTIFICATION {
            if b.locked {
                b.load_secrets();
                if !b.locked && b.plan.is_some() {
                    println!("backupd: the user signed in, the plan can run");
                }
            }
            if msg.data[0] & TICK == 0 {
                continue;
            }
            if b.due() {
                println!("backupd: scheduled run");
                let mut r = Message::new(0);
                let _ = b.run(&mut r);
            }
            let _ = ipc::notify_after(timer, TICK, TICK_MS);
            continue;
        }
        let mut reply = Message::new(0);
        let mut empty = [0u8; 0];
        let mapped = msg.cap != ipc::NO_CAP && ipc::mem_map(msg.cap as Handle, TEXT_MAP).is_ok();
        let text: &mut [u8] = if mapped {
            // SAFETY: the caller's object (PAGE bytes, see libfoddi::backup)
            // is mapped at TEXT_MAP until the reply; nothing else uses it.
            unsafe { core::slice::from_raw_parts_mut(TEXT_MAP as *mut u8, PAGE) }
        } else {
            &mut empty
        };
        // Claude only reads the state of the backups.
        let r = if badge == BADGE_CLAUDE && !matches!(msg.label, BK_STATUS | BK_SNAPSHOTS | BK_PLAN)
        {
            Err(EPERM)
        } else {
            b.request(&msg, text, &mut reply)
        };
        if mapped {
            let _ = ipc::mem_unmap(TEXT_MAP);
        }
        if msg.cap != ipc::NO_CAP {
            let _ = ipc::cap_close(msg.cap as Handle);
        }
        if let Err(e) = r {
            reply = Message::new(e as u64);
        }
        b.status_into(&msg, &mut reply);
        let _ = ipc::reply(token, &reply);
    }
}

impl Backupd {
    /// A status request's reply carries the status; other replies keep
    /// their own words.
    fn status_into(&self, msg: &Message, reply: &mut Message) {
        if msg.label == BK_STATUS && reply.label == 0 {
            self.status(reply);
        }
    }
}
