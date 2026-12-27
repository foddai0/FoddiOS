//! `netd`: the network stack. Written from the RFCs (Ethernet II, ARP 826,
//! IPv4 791, ICMP 792, UDP 768, DHCP 2131/2132, DNS 1035/3596, TCP
//! 793/9293, IPv6 8200, ICMPv6 4443, neighbour discovery 4861, SLAAC 4862,
//! MLDv2 3810, RDNSS 8106, DHCPv6 8415).
//!
//! It talks to the network card driver through the NIC protocol and serves
//! programs through the protocol in `libfoddi::net`. One thread: a single
//! endpoint receives client calls and, through a bound notification, the
//! driver's "frames waiting" signal (bit 0), a 100 ms timer (bit 1) and a
//! timer for waits that end before the next tick (bit 2).
//! Calls that wait for the network keep their reply token and are answered
//! later.
//!
//! Capabilities: 0 = netd endpoint (receive), 1 = NIC endpoint (send),
//! 2 = event notification (all rights), 3 = vfs endpoint (send; the
//! firewall's rules are kept in `FoddiOS/firewall.conf` on the disk),
//! 4 = the Wi-Fi card's endpoint (send).
//!
//! There can be two cards, the cable's and a Wi-Fi one; one is in use at
//! a time (see `link.rs`).
//!
//! Every packet that arrives passes the firewall (`foddi-netfilter`,
//! ADR-0021): answers to what this computer sent are recognised here,
//! anything else is dropped unless an allow rule names its port.
//!
//! IPv4 comes from DHCP (with renewal), IPv6 from router advertisements
//! (SLAAC) and DHCPv6; the firewall's rules apply to IPv4, and IPv6 lets
//! in only answers to this computer (see `ipv6.rs`).
//!
//! Limits: one interface in use, in-order receive (out-of-order segments are
//! dropped and retransmitted by the peer), no IP fragmentation, fixed
//! retransmission timeout with backoff.

#![no_std]
#![no_main]

mod dhcp6;
mod dns;
mod ipv6;
mod lan;
mod link;
mod loopback;
mod nat;
mod switch;
mod tcp;
mod udp;
mod udpsock;
mod wire;

use core::fmt::Write;
use core::sync::atomic::{AtomicU64, Ordering};
use foddi_netfilter::{Firewall, Packet, Proto, Rule, RuleError, Scope, Verdict};
use ipv6::Fmt6;
use libfoddi::fs::{BUF_SIZE, Clients, Mount};
use libfoddi::ipc::{self, Handle, Message, NO_CAP, NOTIFICATION};
use libfoddi::net::{self as proto, ENETDOWN, ENETUNREACH, ETIMEDOUT};
use libfoddi::println;
use libfoddi::syscall::{EINVAL, ENODEV, ENOENT, ENOMEM, EPERM, random, uptime_ms};
use wire::*;

libfoddi::entry!(main);

const ENDPOINT: Handle = 0;
const NIC: Handle = 1;
const EVENTS: Handle = 2;
const VFS: Handle = 3;
const WIFI_NIC: Handle = 4;
/// The firewall's saved rules, on the disk.
const FW_DIR: &str = "FoddiOS";
const FW_CONF: &str = "FoddiOS/firewall.conf";
/// The rules the Security Center closed, which it may put back (same format).
const FW_CLOSED: &str = "FoddiOS/firewall-closed";
/// The IPv4 address set by hand, if any (`docs/abi/net.md`).
const NET_CONF: &str = "FoddiOS/network.conf";
/// The same for Wi-Fi: an address of the network at home, on the cable,
/// is wrong in a cafe.
const NET_CONF_WIFI: &str = "FoddiOS/network-wifi.conf";
const DISK_BUF_ADDR: u64 = 0x2000_0000;
/// Rules in force until the user changes them (no `firewall.conf` yet):
/// the system's own servers, reachable from the local network only. A
/// name starting with '@' is a key of Settings' catalogs
/// (`settings.fw.rule.<name>`).
/// The name Settings gives the rules the user makes: such a port was opened
/// for programs, so a program may listen on it (see `port_reserved`).
const USER_RULE_NAME: &str = "@custom";
const DEFAULT_RULES: [(u16, &str); 5] =
    [(80, "@web"), (443, "@web_https"), (445, "@smb"), (111, "@nfs_map"), (2049, "@nfs")];
const EV_FRAMES: u64 = 1;
const EV_TIMER: u64 = 2;
const EV_LINK: u64 = proto::NIC_LINK_EVENT;
/// A `NET_WAIT` call's time ran out before the next tick.
const EV_WAIT: u64 = 8;
const TICK_MS: u64 = 100;

const NIC_BUF_ADDR: u64 = 0x1000_0000;
const CLIENTS_BASE: u64 = 0x4000_0000;

pub const ETH_HEADER: usize = 14;
const IP_HEADER: usize = 20;
const MTU: usize = 1500;
const BROADCAST_MAC: [u8; 6] = [0xff; 6];
const BROADCAST_IP: u32 = 0xffff_ffff;

const PROTO_ICMP: u8 = 1;
pub const PROTO_TCP: u8 = 6;
pub const PROTO_UDP: u8 = 17;
pub const PROTO_ICMP6: u8 = 58;
/// Identifier of our ICMP echo requests (both families).
const ECHO_ID: u16 = 0x4644;

const DHCP_CLIENT_PORT: u16 = 68;
const DHCP_SERVER_PORT: u16 = 67;
/// Lines on the system log about blocked packets, per second at most.
const FW_LINES_PER_SECOND: u32 = 5;

/// A client call waiting for the network to answer.
#[derive(Clone, Copy)]
pub struct Pending {
    pub token: u64,
    pub badge: u64,
}

fn reply_ok(p: Pending, values: &[u64]) {
    let mut msg = Message::new(0);
    msg.data[..values.len()].copy_from_slice(values);
    let _ = ipc::reply(p.token, &msg);
}

fn reply_err(p: Pending, code: i64) {
    let _ = ipc::reply(p.token, &Message::new(code as u64));
}

/// DHCPv4 client states (RFC 2131 section 4.4).
#[derive(Clone, Copy, PartialEq, Debug)]
enum DhcpState {
    Discovering,
    Requesting,
    Bound,
    Renewing,
    Rebinding,
    /// The address was set by hand (`NET_IPV4_SET`): no DHCP.
    Manual,
}

#[derive(Clone, Copy)]
struct Ping {
    pending: Pending,
    to: Addr,
    seq: u16,
    sent_at: u64,
    deadline: u64,
    sent: bool,
}

/// A `NET_WAIT` call: answered when one of the client's sockets is ready,
/// or at the deadline.
#[derive(Clone, Copy)]
struct Wait {
    pending: Pending,
    want_write: u64,
    deadline: u64,
}

/// An address from a message: two words, the first eight bytes in
/// `hi` (big endian).
fn addr_from_words(hi: u64, lo: u64) -> Addr {
    let mut a = [0u8; 16];
    a[..8].copy_from_slice(&hi.to_be_bytes());
    a[8..].copy_from_slice(&lo.to_be_bytes());
    a
}

/// Bytes and frames that crossed the card, for the Task Manager
/// (`NET_COUNTERS`).
static RX_BYTES: AtomicU64 = AtomicU64::new(0);
static TX_BYTES: AtomicU64 = AtomicU64::new(0);
static RX_FRAMES: AtomicU64 = AtomicU64::new(0);
static TX_FRAMES: AtomicU64 = AtomicU64::new(0);

fn count(bytes: &AtomicU64, frames: &AtomicU64, len: usize) {
    bytes.fetch_add(len as u64, Ordering::Relaxed);
    frames.fetch_add(1, Ordering::Relaxed);
}

pub struct Stack {
    nic: &'static mut [u8],
    links: link::Links,
    pub mac: [u8; 6],
    pub ip: u32,
    mask: u32,
    gateway: u32,
    /// DNS servers from DHCPv4 (0 = none).
    dns4: [u32; 3],
    dhcp: DhcpState,
    dhcp_xid: u32,
    dhcp_server: u32,
    dhcp_offer: u32,
    dhcp_next_send: u64,
    dhcp_interval: u64,
    dhcp_tries: u32,
    lease_start: u64,
    /// Lease length, renewal (T1) and rebinding (T2) times, in seconds.
    lease: u32,
    t1: u32,
    t2: u32,
    arp: [(u32, [u8; 6]); 16],
    arp_next: usize,
    ip_id: u16,
    pings: [Option<Ping>; 8],
    ping_seq: u16,
    dns: dns::Resolver,
    udp: udp::Exchanges,
    udps: &'static mut udpsock::Sockets,
    pub v6: ipv6::State,
    dhcp6: dhcp6::Client,
    pub fw: Firewall,
    /// Rules the Security Center closed (only the list is used).
    fw_closed: Firewall,
    /// The disk, for the firewall's rules; `None` without one.
    disk: Option<Mount>,
    /// Rate limit of the firewall's lines on the system log.
    fw_line_second: u64,
    fw_lines: u32,
    waits: [Option<Wait>; 8],
    /// When the timer for the waits (`EV_WAIT`) fires; 0: not armed.
    wait_timer: u64,
    pub tcp: &'static mut tcp::Sockets,
    /// The virtual switch for virtual machines' network cards.
    sw: &'static mut switch::Switch,
    /// The gateways' address translation for the NAT switch.
    nat: nat::Nat,
    /// The home network map (A5).
    pub lan: lan::Lan,
}

