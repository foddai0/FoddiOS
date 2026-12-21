//! Official advisories (A4 step 4, ADR-0035), read once a day after the
//! home network was probed and matched against the makers of the devices
//! found and the products their banners name:
//!
//! - the CISA Known Exploited Vulnerabilities catalog (flaws attackers use
//!   now): matches are tagged warnings;
//! - the NVD CVE API 2.0, searched by keyword for each maker and product,
//!   one request every `nvd::GAP_MS` (NVD's public rate limit): the number
//!   of records and the most severe one; a critical one is a warning. When
//!   the device said the product's version, only the records that cover
//!   that version count.
//!
//! Both go into the security report that Claude reads, with the notice
//! NVD's terms of use ask for (`nvd::NOTICE`).
//!
//! The boot test reads stand-ins from `tools/nethelper.py`
//! (`https://foddios.test:8443/feeds/kev.json` and `/nvd/...`, trusted with
//! the test root) when the disk has the `claude-test-server` mark, as
//! claude-d does.

use core::fmt::Write;

use foddi_locale::time;
use foddi_scan::kev::{self, Entry, Splitter};
use foddi_scan::nvd::{self, Cve};
use foddi_tls::http::Streaming;
use foddi_tls::tls::{Buffers, Client, Config, Transport};
use foddi_tls::x509;
use libfoddi::fs::Mount;
use libfoddi::net::Ipv4;
use libfoddi::println;
use libfoddi::syscall::{self, EIO};

use crate::lan::Map;
use crate::{Out, net};

const EVERY_MS: u64 = 24 * 3600 * 1000;
const RETRY_MS: u64 = 3600 * 1000;
/// How soon to look again while the network was not probed yet.
const WAIT_MS: u64 = 30_000;
/// Watch terms and catalog matches kept.
const TERMS: usize = 32;
const MATCHES: usize = 12;
/// Keywords searched in NVD per day, at most.
const NVD_TERMS: usize = 8;
/// A record this severe (CVSS, tenths) is a warning.
const CRITICAL: u16 = 90;
const TEST_MARK: &str = "claude-test-server";
static TEST_ROOT: &[u8] = include_bytes!("../../../../build/test-keys/root.der");

#[derive(Clone, Copy)]
struct Server {
    host: &'static str,
    port: u16,
    dns: Option<(Ipv4, u16)>,
    roots: &'static [u8],
}

const CISA: Server = Server { host: kev::HOST, port: 443, dns: None, roots: x509::ROOTS };
const NVD: Server = Server { host: nvd::HOST, port: 443, dns: None, roots: x509::ROOTS };
const TEST: Server = Server {
    host: "foddios.test",
    port: 8443,
    dns: Some((Ipv4::new(10, 0, 2, 2), 5353)),
    roots: TEST_ROOT,
};

#[derive(Clone, Copy)]
struct Term {
    b: [u8; 32],
    len: usize,
    /// The version the device said, if it did.
    version: [u8; 16],
    version_len: usize,
    ip: u32,
}

impl Term {
    const EMPTY: Term = Term { b: [0; 32], len: 0, version: [0; 16], version_len: 0, ip: 0 };

    fn version(&self) -> &str {
        core::str::from_utf8(&self.version[..self.version_len]).unwrap_or("")
    }

    fn set_version(&mut self, v: &str) {
        if v.len() <= self.version.len() {
            self.version[..v.len()].copy_from_slice(v.as_bytes());
            self.version_len = v.len();
        }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.len]).unwrap_or("")
    }
}

#[derive(Clone, Copy)]
struct Match {
    entry: Entry,
    ip: u32,
    term: Term,
}

/// What NVD said about one keyword.
#[derive(Clone, Copy)]
struct Found {
    term: Term,
    total: u32,
    /// Records that cover the version, when it is known.
    covering: u32,
    worst: Option<Cve>,
}

pub struct Feeds {
    next_ms: u64,
    test: bool,
    /// When the catalog was last read (local hour, minute) and its size.
    last: Option<((u32, u32), u32)>,
    failed: bool,
    matches: [Option<Match>; MATCHES],
    count: usize,
    terms: [Term; TERMS],
    nterms: usize,
    /// The next keyword to search in NVD, and when.
    nvd_next: usize,
    nvd_next_ms: u64,
    found: [Option<Found>; NVD_TERMS],
    nvd_failed: bool,
}

