//! Network check: waits for DHCP, pings the gateway, resolves names with
//! DNS, fetches a page over TCP and over HTTPS (TLS 1.3).
//!
//! Capabilities: 0 = netd endpoint. Start argument 0 = 1 runs the local
//! checks against helper servers on the QEMU host (`tools/nethelper.py`):
//! DNS on 10.0.2.2:5353, HTTP on 10.0.2.2:8080 and HTTPS on 8443 (ECDSA
//! certificate), 8444 (RSA) and 8446 (AES-128-GCM and P-256 only), 8447 and 8448 (TLS 1.2 only), 8449 and 8450 (AES-256-GCM), trusting the test root of
//! `tools/tls-test`. Without it, the check tries the real internet
//! (example.com) and only reports what happens.

#![no_std]
#![no_main]

use foddi_tls::http;
use foddi_tls::tls::{Buffers, Client, Config, Transport};
use foddi_tls::x509;
use libfoddi::ipc::Handle;
use libfoddi::net::{Ipv4, Net};
use libfoddi::println;
use libfoddi::syscall::{self, sleep_ms};

libfoddi::entry!(main);

const NETD: Handle = 0;
const HOST: Ipv4 = Ipv4::new(10, 0, 2, 2);

/// Fetches `path` from `ip:port` over HTTP/1.0 and prints the status line
/// and up to three lines of the body.
fn http_get(net: &mut Net, ip: Ipv4, port: u16, host: &str, label: &str) -> Result<(), i64> {
    let sock = net.tcp_connect(ip, port)?;
    println!("net-check: {label}: connected to {ip}:{port}");
    let mut request = [0u8; 128];
    let mut n = 0;
    for part in ["GET / HTTP/1.0\r\nHost: ", host, "\r\nUser-Agent: FoddiOS\r\n\r\n"] {
        request[n..n + part.len()].copy_from_slice(part.as_bytes());
        n += part.len();
    }
    net.tcp_send(sock, &request[..n])?;
    let mut page = [0u8; 4096];
    let mut len = 0;
    loop {
        let got = net.tcp_recv(sock, &mut page[len..])?;
        if got == 0 || len + got == page.len() {
            len += got;
            break;
        }
        len += got;
    }
    net.tcp_close(sock);
    let text = core::str::from_utf8(&page[..len]).unwrap_or("");
    let mut lines = text.lines();
    println!("net-check: {label}: {}", lines.next().unwrap_or("(empty reply)"));
    // Body: after the empty line ending the headers.
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
    for line in body.lines().filter(|l| !l.trim().is_empty()).take(3) {
        println!("net-check: {label}: body: {}", line.trim());
    }
    println!("net-check: {label}: {len} bytes received");
    Ok(())
}

/// A TCP connection through netd, as a TLS transport.
struct Tcp<'a> {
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

static TEST_ROOT: &[u8] = include_bytes!("../../../tools/tls-test/root.der");

static mut TLS_BUFFERS: Buffers = Buffers::new();
static mut BODY: [u8; 128 * 1024] = [0; 128 * 1024];

/// Fetches `path` from `host` over HTTPS and prints what came back.
fn https_get(
    net: &mut Net,
    ip: Ipv4,
    port: u16,
    host: &str,
    path: &str,
    roots: &[u8],
    label: &str,
) {
    // SAFETY: this program has one thread and calls https_get one at a
    // time, so these buffers are never borrowed twice.
    let (bufs, body) = unsafe {
        (&mut *core::ptr::addr_of_mut!(TLS_BUFFERS), &mut *core::ptr::addr_of_mut!(BODY))
    };
    let socket = match net.tcp_connect(ip, port) {
        Ok(s) => s,
        Err(e) => {
            println!("net-check: {label}: cannot connect: error {e}");
            return;
        }
    };
    let start = syscall::uptime_ms();
    let cfg = Config {
        host,
        now: (syscall::time_now_ms() / 1000) as i64,
        random: syscall::random,
        roots,
        alpn: Some(b"http/1.1"),
    };
    let result = Client::connect(Tcp { net: &mut *net, socket }, bufs, &cfg).and_then(|mut tls| {
        println!(
            "net-check: {label}: TLS 1.{} handshake ok, certificate valid for {host} ({} ms)",
            if tls.version() == 0x0303 { 2 } else { 3 },
            syscall::uptime_ms() - start
        );
        let r = http::request(&mut tls, "GET", host, path, &[], &[], body);
        tls.close();
        r
    });
    net.tcp_close(socket);
    match result {
        Ok(r) => {
            println!(
                "net-check: {label}: HTTP {} with {} bytes in {} ms",
                r.status,
                r.body_len,
                syscall::uptime_ms() - start
            );
            let text = core::str::from_utf8(&body[..r.body_len.min(200)]).unwrap_or("");
            for line in text.lines().filter(|l| !l.trim().is_empty()).take(2) {
                println!("net-check: {label}: body: {}", line.trim());
            }
        }
        Err(e) => println!("net-check: {label}: HTTPS failed: {e}"),
    }
}

/// A connection of the echo server: bytes received, not yet sent back.
struct Echo {
    socket: u64,
    pending: [u8; 8192],
    len: usize,
}

