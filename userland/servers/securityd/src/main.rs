//! `securityd`: the Security Center's file scanner (A4 step 2, ADR-0035).
//!
//! It walks the disk soon after start and every [`FULL_MS`], and the
//! downloads folders (`Downloads`, `Scaricati`) every [`QUICK_MS`]. Each
//! new or changed file is judged by `foddi-scan`: a file whose SHA-256 is
//! on the list of known malicious files is moved into
//! `FoddiOS/quarantine` and listed in its `index`; a disguised program or
//! a script in a downloads folder is reported once. Every finding is a
//! tagged line (`securityd: warning: ...`), so eventd journals it.
//!
//! Claude asks it for a report (`security_status` tool through claude-d,
//! `libfoddi::security`): the scans, the findings, the quarantine, the
//! firewall's open ports and the port scans of the last day (step 3).
//!
//! It also probes the common ports of the home network's devices once
//! the user allowed network discovery (`lan`, A5 step 2, ADR-0036).
//!
//! Once the network was probed it reads the CISA Known Exploited
//! Vulnerabilities catalog daily and matches it to the devices (`feeds`,
//! A4 step 4).
//!
//! Background care (ADR-0061): under the user's `suspicious-file=auto`
//! rule a disguised program in a downloads folder is moved to the
//! quarantine too, and Settings can put it back (`SECURITY_UNDO`). Under
//! `exposed-service=auto` the firewall's NFS ports are closed while NFS
//! allows no network (`FoddiOS/nfs`), and can be opened again the same way.
//! Every move and every restore is a line in the history, which healthd
//! writes (`HEALTH_LOG`).
//!
//! Capabilities: 0 = vfs (SEND), 1 = its endpoint (RECV), 2 = netd (with
//! `BADGE_FIREWALL_CARE`, to close firewall rules and put them back),
//! 3 = healthd (SEND, badge `BADGE_SECURITY`).

#![no_std]
#![no_main]

mod feeds;
mod lan;

use core::fmt::{self, Write};

use foddi_crypto::hash::{Hash, Sha256};
use foddi_health::history::{self, How};
use foddi_health::{Mode, Rules};
use foddi_locale::time;
use foddi_netfilter::{Proto, Scope};
use foddi_scan::exposure::{self, Reach};
use foddi_scan::score::Summary;
use foddi_scan::{Entry, Hex, Level};
use libfoddi::fs::{BUF_SIZE, FileInfo, Mount};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::println;
use libfoddi::security::*;
use libfoddi::syscall::{self, EACCES, EEXIST, EINVAL, ENOENT, EPERM};

libfoddi::entry!(main);

const VFS: Handle = 0;
const ENDPOINT: Handle = 1;
const DISK_BUF: u64 = 0x2000_0000;
/// Report buffers of the clients, one page range each.
const CLIENT_BUF: u64 = 0x3000_0000;
const MAX_CLIENTS: usize = 2;
const TIMER: u64 = 1;
/// Findings remembered for the report.
const FINDINGS: usize = 8;
const FW_CONF: &str = "FoddiOS/firewall.conf";
const EVENTS: &str = "FoddiOS/journal/events.log";

/// The first full scan, after start (the desktop comes up first); the
/// downloads folders are looked at after `QUICK_MS` already.
const FIRST_MS: u64 = 60_000;
const FULL_MS: u64 = 600_000;
const QUICK_MS: u64 = 15_000;
const TICK_MS: u64 = 1_000;
/// Larger files are judged by name and head only, not hashed.
const HASH_MAX: u64 = 32 << 20;
const MAX_DEPTH: usize = 8;
/// Files remembered as already judged (path, size, time).
const SEEN: usize = 2048;

const QUARANTINE: &str = "FoddiOS/quarantine";
const INDEX: &str = "FoddiOS/quarantine/index";
/// Files the user put back from the quarantine: `hash\toriginal path`
/// lines. They are not moved again.
const ALLOWED: &str = "FoddiOS/quarantine/allowed";
const RULES_PATH: &str = "FoddiOS/repair-rules";
/// NFS's settings: it serves nobody without an `allow=` line.
const NFS_CONF: &str = "FoddiOS/nfs";
/// The firewall ports NFS needs (TCP).
const NFS_PORTS: [u16; 2] = [111, 2049];
const HEALTH: Handle = 3;
const HEALTH_BUF: u64 = 0x3800_0000;
static mut HEALTH_LOG_BUF: Option<&'static mut [u8]> = None;
/// Folders not scanned: the quarantine itself, the journal and Claude's
/// reports (written by the system), Windows' own bookkeeping.
const SKIP: [&str; 4] =
    ["FoddiOS/quarantine", "FoddiOS/journal", "FoddiOS/reports", "System Volume Information"];

/// A path on the disk, relative to its root.
#[derive(Clone, Copy)]
struct Path {
    b: [u8; 256],
    len: usize,
}

