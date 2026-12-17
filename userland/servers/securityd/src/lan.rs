//! Port probes of the home network's devices (A5 step 2, ADR-0036).
//!
//! When the user allowed network discovery and netd found devices, the
//! Security Center tries the common ports of `foddi_lan::probe::PORTS` on
//! each of them, a few per second and every [`EVERY_MS`]: a plain TCP
//! connection, the request HTTP and RTSP wait for, and up to [`READ_MS`]
//! for the banner. Open ports, banners and risks are kept for the report
//! and written to `FoddiOS/network-map`, which Claude's `network_devices`
//! tool reads. Nothing is sent beyond the user's own network: netd only
//! lists devices of the own private /24.

use core::fmt::Write;

use foddi_lan::probe::{self, Banner, PORTS};
use foddi_lan::{Device, MAX_DEVICES, RECORD_SIZE};
use foddi_locale::time;
use libfoddi::fs::Mount;
use libfoddi::net::{IpAddr, Ipv4, Net};
use libfoddi::println;
use libfoddi::syscall::{self, EAGAIN};

use crate::Out;

/// The first pass waits for the desktop; then one every 10 minutes.
const FIRST_MS: u64 = 20_000;
const EVERY_MS: u64 = 600_000;
/// Without consent or devices, how soon netd is asked again.
const RETRY_MS: u64 = 15_000;
const CONNECT_MS: u64 = 700;
const READ_MS: u64 = 1_500;
/// Ports tried per one-second tick, so reports are not held up long.
const PER_TICK: usize = 3;
pub const MAP: &str = "FoddiOS/network-map";

#[derive(Clone, Copy)]
struct Host {
    dev: Device,
    /// Listed by netd at the start of the last pass.
    listed: bool,
    /// The banner of each open port, by index in `PORTS`.
    open: [Option<Banner>; PORTS.len()],
}

pub struct Map {
    connected: bool,
    next_connect_ms: u64,
    next_pass_ms: u64,
    hosts: [Option<Host>; MAX_DEVICES],
    count: usize,
    /// The device and port being probed in the current pass.
    host: usize,
    port: usize,
    passing: bool,
    /// The user's names for devices (`foddi_lan::names`), read after
    /// each pass.
    names: [u8; 2048],
    names_len: usize,
    /// When the last pass ended (local hour, minute).
    last: Option<(u32, u32)>,
}

impl Map {
    pub const fn new() -> Map {
        Map {
            connected: false,
            next_connect_ms: 0,
            next_pass_ms: 0,
            hosts: [None; MAX_DEVICES],
            count: 0,
            host: 0,
            port: 0,
            passing: false,
            names: [0; 2048],
            names_len: 0,
            last: None,
        }
    }

    pub fn tick(&mut self, now: u64, start: u64, disk: Option<&mut Mount>) {
        if !self.connected {
            if now < self.next_connect_ms {
                return;
            }
            self.next_connect_ms = now + RETRY_MS;
            // Fails with "no device" on a computer without a network card.
            self.connected = crate::net().is_ok();
            self.next_pass_ms = start + FIRST_MS;
            return;
        }
        if !self.passing {
            if now >= self.next_pass_ms {
                self.start_pass(now);
            }
            return;
        }
        for _ in 0..PER_TICK {
            if !self.step() {
                self.end_pass(disk);
                self.next_pass_ms = syscall::uptime_ms() + EVERY_MS;
                return;
            }
        }
    }

