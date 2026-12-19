//! HTTPS GET requests to the weather service: DNS through netd, a TCP
//! connection, TLS 1.3 against the bundled roots, an HTTP/1.1 GET and
//! gzip-compressed bodies.
//!
//! In the boot test (`/disk/weather-test-server` exists) the requests go
//! to the stand-in service of `tools/nethelper.py` instead: host
//! `foddios.test`, port 8443, found with the test's DNS helper and trusted
//! only with the test root made by `tools/mktestkeys.sh`.

use alloc::vec;
use alloc::vec::Vec;
use foddi_tls::http::{self, Stream};
use foddi_tls::tls::{Buffers, Client, Config, Transport};
use foddi_tls::{Error, x509};
use libfoddi::ipc::Handle;
use libfoddi::net::{Ipv4, Net};
use libfoddi::syscall;

const NETD: Handle = 1;
/// Where the buffer shared with netd is mapped.
const NET_BUF: u64 = 0x1000_0000;
/// Largest body read (compressed); the map's answers are the biggest.
const MAX_BODY: usize = 2 << 20;
/// Largest body after gzip decompression.
const MAX_UNPACKED: usize = 8 << 20;

static TEST_ROOT: &[u8] = include_bytes!("../../../build/test-keys/root.der");

static mut NET: Option<Net> = None;
static mut TLS: Buffers = Buffers::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchError {
    /// netd has no network card or no connection.
    NoNetwork,
    /// The name could not be resolved.
    NotFound,
    /// TCP failed (connection refused, timeout...).
    Connect(i64),
    /// The TLS handshake or a record failed.
    Tls,
    /// Not valid HTTP, a broken compression, or a status other than 200.
    Protocol(u16),
}

/// Where requests go.
#[derive(Clone, Copy)]
pub struct Server {
    pub forecast_host: &'static str,
    pub geocoding_host: &'static str,
    pub port: u16,
    test: bool,
}

impl Server {
    pub const REAL: Server = Server {
        forecast_host: "api.open-meteo.com",
        geocoding_host: "geocoding-api.open-meteo.com",
        port: 443,
        test: false,
    };
    pub const TEST: Server = Server {
        forecast_host: "foddios.test",
        geocoding_host: "foddios.test",
        port: 8443,
        test: true,
    };
}

fn net() -> Result<&'static mut Net, FetchError> {
    // SAFETY: one thread; NET is only touched here, and each caller uses
    // the reference only for the duration of one call.
    let slot = unsafe { &mut *core::ptr::addr_of_mut!(NET) };
    if slot.is_none() {
        *slot = Some(Net::connect(NETD, NET_BUF).map_err(|_| FetchError::NoNetwork)?);
    }
    Ok(slot.as_mut().unwrap())
}

struct Tcp {
    socket: u64,
}

impl Transport for Tcp {
    fn send(&mut self, data: &[u8]) -> Result<(), i64> {
        net().map_err(|_| syscall::ENODEV)?.tcp_send(self.socket, data)
    }

    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, i64> {
        net().map_err(|_| syscall::ENODEV)?.tcp_recv(self.socket, buf)
    }
}

impl Stream for Tcp {
    fn write_all(&mut self, data: &[u8]) -> Result<(), Error> {
        self.send(data).map_err(Error::Io)
    }

    fn read(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        self.recv(out).map_err(Error::Io)
    }
}

impl Drop for Tcp {
    fn drop(&mut self) {
        if let Ok(n) = net() {
            n.tcp_close(self.socket);
        }
    }
}

fn random(out: &mut [u8]) {
    syscall::random(out);
}

/// GETs `path` (with its query) from `host` and returns the body.
pub fn get(server: &Server, host: &str, path: &str) -> Result<Vec<u8>, FetchError> {
    let n = net()?;
    if !n.status().is_ok_and(|s| s.online()) {
        return Err(FetchError::NoNetwork);
    }
    let dns = server.test.then_some((Ipv4::new(10, 0, 2, 2), 5353));
    let addrs = n.resolve_all(host, dns).map_err(|_| FetchError::NotFound)?;
    let (socket, _) = n.connect_any(&addrs, server.port).map_err(FetchError::Connect)?;
    let tcp = Tcp { socket };
    let roots = if server.test { TEST_ROOT } else { x509::ROOTS };
    let cfg = Config {
        host,
        now: (syscall::time_now_ms() / 1000) as i64,
        random,
        roots,
        alpn: Some(b"http/1.1"),
        pin: None,
    };
    let mut body = vec![0u8; MAX_BODY];
    let mut head = vec![0u8; 8 * 1024];
    let mut host_port = alloc::string::String::from(host);
    if server.port != 443 {
        use core::fmt::Write;
        let _ = write!(host_port, ":{}", server.port);
    }
    let headers = [
        ("Accept", "application/json"),
        ("Accept-Encoding", "gzip"),
        ("User-Agent", concat!("FoddiOS-Weather/", env!("CARGO_PKG_VERSION"))),
    ];
    // SAFETY: one thread, and one connection at a time: the client holding
    // this borrow is dropped before this function returns.
    let bufs = unsafe { &mut *core::ptr::addr_of_mut!(TLS) };
    let mut tls = Client::connect(tcp, bufs, &cfg).map_err(|_| FetchError::Tls)?;
    let result = http::request_with_head(
        &mut tls,
        "GET",
        &host_port,
        path,
        &headers,
        &[],
        &mut body,
        &mut head,
    );
    tls.close();
    let (resp, head_len) = result.map_err(|e| match e {
        Error::Protocol => FetchError::Protocol(0),
        _ => FetchError::Tls,
    })?;
    if resp.status != 200 {
        return Err(FetchError::Protocol(resp.status));
    }
    let head = &head[..head_len];
    body.truncate(resp.body_len);
    let packed = http::header(head, "content-encoding")
        .is_some_and(|e| e.trim().eq_ignore_ascii_case("gzip"));
    if packed {
        let mut unpacked = Vec::new();
        foddi_image::inflate::gzip_into(&body, &mut unpacked, MAX_UNPACKED)
            .map_err(|_| FetchError::Protocol(resp.status))?;
        return Ok(unpacked);
    }
    if resp.truncated {
        return Err(FetchError::Protocol(resp.status));
    }
    Ok(body)
}