impl Path {
    const ROOT: Path = Path { b: [0; 256], len: 0 };

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.len]).unwrap_or("")
    }

    fn join(&self, name: &str) -> Option<Path> {
        let extra = name.len() + usize::from(self.len > 0);
        if self.len + extra > self.b.len() {
            return None;
        }
        let mut p = *self;
        if p.len > 0 {
            p.b[p.len] = b'/';
            p.len += 1;
        }
        p.b[p.len..p.len + name.len()].copy_from_slice(name.as_bytes());
        p.len += name.len();
        Some(p)
    }

    fn name(&self) -> &str {
        let s = self.as_str();
        s.rsplit('/').next().unwrap_or(s)
    }

    fn parent(&self) -> &str {
        let s = self.as_str();
        s.rsplit_once('/').map_or("", |(p, _)| p)
    }
}

/// Text written into a fixed buffer, cut when full.
struct Out<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl Write for Out<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let mut n = s.len().min(self.buf.len() - self.len);
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

/// A finding kept for the report.
#[derive(Clone, Copy)]
struct Found {
    line: [u8; 300],
    len: usize,
}

struct Scanner {
    disk: Option<Mount>,
    seen: [u64; SEEN],
    next_seen: usize,
    files: u32,
    found: u32,
    /// Findings since start by level: known, disguised, script.
    levels: [u16; 3],
    findings: [Option<Found>; FINDINGS],
    next_finding: usize,
    /// Local time and length of the last full scan.
    last_full: Option<((u32, u32), u64)>,
    clients: [Option<(u64, &'static mut [u8])>; MAX_CLIENTS],
    /// The log says that encrypted files wait for the sign-in.
    put_off: bool,
    /// The unused NFS ports were reported (under the Ask rule).
    nfs_reported: bool,
}

/// FNV-1a of a file's path, size and change time: a new value means a new
/// or changed file.
fn stamp(path: &str, size: u64, modified: u32) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in path.bytes().chain(size.to_le_bytes()).chain(modified.to_le_bytes()) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h | 1
}

static mut CHUNK: [u8; BUF_SIZE] = [0; BUF_SIZE];

impl Scanner {
    /// The disk (only called once it is connected).
    fn d(&mut self) -> &mut Mount {
        self.disk.as_mut().expect("securityd: disk")
    }

    /// Keeps a finding for the report.
    fn remember(&mut self, args: fmt::Arguments) {
        let t = time::local(syscall::time_zone(), syscall::time_now_ms());
        let mut f = Found { line: [0; 300], len: 0 };
        let mut o = Out { buf: &mut f.line, len: 0 };
        let _ = write!(o, "{:02}-{:02} {:02}:{:02} {args}", t.month, t.day, t.hour, t.minute);
        f.len = o.len;
        self.findings[self.next_finding % FINDINGS] = Some(f);
        self.next_finding += 1;
    }

    /// Scans `dir` and below.
    fn walk(&mut self, dir: &Path, depth: usize) {
        if SKIP.iter().any(|s| dir.as_str().eq_ignore_ascii_case(s)) {
            return;
        }
        let Ok(f) = self.d().open(dir.as_str()) else { return };
        if !f.is_dir {
            self.d().close(f);
            return;
        }
        let mut i = 0;
        while let Ok(Some(entry)) = self.d().read_dir(&f, i) {
            i += 1;
            let Some(child) = dir.join(entry.name()) else { continue };
            if entry.is_dir {
                if depth < MAX_DEPTH {
                    self.walk(&child, depth + 1);
                }
            } else if self.check(&child, entry.size, entry.modified) {
                // The file left this folder: the next entry moved up.
                i -= 1;
            }
        }
        self.d().close(f);
    }

    /// Judges one file. Returns true when it was moved to the quarantine.
    fn check(&mut self, path: &Path, size: u64, modified: u32) -> bool {
        let s = stamp(path.as_str(), size, modified);
        if self.seen.contains(&s) {
            return false;
        }
        let file = self.d().open(path.as_str());
        if matches!(file, Err(EACCES)) {
            // An encrypted file before the sign-in (ADR-0112): its turn
            // comes in a scan after it.
            if !self.put_off {
                self.put_off = true;
                println!("securityd: encrypted files wait for the sign-in");
            }
            return false;
        }
        self.seen[self.next_seen % SEEN] = s;
        self.next_seen += 1;
        self.files += 1;
        let Ok(f) = file else { return false };
        let mut head = [0u8; 512];
        let n = self.d().read(&f, 0, &mut head).unwrap_or(0);
        let hash = if size <= HASH_MAX { self.hash(&f) } else { None };
        self.d().close(f);
        if let Some(h) = hash
            && let Some(what) = foddi_scan::known(&h)
        {
            self.found += 1;
            self.levels[0] = self.levels[0].saturating_add(1);
            return self.quarantine(path, &h, what, None);
        }
        let in_downloads = foddi_scan::is_downloads(path.parent());
        if let Some(finding) = foddi_scan::judge(path.name(), &head[..n], in_downloads) {
            // The user's rule may have it moved too (ADR-0061), unless the
            // user already put it back once.
            if finding.level == Level::Disguised
                && in_downloads
                && let Some(h) = hash
                && self.rules().mode("suspicious-file") == Mode::Auto
                && !self.allowed(&h)
            {
                self.found += 1;
                self.levels[1] = self.levels[1].saturating_add(1);
                return self.quarantine(path, &h, finding.what, Some(How::Auto));
            }
            self.found += 1;
            let i = match finding.level {
                Level::Known => 0,
                Level::Disguised => 1,
                Level::Script => 2,
            };
            self.levels[i] = self.levels[i].saturating_add(1);
            let tag = if finding.level >= Level::Disguised { "warning" } else { "notice" };
            println!(
                "securityd: {tag}: suspicious file '{}': {} ({})",
                path.as_str(),
                finding.what,
                finding.level.name()
            );
            self.remember(format_args!(
                "suspicious file '/disk/{}': {} (left in place)",
                path.as_str(),
                finding.what
            ));
        }
        false
    }

