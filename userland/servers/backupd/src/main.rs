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
//! passphrase   unlocks the repository for scheduled runs
//! state        last=<unix ms> result=<code> snapshots=<n> outcomes=<word>
//! secrets      passwords and secret keys of the network destinations
//! ```
//!
//! Destinations: folders on FoddiOS volumes (a USB disk, a second disk),
//! WebDAV and S3-compatible storage over HTTPS. In a plan a network
//! destination carries its options after the address
//! (`destination webdav https://host/dav/Backups user=me`,
//! `destination s3 https://endpoint/bucket/prefix region=eu-west-1 key=ID`);
//! the setup request passes their secrets as `secret <n> <value>` lines,
//! which are saved apart from the plan.
//!
//! Protocol: `libfoddi::backup`. Capabilities: 0 = vfs (SEND), 1 = its
//! endpoint (RECV), 2 = netd (SEND).

#![no_std]
#![no_main]

extern crate alloc;

mod heap;
mod net;
mod vfs;

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Write;
use foddi_backup::chunker::Params;
use foddi_backup::keys::DEFAULT_ITERATIONS;
use foddi_backup::plan::{DestKind, DestOutcome, Destination, Plan};
use foddi_backup::repo::{BackupOptions, KeyCache, Repository};
use foddi_backup::s3::S3;
use foddi_backup::smb::Smb;
use foddi_backup::store::Store;
use foddi_backup::webdav::WebDav;
use foddi_backup::{Error, Rng};
use libfoddi::backup::*;
use libfoddi::fs::Mount;
use libfoddi::ipc::{self, Handle, Message};
use libfoddi::println;
use libfoddi::syscall::{self, EACCES, EINVAL, EIO, ENOENT, EPERM};
use net::Https;
use vfs::{Files, FolderStore};

libfoddi::entry!(main);

const VFS: Handle = 0;
const ENDPOINT: Handle = 1;
const NETD: Handle = 2;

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
const STATE: &str = "FoddiOS/backup/state";
/// The network destinations' passwords and secret keys, one per line:
/// `<destination number> <secret>`.
const SECRETS: &str = "FoddiOS/backup/secrets";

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
}

struct Backupd {
    disk: Option<Mount>,
    plan: Option<Plan>,
    passphrase: Option<String>,
    /// Secrets of the network destinations, by destination number.
    secrets: Vec<(usize, String)>,
    /// The keys of the plan's repository, so the passphrase is stretched
    /// once, not on every request.
    keys: KeyCache,
    state: State,
    /// When the plan was set up in this session, in seconds.
    set_up_at: Option<u64>,
}

/// A destination of any kind.
enum AnyStore {
    Folder(FolderStore),
    WebDav(WebDav<Https>),
    Smb(Smb<net::SmbLink, KernelRng>),
    S3(S3<Https>),
}