static mut TLS: Buffers = Buffers::new();
static mut STREAM: Streaming = Streaming::new();
static mut CHUNK: [u8; 16 * 1024] = [0; 16 * 1024];
static mut SPLIT: Splitter = Splitter::new();

struct Tcp {
    socket: u64,
}

impl Transport for Tcp {
    fn send(&mut self, data: &[u8]) -> Result<(), i64> {
        net()?.tcp_send(self.socket, data)
    }

    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, i64> {
        net()?.tcp_recv(self.socket, buf)
    }
}

impl Drop for Tcp {
    fn drop(&mut self) {
        if let Ok(n) = net() {
            n.tcp_close(self.socket);
        }
    }
}

/// GETs `path` from `server` over HTTPS and hands the body to `sink`,
/// piece by piece.
fn download(server: &Server, path: &str, mut sink: impl FnMut(&[u8])) -> Result<(), i64> {
    let (socket, _) = net()?.connect_host(server.host, server.port, server.dns)?;
    let cfg = Config {
        host: server.host,
        now: (syscall::time_now_ms() / 1000) as i64,
        random: syscall::random,
        roots: server.roots,
        alpn: Some(b"http/1.1"),
        pin: None,
    };
    // SAFETY: one thread and one download at a time; these statics are
    // only used here.
    let (bufs, stream, chunk) = unsafe {
        (
            &mut *core::ptr::addr_of_mut!(TLS),
            &mut *core::ptr::addr_of_mut!(STREAM),
            &mut *core::ptr::addr_of_mut!(CHUNK),
        )
    };
    let mut tls = Client::connect(Tcp { socket }, bufs, &cfg).map_err(|e| {
        println!("securityd: advisories: TLS with {} failed: {e}", server.host);
        EIO
    })?;
    *stream = Streaming::start(
        &mut tls,
        "GET",
        server.host,
        path,
        &[("User-Agent", "FoddiOS-securityd"), ("Accept", "application/json")],
        &[],
    )
    .map_err(|_| EIO)?;
    if stream.status != 200 {
        println!("securityd: advisories: {} answered HTTP {}", server.host, stream.status);
        tls.close();
        return Err(EIO);
    }
    loop {
        let got = stream.read(&mut tls, chunk).map_err(|_| EIO)?;
        if got == 0 {
            break;
        }
        sink(&chunk[..got]);
    }
    tls.close();
    Ok(())
}

fn splitter() -> &'static mut Splitter {
    // SAFETY: one thread and one download at a time; SPLIT is only used
    // by the downloads here.
    let s = unsafe { &mut *core::ptr::addr_of_mut!(SPLIT) };
    *s = Splitter::new();
    s
}

impl Feeds {
    pub const fn new() -> Feeds {
        Feeds {
            next_ms: 0,
            test: false,
            last: None,
            failed: false,
            matches: [None; MATCHES],
            count: 0,
            terms: [Term::EMPTY; TERMS],
            nterms: 0,
            nvd_next: NVD_TERMS,
            nvd_next_ms: 0,
            found: [None; NVD_TERMS],
            nvd_failed: false,
        }
    }

