//! The gateways of the internal and NAT switches (ADR-0015).
//!
//! On the internal and NAT switches FoddiOS is a station of its own with
//! a fixed address, the first of the segment:
//! - internal: 192.168.138.1/24, no way out;
//! - NAT: 192.168.137.1/24, and the way out, like the NAT switch of
//!   other hypervisors.
//!
//! The gateway answers ARP for its address and pings, and gives the
//! machines on its segment their address with a small DHCP server (RFC
//! 2131): a machine whose MAC address ends in byte `b` always gets host
//! `100 + b % 100`, so a machine keeps its address across restarts. On
//! the NAT switch the DHCP answer also names the gateway as router and
//! FoddiOS's own DNS server.
//!
//! Network address and port translation (RFC 3022, "NAPT"): a packet from
//! a NAT machine to an address off its segment leaves from FoddiOS's own
//! address, with its source port (UDP, TCP) or echo identifier (ICMP)
//! replaced by one of `MAPPINGS` outer ports from `FIRST_PORT`. Answers
//! to an outer port from the same remote address are translated back and
//! handed to the machine; nothing else from outside reaches the segment,
//! so unasked packets never reach a machine, as with a home router. When
//! every outer port is taken the one used least recently is reused.
//! The firewall is not asked about translated answers: they answer
//! traffic a machine sent, as FoddiOS's own connections do.
//!
//! Published ports (containers, ADR-0056): containersd may publish a TCP
//! port of FoddiOS's own address to a port of a NAT machine. A connection
//! to it from the local network (FoddiOS's IPv4 subnet) is passed to the
//! machine, and the machine's packets from that port leave from it; other
//! sources are dropped. The firewall is not asked: publishing is the
//! user's explicit choice for a running container, and ends with it.

use crate::switch::Kind;
use crate::wire::*;
use crate::{BROADCAST_IP, ETH_HEADER, IP_HEADER, MTU, PROTO_ICMP, PROTO_TCP, PROTO_UDP, Stack};
use libfoddi::println;
use libfoddi::syscall::uptime_ms;

pub const INTERNAL_MAC: [u8; 6] = [0x02, 0xfd, 0, 0, 0xff, 0x02];
pub const NAT_MAC: [u8; 6] = [0x02, 0xfd, 0, 0, 0xff, 0x01];
/// The gateways' addresses, in the order `Switch::forward` takes them.
pub const GATEWAYS: [[u8; 6]; 2] = [INTERNAL_MAC, NAT_MAC];

const INTERNAL_NET: u32 = 0xc0a8_8a00; // 192.168.138.0
const NAT_NET: u32 = 0xc0a8_8900; // 192.168.137.0
const MASK: u32 = 0xffff_ff00;
const LEASE_SECONDS: u32 = 3600;
const DHCP_MAGIC: u32 = 0x6382_5363;

/// Outer ports (and echo identifiers) of translated flows. They are below
/// the range netd's own connections use (49152 and up).
pub const FIRST_PORT: u16 = 40000;
pub const MAPPINGS: usize = 128;

/// One translated flow; `proto` 0 marks a free entry. Its index gives
/// the outer port.
#[derive(Clone, Copy)]
struct Mapping {
    proto: u8,
    inner_mac: [u8; 6],
    inner_ip: u32,
    inner_port: u16,
    remote: u32,
    used_ms: u64,
}

const FREE: Mapping =
    Mapping { proto: 0, inner_mac: [0; 6], inner_ip: 0, inner_port: 0, remote: 0, used_ms: 0 };

/// Ports published at once, over all clients.
pub const PUBLISHED: usize = 16;

/// A published port: TCP `outer` of FoddiOS to `inner_port` of a NAT
/// machine; `outer` 0 marks a free entry.
#[derive(Clone, Copy)]
struct Publish {
    outer: u16,
    inner_mac: [u8; 6],
    inner_ip: u32,
    inner_port: u16,
    badge: u64,
}

const NO_PUBLISH: Publish =
    Publish { outer: 0, inner_mac: [0; 6], inner_ip: 0, inner_port: 0, badge: 0 };

pub struct Nat {
    map: [Mapping; MAPPINGS],
    published: [Publish; PUBLISHED],
    /// Leases already announced on the system log (one bit per host).
    told: [u128; 2],
}

impl Nat {
    pub const fn new() -> Nat {
        Nat { map: [FREE; MAPPINGS], published: [NO_PUBLISH; PUBLISHED], told: [0; 2] }
    }