    fn hash(&mut self, f: &FileInfo) -> Option<[u8; 32]> {
        // SAFETY: one thread; CHUNK is only used here.
        let chunk = unsafe { &mut *core::ptr::addr_of_mut!(CHUNK) };
        let mut h = Sha256::new();
        let mut at = 0u64;
        while at < f.size {
            let got = self.d().read(f, at, chunk).ok()?;
            if got == 0 {
                break;
            }
            h.update(&chunk[..got]);
            at += got as u64;
        }
        let mut out = [0u8; 32];
        h.finish(&mut out);
        Some(out)
    }

    fn ensure(&mut self, dir: &str) -> Result<(), i64> {
        match self.d().create(dir, true) {
            Ok(f) => {
                self.d().close(f);
                Ok(())
            }
            Err(EEXIST) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Moves a file into the quarantine and lists it: a known malicious
    /// one (`rule` `None`, always, and it cannot be put back) or one the
    /// user's rule has moved (it can be put back).
    fn quarantine(&mut self, path: &Path, hash: &[u8; 32], what: &str, rule: Option<How>) -> bool {
        let t = time::local(syscall::time_zone(), syscall::time_now_ms());
        let mut stored = [0u8; 200];
        let mut o = Out { buf: &mut stored, len: 0 };
        let _ = write!(
            o,
            "{:04}{:02}{:02}-{:02}{:02}{:02}-{}",
            t.year,
            t.month,
            t.day,
            t.hour,
            t.minute,
            t.second,
            path.name()
        );
        let slen = o.len;
        let stored = core::str::from_utf8(&stored[..slen]).unwrap_or("file");
        let Some(target) = Path::ROOT.join(QUARANTINE).and_then(|q| q.join(stored)) else {
            return false;
        };
        let moved = self
            .ensure("FoddiOS")
            .and_then(|()| self.ensure(QUARANTINE))
            .and_then(|()| self.d().rename(path.as_str(), target.as_str()));
        if let Err(e) = moved {
            println!(
                "securityd: error: malicious file '{}' ({what}) could not be moved to the quarantine: error {e}",
                path.as_str()
            );
            return false;
        }
        let mut when = [0u8; 20];
        let mut w = Out { buf: &mut when, len: 0 };
        let _ = write!(
            w,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            t.year, t.month, t.day, t.hour, t.minute, t.second
        );
        let wlen = w.len;
        let mut hex = [0u8; 64];
        let mut x = Out { buf: &mut hex, len: 0 };
        let _ = write!(x, "{}", Hex(hash));
        let entry = Entry {
            stored,
            original: path.as_str(),
            hash: core::str::from_utf8(&hex).unwrap_or(""),
            when: core::str::from_utf8(&when[..wlen]).unwrap_or(""),
            what,
        };
        let mut line = [0u8; 640];
        let mut l = Out { buf: &mut line, len: 0 };
        let _ = write!(l, "{entry}");
        let llen = l.len;
        if let Err(e) = self.append(INDEX, &line[..llen]) {
            println!("securityd: error: cannot write the quarantine index: error {e}");
        }
        let kind = if rule.is_some() { "suspicious" } else { "malicious" };
        println!(
            "securityd: warning: {kind} file '{}' ({what}) moved to the quarantine as '{stored}'",
            path.as_str()
        );
        self.remember(format_args!(
            "{kind} file '/disk/{}' ({what}) moved to the quarantine",
            path.as_str()
        ));
        let mut undo = [0u8; 220];
        let mut u = Out { buf: &mut undo, len: 0 };
        let _ = write!(u, "restore:{stored}");
        let ulen = u.len;
        match rule {
            Some(how) => self.log(
                "suspicious-file",
                how,
                core::str::from_utf8(&undo[..ulen]).ok(),
                ("quarantine", path.as_str()),
                format_args!("{what}; stored as {stored}"),
            ),
            None => self.log(
                "malicious-file",
                How::Auto,
                None,
                ("quarantine", path.as_str()),
                format_args!("{what}; stored as {stored}"),
            ),
        }
        true
    }

    /// The user's repair rules (the defaults when there are none).
    fn rules(&mut self) -> Rules {
        let mut buf = [0u8; 512];
        let n = self.read_small(RULES_PATH, &mut buf, false);
        Rules::parse(core::str::from_utf8(&buf[..n]).unwrap_or(""))
    }

    /// Whether the user put a file with this hash back from the quarantine.
    fn allowed(&mut self, hash: &[u8; 32]) -> bool {
        let mut hex = [0u8; 64];
        let mut x = Out { buf: &mut hex, len: 0 };
        let _ = write!(x, "{}", Hex(hash));
        self.allowed_hex(core::str::from_utf8(&hex).unwrap_or(""))
    }

    fn allowed_hex(&mut self, hex: &str) -> bool {
        let mut buf = [0u8; 4096];
        let n = self.read_small(ALLOWED, &mut buf, true);
        let text = core::str::from_utf8(&buf[..n]).unwrap_or("");
        !hex.is_empty() && text.lines().any(|l| l.split('\t').next() == Some(hex))
    }

    /// Writes a line into the history through healthd (ADR-0061).
    fn log(
        &mut self,
        family: &str,
        how: How,
        undo: Option<&str>,
        action: (&str, &str),
        detail: fmt::Arguments,
    ) {
        let t = time::local(syscall::time_zone(), syscall::time_now_ms());
        let mut line = [0u8; 512];
        let mut o = Out { buf: &mut line, len: 0 };
        let when = (t.year as u32, t.month, t.day, t.hour, t.minute);
        let _ = history::write_line(&mut o, when, family, how, undo, action, detail);
        let n = o.len;
        // SAFETY: one thread; HEALTH_LOG_BUF is only touched here.
        let slot = unsafe { &mut *core::ptr::addr_of_mut!(HEALTH_LOG_BUF) };
        if slot.is_none() {
            *slot = libfoddi::health::attach(HEALTH, HEALTH_BUF).ok();
        }
        let r = match slot.as_mut() {
            Some(buf) => libfoddi::health::log(HEALTH, buf, &line[..n]),
            None => Err(ENOENT),
        };
        match r {
            Ok(()) => println!("securityd: history: {family} action logged"),
            Err(e) => println!("securityd: history: cannot log: error {e}"),
        }
    }

    /// Puts a file the user's rule moved back where it was, at the user's
    /// request (Undo in Settings' History). Known malicious files stay.
    fn restore(&mut self, stored: &str) -> Result<(), i64> {
        let mut buf = [0u8; 2048];
        let n = self.read_small(INDEX, &mut buf, true);
        let text = core::str::from_utf8(&buf[..n]).unwrap_or("");
        let e = text.lines().filter_map(Entry::parse).find(|e| e.stored == stored).ok_or(ENOENT)?;
        if foddi_scan::KNOWN.iter().any(|k| {
            let mut hex = [0u8; 64];
            let mut x = Out { buf: &mut hex, len: 0 };
            let _ = write!(x, "{}", Hex(&k.0));
            core::str::from_utf8(&hex) == Ok(e.hash)
        }) {
            println!("securityd: refused to restore '{stored}': a known malicious file");
            return Err(EPERM);
        }
        let original = e.original;
        let mut line = [0u8; 600];
        let mut o = Out { buf: &mut line, len: 0 };
        let _ = writeln!(o, "{}\t{original}", e.hash);
        let line_len = o.len;
        let Some(from) = Path::ROOT.join(QUARANTINE).and_then(|q| q.join(stored)) else {
            return Err(EINVAL);
        };
        if let Ok(f) = self.d().open(original) {
            self.d().close(f);
            println!("securityd: cannot restore '{stored}': '{original}' exists");
            return Err(EEXIST);
        }
        self.d().rename(from.as_str(), original)?;
        if let Err(e) = self.append(ALLOWED, &line[..line_len]) {
            println!("securityd: error: cannot write the allowed list: error {e}");
        }
        println!("securityd: restored '{original}' from the quarantine at the user's request");
        self.log(
            "suspicious-file",
            How::Asked,
            None,
            ("restore", original),
            format_args!("restore:{stored}"),
        );
        Ok(())
    }

    /// Closes the firewall's NFS ports while NFS allows no network, under
    /// the user's `exposed-service` rule (ADR-0061). Ask only reports it.
    fn care_for_exposed(&mut self) {
        let mode = self.rules().mode("exposed-service");
        let mut buf = [0u8; 512];
        let n = self.read_small(NFS_CONF, &mut buf, false);
        let text = core::str::from_utf8(&buf[..n]).unwrap_or("");
        if text.lines().any(|l| l.trim().starts_with("allow=")) {
            // NFS is in use now: ports this care closed are opened again.
            self.nfs_reported = false;
            self.reopen_for_nfs();
            return;
        }
        if mode == Mode::Off {
            return;
        }
        let Ok(n) = net() else { return };
        let mut rules = [None; foddi_netfilter::MAX_RULES];
        let Ok(count) = n.firewall_rules(&mut rules) else { return };
        let mut open = [None; NFS_PORTS.len()];
        for r in rules[..count].iter().flatten() {
            if r.proto == Proto::Tcp
                && r.scope != Scope::Nobody
                && let Some(i) = NFS_PORTS.iter().position(|&p| p == r.port)
                && !r.name().contains([',', '/', '\t', '\n'])
            {
                open[i] = Some(*r);
            }
        }
        if open.iter().all(Option::is_none) {
            return;
        }
        if mode == Mode::Ask {
            if !self.nfs_reported {
                self.nfs_reported = true;
                println!(
                    "securityd: notice: the firewall opens the NFS ports, but NFS allows no network"
                );
                self.remember(format_args!(
                    "the firewall opens the NFS ports, but NFS allows no network (left open)"
                ));
            }
            return;
        }
        // The undo puts back exactly the rules that were removed.
        let mut undo = [0u8; 160];
        let mut u = Out { buf: &mut undo, len: 0 };
        let _ = write!(u, "allow:");
        let mut ports = [0u8; 32];
        let mut p = Out { buf: &mut ports, len: 0 };
        let mut closed = 0;
        for r in open.iter().flatten() {
            if n.firewall_remove(r.proto, r.port).is_ok() {
                let sep = if closed > 0 { "," } else { "" };
                let _ =
                    write!(u, "{sep}{}/{}/{}/{}", r.proto as u8, r.port, r.scope as u8, r.name());
                let _ = write!(p, "{}{}", if closed > 0 { " and " } else { "" }, r.port);
                closed += 1;
            }
        }
        let plen = p.len;
        if closed == 0 {
            println!("securityd: error: cannot close the NFS ports");
            return;
        }
        let ulen = u.len;
        println!("securityd: warning: NFS allows no network: closed its {closed} firewall port(s)");
        self.remember(format_args!("NFS allows no network: its firewall ports were closed"));
        self.log(
            "exposed-service",
            How::Auto,
            core::str::from_utf8(&undo[..ulen]).ok(),
            ("close", "NFS"),
            format_args!(
                "port(s) {}; NFS allows no network in {NFS_CONF}",
                core::str::from_utf8(&ports[..plen]).unwrap_or("")
            ),
        );
    }

    /// Once NFS allows a network, opens again the ports the newest
    /// `exposed-service` fix closed, unless that was undone already.
    fn reopen_for_nfs(&mut self) {
        let mut buf = [0u8; 4096];
        let n = self.read_small(history::PATH, &mut buf, true);
        let text = core::str::from_utf8(&buf[..n]).unwrap_or("");
        let Some(token) = history::newest_first(text)
            .find(|e| e.family == "exposed-service" && e.action == "close")
            .and_then(|e| e.undo)
        else {
            return;
        };
        if history::newest_first(text).any(|e| e.undo.is_none() && e.detail == token) {
            return;
        }
        let mut copy = [0u8; 220];
        let len = token.len().min(copy.len());
        copy[..len].copy_from_slice(&token.as_bytes()[..len]);
        let token = core::str::from_utf8(&copy[..len]).unwrap_or("");
        match self.reopen(token, How::Auto) {
            Ok(()) => {
                println!("securityd: NFS allows a network now: its firewall ports are open again")
            }
            Err(e) => println!("securityd: error: cannot open the NFS ports again: error {e}"),
        }
    }

    /// Opens again the firewall rules a fix removed (`allow:` undo).
    fn reopen(&mut self, token: &str, how: How) -> Result<(), i64> {
        let list = token.strip_prefix("allow:").ok_or(EINVAL)?;
        let n = net()?;
        for item in list.split(',') {
            let mut f = item.splitn(4, '/');
            let (Some(proto), Some(port), Some(scope), Some(name)) =
                (f.next(), f.next(), f.next(), f.next())
            else {
                return Err(EINVAL);
            };
            let proto = match proto {
                "6" => Proto::Tcp,
                "17" => Proto::Udp,
                _ => return Err(EINVAL),
            };
            let scope = match scope {
                "1" => Scope::Local,
                "2" => Scope::Anyone,
                _ => return Err(EINVAL),
            };
            let port: u16 = port.parse().map_err(|_| EINVAL)?;
            n.firewall_allow(&foddi_netfilter::Rule::new(proto, port, scope, name))?;
        }
        if how == How::Asked {
            println!("securityd: opened the NFS ports again at the user's request");
        }
        self.log("exposed-service", how, None, ("allow", "NFS"), format_args!("{token}"));
        Ok(())
    }

    fn append(&mut self, path: &str, data: &[u8]) -> Result<(), i64> {
        let mut f = match self.d().open(path) {
            Ok(f) => f,
            Err(ENOENT) => self.d().create(path, false)?,
            Err(e) => return Err(e),
        };
        let at = f.size;
        let r = self.d().write_all(&mut f, at, data);
        self.d().close(f);
        r
    }

    fn full_scan(&mut self) {
        let (files, found) = (self.files, self.found);
        let start = syscall::uptime_ms();
        self.walk(&Path::ROOT, 0);
        let took = syscall::uptime_ms() - start;
        let t = time::local(syscall::time_zone(), syscall::time_now_ms());
        self.last_full = Some(((t.hour, t.minute), took));
        println!(
            "securityd: disk scanned in {took} ms: {} new or changed files, {} findings",
            self.files - files,
            self.found - found
        );
    }

    /// Reads a small file of the disk into `buf`; its length, 0 if missing.
    fn read_small(&mut self, path: &str, buf: &mut [u8], tail: bool) -> usize {
        let Ok(f) = self.d().open(path) else { return 0 };
        let from = if tail { f.size.saturating_sub(buf.len() as u64) } else { 0 };
        let mut n = 0;
        while n < buf.len() {
            match self.d().read(&f, from + n as u64, &mut buf[n..]) {
                Ok(0) | Err(_) => break,
                Ok(k) => n += k,
            }
        }
        self.d().close(f);
        n
    }

    /// The firewall as netd enforces it now (its default rules included
    /// when Settings never saved any), and whether netd answered; without
    /// netd, the rules saved by Settings.
    fn firewall(&mut self) -> (foddi_netfilter::Firewall, bool) {
        let mut fw = foddi_netfilter::Firewall::new();
        let live = net().and_then(|n| {
            let status = n.firewall()?;
            let mut rules = [None; foddi_netfilter::MAX_RULES];
            let count = n.firewall_rules(&mut rules)?;
            Ok((status.ping, rules, count))
        });
        if let Ok((ping, rules, count)) = live {
            fw.set_ping(ping);
            for r in rules[..count].iter().flatten() {
                let _ = fw.allow(*r);
            }
            return (fw, true);
        }
        let mut buf = [0u8; 2048];
        let n = self.read_small(FW_CONF, &mut buf, false);
        if n > 0 {
            fw.load(&buf[..n]);
        }
        (fw, false)
    }

    /// Calls `each` with the port scans in the journal's tail; their number.
    fn scans(&mut self, mut each: impl FnMut(&str)) -> u16 {
        let mut ev = [0u8; 4096];
        let n = self.read_small(EVENTS, &mut ev, true);
        let text = core::str::from_utf8(&ev[..n]).unwrap_or("");
        let mut scans = 0u16;
        for line in text.lines().filter(|l| l.contains("port scan from")) {
            each(line);
            scans = scans.saturating_add(1);
        }
        scans
    }

    /// The TCP ports listened on, with who can reach each; `Err` when
    /// netd does not answer.
    fn listeners(&mut self) -> Result<([(u16, Reach); 32], usize), i64> {
        let mut ports = [0u16; 32];
        let n = net()?.listening(&mut ports)?;
        let (fw, _) = self.firewall();
        let mut out = [(0, Reach::ThisComputer); 32];
        for (slot, &port) in out.iter_mut().zip(&ports[..n]) {
            let rule = fw.rules().find(|r| r.proto == Proto::Tcp && r.port == port);
            let reach = match rule.map(|r| r.scope) {
                Some(Scope::Anyone) => Reach::Anyone,
                Some(Scope::Local) => Reach::Local,
                _ => Reach::ThisComputer,
            };
            *slot = (port, reach);
        }
        Ok((out, n))
    }

    /// The counts for the Security page's score.
    fn summary(&mut self) -> Summary {
        // SAFETY: MAP and FEEDS are only used from this single thread, and
        // not borrowed elsewhere while the summary is made.
        let (map, feeds) = unsafe { (&*core::ptr::addr_of!(MAP), &*core::ptr::addr_of!(FEEDS)) };
        let (lan_high, lan_medium) = map.risks();
        let (kev, nvd_critical) = feeds.counts();
        let mut s = Summary {
            known: self.levels[0],
            disguised: self.levels[1],
            script: self.levels[2],
            lan_high,
            lan_medium,
            kev,
            nvd_critical,
            scanned: self.last_full.is_some(),
            probed: map.probed(),
            ..Summary::default()
        };
        if self.disk.is_some() {
            s.intrusion = self.scans(|_| {});
            let (fw, _) = self.firewall();
            let anyone = fw.rules().filter(|r| r.scope == foddi_netfilter::Scope::Anyone).count();
            s.open_anyone = anyone.min(usize::from(u16::MAX)) as u16;
        }
        if let Ok((list, n)) = self.listeners() {
            s.listening = n.min(usize::from(u16::MAX)) as u16;
            s.exposed = list[..n].iter().filter(|(_, r)| r.exposed()).count() as u16;
        }
        s
    }

    /// The report for Claude.
    fn report(&mut self, out: &mut Out) {
        let _ = writeln!(out, "FoddiOS security report");
        let _ = writeln!(out, "system: FoddiOS {}", libfoddi::VERSION);
        if self.disk.is_none() {
            let _ = writeln!(out, "disk: not available, files are not scanned");
            return;
        }
        let _ = writeln!(
            out,
            "components: the kernel, drivers and services are all part of FoddiOS {}, built together and updated as one (Settings > Updates)",
            libfoddi::VERSION
        );
        let sum = self.summary();
        let points = foddi_scan::score::score(&sum);
        let _ = writeln!(
            out,
            "score shown to the user in Settings > Security: {points}/100 ({}), {} finding(s)",
            foddi_scan::score::band(points).name(),
            sum.findings()
        );
        let _ = writeln!(
            out,
            "file scanner: {} known malicious files on the list; downloads folders every {} s, the whole disk every {} min",
            foddi_scan::KNOWN.len(),
            QUICK_MS / 1000,
            FULL_MS / 60_000
        );
        match self.last_full {
            Some(((h, m), took)) => {
                let _ = writeln!(out, "last full scan: {h:02}:{m:02}, {took} ms");
            }
            None => {
                let _ =
                    writeln!(out, "last full scan: not yet (the first runs a minute after start)");
            }
        }
        let _ = writeln!(out, "files judged since start: {}, findings: {}", self.files, self.found);
        let total = self.next_finding.min(FINDINGS);
        for k in 0..total {
            if let Some(f) = &self.findings[(self.next_finding - total + k) % FINDINGS] {
                let _ = writeln!(
                    out,
                    "finding: {}",
                    core::str::from_utf8(&f.line[..f.len]).unwrap_or("")
                );
            }
        }
        // The quarantine.
        let mut buf = [0u8; 2048];
        let n = self.read_small(INDEX, &mut buf, true);
        let text = core::str::from_utf8(&buf[..n]).unwrap_or("");
        let entries = text.lines().filter_map(Entry::parse).count();
        let _ = writeln!(out, "quarantine ({QUARANTINE}): {entries} recent file(s)");
        for e in text.lines().filter_map(Entry::parse) {
            if self.allowed_hex(e.hash) {
                continue;
            }
            let _ = writeln!(
                out,
                "quarantined: '/disk/{QUARANTINE}/{}' from '/disk/{}' at {} ({})",
                e.stored, e.original, e.when, e.what
            );
        }
        // The firewall's open ports.
        let (fw, live) = self.firewall();
        let _ = writeln!(
            out,
            "firewall: on, pings answered for {:?}, rules as {}",
            fw.ping(),
            if live {
                "enforced now by the network service"
            } else {
                "saved in FoddiOS/firewall.conf"
            }
        );
        let mut open = 0;
        for r in fw.rules() {
            let _ = writeln!(
                out,
                "open port: {} {} for {:?} ({})",
                r.proto.name(),
                r.port,
                r.scope,
                r.name()
            );
            open += 1;
        }
        if open == 0 {
            let _ = writeln!(out, "open ports: none");
        }
        // What listens, and who can reach it (A4 step 3).
        match self.listeners() {
            Ok((_, 0)) => {
                let _ = writeln!(out, "listening ports: none");
            }
            Ok((list, n)) => {
                for &(port, reach) in &list[..n] {
                    let _ = writeln!(
                        out,
                        "listening: TCP {port}, usually {}, reachable by {}",
                        exposure::service(port),
                        reach.describe()
                    );
                }
                if n == list.len() {
                    let _ = writeln!(out, "listening: more ports may exist (list cut at {n})");
                }
            }
            Err(e) => {
                let _ = writeln!(out, "listening ports: not known (network service error {e})");
            }
        }
        // Signs of intrusion in the journal's tail.
        let scans = self.scans(|line| {
            let _ = writeln!(out, "intrusion sign: {line}");
        });
        if scans == 0 {
            let _ = writeln!(out, "intrusion signs: no port scans in the recent journal");
        }
        // The home network's devices, their open ports and risks.
        // SAFETY: MAP is only used from this single thread, and not
        // borrowed elsewhere while the report is written.
        let map = unsafe { &*core::ptr::addr_of!(MAP) };
        map.write_map(out);
        // SAFETY: as MAP above.
        let feeds = unsafe { &*core::ptr::addr_of!(FEEDS) };
        feeds.write(out);
    }

    fn handle(&mut self, badge: u64, msg: &Message) -> Result<Message, i64> {
        let mut reply = Message::new(0);
        match msg.label {
            SECURITY_ATTACH if msg.cap != NO_CAP => {
                let slot = self
                    .clients
                    .iter()
                    .position(|c| c.as_ref().is_some_and(|c| c.0 == badge))
                    .or_else(|| self.clients.iter().position(|c| c.is_none()))
                    .ok_or(EINVAL)?;
                let addr = CLIENT_BUF + (slot as u64) * 0x10_0000;
                if self.clients[slot].take().is_some() {
                    let _ = ipc::mem_unmap(addr);
                }
                let size = ipc::mem_map(msg.cap as Handle, addr)? as usize;
                if size < REPORT_SIZE {
                    let _ = ipc::mem_unmap(addr);
                    return Err(EINVAL);
                }
                // SAFETY: just mapped there, writable, REPORT_SIZE bytes or
                // more, and this range is used for this client only.
                let buf = unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, REPORT_SIZE) };
                self.clients[slot] = Some((badge, buf));
            }
            SECURITY_REPORT => {
                let i = self
                    .clients
                    .iter()
                    .position(|c| c.as_ref().is_some_and(|c| c.0 == badge))
                    .ok_or(ENOENT)?;
                let mut text = [0u8; REPORT_SIZE];
                let mut out = Out { buf: &mut text, len: 0 };
                self.report(&mut out);
                let n = out.len;
                if let Some((_, buf)) = self.clients[i].as_mut() {
                    buf[..n].copy_from_slice(&text[..n]);
                }
                reply.data[0] = n as u64;
            }
            SECURITY_SUMMARY => {
                let words = self.summary().pack();
                reply.data[..3].copy_from_slice(&words);
            }
            SECURITY_UNDO if badge == BADGE_SETTINGS => {
                let buf = self
                    .clients
                    .iter()
                    .flatten()
                    .find(|c| c.0 == badge)
                    .map(|c| &c.1[..])
                    .ok_or(ENOENT)?;
                let mut token = [0u8; 220];
                let n = (msg.data[0] as usize).min(token.len()).min(buf.len());
                token[..n].copy_from_slice(&buf[..n]);
                let token = core::str::from_utf8(&token[..n]).map_err(|_| EINVAL)?;
                if let Some(name) = token.strip_prefix("restore:") {
                    if name.is_empty() || name.contains('/') {
                        return Err(EINVAL);
                    }
                    self.restore(name)?;
                } else {
                    self.reopen(token, How::Asked)?;
                }
            }
            _ => return Err(EINVAL),
        }
        Ok(reply)
    }

