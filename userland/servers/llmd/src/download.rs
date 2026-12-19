//! Model downloads (ADR-0055, A13 step 3): a model file is fetched over
//! HTTPS into `FoddiOS/models/<name>.part`, following redirects (Hugging
//! Face sends file downloads to its storage hosts), and becomes
//! `<name>` only once its size and SHA-256 match what the catalog says.
//! A download that stops (cancelled, network lost, restart) continues
//! from the bytes already on the disk with an HTTP range request; those
//! bytes are hashed again first.
//!
//! Hosts ending in `.test` (a name that cannot exist on the internet) are
//! the boot tests' stand-in server: they are asked through the QEMU
//! host's DNS and trusted with the test root of `tools/mktestkeys.sh`.

use alloc::string::String;
use core::fmt::Write;
use foddi_crypto::hash::{Hash, Sha256};
use foddi_tls::http::Streaming;
use foddi_tls::tls::{Buffers, Client, Config, Transport};
use foddi_tls::x509;
use libfoddi::fs::{FileInfo, Mount};
use libfoddi::ipc::Handle;
use libfoddi::net::{Ipv4, Net};
use libfoddi::println;
use libfoddi::syscall::{self, EINVAL, EIO, ENOENT};

const NETD: Handle = 2;
const NET_BUF: u64 = 0x1100_0000;
const MAX_REDIRECTS: usize = 5;

static TEST_ROOT: &[u8] = include_bytes!("../../../../build/test-keys/root.der");

static mut NET: Option<Net> = None;
static mut TLS: Buffers = Buffers::new();
static mut STREAM: Streaming = Streaming::new();
static mut CHUNK: [u8; 32 * 1024] = [0; 32 * 1024];

fn net() -> Result<&'static mut Net, i64> {
    // SAFETY: llmd has one thread, and each caller uses the reference for
    // one call at a time.
    let slot = unsafe { &mut *core::ptr::addr_of_mut!(NET) };
    if slot.is_none() {
        *slot = Some(Net::connect(NETD, NET_BUF)?);
    }
    Ok(slot.as_mut().unwrap())
}

pub struct Tcp {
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

/// How a download ended, or that it is still going.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    Running,
    /// Saved and verified.
    Done,
    /// The file's size or SHA-256 differ from the catalog's: deleted.
    Refused,
    /// Network or disk trouble; the bytes so far are kept for a resume.
    Failed(i64),
}

impl Outcome {
    pub fn code(self) -> (u64, u64) {
        match self {
            Outcome::Running => (0, 0),
            Outcome::Done => (1, 0),
            Outcome::Refused => (2, 0),
            Outcome::Failed(e) => (3, e as u64),
        }
    }
}

/// A parsed `https://host[:port]/path` address.
struct Url {
    host: String,
    port: u16,
    path: String,
}

fn parse_url(url: &str) -> Option<Url> {
    let rest = url.trim().strip_prefix("https://")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().ok()?),
        None => (authority, 443),
    };
    let host_ok = !host.is_empty()
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    let path_ok = path.bytes().all(|b| b > b' ' && b < 0x7f);
    (host_ok && path_ok).then(|| Url { host: host.into(), port, path: path.into() })
}

fn is_test_host(host: &str) -> bool {
    host.ends_with(".test")
}

/// A download in progress.
pub struct Download {
    pub name: String,
    pub size: u64,
    sha256: [u8; 32],
    pub received: u64,
    hash: Sha256,
    /// The `.part` file (taken when the download ends).
    part: Option<FileInfo>,
    tls: Option<Client<'static, Tcp>>,
}

fn part_path(name: &str) -> String {
    alloc::format!("{}/{name}.part", crate::MODELS_DIR)
}

fn hex32(s: &str) -> Option<[u8; 32]> {
    let s = s.trim();
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

/// Opens a connection to `url` and sends a GET from byte `from`, following
/// redirects; the response's body is then read through `STREAM`.
fn open(url: &str, from: u64) -> Result<(Client<'static, Tcp>, u16), i64> {
    let mut url = String::from(url);
    for _ in 0..=MAX_REDIRECTS {
        let u = parse_url(&url).ok_or(EINVAL)?;
        let test = is_test_host(&u.host);
        let dns = test.then_some((Ipv4::new(10, 0, 2, 2), 5353));
        let ip = net()?.resolve(&u.host, dns)?;
        let socket = net()?.tcp_connect(ip, u.port)?;
        let cfg = Config {
            host: &u.host,
            now: (syscall::time_now_ms() / 1000) as i64,
            random: syscall::random,
            roots: if test { TEST_ROOT } else { x509::ROOTS },
            alpn: Some(b"http/1.1"),
            pin: None,
        };
        // SAFETY: llmd has one thread and one download at a time; the
        // previous connection (if any) was dropped before this one starts,
        // so nothing else borrows the TLS buffers or the stream.
        let (bufs, stream) =
            unsafe { (&mut *core::ptr::addr_of_mut!(TLS), &mut *core::ptr::addr_of_mut!(STREAM)) };
        let mut tls = Client::connect(Tcp { socket }, bufs, &cfg).map_err(|e| {
            println!("llmd: cannot connect to {}: {e}", u.host);
            EIO
        })?;
        let mut range = String::new();
        let _ = write!(range, "bytes={from}-");
        let headers: [(&str, &str); 2] = [("User-Agent", "FoddiOS-llmd"), ("Range", &range)];
        let n = if from > 0 { 2 } else { 1 };
        *stream = Streaming::start(&mut tls, "GET", &u.host, &u.path, &headers[..n], &[]).map_err(
            |e| {
                println!("llmd: request to {} failed: {e}", u.host);
                EIO
            },
        )?;
        let status = stream.status;
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let Some(loc) = stream.header("Location") else { return Err(EIO) };
            let next = if loc.starts_with("https://") {
                String::from(loc)
            } else if loc.starts_with('/') {
                alloc::format!("https://{}:{}{loc}", u.host, u.port)
            } else {
                return Err(EIO);
            };
            tls.close();
            drop(tls);
            url = next;
            continue;
        }
        return Ok((tls, status));
    }
    Err(EIO)
}