impl Stack {
    /// The next hop's MAC for `dst`, or `None` after asking with ARP.
    fn next_hop(&mut self, dst: u32) -> Option<[u8; 6]> {
        if dst == BROADCAST_IP {
            return Some(BROADCAST_MAC);
        }
        let hop = if self.mask != 0 && dst & self.mask == self.ip & self.mask {
            dst
        } else {
            self.gateway
        };
        if let Some(e) = self.arp.iter().find(|e| e.0 == hop && hop != 0) {
            return Some(e.1);
        }
        self.arp_request(hop);
        None
    }

    fn learn(&mut self, ip: u32, mac: [u8; 6]) {
        if ip == 0 {
            return;
        }
        if let Some(e) = self.arp.iter_mut().find(|e| e.0 == ip) {
            e.1 = mac;
            return;
        }
        self.arp[self.arp_next] = (ip, mac);
        self.arp_next = (self.arp_next + 1) % self.arp.len();
    }

    /// Sends the frame in the NIC buffer from the local stack: through the
    /// switch to virtual machines and, unless it is only for them, the wire.
    pub fn send_frame(&mut self, len: usize) {
        if self.sw.has_ports()
            && !self.sw.forward(&self.nic[..len], None, false, self.mac, nat::GATEWAYS).wire
        {
            return;
        }
        self.wire_send(len);
    }

    /// Sends the frame in the NIC buffer on the physical card.
    fn wire_send(&mut self, len: usize) {
        // An access point takes frames of its stations only: a virtual
        // machine on a bridged port stays behind on Wi-Fi.
        if self.links.on_wifi() && self.nic[6..12] != self.mac {
            return;
        }
        count(&TX_BYTES, &TX_FRAMES, len);
        let mut msg = Message::new(proto::NIC_SEND);
        msg.data[0] = len as u64;
        let _ = ipc::call(self.links.card(), &mut msg);
    }

    pub fn eth_header(&mut self, dst: [u8; 6], ethertype: u16) {
        self.nic[0..6].copy_from_slice(&dst);
        self.nic[6..12].copy_from_slice(&self.mac);
        put16(self.nic, 12, ethertype);
    }

    pub fn arp_request(&mut self, target: u32) {
        self.eth_header(BROADCAST_MAC, 0x0806);
        let mac = self.mac;
        let ip = self.ip;
        let a = &mut self.nic[ETH_HEADER..ETH_HEADER + 28];
        a[..8].copy_from_slice(&[0, 1, 8, 0, 6, 4, 0, 1]);
        a[8..14].copy_from_slice(&mac);
        put32(a, 14, ip);
        a[18..24].fill(0);
        put32(a, 24, target);
        self.send_frame(ETH_HEADER + 28);
    }

    /// Sends an IPv4 packet. Returns false if the next hop is not known yet
    /// (an ARP request went out; the caller retries later).
    pub fn send_ip(&mut self, dst: u32, proto: u8, payload: &[u8]) -> bool {
        let Some(mac) = self.next_hop(dst) else { return false };
        if payload.len() > MTU - IP_HEADER {
            return false;
        }
        self.eth_header(mac, 0x0800);
        let total = IP_HEADER + payload.len();
        self.ip_id = self.ip_id.wrapping_add(1);
        let (src, id) = (self.ip, self.ip_id);
        let h = &mut self.nic[ETH_HEADER..ETH_HEADER + IP_HEADER];
        h.fill(0);
        h[0] = 0x45;
        put16(h, 2, total as u16);
        put16(h, 4, id);
        put16(h, 6, 0x4000); // don't fragment
        h[8] = 64;
        h[9] = proto;
        put32(h, 12, src);
        put32(h, 16, dst);
        let c = checksum(h);
        put16(h, 10, c);
        let start = ETH_HEADER + IP_HEADER;
        self.nic[start..start + payload.len()].copy_from_slice(payload);
        self.send_frame(start + payload.len());
        true
    }

    /// Sends a transport packet (UDP or TCP) to `dst` of either family,
    /// filling in the checksum at `csum_at`.
    pub fn send_l4(&mut self, dst: &Addr, proto: u8, payload: &mut [u8], csum_at: usize) -> bool {
        if loopback::is_loopback(dst) {
            return proto == PROTO_TCP && loopback::send(dst, payload);
        }
        match as_v4(dst) {
            Some(v4) => {
                put16(payload, csum_at, 0);
                let c = finish(sum(pseudo(self.ip, v4, proto, payload.len()), payload));
                put16(payload, csum_at, if c == 0 && proto == PROTO_UDP { 0xffff } else { c });
                self.send_ip(v4, proto, payload)
            }
            None => self.send_ip6(dst, proto, payload, Some(csum_at)),
        }
    }

    /// Payload room of one packet to `dst` after the IP header.
    pub fn mtu_for(&self, dst: &Addr) -> usize {
        match as_v4(dst) {
            Some(_) => MTU - IP_HEADER,
            None if loopback::is_loopback(dst) => MTU - ipv6::IP6_HEADER,
            None => self.v6.mtu - ipv6::IP6_HEADER,
        }
    }

    /// True if a packet to `dst` has an address to come from and a route.
    pub fn reachable(&self, dst: &Addr) -> bool {
        if loopback::is_loopback(dst) {
            return true;
        }
        match as_v4(dst) {
            Some(_) => self.ip != 0 && self.has_v4_lease(),
            None => self.v6.reachable(dst),
        }
    }

    pub fn has_v4_lease(&self) -> bool {
        matches!(
            self.dhcp,
            DhcpState::Bound | DhcpState::Renewing | DhcpState::Rebinding | DhcpState::Manual
        )
    }

    /// IPv4 UDP datagram from our address (or 0.0.0.0 while DHCP runs).
    fn send_udp(&mut self, dst: u32, src_port: u16, dst_port: u16, data: &[u8]) -> bool {
        let mut p = [0u8; MTU];
        let len = 8 + data.len();
        if len > MTU - IP_HEADER {
            return false;
        }
        put16(&mut p, 0, src_port);
        put16(&mut p, 2, dst_port);
        put16(&mut p, 4, len as u16);
        p[8..len].copy_from_slice(data);
        let c = finish(sum(pseudo(self.ip, dst, PROTO_UDP, len), &p[..len]));
        put16(&mut p, 6, if c == 0 { 0xffff } else { c });
        self.send_ip(dst, PROTO_UDP, &p[..len])
    }

    /// UDP datagram to `dst` of either family.
    pub fn send_udp_to(&mut self, dst: &Addr, src_port: u16, dst_port: u16, data: &[u8]) -> bool {
        let mut p = [0u8; MTU];
        let len = 8 + data.len();
        if len > self.mtu_for(dst) {
            return false;
        }
        put16(&mut p, 0, src_port);
        put16(&mut p, 2, dst_port);
        put16(&mut p, 4, len as u16);
        p[8..len].copy_from_slice(data);
        self.send_l4(dst, PROTO_UDP, &mut p[..len], 6)
    }

    // ------------------------------------------------------------- DHCP

