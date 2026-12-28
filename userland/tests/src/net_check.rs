//! Network check: waits for DHCP, pings the gateway, resolves names with
//! DNS, fetches a page over TCP and over HTTPS (TLS 1.3).
//!
//! Capabilities: 0 = netd endpoint; in the local checks, 1 = netd endpoint
//! with the administrator badge (may change the firewall). Start argument 0 = 1 runs the local
//! checks against helper servers on the QEMU host (`tools/nethelper.py`):
//! DNS on 10.0.2.2:5353, HTTP on 10.0.2.2:8080 and HTTPS on 8443 (ECDSA
//! certificate), 8444 (RSA) and 8446 (AES-128-GCM and P-256 only), 8447 and 8448 (TLS 1.2 only),
//! 8451 and 8452 (AES-256-GCM), trusting
//! the test root made by `tools/mktestkeys.sh`; then the firewall checks: the helper keeps
//! knocking on UDP 7777 and TCP 22 and 23 (forwarded by QEMU), and the
//! firewall must block the first two and let the third through its rule.
//! Without it, the check tries the real internet
//! (example.com) and only reports what happens. Both report the IPv6
//! configuration.
//!
//! Start argument 0 = 2 is the IPv6-only check against `tools/net6peer.py`
//! (a router, DHCPv6 and DNS server and web server on one simulated link):
//! SLAAC, DNS servers from the router and DHCPv6, ping, AAAA lookup and
//! pages over TCP/IPv6.

#![no_std]
#![no_main]

use foddi_tls::http;
use foddi_tls::tls::{Buffers, Client, Config, Transport};
use foddi_tls::x509;
use libfoddi::ipc::Handle;
use libfoddi::net::{Blocked, IpAddr, Ipv4, Net, Proto, Rule, Scope, Status};
use libfoddi::println;
use libfoddi::syscall::{self, EPERM, sleep_ms};

libfoddi::entry!(main);

const NETD: Handle = 0;
const NETD_ADMIN: Handle = 1;
const HOST: Ipv4 = Ipv4::new(10, 0, 2, 2);