    fn quick_scan(&mut self) {
        self.scan_downloads(&Path::ROOT);
        let Some(users) = Path::ROOT.join("Users") else { return };
        let Ok(f) = self.d().open(users.as_str()) else { return };
        let mut i = 0;
        while let Ok(Some(entry)) = self.d().read_dir(&f, i) {
            i += 1;
            if let Some(home) = users.join(entry.name()).filter(|_| entry.is_dir) {
                self.scan_downloads(&home);
            }
        }
        self.d().close(f);
    }

    /// The downloads folders in `dir`; `walk` skips those not there.
    fn scan_downloads(&mut self, dir: &Path) {
        for d in ["Downloads", "Scaricati"] {
            if let Some(p) = dir.join(d) {
                self.walk(&p, 1);
            }
        }
    }
}

static mut MAP: lan::Map = lan::Map::new();
static mut FEEDS: feeds::Feeds = feeds::Feeds::new();

/// netd, shared by the probes and the advisories (one client buffer per
/// badge, so one connection).
const NET: Handle = 2;
const NET_BUF: u64 = 0x2800_0000;
static mut NET_CLIENT: Option<libfoddi::net::Net> = None;

fn net() -> Result<&'static mut libfoddi::net::Net, i64> {
    // SAFETY: one thread; NET_CLIENT is only touched here and each caller
    // uses the reference for one call at a time.
    let slot = unsafe { &mut *core::ptr::addr_of_mut!(NET_CLIENT) };
    if slot.is_none() {
        *slot = Some(libfoddi::net::Net::connect(NET, NET_BUF)?);
    }
    slot.as_mut().ok_or(EINVAL)
}