    fn dhcp_send(&mut self, kind: u8) {
        let renewing = matches!(self.dhcp, DhcpState::Renewing | DhcpState::Rebinding);
        let mut d = [0u8; 320];
        d[0] = 1; // BOOTREQUEST
        d[1] = 1; // Ethernet
        d[2] = 6;
        put32(&mut d, 4, self.dhcp_xid);
        let secs = ((uptime_ms().saturating_sub(self.lease_start)) / 1000).min(0xffff);
        put16(&mut d, 8, if renewing { 0 } else { secs as u16 });
        if renewing {
            put32(&mut d, 12, self.ip); // ciaddr
        } else {
            put16(&mut d, 10, 0x8000); // broadcast replies: we have no address yet
        }
        d[28..34].copy_from_slice(&self.mac);
        put32(&mut d, 236, 0x6382_5363);
        let mut o = 240;
        let mut opt = |d: &mut [u8; 320], code: u8, value: &[u8]| {
            d[o] = code;
            d[o + 1] = value.len() as u8;
            d[o + 2..o + 2 + value.len()].copy_from_slice(value);
            o += 2 + value.len();
        };
        opt(&mut d, 53, &[kind]);
        let mut id = [1u8; 7];
        id[1..].copy_from_slice(&self.mac);
        opt(&mut d, 61, &id); // client identifier: hardware type + MAC
        opt(&mut d, 57, &1500u16.to_be_bytes());
        opt(&mut d, 12, b"foddios");
        // Netmask, router, DNS, domain name, lease, T1, T2.
        opt(&mut d, 55, &[1, 3, 6, 15, 51, 58, 59]);
        if kind == 3 && !renewing {
            opt(&mut d, 50, &self.dhcp_offer.to_be_bytes());
            opt(&mut d, 54, &self.dhcp_server.to_be_bytes());
        }
        d[o] = 255;
        let len = o + 1;
        if self.dhcp == DhcpState::Renewing {
            // Unicast to the server that gave us the lease.
            let server = self.dhcp_server;
            self.send_udp(server, DHCP_CLIENT_PORT, DHCP_SERVER_PORT, &d[..len]);
        } else {
            let saved = self.ip;
            if !renewing {
                self.ip = 0;
            }
            self.send_udp(BROADCAST_IP, DHCP_CLIENT_PORT, DHCP_SERVER_PORT, &d[..len]);
            self.ip = saved;
        }
        self.dhcp_tries += 1;
        let now = uptime_ms();
        self.dhcp_next_send = now + self.dhcp_interval;
        self.dhcp_interval = (self.dhcp_interval * 2).min(32_000);
    }

    /// Starts over from DHCPDISCOVER (after a NAK or an expired lease).
    fn dhcp_restart(&mut self) {
        if self.ip != 0 {
            println!("netd: IPv4 address {} given up", proto::Ipv4(self.ip));
        }
        self.ip = 0;
        self.mask = 0;
        self.gateway = 0;
        self.dns4 = [0; 3];
        self.fw.set_address(0, 0);
        self.dhcp = DhcpState::Discovering;
        self.dhcp_xid = self.dhcp_xid.wrapping_add(0x1_0000);
        self.dhcp_interval = 2000;
        self.dhcp_tries = 0;
        self.lease_start = uptime_ms();
        self.dhcp_send(1);
    }

    fn dhcp_input(&mut self, d: &[u8]) {
        if d.len() < 240 || d[0] != 2 || be32(d, 4) != self.dhcp_xid || be32(d, 236) != 0x6382_5363
        {
            return;
        }
        if d[28..34] != self.mac {
            return;
        }
        let yiaddr = be32(d, 16);
        let (mut kind, mut mask, mut router, mut server) = (0, 0, 0, 0);
        let mut dns = [0u32; 3];
        let (mut lease, mut t1, mut t2) = (u32::MAX, 0, 0);
        let mut o = 240;
        while o + 1 < d.len() && d[o] != 255 {
            if d[o] == 0 {
                o += 1;
                continue;
            }
            let (code, len) = (d[o], d[o + 1] as usize);
            let Some(v) = d.get(o + 2..o + 2 + len) else { break };
            match (code, len) {
                (53, 1) => kind = v[0],
                (1, 4) => mask = be32(v, 0),
                (3, l) if l >= 4 => router = be32(v, 0),
                (6, l) if l >= 4 => {
                    for (k, s) in dns.iter_mut().enumerate().take(l / 4) {
                        *s = be32(v, 4 * k);
                    }
                }
                (51, 4) => lease = be32(v, 0),
                (58, 4) => t1 = be32(v, 0),
                (59, 4) => t2 = be32(v, 0),
                (54, 4) => server = be32(v, 0),
                _ => {}
            }
            o += 2 + len;
        }
        match (self.dhcp, kind) {
            (DhcpState::Discovering, 2) => {
                self.dhcp_offer = yiaddr;
                self.dhcp_server = server;
                self.dhcp = DhcpState::Requesting;
                self.dhcp_interval = 2000;
                self.dhcp_tries = 0;
                self.dhcp_send(3);
            }
            (DhcpState::Requesting | DhcpState::Renewing | DhcpState::Rebinding, 5) => {
                let fresh = self.dhcp == DhcpState::Requesting || yiaddr != self.ip;
                self.ip = yiaddr;
                self.mask = mask;
                self.gateway = router;
                self.dns4 = dns;
                if server != 0 {
                    self.dhcp_server = server;
                }
                // RFC 2131 4.4.5: T1 defaults to half the lease, T2 to 7/8.
                self.lease = lease;
                self.t1 = if t1 == 0 { lease / 2 } else { t1 };
                self.t2 = if t2 == 0 { (lease as u64 * 7 / 8) as u32 } else { t2 };
                self.lease_start = uptime_ms();
                self.dhcp = DhcpState::Bound;
                self.dhcp_tries = 0;
                self.fw.set_address(yiaddr, self.trusted_mask());
                if fresh {
                    println!(
                        "netd: DHCP lease {}, netmask {}, gateway {}, DNS {}",
                        proto::Ipv4(self.ip),
                        proto::Ipv4(mask),
                        proto::Ipv4(router),
                        proto::Ipv4(dns[0])
                    );
                    // Learn the gateway's address early.
                    if router != 0 {
                        self.arp_request(router);
                    }
                } else {
                    println!("netd: DHCP lease of {} renewed", proto::Ipv4(self.ip));
                }
            }
            (DhcpState::Requesting | DhcpState::Renewing | DhcpState::Rebinding, 6) => {
                self.dhcp_restart();
            }
            _ => {}
        }
    }

