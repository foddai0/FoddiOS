//! The connection of an app that uses online accounts: HTTPS through netd
//! with TLS against the bundled roots, one request per connection.
//!
//! In the boot tests the requests go to the stand-ins of
//! `tools/nethelper.py`: names come from the test's DNS helper and only the
//! test root of `tools/mktestkeys.sh` is trusted.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use foddi_tls::http;
use foddi_tls::tls::{Buffers, Client, Config, Transport};
use foddi_tls::x509;
use libfoddi::ipc::Handle;
use libfoddi::net::{Ipv4, Net};
use libfoddi::syscall;

use crate::{Error, Response, Web, split};

/// Largest answer read.
const MAX_BODY: usize = 12 << 20;

static TEST_ROOT: &[u8] = include_bytes!("../../../build/test-keys/root.der");

pub struct Online {
    server: Handle,
    buffer: u64,
    net: Option<Net>,
    tls: Box<Buffers>,
    body: Vec<u8>,
    test: bool,
}

/// A TCP connection; closed when dropped.
pub struct Tcp<'a> {
    net: &'a mut Net,
    socket: u64,
}

impl Transport for Tcp<'_> {
    fn send(&mut self, data: &[u8]) -> Result<(), i64> {
        self.net.tcp_send(self.socket, data)
    }

    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, i64> {
        self.net.tcp_recv(self.socket, buf)
    }
}

impl Drop for Tcp<'_> {
    fn drop(&mut self) {
        self.net.tcp_close(self.socket);
    }
}

fn zeroed_buffers() -> Box<Buffers> {
    // Built in place: 82 KiB do not fit every stack.
    let layout = core::alloc::Layout::new::<Buffers>();
    // SAFETY: `Buffers` is byte arrays, valid when all zero, and the layout
    // is its own; a failed allocation is handled.
    unsafe {
        let p = alloc::alloc::alloc_zeroed(layout) as *mut Buffers;
        if p.is_null() {
            alloc::alloc::handle_alloc_error(layout);
        }
        Box::from_raw(p)
    }
}

impl Online {
    /// `server` is netd, `buffer` a free address for the memory shared
    /// with it.
    pub fn new(server: Handle, buffer: u64, test: bool) -> Online {
        Online { server, buffer, net: None, tls: zeroed_buffers(), body: Vec::new(), test }
    }

    /// The TLS settings for `host`.
    pub fn config<'a>(host: &'a str, test: bool, alpn: Option<&'a [u8]>) -> Config<'a> {
        Config {
            host,
            now: (syscall::time_now_ms() / 1000) as i64,
            random: |out| syscall::random(out),
            roots: if test { TEST_ROOT } else { x509::ROOTS },
            alpn,
            pin: None,
        }
    }

    /// A connection to `host`, and the buffers for TLS over it.
    pub fn connect(&mut self, host: &str, port: u16) -> Result<(Tcp<'_>, &mut Buffers), Error> {
        if self.net.is_none() {
            self.net = Some(Net::connect(self.server, self.buffer).map_err(|_| Error::Offline)?);
        }
        let net = self.net.as_mut().ok_or(Error::Offline)?;
        if !net.status().is_ok_and(|s| s.online()) {
            return Err(Error::Offline);
        }
        let dns = self.test.then_some((Ipv4::new(10, 0, 2, 2), 5353));
        let addrs = net.resolve_all(host, dns).map_err(|_| Error::NoServer)?;
        let (socket, _) = net.connect_any(&addrs, port).map_err(|_| Error::Connect)?;
        Ok((Tcp { net, socket }, &mut self.tls))
    }
}

impl Web for Online {
    fn send(
        &mut self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Response, Error> {
        let (host, port, path) = split(url).ok_or(Error::Protocol)?;
        let test = self.test;
        // Lent out, so the connection can borrow the rest.
        let mut out = core::mem::take(&mut self.body);
        out.resize(MAX_BODY, 0);
        let mut head = alloc::vec![0u8; 16 * 1024];
        let result = (|| {
            let (tcp, bufs) = self.connect(host, port)?;
            let cfg = Online::config(host, test, Some(b"http/1.1"));
            let mut tls = Client::connect(tcp, bufs, &cfg).map_err(|_| Error::Tls)?;
            let name =
                if port == 443 { String::from(host) } else { alloc::format!("{host}:{port}") };
            let r = http::request_with_head(
                &mut tls, method, &name, path, headers, body, &mut out, &mut head,
            );
            tls.close();
            r.map_err(|e| match e {
                foddi_tls::Error::Protocol => Error::Protocol,
                foddi_tls::Error::TooBig => Error::TooBig,
                _ => Error::Connect,
            })
        })();
        let answer = result.and_then(|(r, n)| {
            if r.truncated {
                return Err(Error::TooBig);
            }
            let field = |name: &str| http::header(&head[..n], name).map(String::from);
            Ok(Response {
                status: r.status,
                location: field("location"),
                etag: field("etag"),
                body: out[..r.body_len].to_vec(),
            })
        });
        self.body = out;
        answer
    }
}