    fn start_pass(&mut self, now: u64) {
        let Ok(net) = crate::net() else { return };
        self.next_pass_ms = now + RETRY_MS;
        let Ok((n, allowed, records)) = net.devices() else { return };
        if !allowed || n == 0 {
            return;
        }
        for h in self.hosts.iter_mut().flatten() {
            h.listed = false;
        }
        self.count = 0;
        for r in records.chunks_exact(RECORD_SIZE) {
            let Some((dev, _)) = Device::decode(r) else { continue };
            // netd lists only its own private /24; checked again here so a
            // probe never leaves the user's private network.
            if !foddi_lan::private(dev.ip) {
                continue;
            }
            // What a device showed in the last pass stays until this one
            // has looked again, so changes are reported once.
            let slot = self
                .hosts
                .iter()
                .position(|h| h.is_some_and(|h| h.dev.ip == dev.ip))
                .or_else(|| self.hosts.iter().position(|h| h.is_none()))
                .or_else(|| self.hosts.iter().position(|h| h.is_some_and(|h| !h.listed)));
            let Some(i) = slot else { continue };
            let open = match self.hosts[i] {
                Some(h) if h.dev.ip == dev.ip => h.open,
                _ => [None; PORTS.len()],
            };
            self.hosts[i] = Some(Host { dev, listed: true, open });
            self.count += 1;
        }
        self.host = 0;
        self.port = 0;
        self.passing = true;
        println!(
            "securityd: lan: probing {} device(s), {} common ports each",
            self.count,
            PORTS.len()
        );
    }

    /// Tries the next port; false when the pass is over.
    fn step(&mut self) -> bool {
        while self.host < MAX_DEVICES && !self.hosts[self.host].is_some_and(|h| h.listed) {
            self.host += 1;
        }
        if self.host >= MAX_DEVICES {
            return false;
        }
        let (Ok(net), Some(h)) = (crate::net(), self.hosts[self.host].as_mut()) else {
            return false;
        };
        let (port, service) = PORTS[self.port];
        let now = probe_port(net, h.dev.ip, port);
        let was = h.open[self.port];
        h.open[self.port] = now;
        if let Some(b) = now
            && was.is_none()
        {
            let ip = Ipv4(h.dev.ip);
            println!("securityd: lan: {ip} port {port} open ({service}): [{}]", b.as_str());
            if let Some((risk, why)) = probe::risk(port, b.as_str()) {
                println!(
                    "securityd: warning: {} risk on {ip} port {port} ({service}): {why}",
                    risk.name()
                );
            }
        }
        self.port += 1;
        if self.port == PORTS.len() {
            self.port = 0;
            self.host += 1;
        }
        true
    }

    fn end_pass(&mut self, disk: Option<&mut Mount>) {
        self.passing = false;
        let t = time::local(syscall::time_zone(), syscall::time_now_ms());
        self.last = Some((t.hour, t.minute));
        let (open, risks) = self.counts();
        let mut text = [0u8; 8192];
        let mut n = 0;
        let saved = disk.is_some_and(|d| {
            self.names_len = match d.open(foddi_lan::names::PATH) {
                Ok(f) => {
                    let n = d.read(&f, 0, &mut self.names).unwrap_or(0);
                    d.close(f);
                    n
                }
                Err(_) => 0,
            };
            let mut out = Out { buf: &mut text, len: 0 };
            self.write_map(&mut out);
            n = out.len;
            if let Ok(f) = d.create("FoddiOS", true) {
                d.close(f);
            }
            d.save(MAP, &text[..n]).is_ok()
        });
        println!(
            "securityd: lan: probe done, {} device(s), {open} open port(s), {risks} risk(s){}",
            self.count,
            if saved { ", map in FoddiOS/network-map" } else { "" }
        );
    }

    fn counts(&self) -> (usize, usize) {
        let mut open = 0;
        let mut risks = 0;
        for h in self.hosts.iter().flatten().filter(|h| h.listed) {
            for (i, b) in h.open.iter().enumerate() {
                let Some(b) = b else { continue };
                open += 1;
                risks += usize::from(probe::risk(PORTS[i].0, b.as_str()).is_some());
            }
        }
        (open, risks)
    }