    /// Whether TCP port `outer` is published to a machine.
    pub fn is_published(&self, outer: u16) -> bool {
        self.published_to(outer).is_some()
    }

    fn published_to(&self, outer: u16) -> Option<Publish> {
        self.published.iter().find(|p| p.outer != 0 && p.outer == outer).copied()
    }

    fn published_from(&self, inner_ip: u32, inner_port: u16) -> Option<Publish> {
        self.published
            .iter()
            .find(|p| p.outer != 0 && p.inner_ip == inner_ip && p.inner_port == inner_port)
            .copied()
    }

    /// The outer port for a flow, made or refreshed.
    fn outer(&mut self, m: Mapping) -> u16 {
        let same = |e: &Mapping| {
            e.proto == m.proto
                && e.inner_ip == m.inner_ip
                && e.inner_port == m.inner_port
                && e.remote == m.remote
        };
        let i = match self.map.iter().position(same) {
            Some(i) => i,
            None => match self.map.iter().position(|e| e.proto == 0) {
                Some(i) => i,
                None => {
                    let oldest = self.map.iter().enumerate().min_by_key(|(_, e)| e.used_ms);
                    oldest.map_or(0, |(i, _)| i)
                }
            },
        };
        self.map[i] = m;
        FIRST_PORT + i as u16
    }

    fn inbound(&mut self, proto: u8, remote: u32, port: u16) -> Option<Mapping> {
        let i = port.checked_sub(FIRST_PORT)? as usize;
        let e = self.map.get_mut(i)?;
        if e.proto != proto || e.remote != remote {
            return None;
        }
        e.used_ms = uptime_ms();
        Some(*e)
    }
}

/// The gateway's MAC and address on switch `kind`.
fn segment(kind: Kind) -> Option<([u8; 6], u32)> {
    match kind {
        Kind::External => None,
        Kind::Internal => Some((INTERNAL_MAC, INTERNAL_NET | 1)),
        Kind::Nat => Some((NAT_MAC, NAT_NET | 1)),
    }
}

/// The address a machine with `mac` gets on the segment of `gateway`.
fn lease_for(gateway: u32, mac: &[u8]) -> u32 {
    (gateway & MASK) | (100 + mac[5] as u32 % 100)
}

/// Where the transport checksum of `proto` is, and whether the packet
/// carries a port (UDP, TCP) rather than an echo identifier.
fn checksum_at(proto: u8) -> Option<usize> {
    match proto {
        PROTO_UDP => Some(6),
        PROTO_TCP => Some(16),
        _ => None,
    }
}

impl Stack {
    /// A frame a machine on switch `kind` sent to its gateway (or to
    /// everyone).
    pub fn gateway_input(&mut self, kind: Kind, f: &[u8]) {
        let Some((gw_mac, gw_ip)) = segment(kind) else { return };
        if f.len() < ETH_HEADER {
            return;
        }
        let mut from = [0u8; 6];
        from.copy_from_slice(&f[6..12]);
        let p = &f[ETH_HEADER..];
        match be16(f, 12) {
            0x0806 if p.len() >= 28 && be16(p, 6) == 1 && be32(p, 24) == gw_ip => {
                let mut r = [0u8; ETH_HEADER + 28];
                r[0..6].copy_from_slice(&from);
                r[6..12].copy_from_slice(&gw_mac);
                put16(&mut r, 12, 0x0806);
                let a = &mut r[ETH_HEADER..];
                a[..8].copy_from_slice(&[0, 1, 8, 0, 6, 4, 0, 2]);
                a[8..14].copy_from_slice(&gw_mac);
                put32(a, 14, gw_ip);
                a[18..28].copy_from_slice(&p[8..18]);
                self.sw.deliver(kind, &r);
            }
            0x0800 if p.len() >= IP_HEADER && p[0] >> 4 == 4 => {
                let ihl = (p[0] & 0xf) as usize * 4;
                let total = (be16(p, 2) as usize).min(p.len());
                if ihl < IP_HEADER || total < ihl || checksum(&p[..ihl]) != 0 {
                    return;
                }
                if be16(p, 6) & 0x3fff != 0 {
                    return; // no fragments
                }
                let (src, dst, proto) = (be32(p, 12), be32(p, 16), p[9]);
                let payload = &p[ihl..total];
                if proto == PROTO_UDP && payload.len() >= 8 && be16(payload, 2) == 67 {
                    if dst == BROADCAST_IP || dst == gw_ip {
                        self.dhcp_serve(kind, gw_ip, &payload[8..]);
                    }
                    return;
                }
                let own = dst == gw_ip || (kind == Kind::Nat && dst == self.ip && self.ip != 0);
                if own {
                    if proto == PROTO_ICMP && payload.len() >= 8 && payload[0] == 8 {
                        self.gateway_echo(kind, from, dst, src, payload);
                    }
                } else if kind == Kind::Nat
                    && dst & MASK != gw_ip & MASK
                    && src & MASK == gw_ip & MASK
                    && routable(dst)
                {
                    self.nat_out(from, src, dst, proto, payload);
                }
            }
            _ => {}
        }
    }