/// Serves TCP echo (RFC 862) on port 7 to the host's checker
/// (`tools/tcp-echo-check.py`, through a QEMU port forward) until three
/// connections have ended, all in one thread with `wait`. Returns the
/// number of connections served.
fn echo_server(net: &mut Net) -> Result<u32, i64> {
    let listener = net.tcp_listen(7)?;
    println!("net-check: echo server listening on port 7");
    let mut conns: [Option<Echo>; 4] = [const { None }; 4];
    let (mut served, mut ended) = (0u32, 0u32);
    let deadline = syscall::uptime_ms() + 60_000;
    while ended < 3 && syscall::uptime_ms() < deadline {
        let want_write =
            conns.iter().flatten().filter(|c| c.len > 0).fold(0, |m, c| m | 1 << c.socket);
        let (readable, writable) = net.wait(want_write, 1000)?;
        if readable & 1 << listener != 0
            && let Some(slot) = conns.iter_mut().find(|c| c.is_none())
        {
            match net.tcp_accept(listener, false) {
                Ok((socket, ip, port)) => {
                    println!("net-check: echo connection from {ip}:{port}");
                    *slot = Some(Echo { socket, pending: [0; 8192], len: 0 });
                    served += 1;
                }
                Err(libfoddi::syscall::EAGAIN) => {}
                Err(e) => return Err(e),
            }
        }
        for slot in conns.iter_mut() {
            let Some(c) = slot else { continue };
            let bit = 1u64 << c.socket;
            if writable & bit != 0 && c.len > 0 {
                let n = net.tcp_send_some(c.socket, &c.pending[..c.len])?;
                c.pending.copy_within(n..c.len, 0);
                c.len -= n;
            }
            if readable & bit != 0 && c.len < c.pending.len() {
                match net.tcp_recv_now(c.socket, &mut c.pending[c.len..]) {
                    Ok(0) => {
                        // The peer is done: send back the rest, then close.
                        net.tcp_send(c.socket, &c.pending[..c.len])?;
                        net.tcp_close(c.socket);
                        *slot = None;
                        ended += 1;
                    }
                    Ok(n) => c.len += n,
                    Err(libfoddi::syscall::EAGAIN) => {}
                    Err(e) => {
                        println!("net-check: echo connection failed: error {e}");
                        net.tcp_close(c.socket);
                        *slot = None;
                        ended += 1;
                    }
                }
            }
        }
    }
    net.tcp_close(listener);
    Ok(served)
}

fn main() -> i32 {
    let local = libfoddi::start_args()[0] == 1;
    let mut net = match Net::connect(NETD, 0x1000_0000) {
        Ok(n) => n,
        Err(e) => {
            println!("net-check: cannot reach netd: error {e}");
            return 1;
        }
    };
    let mut config = None;
    for _ in 0..100 {
        if let Ok(Some(c)) = net.config() {
            config = Some(c);
            break;
        }
        sleep_ms(100);
    }
    let Some(config) = config else {
        println!("net-check: no address from DHCP");
        return 1;
    };
    println!("net-check: address {} gateway {} DNS {}", config.address, config.gateway, config.dns);

    for _ in 0..3 {
        match net.ping(config.gateway) {
            Ok(ms) => println!("net-check: ping {}: reply in {ms} ms", config.gateway),
            Err(e) => println!("net-check: ping {}: error {e}", config.gateway),
        }
    }

    if local {
        match net.resolve("foddios.test", Some((HOST, 5353))) {
            Ok(ip) => println!("net-check: foddios.test is {ip}"),
            Err(e) => println!("net-check: cannot resolve foddios.test: error {e}"),
        }
        if let Err(e) = http_get(&mut net, HOST, 8080, "foddios.test", "local") {
            println!("net-check: local: HTTP failed: error {e}");
        }
        https_get(&mut net, HOST, 8443, "foddios.test", "/", TEST_ROOT, "https-ecdsa");
        https_get(&mut net, HOST, 8444, "www.foddios.test", "/big", TEST_ROOT, "https-rsa");
        // A server that only offers TLS_AES_128_GCM_SHA256.
        https_get(&mut net, HOST, 8446, "foddios.test", "/", TEST_ROOT, "https-aes");
        // TLS 1.2 only: ECDSA with ChaCha20 over X25519, and RSA (PKCS#1
        // v1.5 signatures) with AES-128-GCM over P-256.
        https_get(&mut net, HOST, 8447, "foddios.test", "/", TEST_ROOT, "https-tls12-ecdsa");
        https_get(&mut net, HOST, 8448, "www.foddios.test", "/", TEST_ROOT, "https-tls12-rsa");
        // AES-256-GCM with SHA-384, over TLS 1.3 and TLS 1.2.
        https_get(&mut net, HOST, 8449, "foddios.test", "/", TEST_ROOT, "https-aes256");
        https_get(&mut net, HOST, 8450, "foddios.test", "/", TEST_ROOT, "https-tls12-aes256");
        // The real roots do not include the test root: must be refused.
        https_get(&mut net, HOST, 8443, "foddios.test", "/", x509::ROOTS, "https-untrusted");
        match echo_server(&mut net) {
            Ok(n) => println!("net-check: echo server served {n} connections"),
            Err(e) => println!("net-check: echo server failed: error {e}"),
        }
    } else {
        match net.resolve("example.com", None) {
            Ok(ip) => {
                println!("net-check: example.com is {ip}");
                if let Err(e) = http_get(&mut net, ip, 80, "example.com", "internet") {
                    println!("net-check: internet: HTTP failed: error {e}");
                }
                https_get(&mut net, ip, 443, "example.com", "/", x509::ROOTS, "internet-https");
            }
            Err(e) => println!("net-check: cannot resolve example.com: error {e}"),
        }
    }
    println!("net-check: done");
    0
}