    /// The number of high and medium risks on the network.
    pub fn risks(&self) -> (u16, u16) {
        let (mut high, mut medium) = (0u16, 0u16);
        for h in self.hosts.iter().flatten().filter(|h| h.listed) {
            for (i, b) in h.open.iter().enumerate() {
                match b.as_ref().and_then(|b| probe::risk(PORTS[i].0, b.as_str())) {
                    Some((probe::Risk::High, _)) => high = high.saturating_add(1),
                    Some((probe::Risk::Medium, _)) => medium = medium.saturating_add(1),
                    None => {}
                }
            }
        }
        (high, medium)
    }

    /// Whether a probe pass has ended.
    pub fn probed(&self) -> bool {
        self.last.is_some()
    }

    /// Calls `each` with the watch terms of the advisories (A4 step 4):
    /// each device's maker and the products its banners name, with the
    /// device's address.
    pub fn watch(&self, mut each: impl FnMut(&str, u32)) {
        for h in self.hosts.iter().flatten().filter(|h| h.listed) {
            if let Some(v) = foddi_lan::vendor(h.dev.mac) {
                each(foddi_scan::kev::maker_term(v), h.dev.ip);
            }
            for b in h.open.iter().flatten() {
                each(foddi_scan::kev::banner_product(b.as_str()), h.dev.ip);
            }
        }
    }

    /// The map as text: each device, its open ports and their risks.
    pub fn write_map(&self, out: &mut Out) {
        let Some((h, m)) = self.last else {
            let _ = writeln!(out, "home network: not probed yet");
            return;
        };
        let _ = writeln!(
            out,
            "FoddiOS network map: {} device(s), common ports probed at {h:02}:{m:02}",
            self.count
        );
        let names = core::str::from_utf8(&self.names[..self.names_len]).unwrap_or("");
        for host in self.hosts.iter().flatten().filter(|h| h.listed) {
            let mac = host.dev.mac;
            let _ = write!(
                out,
                "{} {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} {}",
                Ipv4(host.dev.ip),
                mac[0],
                mac[1],
                mac[2],
                mac[3],
                mac[4],
                mac[5],
                foddi_lan::vendor(mac).unwrap_or("unknown maker")
            );
            let _ = match foddi_lan::names::lookup(names, mac) {
                Some(name) => writeln!(out, ", named '{name}' by the user"),
                None => writeln!(out),
            };
            let mut any = false;
            for (i, b) in host.open.iter().enumerate() {
                let Some(b) = b else { continue };
                let (port, service) = PORTS[i];
                any = true;
                let _ = writeln!(out, "  open: port {port} {service} [{}]", b.as_str());
                if let Some((risk, why)) = probe::risk(port, b.as_str()) {
                    let _ = writeln!(out, "  risk {}: port {port} ({service}): {why}", risk.name());
                }
            }
            if !any {
                let _ = writeln!(out, "  no common port open");
            }
        }
    }
}

/// Connects to `port`, sends the request the service waits for and reads
/// its banner. `None` when the port is closed or nobody answers.
fn probe_port(net: &mut Net, ip: u32, port: u16) -> Option<Banner> {
    let s = net.tcp_connect_addr(IpAddr::V4(Ipv4(ip)), port, CONNECT_MS).ok()?;
    let request = probe::request(port);
    if let Some(r) = request {
        let _ = net.tcp_send(s, r);
    }
    let mut buf = [0u8; 512];
    let mut n = 0;
    let end = syscall::uptime_ms() + READ_MS;
    while n < buf.len() && syscall::uptime_ms() < end {
        match net.tcp_recv_now(s, &mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => {
                n += k;
                // A request's answer is whole at its blank line; a service
                // that speaks first has said its banner at the first line.
                let whole = if request.is_some() {
                    buf[..n].windows(4).any(|w| w == b"\r\n\r\n")
                } else {
                    buf[..n].contains(&b'\n') && buf[..n].iter().any(|c| c.is_ascii_graphic())
                };
                if whole {
                    break;
                }
            }
            Err(EAGAIN) => {
                let _ = net.wait(0, 100);
            }
            Err(_) => break,
        }
    }
    net.tcp_close(s);
    Some(probe::banner(&mut buf[..n]))
}