    fn dhcp_tick(&mut self, now: u64) {
        let since = now.saturating_sub(self.lease_start) / 1000;
        match self.dhcp {
            DhcpState::Discovering if now >= self.dhcp_next_send => self.dhcp_send(1),
            DhcpState::Requesting if now >= self.dhcp_next_send => {
                if self.dhcp_tries >= 4 {
                    self.dhcp_restart();
                } else {
                    self.dhcp_send(3);
                }
            }
            DhcpState::Bound if self.lease != u32::MAX && since >= self.t1 as u64 => {
                self.dhcp = DhcpState::Renewing;
                self.dhcp_interval = 10_000;
                self.dhcp_send(3);
            }
            DhcpState::Renewing | DhcpState::Rebinding if since >= self.lease as u64 => {
                self.dhcp_restart();
            }
            DhcpState::Renewing if since >= self.t2 as u64 => {
                self.dhcp = DhcpState::Rebinding;
                self.dhcp_interval = 10_000;
                self.dhcp_send(3);
            }
            DhcpState::Renewing | DhcpState::Rebinding if now >= self.dhcp_next_send => {
                self.dhcp_send(3);
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------- ICMP

    fn send_echo(&mut self, p: &mut Ping) -> bool {
        let mut m = [0u8; 40];
        m[0] = if as_v4(&p.to).is_some() { 8 } else { 128 };
        put16(&mut m, 4, ECHO_ID);
        put16(&mut m, 6, p.seq);
        for (i, b) in m[8..].iter_mut().enumerate() {
            *b = b'a' + (i % 26) as u8;
        }
        p.sent_at = uptime_ms();
        match as_v4(&p.to) {
            Some(v4) => {
                let c = checksum(&m);
                put16(&mut m, 2, c);
                self.send_ip(v4, PROTO_ICMP, &m)
            }
            None => {
                let to = p.to;
                self.send_ip6(&to, PROTO_ICMP6, &mut m, Some(2))
            }
        }
    }

    /// An echo reply from `src`: completes the matching ping.
    pub fn echo_reply(&mut self, src: &Addr, ident: u16, seq: u16) {
        if ident != ECHO_ID {
            return;
        }
        for slot in self.pings.iter_mut() {
            if let Some(p) = slot
                && p.seq == seq
                && p.to == *src
            {
                reply_ok(p.pending, &[uptime_ms() - p.sent_at]);
                *slot = None;
            }
        }
    }

    fn icmp_input(&mut self, src: u32, dst: u32, m: &[u8]) {
        if m.len() < 8 || checksum(m) != 0 {
            return;
        }
        match m[0] {
            0 => self.echo_reply(&v4_mapped(src), be16(m, 4), be16(m, 6)),
            8 => {
                // Answer echo requests when the firewall's ping policy
                // allows the sender.
                if !self.admit(Proto::Icmp, src, 0, 0, dst) {
                    return;
                }
                let mut r = [0u8; MTU];
                let n = m.len().min(MTU - IP_HEADER);
                r[..n].copy_from_slice(&m[..n]);
                r[0] = 0;
                put16(&mut r, 2, 0);
                let c = checksum(&r[..n]);
                put16(&mut r, 2, c);
                self.send_ip(src, PROTO_ICMP, &r[..n]);
            }
            _ => {}
        }
    }

    // -------------------------------------------------------------- input

    /// Asks the firewall about a packet that answers nothing this
    /// computer sent. Returns true when it may come in.
    fn admit(&mut self, proto: Proto, src: u32, src_port: u16, dst_port: u16, dst: u32) -> bool {
        let broadcast = dst == BROADCAST_IP
            || (self.mask != 0 && dst == self.ip | !self.mask)
            || dst >> 28 == 0xe;
        let now = uptime_ms();
        let packet = Packet { proto, src, src_port, dst_port, broadcast };
        let (verdict, new) = self.fw.inbound(now, &packet);
        let Verdict::Drop(reason) = verdict else { return true };
        if let Some(scan) = self.fw.take_scan() {
            // A sign of intrusion (A4): eventd keeps the warning.
            println!(
                "netd: warning: port scan from {}: {} or more ports tried in {} s, all blocked",
                proto::Ipv4(scan.src),
                scan.ports,
                scan.over_ms.div_ceil(1000).max(1)
            );
        }
        // One line per new sender and port, and only a few per second: a
        // port scan must not flood the log.
        if new {
            if now / 1000 != self.fw_line_second {
                self.fw_line_second = now / 1000;
                self.fw_lines = 0;
            }
            self.fw_lines += 1;
            if self.fw_lines <= FW_LINES_PER_SECOND {
                println!(
                    "netd: firewall: blocked {} from {} to port {} ({:?})",
                    proto.name(),
                    proto::Ipv4(src),
                    dst_port,
                    reason
                );
            }
        }
        false
    }

    fn udp_input(&mut self, src: u32, dst: u32, u: &[u8]) {
        if u.len() < 8 {
            return;
        }
        let (src_port, dst_port) = (be16(u, 0), be16(u, 2));
        let len = (be16(u, 4) as usize).min(u.len());
        if len < 8 {
            return;
        }
        // A checksum of 0 means the sender did not compute one.
        if be16(u, 6) != 0 && finish(sum(pseudo(src, dst, PROTO_UDP, len), &u[..len])) != 0 {
            return;
        }
        let data = &u[8..len];
        // Answers to our own DHCP requests and DNS questions, and to
        // programs' UDP exchanges.
        if src_port == DHCP_SERVER_PORT && dst_port == DHCP_CLIENT_PORT {
            if self.dhcp != DhcpState::Bound {
                self.dhcp_input(data);
            }
            return;
        }
        if let Some((slot, k)) = self.dns_match(&v4_mapped(src), src_port, dst_port) {
            return self.dns_input(slot, k, data);
        }
        if let Some(slot) = self.udp_match(&v4_mapped(src), src_port, dst_port) {
            return self.udp_answer(slot, data);
        }
        // Answers to a program's UDP socket pass; anything else is
        // unasked, and goes to a socket only if the firewall lets it in.
        let socket = self.udp_socket_for(&v4_mapped(src), src_port, dst_port);
        if let Some((i, true)) = socket {
            return self.udp_deliver(i, &v4_mapped(src), src_port, data);
        }
        if self.admit(Proto::Udp, src, src_port, dst_port, dst)
            && let Some((i, _)) = socket
        {
            self.udp_deliver(i, &v4_mapped(src), src_port, data);
        }
    }

    /// An IPv6 datagram (checksum checked): only answers to our DHCPv6 and
    /// DNS questions and to programs' exchanges are taken; nothing else
    /// listens on IPv6.
    pub fn udp_input6(&mut self, src: &Addr, u: &[u8]) {
        let (src_port, dst_port) = (be16(u, 0), be16(u, 2));
        let len = (be16(u, 4) as usize).clamp(8, u.len());
        let data = &u[8..len];
        if dst_port == dhcp6::CLIENT_PORT && src_port == 547 {
            self.dhcp6_input(data);
        } else if let Some((slot, k)) = self.dns_match(src, src_port, dst_port) {
            self.dns_input(slot, k, data);
        } else if let Some(slot) = self.udp_match(src, src_port, dst_port) {
            self.udp_answer(slot, data);
        } else if let Some((i, true)) = self.udp_socket_for(src, src_port, dst_port) {
            // Answers to what a program's socket sent.
            self.udp_deliver(i, src, src_port, data);
        }
    }

    /// TCP: segments of our connections pass; a connection request (SYN)
    /// to anything else is for the firewall to decide; other strays are
    /// dropped without an answer.
    fn tcp_filter(&mut self, src: u32, dst: u32, seg: &[u8]) {
        if seg.len() < 20 {
            return;
        }
        let (src_port, dst_port, flags) = (be16(seg, 0), be16(seg, 2), seg[13]);
        if finish(sum(pseudo(src, dst, PROTO_TCP, seg.len()), seg)) != 0 {
            return;
        }
        let from = v4_mapped(src);
        if !tcp::owns(self, &from, src_port, dst_port) {
            let syn_only = flags & 0x17 == 0x02; // SYN without ACK, RST or FIN
            if !syn_only {
                return;
            }
            if dst != self.ip || !self.admit(Proto::Tcp, src, src_port, dst_port, dst) {
                return;
            }
        }
        tcp::input(self, &from, seg);
    }

    fn frame_input(&mut self, f: &[u8]) {
        if f.len() < ETH_HEADER {
            return;
        }
        let ethertype = be16(f, 12);
        let p = &f[ETH_HEADER..];
        match ethertype {
            0x0806 if p.len() >= 28 => {
                let mut sender = [0u8; 6];
                sender.copy_from_slice(&p[8..14]);
                let (sender_ip, target_ip) = (be32(p, 14), be32(p, 24));
                // Learn only from packets meant for this computer (a
                // request for its address or an answer to its request),
                // not from what others announce to the whole network.
                if self.ip != 0 && target_ip == self.ip {
                    self.learn(sender_ip, sender);
                    if be16(p, 6) == 2 {
                        self.lan_seen(sender_ip, sender);
                    }
                }
                if be16(p, 6) == 1 && target_ip == self.ip && self.ip != 0 {
                    self.eth_header(sender, 0x0806);
                    let (mac, ip) = (self.mac, self.ip);
                    let a = &mut self.nic[ETH_HEADER..ETH_HEADER + 28];
                    a[..8].copy_from_slice(&[0, 1, 8, 0, 6, 4, 0, 2]);
                    a[8..14].copy_from_slice(&mac);
                    put32(a, 14, ip);
                    a[18..24].copy_from_slice(&sender);
                    put32(a, 24, sender_ip);
                    self.send_frame(ETH_HEADER + 28);
                }
            }
            0x0800 if p.len() >= IP_HEADER && p[0] >> 4 == 4 => {
                let ihl = (p[0] & 0xf) as usize * 4;
                let total = (be16(p, 2) as usize).min(p.len());
                if ihl < IP_HEADER || total < ihl || checksum(&p[..ihl]) != 0 {
                    return;
                }
                // No fragment reassembly.
                if be16(p, 6) & 0x3fff != 0 {
                    return;
                }
                let (src, dst) = (be32(p, 12), be32(p, 16));
                if self.ip != 0 && dst != self.ip && dst != BROADCAST_IP {
                    return;
                }
                // Loopback addresses never come from a network.
                if src >> 24 == 127 || dst >> 24 == 127 {
                    return;
                }
                let payload = &p[ihl..total];
                if self.sw.has_ports() && self.nat_in(src, dst, p[9], payload) {
                    return;
                }
                match p[9] {
                    PROTO_ICMP => self.icmp_input(src, dst, payload),
                    PROTO_UDP => self.udp_input(src, dst, payload),
                    PROTO_TCP => self.tcp_filter(src, dst, payload),
                    _ => {}
                }
            }
            0x86dd => self.ip6_input(p),
            _ => {}
        }
    }

    /// Fetches and handles every frame the driver holds.
    fn drain(&mut self) {
        self.drain_unused();
        let mut frame = [0u8; 1600];
        loop {
            let mut msg = Message::new(proto::NIC_RECV);
            if ipc::call(self.links.card(), &mut msg).is_err() || msg.label != 0 || msg.data[0] == 0
            {
                return;
            }
            let n = (msg.data[0] as usize).min(frame.len());
            count(&RX_BYTES, &RX_FRAMES, n);
            frame[..n].copy_from_slice(&self.nic[..n]);
            if self.sw.has_ports()
                && !self.sw.forward(&frame[..n], None, true, self.mac, nat::GATEWAYS).local
            {
                continue;
            }
            self.frame_input(&frame[..n]);
        }
    }

    /// Periodic work: DHCP retries, pings and DNS queries waiting for ARP
    /// or for an answer, TCP retransmissions.
    fn tick(&mut self) {
        let now = uptime_ms();
        self.dhcp_tick(now);
        for i in 0..self.pings.len() {
            let Some(mut p) = self.pings[i] else { continue };
            if now >= p.deadline {
                reply_err(p.pending, ETIMEDOUT);
                self.pings[i] = None;
                continue;
            }
            if !p.sent {
                p.sent = self.send_echo(&mut p);
            }
            self.pings[i] = Some(p);
        }
        self.dns_tick(now);
        self.udp_tick(now);
        self.ipv6_tick(now);
        tcp::tick(self, now);
        loopback::run(self);
        self.lan_tick(now);
        self.check_waits(now);
    }

    /// Whether an app (`proto::is_app`) is kept off `port`: ports below
    /// 1024 and those with a firewall allow rule are the system services',
    /// except the rules the user made in Settings, which open a port for
    /// programs (like allowing an app through the firewall elsewhere).
    pub fn port_reserved(&self, badge: u64, kind: Proto, port: u16) -> bool {
        proto::is_app(badge)
            && (port < 1024
                || (kind == Proto::Tcp
                    && [proto::MODELS_API_PORT, proto::MCP_PORT].contains(&port))
                || self
                    .fw
                    .rules()
                    .any(|r| r.proto == kind && r.port == port && r.name() != USER_RULE_NAME))
    }

    /// `NET_WAIT` bits of a client's TCP and UDP sockets.
    fn ready(&self, badge: u64, want_write: u64) -> (u64, u64) {
        let (r, w) = tcp::ready(self, badge, want_write);
        let (ur, uw) = self.udp_ready(badge, want_write);
        (r | ur, w | uw)
    }

    /// Answers the `NET_WAIT` calls whose sockets became ready or whose
    /// time ran out.
    fn check_waits(&mut self, now: u64) {
        for i in 0..self.waits.len() {
            let Some(w) = self.waits[i] else { continue };
            let (r, wr) = self.ready(w.pending.badge, w.want_write);
            if r != 0 || wr != 0 || now >= w.deadline {
                reply_ok(w.pending, &[r, wr]);
                self.waits[i] = None;
            }
        }
    }

    /// A wait that ends before the next tick gets a timer of its own, so
    /// a short timeout (a remote desktop's frame time) is not stretched to
    /// the tick. One timer serves the earliest such wait.
    fn arm_waits(&mut self, now: u64) {
        let Some(first) = self.waits.iter().flatten().map(|w| w.deadline).min() else { return };
        if first >= now + TICK_MS || (self.wait_timer != 0 && self.wait_timer <= first) {
            return;
        }
        if ipc::notify_after(EVENTS, EV_WAIT, first.saturating_sub(now).max(1)).is_ok() {
            self.wait_timer = first;
        }
    }

    // ------------------------------------------------- manual IPv4 address

    /// Uses an address set by hand instead of DHCP.
    fn set_manual(&mut self, c: proto::Config) {
        self.ip = c.address.0;
        self.mask = c.netmask.0;
        self.gateway = c.gateway.0;
        self.dns4 = [c.dns.0, 0, 0];
        self.dhcp = DhcpState::Manual;
        self.lease = u32::MAX;
        self.lease_start = uptime_ms();
        self.fw.set_address(self.ip, self.trusted_mask());
        println!(
            "netd: manual IPv4 address {}/{}, gateway {}, DNS {}",
            proto::Ipv4(self.ip),
            self.mask.count_ones(),
            proto::Ipv4(self.gateway),
            proto::Ipv4(self.dns4[0])
        );
        if self.gateway != 0 {
            self.arp_request(self.gateway);
        }
    }

    /// The manual address saved on the disk, if there is one. Format:
    /// `ipv4=manual`, then `address=a.b.c.d/prefix`, `gateway=a.b.c.d` and
    /// `dns=a.b.c.d` lines (`ipv4=dhcp`, or no file, means DHCP).
    fn ipv4_load(&mut self) -> Option<proto::Config> {
        let conf = self.ipv4_conf();
        let m = self.disk.as_mut()?;
        let f = m.open(conf).ok()?;
        let mut text = [0u8; 256];
        let n = m.read(&f, 0, &mut text).unwrap_or(0);
        m.close(f);
        parse_ipv4_conf(core::str::from_utf8(&text[..n]).ok()?)
    }

    fn ipv4_conf(&self) -> &'static str {
        if self.links.on_wifi() { NET_CONF_WIFI } else { NET_CONF }
    }

    fn ipv4_save(&mut self, manual: Option<proto::Config>) {
        let conf = self.ipv4_conf();
        let Some(m) = self.disk.as_mut() else { return };
        let mut text = Line::new();
        match manual {
            Some(c) => {
                let _ = write!(
                    text,
                    "ipv4=manual\naddress={}/{}\ngateway={}\ndns={}\n",
                    c.address,
                    c.netmask.0.count_ones(),
                    c.gateway,
                    c.dns
                );
            }
            None => {
                let _ = writeln!(text, "ipv4=dhcp");
            }
        }
        if let Ok(f) = m.create(FW_DIR, true) {
            m.close(f);
        }
        if let Err(e) = m.save(conf, text.as_bytes()) {
            println!("netd: cannot save the IPv4 settings: error {e}");
        }
    }

    /// `NET_IPV4_SET` (administrators only).
    fn ipv4_request(&mut self, msg: &Message, pending: Pending) {
        if !proto::is_admin(pending.badge) {
            return reply_err(pending, EPERM);
        }
        let d = &msg.data;
        match d[0] {
            0 => {
                self.ipv4_save(None);
                println!("netd: IPv4 address from DHCP again");
                self.dhcp_restart();
            }
            1 => {
                let word = |v: u64| u32::try_from(v).ok().map(proto::Ipv4);
                let c = (|| {
                    Some(proto::Config {
                        address: word(d[1])?,
                        netmask: word(d[2])?,
                        gateway: word(d[3])?,
                        dns: word(d[4])?,
                    })
                })();
                let Some(c) = c.filter(valid_manual) else { return reply_err(pending, EINVAL) };
                self.ipv4_save(Some(c));
                self.set_manual(c);
            }
            _ => return reply_err(pending, EINVAL),
        }
        reply_ok(pending, &[]);
    }

    // ----------------------------------------------------------- firewall

    /// Loads the rules saved on the disk, if there is one.
    fn firewall_load(&mut self) {
        for (port, name) in DEFAULT_RULES {
            let _ = self.fw.allow(Rule::new(Proto::Tcp, port, Scope::Local, name));
        }
        self.disk = Mount::connect(VFS, "disk", DISK_BUF_ADDR).ok();
        let Some(m) = self.disk.as_mut() else {
            println!("netd: firewall: no disk, default rules kept in memory only");
            return;
        };
        let mut text = [0u8; foddi_netfilter::CONF_MAX];
        if let Ok(f) = m.open(FW_CLOSED) {
            let n = m.read(&f, 0, &mut text).unwrap_or(0);
            m.close(f);
            self.fw_closed.load(&text[..n]);
        }
        let Ok(f) = m.open(FW_CONF) else {
            println!("netd: firewall: no saved rules, default rules in force");
            return;
        };
        let n = m.read(&f, 0, &mut text).unwrap_or(0);
        m.close(f);
        let rules = self.fw.load(&text[..n]);
        println!("netd: firewall: loaded {rules} rule(s), ping answered for {:?}", self.fw.ping());
    }

    /// Saves the rules after a change.
    fn firewall_save(&mut self) {
        let Some(m) = self.disk.as_mut() else { return };
        let mut text = [0u8; foddi_netfilter::CONF_MAX];
        let n = self.fw.save(&mut text);
        if let Ok(f) = m.create(FW_DIR, true) {
            m.close(f);
        }
        if let Err(e) = m.save(FW_CONF, &text[..n]) {
            println!("netd: firewall: cannot save the rules: error {e}");
        }
    }

    /// Saves the list of the rules the Security Center closed.
    fn firewall_save_closed(&mut self) {
        let Some(m) = self.disk.as_mut() else { return };
        let mut text = [0u8; foddi_netfilter::CONF_MAX];
        let n = self.fw_closed.save(&mut text);
        if let Err(e) = m.save(FW_CLOSED, &text[..n]) {
            println!("netd: firewall: cannot save the closed rules: error {e}");
        }
    }

    /// The firewall calls of `libfoddi::net`. Anyone may look; only an
    /// administrator's capability may change rules. The Security Center's
    /// may close a rule and put back one it closed.
    fn firewall_request(&mut self, msg: &Message, pending: Pending, buf: &mut [u8]) {
        let admin = proto::is_admin(pending.badge);
        let care = !admin && proto::is_firewall_care(pending.badge);
        let may = admin || care && matches!(msg.label, proto::FW_ALLOW | proto::FW_REMOVE);
        match msg.label {
            proto::FW_STATUS => reply_ok(
                pending,
                &[
                    self.fw.dropped(),
                    self.fw.accepted(),
                    self.fw.ping() as u64,
                    self.fw.rules().count() as u64,
                ],
            ),
            proto::FW_RULES => {
                let mut n = 0;
                for r in self.fw.rules() {
                    r.encode(&mut buf[n * Rule::SIZE..(n + 1) * Rule::SIZE]);
                    n += 1;
                }
                reply_ok(pending, &[n as u64]);
            }
            proto::FW_LOG => {
                let mut n = 0;
                for b in self.fw.log() {
                    b.encode(&mut buf[n * proto::Blocked::SIZE..(n + 1) * proto::Blocked::SIZE]);
                    n += 1;
                }
                reply_ok(pending, &[n as u64, uptime_ms()]);
            }
            _ if !may => {
                // A security event (SEC6): eventd copies it to security.log.
                println!("netd: firewall: rule change refused: no administrator capability");
                reply_err(pending, EPERM)
            }
            proto::FW_ALLOW => {
                let len = msg.data[3] as usize;
                let rule = (|| {
                    let proto = Proto::from_u8(u8::try_from(msg.data[0]).ok()?)?;
                    let port = u16::try_from(msg.data[1]).ok()?;
                    let scope = Scope::from_u8(u8::try_from(msg.data[2]).ok()?)?;
                    let name = core::str::from_utf8(buf.get(..len)?).ok()?;
                    Some(Rule::new(proto, port, scope, name))
                })();
                let Some(rule) = rule else { return reply_err(pending, EINVAL) };
                let closed = self.fw_closed.rules().any(|r| *r == rule);
                if care && !closed {
                    println!("netd: firewall: rule change refused: not a rule it closed");
                    return reply_err(pending, EPERM);
                }
                match self.fw.allow(rule) {
                    Ok(()) => {
                        // Open again, by whoever: no longer one to put back.
                        if self.fw_closed.remove(rule.proto, rule.port).is_ok() {
                            self.firewall_save_closed();
                        }
                        println!(
                            "netd: firewall: allow {} port {} from {} ({})",
                            rule.proto.name(),
                            rule.port,
                            if rule.scope == Scope::Local { "the local network" } else { "anyone" },
                            rule.name()
                        );
                        self.firewall_save();
                        reply_ok(pending, &[]);
                    }
                    Err(RuleError::Full) => reply_err(pending, ENOMEM),
                    Err(_) => reply_err(pending, EINVAL),
                }
            }
            proto::FW_REMOVE => {
                let key = (|| {
                    let proto = Proto::from_u8(u8::try_from(msg.data[0]).ok()?)?;
                    Some((proto, u16::try_from(msg.data[1]).ok()?))
                })();
                let Some((proto, port)) = key else { return reply_err(pending, EINVAL) };
                if care {
                    let rule = self.fw.rules().find(|r| r.proto == proto && r.port == port);
                    let Some(rule) = rule.copied() else { return reply_err(pending, ENOENT) };
                    if self.fw_closed.allow(rule).is_err() {
                        return reply_err(pending, ENOMEM);
                    }
                    self.firewall_save_closed();
                }
                match self.fw.remove(proto, port) {
                    Ok(()) => {
                        println!("netd: firewall: closed {} port {}", proto.name(), port);
                        self.firewall_save();
                        reply_ok(pending, &[]);
                    }
                    Err(_) => reply_err(pending, ENOENT),
                }
            }
            proto::FW_SET_PING => {
                let Some(scope) = u8::try_from(msg.data[0]).ok().and_then(Scope::from_u8) else {
                    return reply_err(pending, EINVAL);
                };
                self.fw.set_ping(scope);
                println!("netd: firewall: ping answered for {scope:?}");
                self.firewall_save();
                reply_ok(pending, &[]);
            }
            _ => reply_err(pending, EINVAL),
        }
    }

    // ------------------------------------------------------------ clients

    /// Fills `out` with the `NET_STATUS` record (see `docs/abi/net.md`).
    fn status(&self, out: &mut [u8]) -> usize {
        let b = &mut out[..proto::STATUS_SIZE];
        b.fill(0);
        b[0] = 1;
        b[1] = self.dhcp as u8;
        b[2..8].copy_from_slice(&self.mac);
        if self.has_v4_lease() {
            put32(b, 8, self.ip);
            put32(b, 12, self.mask);
            put32(b, 16, self.gateway);
            let left = if self.lease == u32::MAX {
                u32::MAX
            } else {
                let since = (uptime_ms().saturating_sub(self.lease_start) / 1000) as u32;
                self.lease.saturating_sub(since)
            };
            b[20..24].copy_from_slice(&left.to_le_bytes());
        }
        let v6 = &self.v6;
        b[26] = u8::from(v6.router.is_some())
            | u8::from(v6.managed) << 1
            | u8::from(v6.other) << 2
            | u8::from(v6.ll_valid()) << 3;
        b[27] = self.dhcp6.phase as u8;
        b[28..30].copy_from_slice(&(v6.mtu as u16).to_le_bytes());
        b[30] = u8::from(self.links.on_wifi());
        b[31] = u8::from(self.links.is_up());
        put_addr(b, 32, &v6.link_local);
        if let Some(r) = v6.router {
            put_addr(b, 48, &r.0);
        }
        let mut n = 0;
        for g in v6.globals.iter().flatten().filter(|g| g.tentative_until == 0) {
            let at = 64 + 20 * n;
            put_addr(b, at, &g.addr);
            b[at + 16] = g.prefix_len;
            b[at + 17] = g.origin;
            n += 1;
        }
        b[25] = n as u8;
        let mut servers = [UNSPECIFIED; 6];
        let count = self.dns_servers(&mut servers);
        for (k, s) in servers[..count].iter().enumerate() {
            put_addr(b, 144 + 16 * k, s);
        }
        b[24] = count as u8;
        proto::STATUS_SIZE
    }

    fn ping(&mut self, pending: Pending, to: Addr) {
        if !self.reachable(&to) {
            return reply_err(pending, ENETUNREACH);
        }
        let Some(slot) = self.pings.iter().position(Option::is_none) else {
            return reply_err(pending, ENOMEM);
        };
        self.ping_seq = self.ping_seq.wrapping_add(1);
        let mut p = Ping {
            pending,
            to,
            seq: self.ping_seq,
            sent_at: 0,
            deadline: uptime_ms() + 3000,
            sent: false,
        };
        p.sent = self.send_echo(&mut p);
        self.pings[slot] = Some(p);
    }

    fn connect(&mut self, pending: Pending, to: Addr, port: u16, timeout: u64) {
        if !self.reachable(&to) {
            return reply_err(pending, ENETUNREACH);
        }
        tcp::connect(self, pending, to, port, timeout)
    }

    /// Whether a request concerns only connections inside this computer,
    /// which work without a network.
    fn on_loopback(&self, msg: &Message, badge: u64) -> bool {
        let d = &msg.data;
        match msg.label {
            proto::TCP_CONNECT => loopback::is_loopback(&v4_mapped(d[0] as u32)),
            proto::TCP_CONNECT6 => loopback::is_loopback(&addr_from_words(d[0], d[1])),
            proto::TCP_LISTEN => d[1] & proto::LISTEN_LOCAL != 0,
            proto::TCP_SEND | proto::TCP_RECV | proto::TCP_CLOSE | proto::TCP_ACCEPT => {
                tcp::on_loopback(self, badge, Some(d[0]))
            }
            proto::NET_WAIT => tcp::on_loopback(self, badge, None),
            _ => false,
        }
    }

    fn request(&mut self, clients: &mut Clients, msg: &Message, pending: Pending) {
        let badge = pending.badge;
        if badge & proto::BADGE_LOOK != 0 && !proto::look_allows(msg.label) {
            println!("netd: refused request {} from a look-only client", msg.label);
            return reply_err(pending, EPERM);
        }
        if msg.label == proto::NET_ATTACH {
            let r = if msg.cap == NO_CAP {
                Err(EINVAL)
            } else {
                clients.attach(badge, msg.cap as Handle)
            };
            return match r {
                Ok(()) => reply_ok(pending, &[]),
                Err(e) => reply_err(pending, e),
            };
        }
        let Some(buf) = clients.buffer(badge) else { return reply_err(pending, EINVAL) };
        match msg.label {
            proto::NET_PUBLISH | proto::NET_UNPUBLISH if badge & proto::BADGE_PUBLISH == 0 => {
                reply_err(pending, EPERM)
            }
            proto::NET_PUBLISH => {
                let mut mac = [0u8; 6];
                for (i, b) in mac.iter_mut().enumerate() {
                    *b = (msg.data[2] >> (8 * i)) as u8;
                }
                let (Ok(outer), Ok(inner)) =
                    (u16::try_from(msg.data[0]), u16::try_from(msg.data[1]))
                else {
                    return reply_err(pending, EINVAL);
                };
                match self.publish(badge, outer, inner, mac) {
                    Ok(()) => reply_ok(pending, &[]),
                    Err(e) => reply_err(pending, e),
                }
            }
            proto::NET_UNPUBLISH => {
                let Ok(outer) = u16::try_from(msg.data[0]) else {
                    return reply_err(pending, EINVAL);
                };
                let n = self.unpublish(badge, outer);
                reply_ok(pending, &[n as u64])
            }
            proto::PORT_OPEN => {
                let mut mac = [0u8; 6];
                for (i, b) in mac.iter_mut().enumerate() {
                    *b = (msg.data[0] >> (8 * i)) as u8;
                }
                let Some(kind) = switch::Kind::from_code(msg.data[1]) else {
                    return reply_err(pending, EINVAL);
                };
                if msg.cap == NO_CAP
                    || mac == self.mac
                    || nat::GATEWAYS.contains(&mac)
                    || !self.sw.open(badge, kind, mac, msg.cap as Handle)
                {
                    return reply_err(pending, EINVAL);
                }
                if kind == switch::Kind::External {
                    // The wire has to deliver this machine's frames too.
                    let mut all = Message::new(proto::NIC_ALL_FRAMES);
                    all.data[0] = 1;
                    let _ = ipc::call(NIC, &mut all);
                }
                println!(
                    "netd: {} switch port for {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                    kind.name(),
                    mac[0],
                    mac[1],
                    mac[2],
                    mac[3],
                    mac[4],
                    mac[5]
                );
                return reply_ok(pending, &[]);
            }
            proto::PORT_SEND => {
                let n = msg.data[0] as usize;
                if !(14..=MTU + ETH_HEADER).contains(&n)
                    || n > buf.len()
                    || self.sw.port(badge).is_none()
                {
                    return reply_err(pending, EINVAL);
                }
                let mut frame = [0u8; MTU + ETH_HEADER];
                frame[..n].copy_from_slice(&buf[..n]);
                // A port may only send with its own address.
                if self.sw.port(badge).is_some_and(|p| frame[6..12] != p.mac) {
                    return reply_err(pending, EINVAL);
                }
                let route =
                    self.sw.forward(&frame[..n], Some(badge), false, self.mac, nat::GATEWAYS);
                reply_ok(pending, &[]);
                // A Wi-Fi network takes frames from the joined card's own
                // address only: a machine reaches it through NAT.
                if route.wire && !self.links.on_wifi() {
                    self.nic[..n].copy_from_slice(&frame[..n]);
                    self.wire_send(n);
                }
                if route.local {
                    self.frame_input(&frame[..n]);
                }
                if let Some(kind) = route.gateway {
                    self.gateway_input(kind, &frame[..n]);
                }
                return;
            }
            proto::PORT_RECV => {
                let Some(port) = self.sw.port(badge) else { return reply_err(pending, EINVAL) };
                let n = port.pop(buf);
                return reply_ok(pending, &[n as u64]);
            }
            _ => {}
        }
        if msg.label == proto::NET_INFO {
            let v = if self.has_v4_lease() {
                [self.ip as u64, self.mask as u64, self.gateway as u64, self.dns4[0] as u64]
            } else {
                [0; 4]
            };
            return reply_ok(pending, &v);
        }
        if msg.label == proto::NET_SET_DISCOVERY {
            if !proto::is_admin(pending.badge) {
                return reply_err(pending, EPERM);
            }
            return match self.lan_set_consent(msg.data[0] == 1) {
                Ok(()) => reply_ok(pending, &[]),
                Err(e) => reply_err(pending, e),
            };
        }
        if msg.label == proto::NET_DEVICES {
            let n = self.lan_records(buf);
            return reply_ok(pending, &[n as u64, self.lan.consent as u64]);
        }
        if msg.label == proto::NET_LISTENING {
            let n = tcp::listening(self, buf);
            return reply_ok(pending, &[n as u64]);
        }
        if msg.label == proto::NET_COUNTERS {
            let get = |c: &AtomicU64| c.load(Ordering::Relaxed);
            let online = u64::from(self.has_v4_lease() || self.v6.global().is_some());
            let words = [get(&RX_BYTES), get(&TX_BYTES), get(&RX_FRAMES), get(&TX_FRAMES), online];
            return reply_ok(pending, &words);
        }
        if msg.label == proto::NET_STATUS {
            let n = self.status(buf);
            return reply_ok(pending, &[n as u64]);
        }
        if (proto::FW_STATUS..=proto::FW_SET_PING).contains(&msg.label) {
            return self.firewall_request(msg, pending, buf);
        }
        if msg.label == proto::NET_IPV4_SET {
            return self.ipv4_request(msg, pending);
        }
        // IPv4 (DHCP) or IPv6 (a global address) must be up, except for
        // connections inside this computer.
        if !self.on_loopback(msg, badge) && !self.has_v4_lease() && self.v6.global().is_none() {
            return reply_err(pending, ENETDOWN);
        }
        let d = &msg.data;
        match msg.label {
            proto::NET_RESOLVE | proto::NET_RESOLVE_ALL => {
                let len = d[0] as usize;
                if len > 253 || len > buf.len() {
                    return reply_err(pending, EINVAL);
                }
                let mut name = [0u8; 253];
                name[..len].copy_from_slice(&buf[..len]);
                let server = (d[1] != 0).then(|| {
                    let port = if d[2] != 0 { d[2] as u16 } else { 53 };
                    (v4_mapped(d[1] as u32), port)
                });
                let legacy = msg.label == proto::NET_RESOLVE;
                self.resolve(pending, &name[..len], server, legacy, buf)
            }
            proto::UDP_EXCHANGE => {
                let len = d[0] as usize;
                if len > udp::MAX_DATA || 16 + len > buf.len() {
                    return reply_err(pending, EINVAL);
                }
                let mut to = [0u8; 16];
                to.copy_from_slice(&buf[..16]);
                let mut data = [0u8; udp::MAX_DATA];
                data[..len].copy_from_slice(&buf[16..16 + len]);
                self.udp_exchange(pending, to, d[1] as u16, &data[..len], d[2], buf)
            }
            proto::UDP_OPEN => self.udp_open(pending, d[0] as u16),
            proto::UDP_SENDTO => {
                let len = d[1] as usize;
                if len > udpsock::MAX_DATA || 16 + len > buf.len() {
                    return reply_err(pending, EINVAL);
                }
                let mut to = [0u8; 16];
                to.copy_from_slice(&buf[..16]);
                let mut data = [0u8; udpsock::MAX_DATA];
                data[..len].copy_from_slice(&buf[16..16 + len]);
                self.udp_sendto(pending, d[0], to, d[2] as u16, &data[..len])
            }
            proto::UDP_RECVFROM => self.udp_recvfrom(pending, d[0], d[1] as usize, buf),
            proto::UDP_CLOSE => self.udp_close(pending, d[0]),
            proto::NET_PING => self.ping(pending, v4_mapped(d[0] as u32)),
            proto::NET_PING6 => self.ping(pending, addr_from_words(d[0], d[1])),
            proto::TCP_CONNECT => self.connect(pending, v4_mapped(d[0] as u32), d[1] as u16, d[2]),
            proto::TCP_CONNECT6 => {
                self.connect(pending, addr_from_words(d[0], d[1]), d[2] as u16, d[3])
            }
            proto::TCP_SEND => {
                let n = (msg.data[1] as usize).min(buf.len());
                tcp::send(self, pending, msg.data[0], &buf[..n])
            }
            proto::TCP_RECV => {
                let nowait = msg.data[2] & proto::NOWAIT != 0;
                tcp::recv(self, pending, msg.data[0], msg.data[1] as usize, nowait, buf)
            }
            proto::TCP_CLOSE => tcp::close(self, pending, msg.data[0]),
            proto::TCP_KEEPALIVE => tcp::keepalive(self, pending, msg.data[0], msg.data[1] != 0),
            proto::TCP_LISTEN => {
                let local = msg.data[1] & proto::LISTEN_LOCAL != 0;
                tcp::listen(self, pending, msg.data[0] as u16, local)
            }
            proto::TCP_ACCEPT => {
                tcp::accept(self, pending, msg.data[0], msg.data[1] & proto::NOWAIT != 0)
            }
            proto::NET_WAIT => {
                let (r, w) = self.ready(badge, msg.data[0]);
                if r != 0 || w != 0 || msg.data[1] == 0 {
                    return reply_ok(pending, &[r, w]);
                }
                // One wait per client: a new one replaces an older one.
                if let Some(old) =
                    self.waits.iter().position(|w| w.is_some_and(|w| w.pending.badge == badge))
                {
                    let w = self.waits[old].take().unwrap();
                    reply_ok(w.pending, &[0, 0]);
                }
                let Some(slot) = self.waits.iter().position(Option::is_none) else {
                    return reply_err(pending, ENOMEM);
                };
                let deadline = uptime_ms().saturating_add(msg.data[1]);
                self.waits[slot] = Some(Wait { pending, want_write: msg.data[0], deadline });
                self.arm_waits(uptime_ms());
            }
            _ => reply_err(pending, EINVAL),
        }
    }
}

/// TCP sockets with their buffers: too large for the stack, so static.
static mut SOCKETS: tcp::Sockets = tcp::Sockets::new();
/// UDP sockets with their queues, static for the same reason.
static mut UDP_SOCKETS: udpsock::Sockets = udpsock::Sockets::new();
static mut STACK: Option<Stack> = None;
static mut SWITCH: switch::Switch = switch::Switch::new();

fn main() -> i32 {
    // Start argument 0, bit 0: the network test's loss test (tcp::LOSS_PORT).
    if libfoddi::start_args()[0] & 1 != 0 {
        tcp::LOSS_TEST.store(true, core::sync::atomic::Ordering::Relaxed);
        println!("netd: loss test: dropping data segments to and from port {}", tcp::LOSS_PORT);
    }
    // Share a buffer with the drivers and learn our MAC.
    let setup = link::Links::connect();
    let links = match setup {
        Ok(l) => l,
        Err(e) => {
            println!("netd: no network card: error {e}");
            // Stay and answer "no device": clients must not wait forever.
            let mut msg = Message::new(0);
            let Ok(mut token) = ipc::recv(ENDPOINT, &mut msg) else { return 1 };
            loop {
                let _ = ipc::reply(token, &Message::new(ENODEV as u64));
                match ipc::recv(ENDPOINT, &mut msg) {
                    Ok(t) => token = t,
                    Err(_) => return 1,
                }
            }
        }
    };
    let mac = links.mac();
    let mut seed = [0u8; 4];
    random(&mut seed);
    // SAFETY: mapped above, writable, BUF_SIZE bytes, used only by the stack.
    let nic = unsafe { core::slice::from_raw_parts_mut(NIC_BUF_ADDR as *mut u8, BUF_SIZE) };
    // SAFETY: single-threaded; the stack lives in a static because it is
    // large (socket buffers) and is only reached through this reference.
    let stack = unsafe {
        let slot = &mut *core::ptr::addr_of_mut!(STACK);
        slot.insert(Stack {
            nic,
            links,
            mac,
            ip: 0,
            mask: 0,
            gateway: 0,
            dns4: [0; 3],
            dhcp: DhcpState::Discovering,
            dhcp_xid: u32::from_le_bytes(seed),
            dhcp_server: 0,
            dhcp_offer: 0,
            dhcp_next_send: 0,
            dhcp_interval: 2000,
            dhcp_tries: 0,
            lease_start: uptime_ms(),
            lease: u32::MAX,
            t1: 0,
            t2: 0,
            arp: [(0, [0; 6]); 16],
            arp_next: 0,
            ip_id: 0,
            pings: [None; 8],
            ping_seq: 0,
            dns: dns::Resolver::new(),
            udp: udp::Exchanges::new(),
            udps: &mut *core::ptr::addr_of_mut!(UDP_SOCKETS),
            v6: ipv6::State::new(mac),
            dhcp6: dhcp6::Client::new(),
            fw: Firewall::new(),
            fw_closed: Firewall::new(),
            disk: None,
            fw_line_second: 0,
            fw_lines: 0,
            waits: [None; 8],
            wait_timer: 0,
            // SAFETY: the only reference to SOCKETS, held by the stack.
            tcp: &mut *core::ptr::addr_of_mut!(SOCKETS),
            // SAFETY: the only reference to SWITCH, held by the stack.
            sw: &mut *core::ptr::addr_of_mut!(SWITCH),
            nat: nat::Nat::new(),
            lan: lan::Lan::new(),
        })
    };
    if ipc::notify_bind(ENDPOINT, EVENTS).is_err() {
        println!("netd: cannot bind events");
        return 1;
    }
    // The saved rules apply before the computer has an address.
    stack.firewall_load();
    match stack.ipv4_load() {
        Some(c) => {
            println!("netd: ready, firewall on (inbound closed), IPv4 address set by hand");
            stack.set_manual(c);
        }
        None => {
            println!("netd: ready, firewall on (inbound closed), asking for an address with DHCP");
            stack.dhcp_send(1);
        }
    }
    println!("netd: IPv6 link-local {} (being checked)", Fmt6(&stack.v6.link_local));
    stack.ipv6_start();
    let _ = ipc::notify_after(EVENTS, EV_TIMER, TICK_MS);
    // Frames may have arrived before the bind.
    stack.drain();

    let mut clients = Clients::new(CLIENTS_BASE);
    let mut msg = Message::new(0);
    loop {
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == NOTIFICATION {
            let bits = msg.data[0];
            if bits & EV_LINK != 0 {
                stack.links_changed();
            }
            if bits & EV_FRAMES != 0 {
                stack.drain();
                loopback::run(stack);
                stack.check_waits(uptime_ms());
            }
            if bits & EV_TIMER != 0 {
                stack.tick();
                let _ = ipc::notify_after(EVENTS, EV_TIMER, TICK_MS);
            }
            if bits & EV_WAIT != 0 {
                let now = uptime_ms();
                stack.wait_timer = 0;
                stack.check_waits(now);
                stack.arm_waits(now);
            }
            continue;
        }
        stack.request(&mut clients, &msg, Pending { token, badge });
        loopback::run(stack);
        // A request (a send, a close) can make other sockets ready.
        stack.check_waits(uptime_ms());
    }
}

/// A manual IPv4 setting that can work: a unicast address, a netmask of
/// contiguous ones (/1 to /32), a gateway (if any) inside the network.
fn valid_manual(c: &proto::Config) -> bool {
    let (a, m, g) = (c.address.0, c.netmask.0, c.gateway.0);
    let contiguous = m != 0 && (!m).wrapping_add(1) & !m == 0;
    let unicast = a != 0 && a >> 28 < 14 && a >> 24 != 127;
    contiguous && unicast && (g == 0 || (g & m == a & m && g != a))
}

/// Reads `FoddiOS/network.conf` (see `Stack::ipv4_load`).
fn parse_ipv4_conf(text: &str) -> Option<proto::Config> {
    let mut manual = false;
    let mut c = proto::Config {
        address: proto::Ipv4(0),
        netmask: proto::Ipv4(0),
        gateway: proto::Ipv4(0),
        dns: proto::Ipv4(0),
    };
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        match k.trim() {
            "ipv4" => manual = v == "manual",
            "address" => {
                let (a, p) = v.split_once('/')?;
                c.address = proto::Ipv4::parse(a)?;
                c.netmask = proto::Ipv4::mask(p.parse().ok().filter(|p| (1..=32).contains(p))?);
            }
            "gateway" => c.gateway = proto::Ipv4::parse(v)?,
            "dns" => c.dns = proto::Ipv4::parse(v)?,
            _ => {}
        }
    }
    (manual && valid_manual(&c)).then_some(c)
}

/// A short text line built with `write!`.
struct Line {
    buf: [u8; 192],
    len: usize,
}

impl Line {
    fn new() -> Line {
        Line { buf: [0; 192], len: 0 }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl core::fmt::Write for Line {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let b = s.as_bytes();
        let end = self.len + b.len();
        if end > self.buf.len() {
            return Err(core::fmt::Error);
        }
        self.buf[self.len..end].copy_from_slice(b);
        self.len = end;
        Ok(())
    }
}