    /// Sends an IPv4 packet from the gateway of `kind` to a machine.
    /// Fills in the transport checksum at `csum_at` (UDP, TCP) or the
    /// ICMP checksum.
    #[allow(clippy::too_many_arguments)]
    fn gateway_send(
        &mut self,
        kind: Kind,
        dst_mac: [u8; 6],
        src: u32,
        dst: u32,
        proto: u8,
        payload: &[u8],
        csum_at: Option<usize>,
    ) {
        let Some((gw_mac, _)) = segment(kind) else { return };
        if payload.len() > MTU - IP_HEADER {
            return;
        }
        let mut f = [0u8; ETH_HEADER + MTU];
        f[0..6].copy_from_slice(&dst_mac);
        f[6..12].copy_from_slice(&gw_mac);
        put16(&mut f, 12, 0x0800);
        let total = IP_HEADER + payload.len();
        self.ip_id = self.ip_id.wrapping_add(1);
        let h = &mut f[ETH_HEADER..ETH_HEADER + IP_HEADER];
        h[0] = 0x45;
        put16(h, 2, total as u16);
        put16(h, 4, self.ip_id);
        put16(h, 6, 0x4000);
        h[8] = 64;
        h[9] = proto;
        put32(h, 12, src);
        put32(h, 16, dst);
        let c = checksum(h);
        put16(h, 10, c);
        let l4 = &mut f[ETH_HEADER + IP_HEADER..ETH_HEADER + total];
        l4.copy_from_slice(payload);
        match csum_at {
            Some(at) => {
                put16(l4, at, 0);
                let c = finish(sum(pseudo(src, dst, proto, l4.len()), l4));
                put16(l4, at, if c == 0 && proto == PROTO_UDP { 0xffff } else { c });
            }
            None => {
                put16(l4, 2, 0);
                let c = checksum(l4);
                put16(l4, 2, c);
            }
        }
        self.sw.deliver(kind, &f[..ETH_HEADER + total]);
    }

    /// Answers a ping to the gateway.
    fn gateway_echo(&mut self, kind: Kind, to_mac: [u8; 6], from: u32, to: u32, m: &[u8]) {
        if checksum(m) != 0 {
            return;
        }
        let mut r = [0u8; MTU];
        let n = m.len().min(MTU - IP_HEADER);
        r[..n].copy_from_slice(&m[..n]);
        r[0] = 0;
        self.gateway_send(kind, to_mac, from, to, PROTO_ICMP, &r[..n], None);
    }

