//! HTTPS for the network destinations (WebDAV, S3): one TLS connection per
//! request through netd, the system's trusted roots (the test root in the
//! boot tests).

use alloc::string::String;
use alloc::vec::Vec;
use foddi_backup::Error;
use foddi_backup::http::{Http, Response};
use foddi_tls::http::request;
use foddi_tls::tls::{Buffers, Client, Config, Transport};
use foddi_tls::x509;
use libfoddi::ipc::Handle;
use libfoddi::net::{Ipv4, Net};
use libfoddi::syscall;

const NET_BUF: u64 = 0x1200_0000;
/// The largest response: a whole pack (8 MiB) and its head.
const MAX_RESPONSE: usize = 9 << 20;

static TEST_ROOT: &[u8] = include_bytes!("../../../../build/test-keys/root.der");

static mut NET: Option<Net> = None;
static mut TLS: Buffers = Buffers::new();
/// One response buffer for every destination (requests run one at a time).
static mut RESPONSE: Vec<u8> = Vec::new();

/// Set once at start: netd's handle, and whether this is a boot test
/// (test DNS server and test root).
static mut NETD: Option<(Handle, bool)> = None;

pub fn init(netd: Handle, test: bool) {
    // SAFETY: one thread; called once before any request.
    unsafe { NETD = Some((netd, test)) };
}

fn net() -> Result<&'static mut Net, i64> {
    // SAFETY: one thread; NET and NETD are only touched here and in init,
    // and each caller uses the reference for one call at a time.
    let slot = unsafe { &mut *core::ptr::addr_of_mut!(NET) };
    if slot.is_none() {
        let (netd, _) = unsafe { NETD }.ok_or(syscall::ENOSYS)?;
        *slot = Some(Net::connect(netd, NET_BUF)?);
    }
    Ok(slot.as_mut().unwrap())
}

fn test_mode() -> bool {
    // SAFETY: as in `net`.
    unsafe { NETD }.is_some_and(|(_, t)| t)
}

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

/// An HTTPS server: `host` or `host:port`.
pub struct Https {
    /// As the Host header carries it.
    authority: String,
    host: String,
    port: u16,
}

impl Https {
    pub fn new(origin_or_authority: &str) -> Result<Https, Error> {
        let a = origin_or_authority.strip_prefix("https://").unwrap_or(origin_or_authority);
        let (host, port) = match a.rsplit_once(':') {
            Some((h, p)) => (h, p.parse().map_err(|_| Error::Unsupported("bad port"))?),
            None => (a, 443),
        };
        if host.is_empty() {
            return Err(Error::Unsupported("the address has no host"));
        }
        Ok(Https { authority: String::from(a), host: String::from(host), port })
    }
}

fn io(what: &str, e: impl core::fmt::Display) -> Error {
    Error::Io(alloc::format!("{what}: {e}"))
}

impl Http for Https {
    fn request(
        &mut self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Response, Error> {
        let test = test_mode();
        let dns = test.then_some((Ipv4::new(10, 0, 2, 2), 5353));
        let n = net().map_err(|e| io("no network", e))?;
        let ip = n.resolve(&self.host, dns).map_err(|e| io("cannot find the server", e))?;
        let socket = n.tcp_connect(ip, self.port).map_err(|e| io("cannot connect", e))?;
        let cfg = Config {
            host: &self.host,
            now: (syscall::time_now_ms() / 1000) as i64,
            random: syscall::random,
            roots: if test { TEST_ROOT } else { x509::ROOTS },
            alpn: Some(b"http/1.1"),
            pin: None,
        };
        // SAFETY: one thread and one connection at a time.
        let (bufs, buf) = unsafe {
            (&mut *core::ptr::addr_of_mut!(TLS), &mut *core::ptr::addr_of_mut!(RESPONSE))
        };
        let mut tls = Client::connect(Tcp { socket }, bufs, &cfg)
            .map_err(|e| io("secure connection failed", e))?;
        if buf.len() < MAX_RESPONSE {
            buf.resize(MAX_RESPONSE, 0);
        }
        let r = request(&mut tls, method, &self.authority, path, headers, body, buf)
            .map_err(|e| io("request failed", e))?;
        tls.close();
        if r.truncated {
            return Err(Error::Io(String::from("the answer is too large")));
        }
        Ok(Response { status: r.status, body: buf[..r.body_len].to_vec() })
    }
}

/// A TCP connection for an SMB destination (port 445 unless the address
/// names another). Closed when dropped.
pub struct SmbLink {
    tcp: Tcp,
}

impl SmbLink {
    pub fn connect(host: &str, port: u16) -> Result<SmbLink, Error> {
        let dns = test_mode().then_some((Ipv4::new(10, 0, 2, 2), 5353));
        let n = net().map_err(|e| io("no network", e))?;
        let ip = match Ipv4::parse(host) {
            Some(ip) => ip,
            None => n.resolve(host, dns).map_err(|e| io("cannot find the server", e))?,
        };
        let socket = n.tcp_connect(ip, port).map_err(|e| io("cannot connect", e))?;
        Ok(SmbLink { tcp: Tcp { socket } })
    }
}

impl foddi_backup::smb::Link for SmbLink {
    fn send(&mut self, data: &[u8]) -> Result<(), Error> {
        self.tcp.send(data).map_err(|e| io("SMB connection", e))
    }

    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        match self.tcp.recv(buf) {
            Ok(0) => Err(Error::Io(String::from("SMB: the server closed the connection"))),
            Ok(n) => Ok(n),
            Err(e) => Err(io("SMB connection", e)),
        }
    }
}
