//! Official advisories (A4 step 4, ADR-0035): the CISA Known Exploited
//! Vulnerabilities catalog, read once a day after the home network was
//! probed and matched against the makers of the devices found and the
//! products their banners name. Matches are tagged warnings (so they reach
//! the journal) and part of the security report that Claude reads.
//!
//! The boot test reads a stand-in catalog from `tools/nethelper.py`
//! (`https://foddios.test:8443/feeds/kev.json`, trusted with the test root)
//! when the disk has the `claude-test-server` mark, as claude-d does.

use core::fmt::Write;

use foddi_locale::time;
use foddi_scan::kev::{self, Entry, Splitter};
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
/// Watch terms and matches kept.
const TERMS: usize = 32;
const MATCHES: usize = 12;
const TEST_MARK: &str = "claude-test-server";
static TEST_ROOT: &[u8] = include_bytes!("../../../../build/test-keys/root.der");

struct Source {
    host: &'static str,
    port: u16,
    path: &'static str,
    dns: Option<(Ipv4, u16)>,
    roots: &'static [u8],
}

const REAL: Source =
    Source { host: kev::HOST, port: 443, path: kev::PATH, dns: None, roots: x509::ROOTS };
const TEST: Source = Source {
    host: "foddios.test",
    port: 8443,
    path: "/feeds/kev.json",
    dns: Some((Ipv4::new(10, 0, 2, 2), 5353)),
    roots: TEST_ROOT,
};

#[derive(Clone, Copy)]
struct Term {
    b: [u8; 32],
    len: usize,
    ip: u32,
}

impl Term {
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

pub struct Feeds {
    next_ms: u64,
    /// When the catalog was last read (local hour, minute) and its size.
    last: Option<((u32, u32), u32)>,
    failed: bool,
    matches: [Option<Match>; MATCHES],
    count: usize,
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

impl Feeds {
    pub const fn new() -> Feeds {
        Feeds { next_ms: 0, last: None, failed: false, matches: [None; MATCHES], count: 0 }
    }

    pub fn tick(&mut self, now: u64, disk: Option<&mut Mount>, map: &Map) {
        if now < self.next_ms {
            return;
        }
        if !map.probed() {
            self.next_ms = now + WAIT_MS;
            return;
        }
        let mut terms = [Term { b: [0; 32], len: 0, ip: 0 }; TERMS];
        let mut n = 0;
        map.watch(|t, ip| {
            let known = terms[..n].iter().any(|k| k.as_str().eq_ignore_ascii_case(t));
            if t.len() >= 3 && t.len() <= 32 && n < TERMS && !known {
                terms[n].b[..t.len()].copy_from_slice(t.as_bytes());
                terms[n].len = t.len();
                terms[n].ip = ip;
                n += 1;
            }
        });
        if n == 0 {
            // Nothing on the network names a maker or product yet.
            self.next_ms = now + RETRY_MS;
            return;
        }
        let test = disk.is_some_and(|d| d.open(TEST_MARK).map(|f| d.close(f)).is_ok());
        let src = if test { &TEST } else { &REAL };
        match self.read(src, &terms[..n]) {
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
                    src.host
                );
            }
        }
    }

    /// Reads the catalog and keeps the entries about `terms`; returns how
    /// many entries it had.
    fn read(&mut self, src: &Source, terms: &[Term]) -> Result<u32, i64> {
        let (socket, _) = net()?.connect_host(src.host, src.port, src.dns)?;
        let cfg = Config {
            host: src.host,
            now: (syscall::time_now_ms() / 1000) as i64,
            random: syscall::random,
            roots: src.roots,
            alpn: Some(b"http/1.1"),
        };
        // SAFETY: one thread and one download at a time; these statics are
        // only used here.
        let (bufs, stream, chunk, split) = unsafe {
            (
                &mut *core::ptr::addr_of_mut!(TLS),
                &mut *core::ptr::addr_of_mut!(STREAM),
                &mut *core::ptr::addr_of_mut!(CHUNK),
                &mut *core::ptr::addr_of_mut!(SPLIT),
            )
        };
        let mut tls = Client::connect(Tcp { socket }, bufs, &cfg).map_err(|e| {
            println!("securityd: advisories: TLS with {} failed: {e}", src.host);
            EIO
        })?;
        *stream = Streaming::start(
            &mut tls,
            "GET",
            src.host,
            src.path,
            &[("User-Agent", "FoddiOS-securityd"), ("Accept", "application/json")],
            &[],
        )
        .map_err(|_| EIO)?;
        if stream.status != 200 {
            println!("securityd: advisories: {} answered HTTP {}", src.host, stream.status);
            tls.close();
            return Err(EIO);
        }
        *split = Splitter::new();
        let old = self.matches;
        let old_count = self.count;
        self.matches = [None; MATCHES];
        self.count = 0;
        loop {
            let got = stream.read(&mut tls, chunk).map_err(|_| EIO)?;
            if got == 0 {
                break;
            }
            split.push(&chunk[..got], |raw| {
                let Some(entry) = Entry::parse(raw) else { return };
                let list: [&str; TERMS] =
                    core::array::from_fn(|i| terms.get(i).map_or("", |t| t.as_str()));
                let Some(w) = kev::matches(&entry, &list) else { return };
                let Some(term) = terms.iter().find(|t| t.as_str() == w).copied() else { return };
                if self.count < MATCHES {
                    self.matches[self.count] = Some(Match { entry, ip: term.ip, term });
                    self.count += 1;
                }
            });
        }
        tls.close();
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
                "known exploited: {} {} {} \"{}\" added {}, may affect {} (matched '{}'){}",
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
    }
}