impl Store for AnyStore {
    fn put(&mut self, name: &str, data: &[u8]) -> Result<(), Error> {
        match self {
            AnyStore::Folder(s) => s.put(name, data),
            AnyStore::WebDav(s) => s.put(name, data),
            AnyStore::Smb(s) => s.put(name, data),
            AnyStore::S3(s) => s.put(name, data),
        }
    }
    fn get(&mut self, name: &str) -> Result<Vec<u8>, Error> {
        match self {
            AnyStore::Folder(s) => s.get(name),
            AnyStore::WebDav(s) => s.get(name),
            AnyStore::Smb(s) => s.get(name),
            AnyStore::S3(s) => s.get(name),
        }
    }
    fn get_range(&mut self, name: &str, offset: u64, len: usize) -> Result<Vec<u8>, Error> {
        match self {
            AnyStore::Folder(s) => s.get_range(name, offset, len),
            AnyStore::WebDav(s) => s.get_range(name, offset, len),
            AnyStore::Smb(s) => s.get_range(name, offset, len),
            AnyStore::S3(s) => s.get_range(name, offset, len),
        }
    }
    fn list(&mut self, prefix: &str) -> Result<Vec<String>, Error> {
        match self {
            AnyStore::Folder(s) => s.list(prefix),
            AnyStore::WebDav(s) => s.list(prefix),
            AnyStore::Smb(s) => s.list(prefix),
            AnyStore::S3(s) => s.list(prefix),
        }
    }
    fn delete(&mut self, name: &str) -> Result<(), Error> {
        match self {
            AnyStore::Folder(s) => s.delete(name),
            AnyStore::WebDav(s) => s.delete(name),
            AnyStore::Smb(s) => s.delete(name),
            AnyStore::S3(s) => s.delete(name),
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
fn open_store(i: usize, d: &Destination, secrets: &[(usize, String)]) -> Result<AnyStore, Error> {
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
        _ => return Err(Error::Unsupported("this kind of destination is not supported yet")),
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
        Error::Unsupported(_) => EINVAL,
        _ => EIO,
    }
}

fn read_text(m: &mut Mount, path: &str) -> Option<String> {
    let f = m.open(path).ok()?;
    let mut buf = alloc::vec![0u8; f.size.min(64 * 1024) as usize];
    let n = m.read(&f, 0, &mut buf).unwrap_or(0);
    m.close(f);
    buf.truncate(n);
    String::from_utf8(buf).ok()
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
        self.passphrase = read_text(m, PASSPHRASE).map(|s| s.trim_end_matches('\n').to_string());
        self.secrets = read_text(m, SECRETS).map(|t| parse_secrets(&t)).unwrap_or_default();
        if let Some(text) = read_text(m, STATE) {
            for item in text.split_whitespace() {
                match item.split_once('=') {
                    Some(("last", v)) => self.state.last_ms = v.parse().unwrap_or(0),
                    Some(("result", v)) => self.state.result = v.parse().unwrap_or(0),
                    Some(("snapshots", v)) => self.state.snapshots = v.parse().unwrap_or(0),
                    Some(("outcomes", v)) => self.state.outcomes = v.parse().unwrap_or(0),
                    _ => {}
                }
            }
        }
    }

    fn save(&mut self, path: &str, text: &str) -> Result<(), i64> {
        let m = self.disk.as_mut().ok_or(ENOENT)?;
        for dir in ["FoddiOS", DIR] {
            if let Ok(f) = m.create(dir, true) {
                m.close(f);
            }
        }
        m.save(path, text.as_bytes())
    }

    /// Overwrites the saved passphrase before it is removed or replaced,
    /// so a shorter new one leaves nothing of the old one in its clusters
    /// (removed, not securely erased: flash disks may keep old blocks).
    fn wipe_passphrase(&mut self) {
        let Some(len) = self.passphrase.as_ref().map(String::len) else { return };
        if let Some(m) = self.disk.as_mut() {
            let _ = m.save(PASSPHRASE, &alloc::vec![0u8; len]);
        }
    }

    /// Like `wipe_passphrase`, for the destinations' secrets.
    fn wipe_secrets(&mut self) {
        let len: usize = self.secrets.iter().map(|(_, v)| v.len() + 8).sum();
        if len > 0
            && let Some(m) = self.disk.as_mut()
        {
            let _ = m.save(SECRETS, &alloc::vec![0u8; len]);
        }
        for (_, v) in self.secrets.iter_mut() {
            // SAFETY: zeros keep the String valid UTF-8.
            unsafe { v.as_bytes_mut() }.fill(0);
        }
        self.secrets.clear();
    }

    fn save_state(&mut self) {
        let s = self.state;
        let text = format!(
            "last={} result={} snapshots={} outcomes={}\n",
            s.last_ms, s.result, s.snapshots, s.outcomes
        );
        if let Err(e) = self.save(STATE, &text) {
            println!("backupd: cannot save the state: error {e}");
        }
    }

    /// Connects to every destination of the plan that can be reached now.
    fn stores(plan: &Plan, secrets: &[(usize, String)]) -> Vec<Option<AnyStore>> {
        plan.destinations
            .iter()
            .enumerate()
            .map(|(i, d)| match open_store(i, d, secrets) {
                Ok(s) => Some(s),
                Err(e) => {
                    println!(
                        "backupd: destination {} ({}) cannot be reached: {:?}",
                        i + 1,
                        address_of(d),
                        e
                    );
                    None
                }
            })
            .collect()
    }

    fn setup(&mut self, text: &str, out: &mut String) -> Result<(), i64> {
        let (pass, rest) = text.split_once('\n').ok_or(EINVAL)?;
        if pass.len() < 8 {
            return Err(EINVAL);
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
        let first = &plan.destinations[0];
        let store = open_store(0, first, &secrets).map_err(|e| {
            println!("backupd: destination 1 ({}): {:?}", address_of(first), e);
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
                let store = open_store(0, first, &secrets).map_err(|e| errno(&e))?;
                self.keys.clear();
                Repository::open_cached(store, pass, &mut self.keys).map_err(|e| errno(&e))?;
                println!("backupd: joined the backup in {}", address_of(first));
            }
            Err(e) => {
                println!("backupd: setup failed: {:?}", e);
                return Err(errno(&e));
            }
        }
        self.save(PLAN, &plan.to_text())?;
        self.wipe_passphrase();
        self.save(PASSPHRASE, pass)?;
        self.wipe_secrets();
        if !secrets.is_empty() {
            let mut t = String::new();
            for (n, v) in &secrets {
                let _ = writeln!(t, "{n} {v}");
            }
            self.save(SECRETS, &t)?;
            // SAFETY: zeros keep the String valid UTF-8.
            unsafe { t.as_bytes_mut() }.fill(0);
        }
        println!("backupd: plan '{}' with {} destination(s)", plan.name, plan.destinations.len());
        self.plan = Some(plan);
        self.passphrase = Some(pass.to_string());
        self.secrets = secrets;
        self.state = State::default();
        self.save_state();
        self.set_up_at = Some(syscall::time_now_ms() / 1000);
        Ok(())
    }

    fn run(&mut self, reply: &mut Message) -> Result<(), i64> {
        let (Some(plan), Some(pass)) = (self.plan.clone(), self.passphrase.clone()) else {
            return Err(ENOENT);
        };
        let mut stores = Self::stores(&plan, &self.secrets);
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
        self.save_state();
        r
    }

    /// A repository on the first destination that can be reached.
    fn open_any(&mut self) -> Result<Repository<AnyStore>, i64> {
        let (Some(plan), Some(pass)) = (self.plan.as_ref(), self.passphrase.as_ref()) else {
            return Err(ENOENT);
        };
        let mut last = ENOENT;
        for s in Self::stores(plan, &self.secrets).into_iter().flatten() {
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
        let r = repo.restore(id, path, &mut files, target);
        files.finish();
        match r {
            Ok(st) => {
                println!(
                    "backupd: restored {} files, {} bytes into {}",
                    st.files, st.bytes, target
                );
                reply.data[1] = st.files;
                reply.data[2] = st.bytes;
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
        let state = if self.plan.is_some() && self.passphrase.is_some() {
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
            BK_SETUP => self.setup(&input, &mut out)?,
            BK_RUN => self.run(reply)?,
            BK_SNAPSHOTS => self.snapshots(&mut out)?,
            BK_RESTORE => self.restore(&input, reply)?,
            BK_PLAN => {
                if let Some(p) = self.plan.as_ref() {
                    out = p.to_text();
                }
            }
            BK_FORGET => {
                self.plan = None;
                self.keys.clear();
                self.wipe_passphrase();
                self.wipe_secrets();
                self.passphrase = None;
                if let Some(m) = self.disk.as_mut() {
                    let _ = m.remove(PLAN);
                    let _ = m.remove(PASSPHRASE);
                    let _ = m.remove(SECRETS);
                }
                println!("backupd: plan forgotten");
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
    // Start argument 0: 1 in the network boot test (test DNS and root).
    let [test, ..] = libfoddi::start_args();
    net::init(NETD, test == 1);
    let mut b = Backupd {
        disk: Mount::connect(VFS, "disk", DISK_BUF).ok(),
        plan: None,
        passphrase: None,
        secrets: Vec::new(),
        keys: KeyCache::default(),
        state: State::default(),
        set_up_at: None,
    };
    b.load();
    match &b.plan {
        Some(p) => println!(
            "backupd: ready, plan '{}' with {} destination(s)",
            p.name,
            p.destinations.len()
        ),
        None => println!("backupd: ready, no plan"),
    }
    let timer = ipc::notify_create().and_then(|n| ipc::notify_bind(ENDPOINT, n).map(|_| n));
    let Ok(timer) = timer else {
        println!("backupd: cannot set up the timer");
        return 1;
    };
    let _ = ipc::notify_after(timer, 1, TICK_MS);
    let mut msg = Message::new(0);
    loop {
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == ipc::NOTIFICATION {
            if b.due() {
                println!("backupd: scheduled run");
                let mut r = Message::new(0);
                let _ = b.run(&mut r);
            }
            let _ = ipc::notify_after(timer, 1, TICK_MS);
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