/// The firewall checks of the network test. `net` is an ordinary client,
/// `admin` one with the administrator badge.
fn firewall_check(net: &mut Net, admin: &mut Net) -> Result<(), &'static str> {
    // Without a disk: the default rules (the web panel, SMB and NFS, from
    // the local network).
    let status = net.firewall().map_err(|_| "no status")?;
    let mut rules = [None; 8];
    let n = net.firewall_rules(&mut rules).map_err(|_| "no rules")?;
    let local_tcp = |port| {
        rules.iter().flatten().any(|r| *r == Rule::new(Proto::Tcp, port, Scope::Local, r.name()))
    };
    if status.ping != Scope::Local
        || n != 5
        || ![80, 443, 445, 111, 2049].into_iter().all(local_tcp)
    {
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

    admin.firewall_allow(&telnet).map_err(|_| "cannot add a rule")?;
    let mut rules = [None; 8];
    if admin.firewall_rules(&mut rules) != Ok(6) || !rules.contains(&Some(telnet)) {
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
    http_on(net, sock, host, label)
}

/// Sends a GET on the connected `sock` and prints the answer.
fn http_on(net: &mut Net, sock: u64, host: &str, label: &str) -> Result<(), i64> {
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

/// Byte `k` of the bulk server's stream (`tools/nethelper.py`, port 8098):
/// a pattern with a period of 1 MiB, so data out of place shows.
fn bulk_byte(k: u64) -> u8 {
    let k = k % (1 << 20);
    (k * 7 + (k >> 8)) as u8
}

/// Bytes downloaded from and uploaded to the bulk server.
const BULK_DOWN: u64 = 20_000_000;
/// The Makefile expects netd to report BULK_UP plus the 12-byte request
/// line ("PUT 4000000\n") as acknowledged; change both together.
const BULK_UP: u64 = 4_000_000;

/// Downloads `BULK_DOWN` bytes and uploads `BULK_UP` bytes through the loss
/// test; every byte is checked against the pattern.
fn bulk_check(net: &mut Net) -> Result<(), i64> {
    let start = libfoddi::syscall::uptime_ms();
    let sock = net.tcp_connect(HOST, 8098)?;
    let mut line = [0u8; 32];
    let n = fmt_line(&mut line, b"GET ", BULK_DOWN);
    net.tcp_send(sock, &line[..n])?;
    let mut buf = [0u8; 4096];
    let mut at = 0u64;
    loop {
        let got = net.tcp_recv(sock, &mut buf)?;
        if got == 0 {
            break;
        }
        for (k, &b) in buf[..got].iter().enumerate() {
            if b != bulk_byte(at + k as u64) {
                println!("net-check: bulk: wrong byte at {}", at + k as u64);
                net.tcp_close(sock);
                return Err(-5);
            }
        }
        at += got as u64;
    }
    net.tcp_close(sock);
    let ms = libfoddi::syscall::uptime_ms() - start;
    if at != BULK_DOWN {
        println!("net-check: bulk: only {at} of {BULK_DOWN} bytes arrived");
        return Err(-5);
    }
    println!("net-check: bulk: {at} bytes received intact in {ms} ms");

    let start = libfoddi::syscall::uptime_ms();
    let sock = net.tcp_connect(HOST, 8098)?;
    let n = fmt_line(&mut line, b"PUT ", BULK_UP);
    net.tcp_send(sock, &line[..n])?;
    let mut sent = 0u64;
    while sent < BULK_UP {
        let n = (BULK_UP - sent).min(buf.len() as u64) as usize;
        for (k, b) in buf[..n].iter_mut().enumerate() {
            *b = bulk_byte(sent + k as u64);
        }
        net.tcp_send(sock, &buf[..n])?;
        sent += n as u64;
    }
    let mut answer = [0u8; 64];
    let mut len = 0;
    loop {
        let got = net.tcp_recv(sock, &mut answer[len..])?;
        len += got;
        if got == 0 || len == answer.len() || answer[..len].contains(&b'\n') {
            break;
        }
    }
    net.tcp_close(sock);
    let ms = libfoddi::syscall::uptime_ms() - start;
    let text = core::str::from_utf8(&answer[..len]).unwrap_or("").trim();
    println!("net-check: bulk: upload of {sent} bytes: server says {text} ({ms} ms)");
    Ok(())
}

/// Bytes sent through the loopback connection of `loopback_check`.
const LOOP_BYTES: u64 = 1_000_000;

/// Window scaling (backlog NET2): netd talks to itself over 127.0.0.1,
/// so both SYNs offer the option and the receive window can pass 64 KiB.
/// `LOOP_BYTES` of the bulk pattern go through and are checked.
fn loopback_check(net: &mut Net) -> Result<(), i64> {
    let listener = net.tcp_listen_local(8100)?;
    let client = net.tcp_connect(Ipv4::new(127, 0, 0, 1), 8100)?;
    let (server, _, _) = net.tcp_accept(listener, true)?;
    let mut out = [0u8; 4096];
    let mut buf = [0u8; 4096];
    let (mut sent, mut got) = (0u64, 0u64);
    let deadline = syscall::uptime_ms() + 60_000;
    while got < LOOP_BYTES && syscall::uptime_ms() < deadline {
        if sent < LOOP_BYTES {
            let n = (LOOP_BYTES - sent).min(out.len() as u64) as usize;
            for (k, b) in out[..n].iter_mut().enumerate() {
                *b = bulk_byte(sent + k as u64);
            }
            sent += net.tcp_send_some(client, &out[..n])? as u64;
        }
        match net.tcp_recv_now(server, &mut buf) {
            Ok(n) => {
                for (k, &b) in buf[..n].iter().enumerate() {
                    if b != bulk_byte(got + k as u64) {
                        println!("net-check: loopback: wrong byte at {}", got + k as u64);
                        return Err(-5);
                    }
                }
                got += n as u64;
            }
            Err(syscall::EAGAIN) => {}
            Err(e) => return Err(e),
        }
    }
    net.tcp_close(client);
    net.tcp_close(server);
    net.tcp_close(listener);
    if got != LOOP_BYTES {
        println!("net-check: loopback: only {got} of {LOOP_BYTES} bytes arrived");
        return Err(-5);
    }
    println!("net-check: loopback: {got} bytes received intact");
    Ok(())
}

/// Keep-alive (backlog NET2): a connection to the quiet server idles for
/// 3.5 s with keep-alive on (netd's test times: a probe after 1 s, then
/// one a second), then must still carry a request and its answer.
fn keepalive_check(net: &mut Net) -> Result<(), i64> {
    let sock = net.tcp_connect(HOST, 8099)?;
    net.tcp_keepalive(sock, true)?;
    libfoddi::syscall::sleep_ms(3500);
    net.tcp_send(sock, b"PING\n")?;
    let mut answer = [0u8; 16];
    let mut len = 0;
    loop {
        let got = net.tcp_recv(sock, &mut answer[len..])?;
        len += got;
        if got == 0 || len == answer.len() || answer[..len].contains(&b'\n') {
            break;
        }
    }
    net.tcp_close(sock);
    let text = core::str::from_utf8(&answer[..len]).unwrap_or("").trim();
    println!("net-check: keep-alive: idle connection still answers: {text}");
    Ok(())
}

/// Writes `word` and `n` and a newline into `out`; returns the length.
fn fmt_line(out: &mut [u8], word: &[u8], n: u64) -> usize {
    out[..word.len()].copy_from_slice(word);
    let mut len = word.len();
    let mut digits = [0u8; 20];
    let mut d = 0;
    let mut v = n;
    loop {
        digits[d] = b'0' + (v % 10) as u8;
        d += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    while d > 0 {
        d -= 1;
        out[len] = digits[d];
        len += 1;
    }
    out[len] = b'\n';
    len + 1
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

static TEST_ROOT: &[u8] = foddi_tls::x509::TEST_ROOT;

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
        pin: None,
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

/// Waits up to `seconds` for a global IPv6 address and prints the IPv6
/// configuration.
fn report_ipv6(net: &mut Net, seconds: u32) -> Option<Status> {
    for _ in 0..seconds * 10 {
        if let Ok(st) = net.status()
            && st.ipv6[0].is_some()
            && st.router6.is_some()
        {
            if let Some(ll) = st.link_local {
                println!("net-check: IPv6 link-local {ll}");
            }
            for a in st.ipv6.iter().flatten() {
                let how = if a.slaac { "SLAAC" } else { "DHCPv6" };
                println!("net-check: IPv6 address {}/{} ({how})", a.address, a.prefix_len);
            }
            if let Some(r) = st.router6 {
                println!("net-check: IPv6 router {r}");
            }
            for d in st.dns.iter().flatten() {
                println!("net-check: DNS server {d}");
            }
            return Some(st);
        }
        sleep_ms(100);
    }
    println!("net-check: no IPv6 address");
    None
}

/// The IPv6-only network of `tools/net6peer.py`.
fn ipv6_only(net: &mut Net) -> i32 {
    let Some(_) = report_ipv6(net, 15) else { return 1 };
    // DHCPv6 (information request) adds a second DNS server.
    for _ in 0..50 {
        if net.status().is_ok_and(|s| s.dns.iter().flatten().count() >= 2) {
            break;
        }
        sleep_ms(100);
    }
    if let Ok(st) = net.status() {
        for d in st.dns.iter().flatten() {
            println!("net-check: v6 DNS {d}");
        }
    }
    let peer = IpAddr::parse("2001:db8:1::1").unwrap();
    match net.ping_addr(peer) {
        Ok(ms) => println!("net-check: ping6 {peer}: reply in {ms} ms"),
        Err(e) => println!("net-check: ping6 {peer}: error {e}"),
    }
    match net.resolve_all("www.foddios.test", None) {
        Ok(list) => {
            for a in list.as_slice() {
                println!("net-check: www.foddios.test has {a}");
            }
        }
        Err(e) => println!("net-check: cannot resolve www.foddios.test: error {e}"),
    }
    match net.connect_host("www.foddios.test", 80, None) {
        Ok((sock, at)) => {
            println!("net-check: v6: connected to [{at}]:80");
            if let Err(e) = http_on(net, sock, "www.foddios.test", "v6") {
                println!("net-check: v6: HTTP failed: error {e}");
            }
        }
        Err(e) => println!("net-check: v6: cannot connect: error {e}"),
    }
    // A big page: many segments, windows and acknowledgements over IPv6.
    match net.connect_host("www.foddios.test", 80, None) {
        Ok((sock, _)) => {
            let mut total = 0;
            let mut buf = [0u8; 4096];
            let _ = net.tcp_send(sock, b"GET /big HTTP/1.0\r\n\r\n");
            while let Ok(n) = net.tcp_recv(sock, &mut buf) {
                if n == 0 {
                    break;
                }
                total += n;
            }
            net.tcp_close(sock);
            println!("net-check: v6-big: {total} bytes received");
        }
        Err(e) => println!("net-check: v6-big: cannot connect: error {e}"),
    }
    println!("net-check: done");
    0
}

fn main() -> i32 {
    let mode = libfoddi::start_args()[0];
    let local = mode == 1;
    let mut net = match Net::connect(NETD, 0x1000_0000) {
        Ok(n) => n,
        Err(e) => {
            println!("net-check: cannot reach netd: error {e}");
            return 1;
        }
    };
    if mode == 2 {
        return ipv6_only(&mut net);
    }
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

    // QEMU's user network advertises fec0::/64 and answers pings itself.
    if report_ipv6(&mut net, 5).is_some() {
        let host6 = IpAddr::parse("fec0::2").unwrap();
        match net.ping_addr(host6) {
            Ok(ms) => println!("net-check: ping6 {host6}: reply in {ms} ms"),
            Err(e) => println!("net-check: ping6 {host6}: error {e}"),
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
        // Bulk transfers through netd's loss test (backlog NET2): netd
        // drops some data segments each way on this port.
        match bulk_check(&mut net) {
            Ok(()) => {}
            Err(e) => println!("net-check: bulk: FAILED: error {e}"),
        }
        if let Err(e) = loopback_check(&mut net) {
            println!("net-check: loopback: FAILED: error {e}");
        }
        if let Err(e) = keepalive_check(&mut net) {
            println!("net-check: keep-alive: FAILED: error {e}");
        }
        // A server that only offers TLS_AES_128_GCM_SHA256.
        https_get(&mut net, HOST, 8446, "foddios.test", "/", TEST_ROOT, "https-aes");
        // TLS 1.2 only: ECDSA with ChaCha20 over X25519, and RSA (PKCS#1
        // v1.5 signatures) with AES-128-GCM over P-256.
        https_get(&mut net, HOST, 8447, "foddios.test", "/", TEST_ROOT, "https-tls12-ecdsa");
        https_get(&mut net, HOST, 8448, "www.foddios.test", "/", TEST_ROOT, "https-tls12-rsa");
        // AES-256-GCM with SHA-384, over TLS 1.3 and TLS 1.2.
        https_get(&mut net, HOST, 8451, "foddios.test", "/", TEST_ROOT, "https-aes256");
        https_get(&mut net, HOST, 8452, "foddios.test", "/", TEST_ROOT, "https-tls12-aes256");
        // The real roots do not include the test root: must be refused.
        https_get(&mut net, HOST, 8443, "foddios.test", "/", x509::ROOTS, "https-untrusted");
        let Ok(mut admin) = Net::connect(NETD_ADMIN, 0x1100_0000) else {
            println!("net-check: firewall: FAILED: no administrator capability");
            return 1;
        };
        match firewall_check(&mut net, &mut admin) {
            Ok(()) => println!("net-check: firewall checks passed"),
            Err(e) => println!("net-check: firewall: FAILED: {e}"),
        }
        // The echo servers' ports (this one's, and 7007 of the Windows
        // wsserver.exe), and the closed port the host expects a reset
        // from: a port the firewall lets through but nobody listens on is
        // answered with a reset; a port without a rule gets nothing.
        for port in [7, 7007, 9] {
            if let Err(e) =
                admin.firewall_allow(&Rule::new(Proto::Tcp, port, Scope::Local, "Echo test"))
            {
                println!("net-check: firewall: cannot open port {port}: error {e}");
            }
        }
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
