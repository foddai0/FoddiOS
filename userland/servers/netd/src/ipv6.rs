//! IPv6 (RFC 8200) for one Ethernet interface: link-local and stateless
//! addresses (SLAAC, RFC 4862) with duplicate address detection, neighbour
//! discovery (RFC 4861) with router solicitations and advertisements, the
//! router's DNS servers (RDNSS, RFC 8106), multicast listener reports
//! (MLDv2, RFC 3810) so switches that snoop MLD still forward neighbour
//! solicitations to us, and ICMPv6 echo (RFC 4443).
//!
//! Interface identifiers are the modified EUI-64 of the MAC address
//! (RFC 4291 appendix A). Extension headers are skipped; fragments are
//! dropped.
//!
//! The firewall (ADR-0021) only knows IPv4 so far, so IPv6 lets in only
//! what this computer asked for: answers on its own TCP connections and to
//! its DNS and DHCPv6 questions, neighbour discovery, and echo requests
//! when the firewall answers pings from anyone (or from the local network,
//! for link-local senders). Connection requests to its servers are dropped
//! silently: they are reachable over IPv4 only.

use crate::wire::*;
use crate::{ETH_HEADER, PROTO_ICMP6, PROTO_TCP, PROTO_UDP, Stack};
use libfoddi::println;
use libfoddi::syscall::uptime_ms;

pub const IP6_HEADER: usize = 40;
const DAD_MS: u64 = 1000;
const RS_INTERVAL_MS: u64 = 4000;
const MAX_RS: u32 = 3;
/// Lifetimes of 0xffffffff seconds never expire.
const INFINITE: u32 = u32::MAX;