    /// The DHCP server of a segment: offers and acknowledges each
    /// machine's fixed address.
    fn dhcp_serve(&mut self, kind: Kind, gw_ip: u32, d: &[u8]) {
        if d.len() < 240 || d[0] != 1 || d[1] != 1 || d[2] != 6 || be32(d, 236) != DHCP_MAGIC {
            return;
        }
        let mut kind_of = 0;
        let mut o = 240;
        while o + 1 < d.len() && d[o] != 255 {
            if d[o] == 0 {
                o += 1;
                continue;
            }
            let len = d[o + 1] as usize;
            if d[o] == 53 && len == 1 && o + 2 < d.len() {
                kind_of = d[o + 2];
            }
            o += 2 + len;
        }
        let answer = match kind_of {
            1 => 2, // discover: offer
            3 => 5, // request: acknowledge
            _ => return,
        };
        let mac = &d[28..34];
        let yours = lease_for(gw_ip, mac);
        let mut r = [0u8; 8 + 300];
        put16(&mut r, 0, 67);
        put16(&mut r, 2, 68);
        put16(&mut r, 4, (8 + 300) as u16);
        let b = &mut r[8..];
        b[0] = 2;
        b[1] = 1;
        b[2] = 6;
        b[4..8].copy_from_slice(&d[4..8]); // transaction id
        b[10..12].copy_from_slice(&d[10..12]); // flags
        put32(b, 16, yours);
        put32(b, 20, gw_ip);
        b[28..34].copy_from_slice(mac);
        put32(b, 236, DHCP_MAGIC);
        let mut o = 240;
        let mut option = |b: &mut [u8], code: u8, value: &[u8]| {
            b[o] = code;
            b[o + 1] = value.len() as u8;
            b[o + 2..o + 2 + value.len()].copy_from_slice(value);
            o += 2 + value.len();
        };
        option(b, 53, &[answer]);
        option(b, 54, &gw_ip.to_be_bytes());
        option(b, 51, &LEASE_SECONDS.to_be_bytes());
        option(b, 1, &MASK.to_be_bytes());
        if kind == Kind::Nat {
            option(b, 3, &gw_ip.to_be_bytes());
            if self.dns4[0] != 0 {
                option(b, 6, &self.dns4[0].to_be_bytes());
            }
        }
        b[o] = 255;
        let mut to = [0u8; 6];
        to.copy_from_slice(mac);
        self.gateway_send(kind, [0xff; 6], gw_ip, BROADCAST_IP, PROTO_UDP, &r, Some(6));
        let host = (yours & 0xff) as usize;
        let bit = 1u128 << (host % 128);
        let told = &mut self.nat.told[(kind == Kind::Nat) as usize];
        if answer == 5 && *told & bit == 0 {
            *told |= bit;
            println!(
                "netd: {} switch: {} for {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                kind.name(),
                libfoddi::net::Ipv4(yours),
                to[0],
                to[1],
                to[2],
                to[3],
                to[4],
                to[5]
            );
        }
    }

    /// Translates a packet from a NAT machine and sends it out from
    /// FoddiOS's own address.
    fn nat_out(&mut self, mac: [u8; 6], src: u32, dst: u32, proto: u8, payload: &[u8]) {
        if !self.has_v4_lease() || payload.len() > MTU - IP_HEADER {
            return;
        }
        let mut p = [0u8; MTU];
        let p = &mut p[..payload.len()];
        p.copy_from_slice(payload);
        let inner_port = match checksum_at(proto) {
            Some(at) => {
                let header = if proto == PROTO_TCP { 20 } else { 8 };
                if p.len() < header {
                    return;
                }
                let unchecked = proto == PROTO_UDP && be16(p, at) == 0;
                if !unchecked && finish(sum(pseudo(src, dst, proto, p.len()), p)) != 0 {
                    return;
                }
                be16(p, 0)
            }
            None if proto == PROTO_ICMP && p.len() >= 8 && p[0] == 8 => {
                if checksum(p) != 0 {
                    return;
                }
                be16(p, 4)
            }
            None => return,
        };
        // A published port's answers to the local network leave from its
        // outer port; other flows from that port are translated as usual.
        let local_dst = self.mask != 0 && dst & self.mask == self.ip & self.mask;
        if proto == PROTO_TCP
            && local_dst
            && let Some(pb) = self.nat.published_from(src, inner_port)
            && pb.inner_mac == mac
        {
            put16(p, 0, pb.outer);
            self.send_l4(&v4_mapped(dst), proto, p, 16);
            return;
        }
        let m = Mapping {
            proto,
            inner_mac: mac,
            inner_ip: src,
            inner_port,
            remote: dst,
            used_ms: uptime_ms(),
        };
        let outer = self.nat.outer(m);
        match checksum_at(proto) {
            Some(at) => {
                put16(p, 0, outer);
                self.send_l4(&v4_mapped(dst), proto, p, at);
            }
            None => {
                put16(p, 4, outer);
                put16(p, 2, 0);
                let c = checksum(p);
                put16(p, 2, c);
                self.send_ip(dst, proto, p);
            }
        }
    }

