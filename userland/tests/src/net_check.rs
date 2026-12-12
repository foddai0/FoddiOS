//! Network check: waits for DHCP, pings the gateway, resolves names with
//! DNS, fetches a page over TCP and over HTTPS (TLS 1.3).
//!
//! Capabilities: 0 = netd endpoint; in the local checks, 1 = netd endpoint
//! with the administrator badge (may change the firewall). Start argument 0 = 1 runs the local
//! checks against helper servers on the QEMU host (`tools/nethelper.py`):
//! DNS on 10.0.2.2:5353, HTTP on 10.0.2.2:8080 and HTTPS on 8443 (ECDSA
//! certificate), 8444 (RSA) and 8446 (AES-128-GCM and P-256 only), trusting the test
//! root of `tools/tls-test`; then the firewall checks: the helper keeps
//! knocking on UDP 7777 and TCP 22 and 23 (forwarded by QEMU), and the
//! firewall must block the first two and let the third through its rule.
//! Without it, the check tries the real internet
//! (example.com) and only reports what happens.

#![no_std]
#![no_main]

use foddi_tls::http;
use foddi_tls::tls::{Buffers, Client, Config, Transport};
use foddi_tls::x509;
use libfoddi::ipc::Handle;
use libfoddi::net::{Blocked, Ipv4, Net, Proto, Rule, Scope};
use libfoddi::println;
use libfoddi::syscall::{self, EPERM, sleep_ms};

libfoddi::entry!(main);

const NETD: Handle = 0;
const NETD_ADMIN: Handle = 1;
const HOST: Ipv4 = Ipv4::new(10, 0, 2, 2);

/// The firewall checks of the network test. `net` is an ordinary client.
fn firewall_check(net: &mut Net) -> Result<(), &'static str> {
    let status = net.firewall().map_err(|_| "no status")?;
    if status.ping != Scope::Local || status.rules != 0 {
        return Err("unexpected defaults");
    }
    // An ordinary program may look but not change anything.
    let telnet = Rule::new(Proto::Tcp, 23, Scope::Local, "Test");
    if net.firewall_allow(&telnet) != Err(EPERM)
        || net.firewall_remove(Proto::Tcp, 23) != Err(EPERM)
        || net.firewall_set_ping(Scope::Anyone) != Err(EPERM)
    {
        return Err("an ordinary client changed the firewall");
    }
    println!("net-check: firewall: rule changes refused without the administrator capability");

    let mut admin = Net::connect(NETD_ADMIN, 0x1100_0000).map_err(|_| "no administrator")?;
    admin.firewall_allow(&telnet).map_err(|_| "cannot add a rule")?;
    let mut rules = [None; 4];
    if admin.firewall_rules(&mut rules) != Ok(1) || rules[0] != Some(telnet) {
        return Err("the rule is not listed");
    }
    if admin.firewall_allow(&Rule::new(Proto::Tcp, 0, Scope::Local, "")).is_ok()
        || admin.firewall_remove(Proto::Udp, 23).is_ok()
    {
        return Err("a bad rule change was accepted");
    }
    admin.firewall_set_ping(Scope::Nobody).map_err(|_| "cannot change the ping policy")?;
    if net.firewall().map(|s| s.ping) != Ok(Scope::Nobody) {
        return Err("the ping policy did not change");
    }
    admin.firewall_set_ping(Scope::Local).map_err(|_| "cannot change the ping policy")?;

    // The host knocks on TCP 22 (closed), TCP 23 (allowed for the local
    // network, which the host is on) and UDP 7777 (closed).
    // The helper has been knocking since boot, so port 23 may already
    // be in the log: from now on its count must stand still.
    let mut log = [None::<Blocked>; 32];
    let seen = |log: &[Option<Blocked>], proto, port| {
        log.iter()
            .flatten()
            .find(|b| b.proto == proto && b.dst_port == port && b.src == HOST.0)
            .map_or(0, |b| b.count)
    };
    net.firewall_log(&mut log).map_err(|_| "no log")?;
    let before = seen(&log, Proto::Tcp, 23);
    let start = net.firewall().map_err(|_| "no status")?;
    for _ in 0..200 {
        net.firewall_log(&mut log).map_err(|_| "no log")?;
        let status = net.firewall().map_err(|_| "no status")?;
        if seen(&log, Proto::Tcp, 22) > 0
            && seen(&log, Proto::Udp, 7777) > 0
            && status.accepted >= start.accepted + 2
            && status.dropped >= start.dropped + 4
        {
            if seen(&log, Proto::Tcp, 23) != before {
                return Err("the allowed port was blocked");
            }
            println!("net-check: firewall: TCP port 23 let through by its rule");
            for b in log.iter().flatten() {
                println!(
                    "net-check: firewall: blocked {} port {} from {}, {} time(s)",
                    b.proto.name(),
                    b.dst_port,
                    Ipv4(b.src),
                    b.count
                );
            }
            // Closing the port again blocks the next knock.
            admin.firewall_remove(Proto::Tcp, 23).map_err(|_| "cannot remove the rule")?;
            for _ in 0..100 {
                net.firewall_log(&mut log).map_err(|_| "no log")?;
                if seen(&log, Proto::Tcp, 23) > before {
                    return Ok(());
                }
                sleep_ms(100);
            }
            return Err("the port stayed open after its rule was removed");
        }
        sleep_ms(100);
    }
    Err("the probes were not seen")
}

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
            "net-check: {label}: TLS 1.3 handshake ok, certificate valid for {host} ({} ms)",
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
        // The real roots do not include the test root: must be refused.
        https_get(&mut net, HOST, 8443, "foddios.test", "/", x509::ROOTS, "https-untrusted");
        match firewall_check(&mut net) {
            Ok(()) => println!("net-check: firewall checks passed"),
            Err(e) => println!("net-check: firewall: FAILED: {e}"),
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
