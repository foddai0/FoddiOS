//! `netd`: the network stack. Written from the RFCs (Ethernet II, ARP 826,
//! IPv4 791, ICMP 792, UDP 768, DHCP 2131/2132, DNS 1035, TCP 793/9293).
//!
//! It talks to the network card driver through the NIC protocol and serves
//! programs through the protocol in `libfoddi::net`. One thread: a single
//! endpoint receives client calls and, through a bound notification, the
//! driver's "frames waiting" signal (bit 0) and a 100 ms timer (bit 1).
//! Calls that wait for the network keep their reply token and are answered
//! later.
//!
//! Capabilities: 0 = netd endpoint (receive), 1 = NIC endpoint (send),
//! 2 = event notification (all rights).
//!
//! Limits: one interface, IPv4 only, in-order receive (out-of-order segments are dropped and
//! retransmitted by the peer), fixed retransmission timeout with backoff.

#![no_std]
#![no_main]

mod switch;
mod tcp;
mod wire;

use libfoddi::fs::{BUF_SIZE, Clients};
use libfoddi::ipc::{self, Handle, Message, NO_CAP, NOTIFICATION};
use libfoddi::net::{self as proto, ENETDOWN, ETIMEDOUT};
use libfoddi::println;
use libfoddi::syscall::{EINVAL, ENODEV, ENOMEM, uptime_ms};
use wire::*;

libfoddi::entry!(main);

const ENDPOINT: Handle = 0;
const NIC: Handle = 1;
const EVENTS: Handle = 2;
const EV_FRAMES: u64 = 1;
const EV_TIMER: u64 = 2;
const TICK_MS: u64 = 100;

const NIC_BUF_ADDR: u64 = 0x1000_0000;
const CLIENTS_BASE: u64 = 0x4000_0000;

const ETH_HEADER: usize = 14;
const IP_HEADER: usize = 20;
const MTU: usize = 1500;
const BROADCAST_MAC: [u8; 6] = [0xff; 6];
const BROADCAST_IP: u32 = 0xffff_ffff;

const PROTO_ICMP: u8 = 1;
const PROTO_TCP: u8 = 6;
const PROTO_UDP: u8 = 17;

const DHCP_CLIENT_PORT: u16 = 68;
const DHCP_SERVER_PORT: u16 = 67;
const DNS_LOCAL_PORT_BASE: u16 = 53000;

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

#[derive(Clone, Copy, PartialEq)]
enum DhcpState {
    Discovering,
    Requesting,
    Bound,
}

#[derive(Clone, Copy)]
struct Ping {
    pending: Pending,
    to: u32,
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

#[derive(Clone, Copy)]
struct DnsQuery {
    pending: Pending,
    id: u16,
    server: u32,
    port: u16,
    name: [u8; 254],
    name_len: usize,
    next_send: u64,
    tries: u32,
}

pub struct Stack {
    nic: &'static mut [u8],
    pub mac: [u8; 6],
    pub ip: u32,
    mask: u32,
    gateway: u32,
    dns: u32,
    dhcp: DhcpState,
    dhcp_xid: u32,
    dhcp_server: u32,
    dhcp_offer: u32,
    dhcp_next_send: u64,
    arp: [(u32, [u8; 6]); 16],
    arp_next: usize,
    ip_id: u16,
    pings: [Option<Ping>; 8],
    ping_seq: u16,
    queries: [Option<DnsQuery>; 8],
    dns_id: u16,
    waits: [Option<Wait>; 8],
    pub tcp: &'static mut tcp::Sockets,
    /// The virtual switch for virtual machines' network cards.
    sw: &'static mut switch::Switch,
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
    fn send_frame(&mut self, len: usize) {
        if self.sw.has_ports() && !self.sw.forward(&self.nic[..len], None, false, self.mac).wire {
            return;
        }
        self.wire_send(len);
    }

    /// Sends the frame in the NIC buffer on the physical card.
    fn wire_send(&mut self, len: usize) {
        let mut msg = Message::new(proto::NIC_SEND);
        msg.data[0] = len as u64;
        let _ = ipc::call(NIC, &mut msg);
    }