pub const ALL_NODES: Addr = [0xff, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
const ALL_ROUTERS: Addr = [0xff, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
const ALL_MLDV2_ROUTERS: Addr = [0xff, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x16];

/// Where an address came from (reported by `NET_STATUS`).
pub const ORIGIN_SLAAC: u8 = 1;
pub const ORIGIN_DHCP: u8 = 2;

#[derive(Clone, Copy)]
pub struct Global {
    pub addr: Addr,
    pub prefix_len: u8,
    pub origin: u8,
    pub valid_until: u64,
    /// Until then the address is tentative (duplicate address detection).
    pub tentative_until: u64,
}

pub struct State {
    pub iid: [u8; 8],
    pub link_local: Addr,
    pub ll_tentative_until: u64,
    /// False once another node turned out to use our link-local address.
    pub ll_ok: bool,
    pub globals: [Option<Global>; 4],
    /// On-link prefixes from router advertisements: prefix, length, expiry.
    pub prefixes: [Option<(Addr, u8, u64)>; 4],
    /// Default router (link-local address) and when it expires.
    pub router: Option<(Addr, u64)>,
    pub mtu: usize,
    pub hop_limit: u8,
    /// The router's "managed" (M) and "other configuration" (O) flags.
    pub managed: bool,
    pub other: bool,
    pub dns: [Option<(Addr, u64)>; 3],
    neighbors: [(Addr, [u8; 6]); 16],
    neighbor_next: usize,
    rs_sent: u32,
    rs_next: u64,
}

fn expiry(now: u64, secs: u32) -> u64 {
    if secs == INFINITE { u64::MAX } else { now + secs as u64 * 1000 }
}

impl State {
    pub fn new(mac: [u8; 6]) -> State {
        // Modified EUI-64: flip the universal/local bit, insert ff:fe.
        let iid = [mac[0] ^ 2, mac[1], mac[2], 0xff, 0xfe, mac[3], mac[4], mac[5]];
        let mut ll = [0u8; 16];
        ll[0] = 0xfe;
        ll[1] = 0x80;
        ll[8..].copy_from_slice(&iid);
        State {
            iid,
            link_local: ll,
            ll_tentative_until: u64::MAX,
            ll_ok: true,
            globals: [None; 4],
            prefixes: [None; 4],
            router: None,
            mtu: 1500,
            hop_limit: 64,
            managed: false,
            other: false,
            dns: [None; 3],
            neighbors: [(UNSPECIFIED, [0; 6]); 16],
            neighbor_next: 0,
            rs_sent: 0,
            rs_next: 0,
        }
    }

    pub fn ll_valid(&self) -> bool {
        self.ll_ok && self.ll_tentative_until == 0
    }

    /// True if `a` is one of our addresses (valid, or tentative too).
    fn is_ours(&self, a: &Addr, tentative: bool) -> bool {
        if *a == self.link_local && self.ll_ok && (tentative || self.ll_tentative_until == 0) {
            return true;
        }
        self.globals.iter().flatten().any(|g| g.addr == *a && (tentative || g.tentative_until == 0))
    }

    /// A global address ready to use.
    pub fn global(&self) -> Option<Addr> {
        self.globals.iter().flatten().find(|g| g.tentative_until == 0).map(|g| g.addr)
    }

    /// Source address for packets to `dst`: link-local for link-scope
    /// destinations, a global address otherwise.
    pub fn source_for(&self, dst: &Addr) -> Option<Addr> {
        let link_scope = is_link_local(dst) || (is_multicast(dst) && dst[1] & 0xf <= 2);
        if link_scope {
            return self.ll_valid().then_some(self.link_local);
        }
        self.global()
    }

    /// True if IPv6 can reach `dst` (an address and a route exist).
    pub fn reachable(&self, dst: &Addr) -> bool {
        self.source_for(dst).is_some() && self.next_hop(dst).is_some()
    }

    fn next_hop(&self, dst: &Addr) -> Option<Addr> {
        if is_link_local(dst) || is_multicast(dst) {
            return Some(*dst);
        }
        let on_link = self.prefixes.iter().flatten().any(|p| same_prefix(&p.0, dst, p.1));
        if on_link {
            return Some(*dst);
        }
        self.router.map(|r| r.0)
    }

    pub fn learn(&mut self, ip: &Addr, mac: [u8; 6]) {
        if *ip == UNSPECIFIED || is_multicast(ip) {
            return;
        }
        if let Some(e) = self.neighbors.iter_mut().find(|e| e.0 == *ip) {
            e.1 = mac;
            return;
        }
        self.neighbors[self.neighbor_next] = (*ip, mac);
        self.neighbor_next = (self.neighbor_next + 1) % self.neighbors.len();
    }

    fn neighbor(&self, ip: &Addr) -> Option<[u8; 6]> {
        self.neighbors.iter().find(|e| e.0 == *ip).map(|e| e.1)
    }
}

impl Stack {
    /// Sends an IPv6 packet from `src`. The upper-layer checksum at
    /// `csum_at` (if any) is filled in. Returns false when the next hop is
    /// not known yet (a neighbour solicitation went out) or there is no
    /// route.
    pub fn send_ip6_from(
        &mut self,
        src: &Addr,
        dst: &Addr,
        next: u8,
        hop: u8,
        payload: &mut [u8],
        csum_at: Option<usize>,
    ) -> bool {
        if IP6_HEADER + payload.len() > self.v6.mtu {
            return false;
        }
        let Some(hop_addr) = self.v6.next_hop(dst) else { return false };
        let mac = if is_multicast(&hop_addr) {
            multicast_mac(&hop_addr)
        } else if let Some(m) = self.v6.neighbor(&hop_addr) {
            m
        } else {
            self.neighbor_solicit(&hop_addr, false);
            return false;
        };
        if let Some(at) = csum_at {
            put16(payload, at, 0);
            let c = finish(sum(pseudo6(src, dst, next, payload.len()), payload));
            put16(payload, at, if c == 0 && next == PROTO_UDP { 0xffff } else { c });
        }
        self.eth_header(mac, 0x86dd);
        let h = &mut self.nic[ETH_HEADER..ETH_HEADER + IP6_HEADER];
        h[..4].copy_from_slice(&[0x60, 0, 0, 0]);
        put16(h, 4, payload.len() as u16);
        h[6] = next;
        h[7] = hop;
        put_addr(h, 8, src);
        put_addr(h, 24, dst);
        let start = ETH_HEADER + IP6_HEADER;
        self.nic[start..start + payload.len()].copy_from_slice(payload);
        self.send_frame(start + payload.len());
        true
    }

    /// Sends to `dst` from the best source address.
    pub fn send_ip6(
        &mut self,
        dst: &Addr,
        next: u8,
        payload: &mut [u8],
        csum_at: Option<usize>,
    ) -> bool {
        let Some(src) = self.v6.source_for(dst) else { return false };
        let hop = self.v6.hop_limit;
        self.send_ip6_from(&src, dst, next, hop, payload, csum_at)
    }

    /// Neighbour solicitation for `target`; `dad` sends it from the
    /// unspecified address to check that nobody uses `target` yet.
    fn neighbor_solicit(&mut self, target: &Addr, dad: bool) {
        let mut m = [0u8; 32];
        m[0] = 135;
        put_addr(&mut m, 8, target);
        let len = if dad {
            24
        } else {
            m[24] = 1; // source link-layer address option
            m[25] = 1;
            m[26..32].copy_from_slice(&self.mac);
            32
        };
        let src = if dad {
            UNSPECIFIED
        } else {
            match self.v6.source_for(target) {
                Some(s) => s,
                None if self.v6.ll_valid() => self.v6.link_local,
                None => return,
            }
        };
        let group = solicited_node(target);
        self.send_ip6_from(&src, &group, PROTO_ICMP6, 255, &mut m[..len], Some(2));
    }

    fn neighbor_advert(&mut self, to: &Addr, target: &Addr, solicited: bool) {
        let mut m = [0u8; 32];
        m[0] = 136;
        m[4] = if solicited { 0x60 } else { 0x20 }; // solicited, override
        put_addr(&mut m, 8, target);
        m[24] = 2; // target link-layer address option
        m[25] = 1;
        m[26..32].copy_from_slice(&self.mac);
        let src = *target;
        self.send_ip6_from(&src, to, PROTO_ICMP6, 255, &mut m, Some(2));
    }

    fn router_solicit(&mut self) {
        let mut m = [0u8; 16];
        m[0] = 133;
        m[8] = 1;
        m[9] = 1;
        m[10..16].copy_from_slice(&self.mac);
        let src = self.v6.link_local;
        self.send_ip6_from(&src, &ALL_ROUTERS, PROTO_ICMP6, 255, &mut m, Some(2));
    }

    /// MLDv2 report: we listen to the solicited-node groups of our
    /// addresses (and all-nodes, which needs no report).
    fn mld_report(&mut self) {
        let mut groups = [UNSPECIFIED; 5];
        let mut n = 0;
        groups[n] = solicited_node(&self.v6.link_local);
        n += 1;
        for g in self.v6.globals.iter().flatten() {
            let s = solicited_node(&g.addr);
            if !groups[..n].contains(&s) {
                groups[n] = s;
                n += 1;
            }
        }
        // Hop-by-hop header with a router alert, then the report.
        let mut p = [0u8; 8 + 8 + 5 * 20];
        p[..8].copy_from_slice(&[PROTO_ICMP6, 0, 5, 2, 0, 0, 1, 0]);
        let m = &mut p[8..];
        m[0] = 143;
        put16(m, 6, n as u16);
        for (i, g) in groups[..n].iter().enumerate() {
            let r = 8 + i * 20;
            m[r] = 4; // CHANGE_TO_EXCLUDE: listen to every source
            put_addr(m, r + 4, g);
        }
        let len = 8 + 8 + n * 20;
        let src = if self.v6.ll_valid() { self.v6.link_local } else { UNSPECIFIED };
        let icmp_len = len - 8;
        put16(&mut p, 8 + 2, 0);
        let c = finish(sum(pseudo6(&src, &ALL_MLDV2_ROUTERS, PROTO_ICMP6, icmp_len), &p[8..len]));
        put16(&mut p, 8 + 2, c);
        self.send_ip6_from(&src, &ALL_MLDV2_ROUTERS, 0, 1, &mut p[..len], None);
    }

    /// Starts IPv6: duplicate address detection for the link-local address.
    pub fn ipv6_start(&mut self) {
        let ll = self.v6.link_local;
        self.v6.ll_tentative_until = uptime_ms() + DAD_MS;
        self.mld_report();
        self.neighbor_solicit(&ll, true);
    }

    /// Timers: duplicate address detection, router solicitations,
    /// lifetimes.
    pub fn ipv6_tick(&mut self, now: u64) {
        let v6 = &mut self.v6;
        if v6.ll_ok && v6.ll_tentative_until != 0 && now >= v6.ll_tentative_until {
            v6.ll_tentative_until = 0;
            v6.rs_next = now;
            println!("netd: IPv6 link-local address {}", Fmt6(&v6.link_local));
        }
        let mut changed = false;
        for slot in v6.globals.iter_mut() {
            let Some(g) = slot else { continue };
            if now >= g.valid_until {
                println!("netd: IPv6 address {} expired", Fmt6(&g.addr));
                *slot = None;
                changed = true;
            } else if g.tentative_until != 0 && now >= g.tentative_until {
                g.tentative_until = 0;
                println!("netd: IPv6 address {}/{}", Fmt6(&g.addr), g.prefix_len);
            }
        }
        for p in v6.prefixes.iter_mut() {
            if p.is_some_and(|p| now >= p.2) {
                *p = None;
            }
        }
        if v6.router.is_some_and(|r| now >= r.1) {
            v6.router = None;
            println!("netd: IPv6 default router expired");
        }
        for d in v6.dns.iter_mut() {
            if d.is_some_and(|d| now >= d.1) {
                *d = None;
            }
        }
        if v6.ll_valid() && v6.router.is_none() && v6.rs_sent < MAX_RS && now >= v6.rs_next {
            v6.rs_sent += 1;
            v6.rs_next = now + RS_INTERVAL_MS;
            self.router_solicit();
        }
        if changed {
            self.mld_report();
        }
        self.dhcp6_tick(now);
    }

    /// Adds (or refreshes) a global address. `origin` is SLAAC or DHCPv6.
    pub fn add_global(&mut self, addr: Addr, prefix_len: u8, origin: u8, valid: u32) {
        let now = uptime_ms();
        if let Some(g) = self.v6.globals.iter_mut().flatten().find(|g| g.addr == addr) {
            g.valid_until = expiry(now, valid);
            return;
        }
        if valid == 0 {
            return;
        }
        let Some(slot) = self.v6.globals.iter_mut().find(|g| g.is_none()) else { return };
        *slot = Some(Global {
            addr,
            prefix_len,
            origin,
            valid_until: expiry(now, valid),
            tentative_until: now + DAD_MS,
        });
        self.mld_report();
        self.neighbor_solicit(&addr, true);
    }

    /// Another node uses `addr`: give it up (RFC 4862 section 5.4.5).
    fn duplicate(&mut self, addr: &Addr) {
        println!("netd: IPv6 address {} is already in use on the network", Fmt6(addr));
        if *addr == self.v6.link_local {
            self.v6.ll_ok = false;
        }
        for g in self.v6.globals.iter_mut() {
            if g.is_some_and(|g| g.addr == *addr) {
                *g = None;
            }
        }
    }

    fn router_advert(&mut self, src: &Addr, m: &[u8]) {
        if m.len() < 16 || !is_link_local(src) {
            return;
        }
        let now = uptime_ms();
        if m[4] != 0 {
            self.v6.hop_limit = m[4];
        }
        self.v6.managed = m[5] & 0x80 != 0;
        self.v6.other = m[5] & 0x40 != 0;
        let lifetime = be16(m, 6) as u32;
        let had_router = self.v6.router.is_some();
        self.v6.router = (lifetime != 0).then(|| (*src, expiry(now, lifetime)));
        if self.v6.router.is_some() && !had_router {
            println!("netd: IPv6 default router {}", Fmt6(src));
        }
        let mut o = 16;
        while o + 8 <= m.len() {
            let (kind, len) = (m[o], m[o + 1] as usize * 8);
            if len == 0 || o + len > m.len() {
                break;
            }
            let opt = &m[o..o + len];
            match kind {
                1 if len >= 8 => {
                    let mut mac = [0u8; 6];
                    mac.copy_from_slice(&opt[2..8]);
                    self.v6.learn(src, mac);
                }
                3 if len == 32 => self.prefix_info(opt, now),
                5 if len == 8 => {
                    let mtu = be32(opt, 4) as usize;
                    if (1280..=1500).contains(&mtu) {
                        self.v6.mtu = mtu;
                    }
                }
                25 if len >= 24 => {
                    let life = be32(opt, 4);
                    for k in 0..(len - 8) / 16 {
                        self.add_dns6(addr_at(opt, 8 + 16 * k), life);
                    }
                }
                _ => {}
            }
            o += len;
        }
        if self.v6.managed || self.v6.other {
            self.dhcp6_start();
        }
    }

    fn prefix_info(&mut self, opt: &[u8], now: u64) {
        let (len, flags) = (opt[2], opt[3]);
        let (valid, preferred) = (be32(opt, 4), be32(opt, 8));
        let prefix = addr_at(opt, 16);
        if is_link_local(&prefix) || preferred > valid {
            return;
        }
        if flags & 0x80 != 0 {
            let entry = (prefix, len, expiry(now, valid));
            let slot = self
                .v6
                .prefixes
                .iter()
                .position(|p| p.is_some_and(|p| p.0 == prefix && p.1 == len));
            match slot.or_else(|| self.v6.prefixes.iter().position(Option::is_none)) {
                Some(i) if valid != 0 => self.v6.prefixes[i] = Some(entry),
                Some(i) => self.v6.prefixes[i] = None,
                None => {}
            }
        }
        // Stateless autoconfiguration needs a /64 (RFC 4862, 4291).
        if flags & 0x40 != 0 && len == 64 {
            let mut addr = prefix;
            addr[8..].copy_from_slice(&self.v6.iid);
            // RFC 4862 5.5.3 e: a short lifetime from an unauthenticated
            // advertisement is only accepted down to two hours.
            let known = self.v6.globals.iter().flatten().find(|g| g.addr == addr).copied();
            let valid = match known {
                Some(g) if valid < 7200 && g.valid_until > now + 7200 * 1000 => 7200,
                _ => valid,
            };
            self.add_global(addr, 64, ORIGIN_SLAAC, valid);
        }
    }

    pub fn add_dns6(&mut self, a: Addr, life: u32) {
        let now = uptime_ms();
        if let Some(d) = self.v6.dns.iter_mut().flatten().find(|d| d.0 == a) {
            d.1 = expiry(now, life);
            return;
        }
        if life == 0 {
            return;
        }
        if let Some(slot) = self.v6.dns.iter_mut().find(|d| d.is_none()) {
            *slot = Some((a, expiry(now, life)));
            println!("netd: IPv6 DNS server {}", Fmt6(&a));
        }
    }

    fn icmp6_input(&mut self, src: &Addr, dst: &Addr, hop: u8, m: &[u8]) {
        if m.len() < 4 || finish(sum(pseudo6(src, dst, PROTO_ICMP6, m.len()), m)) != 0 {
            return;
        }
        match m[0] {
            128 if (!is_multicast(dst) || *dst == ALL_NODES) && self.ping6_allowed(src) => {
                let mut r = [0u8; 1500];
                let n = m.len().min(self.v6.mtu - IP6_HEADER);
                r[..n].copy_from_slice(&m[..n]);
                r[0] = 129;
                self.send_ip6(src, PROTO_ICMP6, &mut r[..n], Some(2));
            }
            129 if m.len() >= 8 => self.echo_reply(src, be16(m, 4), be16(m, 6)),
            130 => self.mld_report(),
            134 if hop == 255 => self.router_advert(src, m),
            135 if hop == 255 && m.len() >= 24 => {
                let target = addr_at(m, 8);
                if *src == UNSPECIFIED {
                    // Someone else's duplicate address detection.
                    if self.v6.is_ours(&target, true) && !self.v6.is_ours(&target, false) {
                        self.duplicate(&target);
                    }
                    return;
                }
                if m.len() >= 32 && m[24] == 1 {
                    let mut mac = [0u8; 6];
                    mac.copy_from_slice(&m[26..32]);
                    self.v6.learn(src, mac);
                }
                if self.v6.is_ours(&target, false) {
                    self.neighbor_advert(src, &target, true);
                }
            }
            136 if hop == 255 && m.len() >= 24 => {
                let target = addr_at(m, 8);
                if self.v6.is_ours(&target, true) && !self.v6.is_ours(&target, false) {
                    self.duplicate(&target);
                    return;
                }
                if m.len() >= 32 && m[24] == 2 {
                    let mut mac = [0u8; 6];
                    mac.copy_from_slice(&m[26..32]);
                    self.v6.learn(&target, mac);
                }
            }
            _ => {}
        }
    }

    /// Handles an IPv6 packet (the Ethernet payload).
    pub fn ip6_input(&mut self, p: &[u8]) {
        if p.len() < IP6_HEADER || p[0] >> 4 != 6 {
            return;
        }
        let total = (IP6_HEADER + be16(p, 4) as usize).min(p.len());
        let (src, dst) = (addr_at(p, 8), addr_at(p, 24));
        let hop = p[7];
        let for_us = self.v6.is_ours(&dst, true)
            || dst == ALL_NODES
            || (is_multicast(&dst) && self.listens(&dst));
        if !for_us || is_multicast(&src) || crate::loopback::is_loopback(&src) {
            return;
        }
        // Skip hop-by-hop, routing and destination options headers.
        let (mut next, mut at) = (p[6], IP6_HEADER);
        while matches!(next, 0 | 43 | 60) {
            if at + 8 > total {
                return;
            }
            let len = (p[at + 1] as usize + 1) * 8;
            next = p[at];
            at += len;
        }
        if at > total {
            return;
        }
        let payload = &p[at..total];
        match next {
            PROTO_ICMP6 => self.icmp6_input(&src, &dst, hop, payload),
            PROTO_UDP | PROTO_TCP => {
                // Only valid addresses take part in transport protocols.
                if !is_multicast(&dst) && !self.v6.is_ours(&dst, false) {
                    return;
                }
                let acc = pseudo6(&src, &dst, next, payload.len());
                if payload.len() < 8 || finish(sum(acc, payload)) != 0 {
                    return;
                }
                if next == PROTO_UDP {
                    self.udp_input6(&src, payload);
                } else if payload.len() >= 20
                    && crate::tcp::owns(self, &src, be16(payload, 0), be16(payload, 2))
                {
                    crate::tcp::input(self, &src, payload);
                }
            }
            _ => {}
        }
    }

    /// The firewall's ping policy for an IPv6 sender: "local network"
    /// means link-local senders and those inside our on-link prefixes; on
    /// Wi-Fi nobody is local (`link.rs`).
    fn ping6_allowed(&self, src: &Addr) -> bool {
        match self.fw.ping() {
            foddi_netfilter::Scope::Anyone => true,
            foddi_netfilter::Scope::Local => {
                let on_link = |p: &(Addr, u8, u64)| same_prefix(&p.0, src, p.1);
                !self.links.on_wifi()
                    && (is_link_local(src) || self.v6.prefixes.iter().flatten().any(on_link))
            }
            foddi_netfilter::Scope::Nobody => false,
        }
    }

    /// True for the solicited-node groups of our addresses.
    fn listens(&self, group: &Addr) -> bool {
        let ll = self.v6.ll_ok && solicited_node(&self.v6.link_local) == *group;
        ll || self.v6.globals.iter().flatten().any(|g| solicited_node(&g.addr) == *group)
    }
}

/// Formats an IPv6 address as RFC 5952 recommends.
pub struct Fmt6<'a>(pub &'a Addr);

impl core::fmt::Display for Fmt6<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        libfoddi::net::Ipv6(*self.0).fmt(f)
    }
}