static mut SCANNER: Scanner = Scanner {
    disk: None,
    seen: [0; SEEN],
    next_seen: 0,
    files: 0,
    found: 0,
    levels: [0; 3],
    findings: [None; FINDINGS],
    next_finding: 0,
    last_full: None,
    clients: [const { None }; MAX_CLIENTS],
    put_off: false,
    nfs_reported: false,
};

fn main() -> i32 {
    // SAFETY: the only reference to SCANNER, taken once (single thread);
    // the scanner is too large for the stack.
    let s = unsafe { &mut *core::ptr::addr_of_mut!(SCANNER) };
    let timer = match ipc::notify_create().and_then(|n| ipc::notify_bind(ENDPOINT, n).map(|_| n)) {
        Ok(n) => n,
        Err(e) => {
            println!("securityd: no timer: error {e}");
            return 1;
        }
    };
    println!("securityd: ready, {} known malicious files on the list", foddi_scan::KNOWN.len());
    let start = syscall::uptime_ms();
    let mut next_full = start + FIRST_MS;
    let mut next_quick = start + QUICK_MS;
    let mut next_disk_try = start;
    let _ = ipc::notify_after(timer, TIMER, TICK_MS);
    let mut msg = Message::new(0);
    let Ok((mut token, mut badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
    loop {
        if msg.label == ipc::NOTIFICATION {
            let now = syscall::uptime_ms();
            if s.disk.is_none() && now >= next_disk_try {
                next_disk_try = now + 10_000;
                s.disk = Mount::connect(VFS, "disk", DISK_BUF).ok();
            }
            if s.disk.is_some() {
                if now >= next_full {
                    s.full_scan();
                    s.care_for_exposed();
                    next_full = syscall::uptime_ms() + FULL_MS;
                    next_quick = syscall::uptime_ms() + QUICK_MS;
                } else if now >= next_quick {
                    s.quick_scan();
                    next_quick = syscall::uptime_ms() + QUICK_MS;
                }
            }
            // SAFETY: see `report`: single thread, no other borrow now.
            let map = unsafe { &mut *core::ptr::addr_of_mut!(MAP) };
            map.tick(now, start, s.disk.as_mut());
            // SAFETY: as MAP: single thread, no other borrow now.
            let feeds = unsafe { &mut *core::ptr::addr_of_mut!(FEEDS) };
            feeds.tick(now, s.disk.as_mut(), map);
            let _ = ipc::notify_after(timer, TIMER, TICK_MS);
        } else {
            let reply = s.handle(badge, &msg).unwrap_or_else(|e| Message::new(e as u64));
            let _ = ipc::reply(token, &reply);
        }
        match ipc::recv_badged(ENDPOINT, &mut msg) {
            Ok((t, b)) => (token, badge) = (t, b),
            Err(_) => return 1,
        }
    }
}