    /// Publishes TCP port `outer` to `inner` of the NAT machine `mac`
    /// for client `badge` (see the module's comment).
    pub fn publish(&mut self, badge: u64, outer: u16, inner: u16, mac: [u8; 6]) -> Result<(), i64> {
        use libfoddi::syscall::{EBUSY, EINVAL, ENOSPC};
        let translated = FIRST_PORT..FIRST_PORT + MAPPINGS as u16;
        if !(1024..49152).contains(&outer) || translated.contains(&outer) || inner == 0 {
            return Err(EINVAL);
        }
        let mut ports = [0u8; 256];
        let n = crate::tcp::listening(self, &mut ports);
        let own = ports[..n * 2].chunks(2).any(|c| c == outer.to_le_bytes());
        // Never a port a FoddiOS service owns, even while it is off (the
        // models API, MCP, a named firewall rule's port).
        let reserved =
            self.port_reserved(libfoddi::net::APP_BADGE_BASE, foddi_netfilter::Proto::Tcp, outer);
        let same_inner = self
            .nat
            .published
            .iter()
            .any(|p| p.outer != 0 && p.inner_mac == mac && p.inner_port == inner);
        if own || reserved || same_inner || self.nat.published_to(outer).is_some() {
            return Err(EBUSY);
        }
        let inner_ip = lease_for(NAT_NET | 1, &mac);
        let free = self.nat.published.iter_mut().find(|p| p.outer == 0).ok_or(ENOSPC)?;
        *free = Publish { outer, inner_mac: mac, inner_ip, inner_port: inner, badge };
        println!(
            "netd: TCP port {outer} published to {}:{inner} (local network only)",
            crate::proto::Ipv4(inner_ip)
        );
        Ok(())
    }

    /// Ends publishing `outer` (0: every port of `badge`); returns how
    /// many were ended.
    pub fn unpublish(&mut self, badge: u64, outer: u16) -> usize {
        let mut n = 0;
        for p in self.nat.published.iter_mut() {
            if p.outer != 0 && p.badge == badge && (outer == 0 || p.outer == outer) {
                println!("netd: TCP port {} no longer published", p.outer);
                *p = NO_PUBLISH;
                n += 1;
            }
        }
        n
    }

    /// An IPv4 packet for FoddiOS's own address: if it answers a
    /// translated flow, hands it to the machine and returns true.
    pub fn nat_in(&mut self, src: u32, dst: u32, proto: u8, payload: &[u8]) -> bool {
        if dst != self.ip || payload.len() > MTU - IP_HEADER {
            return false;
        }
        let (port, valid) = match checksum_at(proto) {
            Some(at) if payload.len() >= at + 2 => {
                let unchecked = proto == PROTO_UDP && be16(payload, at) == 0;
                let ok =
                    unchecked || finish(sum(pseudo(src, dst, proto, payload.len()), payload)) == 0;
                (be16(payload, 2), ok)
            }
            None if proto == PROTO_ICMP && payload.len() >= 8 && payload[0] == 0 => {
                (be16(payload, 4), checksum(payload) == 0)
            }
            _ => return false,
        };
        if proto == PROTO_TCP
            && payload.len() >= 20
            && let Some(p) = self.nat.published_to(be16(payload, 2))
        {
            // Only from the local network; dropped otherwise.
            // Not FoddiOS itself, nor the subnet's network or broadcast
            // address.
            let host = src & !self.mask;
            let local = self.mask != 0
                && src & self.mask == self.ip & self.mask
                && src != self.ip
                && host != 0
                && host != !self.mask;
            if valid && local {
                let mut buf = [0u8; MTU];
                let b = &mut buf[..payload.len()];
                b.copy_from_slice(payload);
                put16(b, 2, p.inner_port);
                self.gateway_send(
                    Kind::Nat,
                    p.inner_mac,
                    src,
                    p.inner_ip,
                    proto,
                    b,
                    checksum_at(proto),
                );
            }
            return true;
        }
        let Some(m) = self.nat.inbound(proto, src, port) else { return false };
        if valid {
            let mut p = [0u8; MTU];
            let p = &mut p[..payload.len()];
            p.copy_from_slice(payload);
            put16(p, if proto == PROTO_ICMP { 4 } else { 2 }, m.inner_port);
            self.gateway_send(
                Kind::Nat,
                m.inner_mac,
                src,
                m.inner_ip,
                proto,
                p,
                checksum_at(proto),
            );
        }
        true
    }
}

/// Whether a NAT machine may send to `dst` through FoddiOS: never to a
/// loopback, "this network" (0/8), multicast or broadcast address.
fn routable(dst: u32) -> bool {
    let first = dst >> 24;
    first != 0 && first != 127 && dst < 0xe000_0000
}