    pub fn tick(&mut self, now: u64, disk: Option<&mut Mount>, map: &Map) {
        if !map.probed() && (self.nterms > 0 || self.last.is_some() || self.count > 0) {
            // The user turned discovery off: nothing more is looked up,
            // and what was found goes.
            const EMPTY: Feeds = Feeds::new();
            *self = EMPTY;
        }
        if self.nvd_next < self.nterms.min(NVD_TERMS) {
            if now >= self.nvd_next_ms {
                self.nvd_step();
                self.nvd_next_ms = syscall::uptime_ms() + nvd::GAP_MS;
            }
            return;
        }
        if now < self.next_ms {
            return;
        }
        if !map.probed() {
            self.next_ms = now + WAIT_MS;
            return;
        }
        self.nterms = 0;
        map.watch(|t, version, ip| {
            let mut known = self.terms[..self.nterms].iter_mut();
            if let Some(k) = known.find(|k| k.as_str().eq_ignore_ascii_case(t)) {
                // The first version said is the one looked up.
                if k.version_len == 0 && !version.is_empty() {
                    k.set_version(version);
                    k.ip = ip;
                }
            } else if t.len() >= 3 && t.len() <= 32 && self.nterms < TERMS {
                let k = &mut self.terms[self.nterms];
                k.b[..t.len()].copy_from_slice(t.as_bytes());
                k.len = t.len();
                k.version_len = 0;
                k.set_version(version);
                k.ip = ip;
                self.nterms += 1;
            }
        });
        if self.nterms == 0 {
            // Nothing on the network names a maker or product yet.
            self.next_ms = now + RETRY_MS;
            return;
        }
        self.test = disk.is_some_and(|d| d.open(TEST_MARK).map(|f| d.close(f)).is_ok());
        let server = if self.test { TEST } else { CISA };
        match self.read_kev(&server) {
            Ok(entries) => {
                let t = time::local(syscall::time_zone(), syscall::time_now_ms());
                self.last = Some(((t.hour, t.minute), entries));
                self.failed = false;
                self.next_ms = syscall::uptime_ms() + EVERY_MS;
                println!(
                    "securityd: advisories: CISA KEV catalog read, {entries} entries, {} about this network",
                    self.count
                );
            }
            Err(e) => {
                self.failed = true;
                self.next_ms = syscall::uptime_ms() + RETRY_MS;
                println!(
                    "securityd: advisories: cannot read the CISA KEV catalog from {}: error {e}",
                    server.host
                );
            }
        }
        // Then NVD, one keyword per `GAP_MS`, whatever the catalog did.
        self.found = [None; NVD_TERMS];
        self.nvd_failed = false;
        self.nvd_next = 0;
        self.nvd_next_ms = syscall::uptime_ms();
    }

    /// Reads the catalog and keeps the entries about the watch terms;
    /// returns how many entries it had.
    fn read_kev(&mut self, server: &Server) -> Result<u32, i64> {
        let split = splitter();
        let old = self.matches;
        let old_count = self.count;
        self.matches = [None; MATCHES];
        self.count = 0;
        let path = if self.test { "/feeds/kev.json" } else { kev::PATH };
        let terms = &self.terms[..self.nterms];
        let list: [&str; TERMS] = core::array::from_fn(|i| terms.get(i).map_or("", |t| t.as_str()));
        let (matches, count) = (&mut self.matches, &mut self.count);
        download(server, path, |piece| {
            split.push(piece, |raw| {
                let Some(entry) = Entry::parse(raw) else { return };
                let Some(w) = kev::matches(&entry, &list) else { return };
                let Some(term) = terms.iter().find(|t| t.as_str() == w).copied() else { return };
                if *count < MATCHES {
                    matches[*count] = Some(Match { entry, ip: term.ip, term });
                    *count += 1;
                }
            });
        })?;
        for m in self.matches.iter().flatten() {
            let new = !old[..old_count]
                .iter()
                .flatten()
                .any(|o| o.entry.cve.as_str() == m.entry.cve.as_str());
            if new {
                println!(
                    "securityd: warning: known exploited vulnerability {} ({} {}: {}) may affect {} [{}]{}",
                    m.entry.cve.as_str(),
                    m.entry.vendor.as_str(),
                    m.entry.product.as_str(),
                    m.entry.name.as_str(),
                    Ipv4(m.ip),
                    m.term.as_str(),
                    if m.entry.ransomware { ", used in ransomware campaigns" } else { "" }
                );
            }
        }
        Ok(split.entries)
    }

