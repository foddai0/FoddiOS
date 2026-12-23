//! HTTPS requests to registries: one request per connection, redirects
//! followed by the caller, the body read as it arrives.
//!
//! Hosts under `foddios.test` (a name that cannot exist on the internet)
//! are the boot tests' stand-in registry: they are asked through the QEMU
//! host's DNS and trusted with the test root of `tools/mktestkeys.sh`.

use alloc::string::String;
use alloc::vec::Vec;
use foddi_tls::http::Streaming;
use foddi_tls::tls::{Buffers, Client, Config, Transport};
use foddi_tls::x509;
use libfoddi::ipc::Handle;
use libfoddi::net::{Ipv4, Net};
use libfoddi::println;
use libfoddi::syscall::{self, EINVAL, EIO};

const NETD: Handle = 2;
const NET_BUF: u64 = 0x1100_0000;

static TEST_ROOT: &[u8] = include_bytes!("../../../../build/test-keys/root.der");

static mut NET: Option<Net> = None;
static mut TLS: Buffers = Buffers::new();
static mut STREAM: Streaming = Streaming::new();

fn net() -> Result<&'static mut Net, i64> {
    // SAFETY: network work is done by one thread at a time: the main
    // thread before the job worker starts, then only the worker; each
    // caller uses the reference for one call at a time.
    let slot = unsafe { &mut *core::ptr::addr_of_mut!(NET) };
    if slot.is_none() {
        *slot = Some(Net::connect(NETD, NET_BUF)?);
    }
    Ok(slot.as_mut().unwrap())
}

/// Publishes TCP port `outer` of this computer to `inner` of the NAT
/// machine `mac` (netd, ADR-0056).
pub fn publish(outer: u16, inner: u16, mac: [u8; 6]) -> Result<(), i64> {
    net()?.publish(outer, inner, mac)
}

/// Ends every port containersd published.
pub fn unpublish_all() {
    if let Ok(n) = net() {
        let _ = n.unpublish(0);
    }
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

/// A parsed `https://host[:port]/path` address.
#[derive(Clone, PartialEq, Eq)]
pub struct Url {
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl Url {
    pub fn parse(url: &str) -> Option<Url> {
        let rest = url.trim().strip_prefix("https://")?;
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        Url::new(authority, path)
    }

    /// `authority` is `host` or `host:port`.
    pub fn new(authority: &str, path: &str) -> Option<Url> {
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => (h, p.parse().ok()?),
            None => (authority, 443),
        };
        let host_ok = !host.is_empty()
            && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
        let path_ok = path.starts_with('/') && path.bytes().all(|b| b > b' ' && b < 0x7f);
        (host_ok && path_ok).then(|| Url { host: host.into(), port, path: path.into() })
    }

    /// The same host and port.
    pub fn same_origin(&self, other: &Url) -> bool {
        self.host.eq_ignore_ascii_case(&other.host) && self.port == other.port
    }
}

/// A response whose body has not been read yet.
pub struct Reply {
    pub status: u16,
    pub content_type: Option<String>,
    pub www_authenticate: Option<String>,
    pub location: Option<String>,
    tls: Client<'static, Tcp>,
}

impl Reply {
    /// Reads body bytes; 0 at the end.
    pub fn read(&mut self, out: &mut [u8]) -> Result<usize, i64> {
        // SAFETY: one thread and one reply at a time (see `get`).
        let stream = unsafe { &mut *core::ptr::addr_of_mut!(STREAM) };
        stream.read(&mut self.tls, out).map_err(|e| {
            println!("containersd: reading a reply failed: {e}");
            EIO
        })
    }

    /// The whole body, refusing more than `max` bytes.
    pub fn body(mut self, max: usize) -> Result<Vec<u8>, i64> {
        let mut out = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = self.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            if out.len() + n > max {
                println!("containersd: a reply is larger than {max} bytes");
                return Err(EIO);
            }
            out.extend_from_slice(&chunk[..n]);
        }
        self.tls.close();
        Ok(out)
    }

    /// Ends the reply without reading the rest.
    pub fn close(mut self) {
        self.tls.close();
    }
}

fn copy(s: Option<&str>) -> Option<String> {
    s.map(String::from)
}

/// The boot tests' stand-in hosts (ADR-0030).
pub fn is_test_host(host: &str) -> bool {
    host == "foddios.test" || host.ends_with(".foddios.test")
}

/// Sends one GET. Only one `Reply` may exist at a time: the previous one
/// must have been read or closed (they share the TLS buffers).
pub fn get(url: &Url, headers: &[(&str, &str)]) -> Result<Reply, i64> {
    let test = is_test_host(&url.host);
    let dns = test.then_some((Ipv4::new(10, 0, 2, 2), 5353));
    let ip = net()?.resolve(&url.host, dns)?;
    let socket = net()?.tcp_connect(ip, url.port)?;
    let cfg = Config {
        host: &url.host,
        now: (syscall::time_now_ms() / 1000) as i64,
        random: syscall::random,
        roots: if test { TEST_ROOT } else { x509::ROOTS },
        alpn: Some(b"http/1.1"),
        pin: None,
    };
    // SAFETY: one thread and one reply at a time: the caller has dropped
    // the previous reply, so nothing else borrows the TLS buffers or the
    // stream.
    let (bufs, stream) =
        unsafe { (&mut *core::ptr::addr_of_mut!(TLS), &mut *core::ptr::addr_of_mut!(STREAM)) };
    let mut tls = Client::connect(Tcp { socket }, bufs, &cfg).map_err(|e| {
        println!("containersd: cannot connect to {}: {e}", url.host);
        EIO
    })?;
    let mut all: Vec<(&str, &str)> = Vec::with_capacity(headers.len() + 1);
    all.push(("User-Agent", "FoddiOS-containersd"));
    all.extend_from_slice(headers);
    stream.begin(&mut tls, "GET", &url.host, &url.path, &all, &[]).map_err(|e| {
        println!("containersd: request to {} failed: {e}", url.host);
        EIO
    })?;
    Ok(Reply {
        status: stream.status,
        // Without parameters such as `; charset=utf-8`.
        content_type: stream
            .header("Content-Type")
            .map(|t| String::from(t.split(';').next().unwrap_or("").trim())),
        www_authenticate: copy(stream.header("WWW-Authenticate")),
        location: copy(stream.header("Location")),
        tls,
    })
}

/// Where a redirect points, as a full address.
pub fn redirect(from: &Url, location: &str) -> Result<Url, i64> {
    if location.starts_with("https://") {
        Url::parse(location).ok_or(EINVAL)
    } else if location.starts_with('/') {
        Ok(Url { host: from.host.clone(), port: from.port, path: location.into() })
    } else {
        // Plain HTTP and relative paths are refused.
        Err(EINVAL)
    }
}