impl Download {
    /// Starts (or resumes) the download of `name` from `url`.
    pub fn start(
        disk: &mut Mount,
        url: &str,
        sha256: &str,
        size: u64,
        name: &str,
    ) -> Result<Download, i64> {
        let sha256 = hex32(sha256).ok_or(EINVAL)?;
        parse_url(url).ok_or(EINVAL)?;
        let path = part_path(name);
        let _ = disk.create(crate::MODELS_DIR, true);
        let part = match disk.open(&path) {
            Ok(f) => f,
            Err(ENOENT) => disk.create(&path, false)?,
            Err(e) => return Err(e),
        };
        let mut d = Download {
            name: name.into(),
            size,
            sha256,
            received: 0,
            hash: Sha256::new(),
            part: None,
            tls: None,
        };
        let mut part = part;
        // Hash what an earlier attempt left.
        let have = part.size.min(size);
        // SAFETY: one thread; CHUNK is used by one call at a time.
        let chunk = unsafe { &mut *core::ptr::addr_of_mut!(CHUNK) };
        while d.received < have {
            let want = ((have - d.received) as usize).min(chunk.len());
            let n = disk.read(&part, d.received, &mut chunk[..want])?;
            if n == 0 {
                break;
            }
            d.hash.update(&chunk[..n]);
            d.received += n as u64;
        }
        if part.size > d.received {
            disk.truncate(&mut part, d.received)?;
        }
        d.part = Some(part);
        if d.received < size {
            let (tls, status) = match open(url, d.received) {
                Ok(r) => r,
                Err(e) => {
                    d.close_part(disk);
                    return Err(e);
                }
            };
            let ok = if d.received > 0 { status == 206 } else { status == 200 };
            if !ok {
                println!("llmd: {name}: the server answered HTTP {status}");
                drop(tls);
                d.close_part(disk);
                return Err(if status == 404 { ENOENT } else { EIO });
            }
            d.tls = Some(tls);
            if d.received > 0 {
                println!("llmd: resuming {name} at {} of {size} bytes", d.received);
            } else {
                println!("llmd: downloading {name} ({size} bytes)");
            }
        }
        Ok(d)
    }

    /// Downloads for up to `ms` milliseconds.
    pub fn step(&mut self, disk: &mut Mount, ms: u64) -> Outcome {
        let start = syscall::uptime_ms();
        // SAFETY: one thread and one download; see `open`.
        let (stream, chunk) = unsafe {
            (&mut *core::ptr::addr_of_mut!(STREAM), &mut *core::ptr::addr_of_mut!(CHUNK))
        };
        while self.received < self.size && syscall::uptime_ms() - start < ms {
            let Some(tls) = self.tls.as_mut() else { return Outcome::Failed(EIO) };
            let want = ((self.size - self.received) as usize).min(chunk.len());
            let n = match stream.read(tls, &mut chunk[..want]) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    println!("llmd: download of {} failed: {e}", self.name);
                    self.tls = None;
                    return Outcome::Failed(EIO);
                }
            };
            self.hash.update(&chunk[..n]);
            let Some(part) = self.part.as_mut() else { return Outcome::Failed(EIO) };
            if let Err(e) = disk.write_all(part, self.received, &chunk[..n]) {
                self.tls = None;
                return Outcome::Failed(e);
            }
            self.received += n as u64;
        }
        if self.received < self.size {
            if self.tls.is_some() && syscall::uptime_ms() - start >= ms {
                return Outcome::Running;
            }
            // The server closed early.
            println!("llmd: {} ended at {} of {} bytes", self.name, self.received, self.size);
            self.tls = None;
            return Outcome::Failed(EIO);
        }
        if let Some(mut t) = self.tls.take() {
            t.close();
        }
        let mut digest = [0u8; 32];
        core::mem::replace(&mut self.hash, Sha256::new()).finish(&mut digest);
        let path = part_path(&self.name);
        let written = self.part.as_ref().map_or(0, |p| p.size);
        if let Some(p) = self.part.take() {
            disk.close(p);
        }
        if digest != self.sha256 || written != self.size {
            println!(
                "llmd: {} refused: SHA-256 differs from the catalog's, file deleted",
                self.name
            );
            let _ = disk.remove(&path);
            return Outcome::Refused;
        }
        let dest = alloc::format!("{}/{}", crate::MODELS_DIR, self.name);
        let _ = disk.remove(&dest);
        if let Err(e) = disk.rename(&path, &dest) {
            return Outcome::Failed(e);
        }
        println!("llmd: {} saved and verified ({} bytes, SHA-256 ok)", self.name, self.size);
        Outcome::Done
    }

    fn close_part(&mut self, disk: &mut Mount) {
        if let Some(p) = self.part.take() {
            disk.close(p);
        }
    }

    /// Stops; the bytes so far stay for a later resume.
    pub fn cancel(mut self, disk: &mut Mount) {
        if let Some(mut t) = self.tls.take() {
            t.close();
        }
        if let Some(p) = self.part.take() {
            disk.close(p);
        }
    }
}