    /// Searches NVD for the next keyword.
    fn nvd_step(&mut self) {
        let i = self.nvd_next;
        self.nvd_next += 1;
        let term = self.terms[i];
        let mut q = [0u8; 160];
        let mut b = [0u8; 200];
        let version = term.version();
        let records = if version.is_empty() { nvd::PER_QUERY } else { nvd::PER_VERSION };
        let Some(query) = nvd::query(term.as_str(), records, &mut q) else { return };
        let (server, path) = if self.test {
            let mut n = 0;
            for part in ["/nvd", query] {
                b[n..n + part.len()].copy_from_slice(part.as_bytes());
                n += part.len();
            }
            (TEST, core::str::from_utf8(&b[..n]).unwrap_or(""))
        } else {
            (NVD, query)
        };
        let split = splitter();
        let mut head = [0u8; 256];
        let mut head_len = 0;
        let mut worst: Option<Cve> = None;
        let mut covering = 0;
        let got = download(&server, path, |piece| {
            let room = (head.len() - head_len).min(piece.len());
            head[head_len..head_len + room].copy_from_slice(&piece[..room]);
            head_len += room;
            split.push(piece, |raw| {
                if !version.is_empty() {
                    if !nvd::affects(raw, term.as_str(), version) {
                        return;
                    }
                    covering += 1;
                }
                let Some(c) = Cve::parse(raw) else { return };
                if worst.is_none_or(|w| c.score > w.score) {
                    worst = Some(c);
                }
            });
        });
        if let Err(e) = got {
            self.nvd_failed = true;
            println!("securityd: advisories: cannot search NVD for {}: error {e}", term.as_str());
            return;
        }
        let total = nvd::total(&head[..head_len]).unwrap_or(split.entries);
        self.found[i] = Some(Found { term, total, covering, worst });
        let ip = Ipv4(term.ip);
        if !version.is_empty() && total > 0 {
            let (name, level) =
                (term.as_str(), if covering > 0 { "warning" } else { "advisories" });
            println!(
                "securityd: {level}: NVD lists {total} vulnerabilities for {name}; by FoddiOS's own comparison, {covering} of those read cover version {version} ({ip})"
            );
            return;
        }
        match worst {
            Some(w) if w.score >= CRITICAL => println!(
                "securityd: warning: NVD lists {total} vulnerabilities for {} ({ip}), the most severe {} {} {}.{}",
                term.as_str(),
                w.id.as_str(),
                w.severity.as_str(),
                w.score / 10,
                w.score % 10
            ),
            _ => println!(
                "securityd: advisories: NVD lists {total} vulnerabilities for {} ({ip})",
                term.as_str()
            ),
        }
    }

    /// The number of catalog matches, and of devices with a critical NVD
    /// record.
    pub fn counts(&self) -> (u16, u16) {
        let critical = self
            .found
            .iter()
            .flatten()
            .filter(|f| f.worst.is_some_and(|w| w.score >= CRITICAL))
            .count();
        (self.count as u16, critical as u16)
    }

    /// The advisories part of the security report.
    pub fn write(&self, out: &mut Out) {
        match self.last {
            None if self.failed => {
                let _ = writeln!(out, "advisories: the CISA KEV catalog could not be read yet");
            }
            None => {
                let _ = writeln!(
                    out,
                    "advisories: the CISA KEV catalog is read after the home network is probed"
                );
            }
            Some(((h, m), n)) => {
                let _ = writeln!(
                    out,
                    "advisories: CISA Known Exploited Vulnerabilities catalog read at {h:02}:{m:02}, {n} entries, {} about this network",
                    self.count
                );
            }
        }
        for m in self.matches.iter().flatten() {
            let _ = writeln!(
                out,
                "known exploited: {} {} {} \"{}\" added {}, may affect {} (matched {}){}",
                m.entry.cve.as_str(),
                m.entry.vendor.as_str(),
                m.entry.product.as_str(),
                m.entry.name.as_str(),
                m.entry.added.as_str(),
                Ipv4(m.ip),
                m.term.as_str(),
                if m.entry.ransomware { ", used in ransomware campaigns" } else { "" }
            );
        }
        let mut any = false;
        for f in self.found.iter().flatten() {
            any = true;
            let _ = write!(
                out,
                "NVD: {} vulnerabilities for {} ({})",
                f.total,
                f.term.as_str(),
                Ipv4(f.term.ip)
            );
            if f.term.version_len > 0 {
                let _ = write!(
                    out,
                    "; by FoddiOS's own comparison, {} of those read cover version {}, which it says it runs (its maker may have fixed them without changing the number)",
                    f.covering,
                    f.term.version()
                );
            }
            let _ = match f.worst {
                Some(w) => writeln!(
                    out,
                    ", most severe {} {} {}.{}: {}",
                    w.id.as_str(),
                    w.severity.as_str(),
                    w.score / 10,
                    w.score % 10,
                    w.description.as_str()
                ),
                None => writeln!(out),
            };
        }
        if any || self.nvd_failed {
            if self.nvd_failed {
                let _ = writeln!(out, "NVD: some searches failed and are tried again tomorrow");
            }
            let _ = writeln!(out, "{}", nvd::NOTICE);
        }
    }
}