    fn eth_header(&mut self, dst: [u8; 6], ethertype: u16) {
        self.nic[0..6].copy_from_slice(&dst);
        self.nic[6..12].copy_from_slice(&self.mac);
        put16(self.nic, 12, ethertype);
    }

    fn arp_request(&mut self, target: u32) {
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

    // ------------------------------------------------------------- DHCP

    fn dhcp_send(&mut self, kind: u8) {
        let mut d = [0u8; 300];
        d[0] = 1; // BOOTREQUEST
        d[1] = 1; // Ethernet
        d[2] = 6;
        put32(&mut d, 4, self.dhcp_xid);
        put16(&mut d, 10, 0x8000); // ask for broadcast replies: we have no address yet
        d[28..34].copy_from_slice(&self.mac);
        put32(&mut d, 236, 0x6382_5363);
        let mut o = 240;
        let mut opt = |d: &mut [u8; 300], code: u8, value: &[u8]| {
            d[o] = code;
            d[o + 1] = value.len() as u8;
            d[o + 2..o + 2 + value.len()].copy_from_slice(value);
            o += 2 + value.len();
        };
        opt(&mut d, 53, &[kind]);
        opt(&mut d, 55, &[1, 3, 6]); // ask for netmask, router, DNS
        if kind == 3 {
            opt(&mut d, 50, &self.dhcp_offer.to_be_bytes());
            opt(&mut d, 54, &self.dhcp_server.to_be_bytes());
        }
        d[o] = 255;
        let len = o + 1;
        let saved = self.ip;
        self.ip = 0;
        self.send_udp(BROADCAST_IP, DHCP_CLIENT_PORT, DHCP_SERVER_PORT, &d[..len]);
        self.ip = saved;
        self.dhcp_next_send = uptime_ms() + 2000;
    }

    fn dhcp_input(&mut self, d: &[u8]) {
        if d.len() < 240 || d[0] != 2 || be32(d, 4) != self.dhcp_xid || be32(d, 236) != 0x6382_5363
        {
            return;
        }
        let yiaddr = be32(d, 16);
        let (mut kind, mut mask, mut router, mut dns, mut server) = (0, 0, 0, 0, 0);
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
                (6, l) if l >= 4 => dns = be32(v, 0),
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
                self.dhcp_send(3);
            }
            (DhcpState::Requesting, 5) => {
                self.ip = yiaddr;
                self.mask = mask;
                self.gateway = router;
                self.dns = dns;
                self.dhcp = DhcpState::Bound;
                println!(
                    "netd: DHCP lease {}, netmask {}, gateway {}, DNS {}",
                    proto::Ipv4(self.ip),
                    proto::Ipv4(mask),
                    proto::Ipv4(router),
                    proto::Ipv4(dns)
                );
                // Learn the gateway's address early.
                self.arp_request(router);
            }
            (DhcpState::Requesting, 6) => {
                self.dhcp = DhcpState::Discovering;
                self.dhcp_send(1);
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------- ICMP

    fn send_echo(&mut self, p: &mut Ping) -> bool {
        let mut m = [0u8; 40];
        m[0] = 8; // echo request
        put16(&mut m, 4, 0x4644);
        put16(&mut m, 6, p.seq);
        for (i, b) in m[8..].iter_mut().enumerate() {
            *b = b'a' + (i % 26) as u8;
        }
        let c = checksum(&m);
        put16(&mut m, 2, c);
        p.sent_at = uptime_ms();
        self.send_ip(p.to, PROTO_ICMP, &m)
    }

    fn icmp_input(&mut self, src: u32, m: &[u8]) {
        if m.len() < 8 || checksum(m) != 0 {
            return;
        }
        match m[0] {
            0 if be16(m, 4) == 0x4644 => {
                let seq = be16(m, 6);
                for slot in self.pings.iter_mut() {
                    if let Some(p) = slot
                        && p.seq == seq
                        && p.to == src
                    {
                        reply_ok(p.pending, &[uptime_ms() - p.sent_at]);
                        *slot = None;
                    }
                }
            }
            8 => {
                // Answer echo requests addressed to us.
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

    // -------------------------------------------------------------- DNS

    fn dns_send(&mut self, q: &mut DnsQuery) {
        let mut d = [0u8; 300];
        put16(&mut d, 0, q.id);
        put16(&mut d, 2, 0x0100); // recursion desired
        put16(&mut d, 4, 1);
        let mut o = 12;
        for label in q.name[..q.name_len].split(|&c| c == b'.').filter(|l| !l.is_empty()) {
            let l = label.len().min(63);
            d[o] = l as u8;
            d[o + 1..o + 1 + l].copy_from_slice(&label[..l]);
            o += 1 + l;
        }
        d[o] = 0;
        put16(&mut d, o + 1, 1); // type A
        put16(&mut d, o + 3, 1); // class IN
        let len = o + 5;
        q.tries += 1;
        q.next_send = uptime_ms() + 1000;
        let port = DNS_LOCAL_PORT_BASE + (q.id % 1000);
        self.send_udp(q.server, port, q.port, &d[..len]);
    }

    fn dns_input(&mut self, d: &[u8]) {
        if d.len() < 12 {
            return;
        }
        let id = be16(d, 0);
        let Some(slot) = self.queries.iter_mut().find(|q| q.is_some_and(|q| q.id == id)) else {
            return;
        };
        let q = slot.take().unwrap();
        let flags = be16(d, 2);
        let answers = be16(d, 6);
        if flags & 0x8000 == 0 || flags & 0xf != 0 {
            reply_err(q.pending, libfoddi::syscall::ENOENT);
            return;
        }
        // Skip the question, then look for an A record among the answers.
        let skip_name = |mut o: usize| -> Option<usize> {
            loop {
                let l = *d.get(o)? as usize;
                if l == 0 {
                    return Some(o + 1);
                }
                if l & 0xc0 == 0xc0 {
                    return Some(o + 2);
                }
                o += 1 + l;
            }
        };
        let mut o = match skip_name(12) {
            Some(o) => o + 4,
            None => return reply_err(q.pending, EINVAL),
        };
        for _ in 0..answers {
            let Some(n) = skip_name(o) else { break };
            if n + 10 > d.len() {
                break;
            }
            let (kind, rdlen) = (be16(d, n), be16(d, n + 8) as usize);
            if kind == 1 && rdlen == 4 && n + 14 <= d.len() {
                reply_ok(q.pending, &[be32(d, n + 10) as u64]);
                return;
            }
            o = n + 10 + rdlen;
        }
        reply_err(q.pending, libfoddi::syscall::ENOENT);
    }

    // -------------------------------------------------------------- input

    fn udp_input(&mut self, src: u32, u: &[u8]) {
        if u.len() < 8 {
            return;
        }
        let (dst_port, len) = (be16(u, 2), (be16(u, 4) as usize).min(u.len()));
        let data = &u[8..len.max(8)];
        if dst_port == DHCP_CLIENT_PORT {
            self.dhcp_input(data);
        } else if (DNS_LOCAL_PORT_BASE..DNS_LOCAL_PORT_BASE + 1000).contains(&dst_port) {
            let _ = src;
            self.dns_input(data);
        }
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
                self.learn(sender_ip, sender);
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
                let payload = &p[ihl..total];
                match p[9] {
                    PROTO_ICMP => self.icmp_input(src, payload),
                    PROTO_UDP => self.udp_input(src, payload),
                    PROTO_TCP => tcp::input(self, src, dst, payload),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Fetches and handles every frame the driver holds.
    fn drain(&mut self) {
        let mut frame = [0u8; 1600];
        loop {
            let mut msg = Message::new(proto::NIC_RECV);
            if ipc::call(NIC, &mut msg).is_err() || msg.label != 0 || msg.data[0] == 0 {
                return;
            }
            let n = (msg.data[0] as usize).min(frame.len());
            frame[..n].copy_from_slice(&self.nic[..n]);
            if self.sw.has_ports() && !self.sw.forward(&frame[..n], None, true, self.mac).local {
                continue;
            }
            self.frame_input(&frame[..n]);
        }
    }

    /// Periodic work: DHCP retries, pings and DNS queries waiting for ARP
    /// or for an answer, TCP retransmissions.
    fn tick(&mut self) {
        let now = uptime_ms();
        if self.dhcp != DhcpState::Bound && now >= self.dhcp_next_send {
            self.dhcp_send(if self.dhcp == DhcpState::Discovering { 1 } else { 3 });
        }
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
        for i in 0..self.queries.len() {
            let Some(mut q) = self.queries[i] else { continue };
            if now >= q.next_send {
                if q.tries >= 4 {
                    reply_err(q.pending, ETIMEDOUT);
                    self.queries[i] = None;
                    continue;
                }
                self.dns_send(&mut q);
            }
            self.queries[i] = Some(q);
        }
        tcp::tick(self, now);
        self.check_waits(now);
    }

    /// Answers the `NET_WAIT` calls whose sockets became ready or whose
    /// time ran out.
    fn check_waits(&mut self, now: u64) {
        for i in 0..self.waits.len() {
            let Some(w) = self.waits[i] else { continue };
            let (r, wr) = tcp::ready(self, w.pending.badge, w.want_write);
            if r != 0 || wr != 0 || now >= w.deadline {
                reply_ok(w.pending, &[r, wr]);
                self.waits[i] = None;
            }
        }
    }

    // ------------------------------------------------------------ clients

    fn request(&mut self, clients: &mut Clients, msg: &Message, pending: Pending) {
        let badge = pending.badge;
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
            proto::PORT_OPEN => {
                let mut mac = [0u8; 6];
                for (i, b) in mac.iter_mut().enumerate() {
                    *b = (msg.data[0] >> (8 * i)) as u8;
                }
                if msg.cap == NO_CAP
                    || mac == self.mac
                    || !self.sw.open(badge, mac, msg.cap as Handle)
                {
                    return reply_err(pending, EINVAL);
                }
                println!(
                    "netd: switch port for {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                    mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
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
                let route = self.sw.forward(&frame[..n], Some(badge), false, self.mac);
                reply_ok(pending, &[]);
                if route.wire {
                    self.nic[..n].copy_from_slice(&frame[..n]);
                    self.wire_send(n);
                }
                if route.local {
                    self.frame_input(&frame[..n]);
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
            let bound = self.dhcp == DhcpState::Bound;
            let v = if bound {
                [self.ip as u64, self.mask as u64, self.gateway as u64, self.dns as u64]
            } else {
                [0; 4]
            };
            return reply_ok(pending, &v);
        }
        if self.dhcp != DhcpState::Bound {
            return reply_err(pending, ENETDOWN);
        }
        match msg.label {
            proto::NET_RESOLVE => {
                let len = msg.data[0] as usize;
                let Some(slot) = self.queries.iter().position(Option::is_none) else {
                    return reply_err(pending, ENOMEM);
                };
                if len == 0 || len > 253 || len > buf.len() {
                    return reply_err(pending, EINVAL);
                }
                self.dns_id = self.dns_id.wrapping_add(1);
                let mut q = DnsQuery {
                    pending,
                    id: self.dns_id,
                    server: if msg.data[1] != 0 { msg.data[1] as u32 } else { self.dns },
                    port: if msg.data[2] != 0 { msg.data[2] as u16 } else { 53 },
                    name: [0; 254],
                    name_len: len,
                    next_send: 0,
                    tries: 0,
                };
                q.name[..len].copy_from_slice(&buf[..len]);
                self.dns_send(&mut q);
                self.queries[slot] = Some(q);
            }
            proto::NET_PING => {
                let Some(slot) = self.pings.iter().position(Option::is_none) else {
                    return reply_err(pending, ENOMEM);
                };
                self.ping_seq = self.ping_seq.wrapping_add(1);
                let mut p = Ping {
                    pending,
                    to: msg.data[0] as u32,
                    seq: self.ping_seq,
                    sent_at: 0,
                    deadline: uptime_ms() + 3000,
                    sent: false,
                };
                p.sent = self.send_echo(&mut p);
                self.pings[slot] = Some(p);
            }
            proto::TCP_CONNECT => {
                tcp::connect(self, pending, msg.data[0] as u32, msg.data[1] as u16)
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
            proto::TCP_LISTEN => tcp::listen(self, pending, msg.data[0] as u16),
            proto::TCP_ACCEPT => {
                tcp::accept(self, pending, msg.data[0], msg.data[1] & proto::NOWAIT != 0)
            }
            proto::NET_WAIT => {
                let (r, w) = tcp::ready(self, badge, msg.data[0]);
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
            }
            _ => reply_err(pending, EINVAL),
        }
    }
}

/// TCP sockets with their buffers: too large for the stack, so static.
static mut SOCKETS: tcp::Sockets = tcp::Sockets::new();
static mut STACK: Option<Stack> = None;
static mut SWITCH: switch::Switch = switch::Switch::new();

fn main() -> i32 {
    // Share a buffer with the driver and learn our MAC.
    let setup = (|| {
        let mem = ipc::mem_create(BUF_SIZE as u64)?;
        ipc::mem_map(mem, NIC_BUF_ADDR)?;
        let mut msg = Message::new(proto::NIC_ATTACH);
        msg.cap = mem as u64;
        ipc::call(NIC, &mut msg)?;
        libfoddi::fs::check(&msg)?;
        let mut msg = Message::new(proto::NIC_INFO);
        ipc::call(NIC, &mut msg)?;
        libfoddi::fs::check(&msg)?;
        Ok::<u64, i64>(msg.data[0])
    })();
    let mac_bits = match setup {
        Ok(m) => m,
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
    let mut mac = [0u8; 6];
    for (i, b) in mac.iter_mut().enumerate() {
        *b = (mac_bits >> (8 * i)) as u8;
    }
    // SAFETY: mapped above, writable, BUF_SIZE bytes, used only by the stack.
    let nic = unsafe { core::slice::from_raw_parts_mut(NIC_BUF_ADDR as *mut u8, BUF_SIZE) };
    // SAFETY: single-threaded; the stack lives in a static because it is
    // large (socket buffers) and is only reached through this reference.
    let stack = unsafe {
        let slot = &mut *core::ptr::addr_of_mut!(STACK);
        slot.insert(Stack {
            nic,
            mac,
            ip: 0,
            mask: 0,
            gateway: 0,
            dns: 0,
            dhcp: DhcpState::Discovering,
            dhcp_xid: 0x464f_0000 | (uptime_ms() as u32 & 0xffff),
            dhcp_server: 0,
            dhcp_offer: 0,
            dhcp_next_send: 0,
            arp: [(0, [0; 6]); 16],
            arp_next: 0,
            ip_id: 0,
            pings: [None; 8],
            ping_seq: 0,
            queries: [None; 8],
            dns_id: uptime_ms() as u16,
            waits: [None; 8],
            // SAFETY: the only reference to SOCKETS, held by the stack.
            tcp: &mut *core::ptr::addr_of_mut!(SOCKETS),
            // SAFETY: the only reference to SWITCH, held by the stack.
            sw: &mut *core::ptr::addr_of_mut!(SWITCH),
        })
    };
    if ipc::notify_bind(ENDPOINT, EVENTS).is_err() {
        println!("netd: cannot bind events");
        return 1;
    }
    println!("netd: ready, asking for an address with DHCP");
    stack.dhcp_send(1);
    let _ = ipc::notify_after(EVENTS, EV_TIMER, TICK_MS);
    // Frames may have arrived before the bind.
    stack.drain();

    let mut clients = Clients::new(CLIENTS_BASE);
    let mut msg = Message::new(0);
    loop {
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == NOTIFICATION {
            let bits = msg.data[0];
            if bits & EV_FRAMES != 0 {
                stack.drain();
                stack.check_waits(uptime_ms());
            }
            if bits & EV_TIMER != 0 {
                stack.tick();
                let _ = ipc::notify_after(EVENTS, EV_TIMER, TICK_MS);
            }
            continue;
        }
        stack.request(&mut clients, &msg, Pending { token, badge });
        // A request (a send, a close) can make other sockets ready.
        stack.check_waits(uptime_ms());
    }
}
