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
//! Capabilities: 0 = vfs (SEND).

#![no_std]
#![no_main]

use core::fmt::{self, Write};

use foddi_crypto::hash::{Hash, Sha256};
use foddi_locale::time;
use foddi_scan::{Entry, Hex, Level};
use libfoddi::fs::{BUF_SIZE, FileInfo, Mount};
use libfoddi::ipc::Handle;
use libfoddi::println;
use libfoddi::syscall::{self, EEXIST, ENOENT};

libfoddi::entry!(main);

const VFS: Handle = 0;
const DISK_BUF: u64 = 0x2000_0000;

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

struct Scanner {
    disk: Mount,
    seen: [u64; SEEN],
    next_seen: usize,
    files: u32,
    found: u32,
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
    /// Scans `dir` and below.
    fn walk(&mut self, dir: &Path, depth: usize) {
        if SKIP.iter().any(|s| dir.as_str().eq_ignore_ascii_case(s)) {
            return;
        }
        let Ok(f) = self.disk.open(dir.as_str()) else { return };
        if !f.is_dir {
            self.disk.close(f);
            return;
        }
        let mut i = 0;
        while let Ok(Some(entry)) = self.disk.read_dir(&f, i) {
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
        self.disk.close(f);
    }

    /// Judges one file. Returns true when it was moved to the quarantine.
    fn check(&mut self, path: &Path, size: u64, modified: u32) -> bool {
        let s = stamp(path.as_str(), size, modified);
        if self.seen.contains(&s) {
            return false;
        }
        self.seen[self.next_seen % SEEN] = s;
        self.next_seen += 1;
        self.files += 1;
        let Ok(f) = self.disk.open(path.as_str()) else { return false };
        let mut head = [0u8; 512];
        let n = self.disk.read(&f, 0, &mut head).unwrap_or(0);
        let hash = if size <= HASH_MAX { self.hash(&f) } else { None };
        self.disk.close(f);
        if let Some(h) = hash
            && let Some(what) = foddi_scan::known(&h)
        {
            self.found += 1;
            return self.quarantine(path, &h, what);
        }
        let in_downloads = foddi_scan::is_downloads(path.parent());
        if let Some(finding) = foddi_scan::judge(path.name(), &head[..n], in_downloads) {
            self.found += 1;
            let tag = if finding.level >= Level::Disguised { "warning" } else { "notice" };
            println!(
                "securityd: {tag}: suspicious file '{}': {} ({})",
                path.as_str(),
                finding.what,
                finding.level.name()
            );
        }
        false
    }

    fn hash(&mut self, f: &FileInfo) -> Option<[u8; 32]> {
        // SAFETY: one thread; CHUNK is only used here.
        let chunk = unsafe { &mut *core::ptr::addr_of_mut!(CHUNK) };
        let mut h = Sha256::new();
        let mut at = 0u64;
        while at < f.size {
            let got = self.disk.read(f, at, chunk).ok()?;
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
        match self.disk.create(dir, true) {
            Ok(f) => {
                self.disk.close(f);
                Ok(())
            }
            Err(EEXIST) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Moves a known malicious file into the quarantine and lists it.
    fn quarantine(&mut self, path: &Path, hash: &[u8; 32], what: &str) -> bool {
        let t = time::local(syscall::time_now_ms());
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
            .and_then(|()| self.disk.rename(path.as_str(), target.as_str()));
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
        println!(
            "securityd: warning: malicious file '{}' ({what}) moved to the quarantine as '{stored}'",
            path.as_str()
        );
        true
    }

    fn append(&mut self, path: &str, data: &[u8]) -> Result<(), i64> {
        let mut f = match self.disk.open(path) {
            Ok(f) => f,
            Err(ENOENT) => self.disk.create(path, false)?,
            Err(e) => return Err(e),
        };
        let at = f.size;
        let r = self.disk.write_all(&mut f, at, data);
        self.disk.close(f);
        r
    }

    fn full_scan(&mut self) {
        let (files, found) = (self.files, self.found);
        let start = syscall::uptime_ms();
        self.walk(&Path::ROOT, 0);
        println!(
            "securityd: disk scanned in {} ms: {} new or changed files, {} findings",
            syscall::uptime_ms() - start,
            self.files - files,
            self.found - found
        );
    }

    fn quick_scan(&mut self) {
        for d in ["Downloads", "Scaricati"] {
            if let Some(p) = Path::ROOT.join(d) {
                self.walk(&p, 1);
            }
        }
    }
}

static mut SCANNER: Option<Scanner> = None;

fn main() -> i32 {
    println!("securityd: ready, {} known malicious files on the list", foddi_scan::KNOWN.len());
    let disk = loop {
        match Mount::connect(VFS, "disk", DISK_BUF) {
            Ok(m) => break m,
            Err(_) => syscall::sleep_ms(10_000),
        }
    };
    // SAFETY: the only reference to SCANNER, taken once (single thread);
    // the scanner is too large for the stack.
    let slot = unsafe { &mut *core::ptr::addr_of_mut!(SCANNER) };
    let s = slot.insert(Scanner { disk, seen: [0; SEEN], next_seen: 0, files: 0, found: 0 });
    let mut next_full = syscall::uptime_ms() + FIRST_MS;
    let mut next_quick = syscall::uptime_ms() + QUICK_MS;
    loop {
        let now = syscall::uptime_ms();
        if now >= next_full {
            s.full_scan();
            next_full = syscall::uptime_ms() + FULL_MS;
            next_quick = syscall::uptime_ms() + QUICK_MS;
        } else if now >= next_quick {
            s.quick_scan();
            next_quick = syscall::uptime_ms() + QUICK_MS;
        }
        syscall::sleep_ms(TICK_MS);
    }
}
