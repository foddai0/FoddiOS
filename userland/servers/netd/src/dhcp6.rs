//! DHCPv6 client (RFC 8415): stateless (Information-request for the DNS
//! servers, when the router sets the O flag) and stateful (Solicit,
//! Advertise, Request, Reply for one address, when it sets the M flag).
//! Renewal starts the exchange again at T1.

use crate::Stack;
use crate::ipv6::{Fmt6, ORIGIN_DHCP};
use crate::wire::*;
use libfoddi::println;
use libfoddi::syscall::uptime_ms;

pub const CLIENT_PORT: u16 = 546;
const SERVER_PORT: u16 = 547;
const ALL_SERVERS: Addr = [0xff, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 2];

const SOLICIT: u8 = 1;
const ADVERTISE: u8 = 2;
const REQUEST: u8 = 3;
const REPLY: u8 = 7;
const INFORMATION_REQUEST: u8 = 11;

const OPT_CLIENTID: u16 = 1;
const OPT_SERVERID: u16 = 2;
const OPT_IA_NA: u16 = 3;
const OPT_IAADDR: u16 = 5;
const OPT_ORO: u16 = 6;
const OPT_ELAPSED: u16 = 8;
const OPT_STATUS: u16 = 13;
const OPT_DNS: u16 = 23;

const IAID: u32 = 1;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Phase {
    Idle,
    Soliciting,
    Requesting,
    Bound,
    Informing,
    Informed,
}

pub struct Client {
    pub phase: Phase,
    xid: [u8; 3],
    server_id: [u8; 130],
    server_id_len: usize,
    offered: Addr,
    started: u64,
    next_send: u64,
    interval: u64,
    renew_at: u64,
}

impl Client {
    pub const fn new() -> Client {
        Client {
            phase: Phase::Idle,
            xid: [0; 3],
            server_id: [0; 130],
            server_id_len: 0,
            offered: UNSPECIFIED,
            started: 0,
            next_send: 0,
            interval: 0,
            renew_at: u64::MAX,
        }
    }
}

/// Appends option `code` with `value` at `*o`.
fn opt(b: &mut [u8], o: &mut usize, code: u16, value: &[u8]) {
    put16(b, *o, code);
    put16(b, *o + 2, value.len() as u16);
    b[*o + 4..*o + 4 + value.len()].copy_from_slice(value);
    *o += 4 + value.len();
}

impl Stack {
    /// Starts DHCPv6 after a router advertisement with M or O set.
    pub fn dhcp6_start(&mut self) {
        let c = &self.dhcp6;
        let want = if self.v6.managed { Phase::Soliciting } else { Phase::Informing };
        let busy = match c.phase {
            Phase::Idle => false,
            Phase::Informed => want == Phase::Informing,
            _ => true,
        };
        if busy || !self.v6.ll_valid() {
            return;
        }
        self.dhcp6_begin(want);
    }

    fn dhcp6_begin(&mut self, phase: Phase) {
        let now = uptime_ms();
        let mut xid = [0u8; 3];
        libfoddi::syscall::random(&mut xid);
        let c = &mut self.dhcp6;
        c.phase = phase;
        c.xid = xid;
        c.started = now;
        c.interval = 1000;
        c.next_send = now;
        c.renew_at = u64::MAX;
        self.dhcp6_send();
    }

    fn dhcp6_send(&mut self) {
        let now = uptime_ms();
        let kind = match self.dhcp6.phase {
            Phase::Soliciting => SOLICIT,
            Phase::Requesting => REQUEST,
            Phase::Informing => INFORMATION_REQUEST,
            _ => return,
        };
        let mut b = [0u8; 300];
        b[0] = kind;
        b[1..4].copy_from_slice(&self.dhcp6.xid);
        let mut o = 4;
        // DUID-LL (type 3, hardware type 1 = Ethernet).
        let mut duid = [0u8; 10];
        duid[..4].copy_from_slice(&[0, 3, 0, 1]);
        duid[4..].copy_from_slice(&self.mac);
        opt(&mut b, &mut o, OPT_CLIENTID, &duid);
        let elapsed = ((now - self.dhcp6.started) / 10).min(0xffff) as u16;
        opt(&mut b, &mut o, OPT_ELAPSED, &elapsed.to_be_bytes());
        opt(&mut b, &mut o, OPT_ORO, &OPT_DNS.to_be_bytes());
        if kind == REQUEST {
            let n = self.dhcp6.server_id_len;
            let id = self.dhcp6.server_id;
            opt(&mut b, &mut o, OPT_SERVERID, &id[..n]);
        }
        if kind != INFORMATION_REQUEST {
            let mut ia = [0u8; 12 + 28];
            put32(&mut ia, 0, IAID);
            let mut len = 12;
            if kind == REQUEST {
                put16(&mut ia, 12, OPT_IAADDR);
                put16(&mut ia, 14, 24);
                put_addr(&mut ia, 16, &self.dhcp6.offered);
                len += 28;
            }
            opt(&mut b, &mut o, OPT_IA_NA, &ia[..len]);
        }
        let mut u = [0u8; 308];
        put16(&mut u, 0, CLIENT_PORT);
        put16(&mut u, 2, SERVER_PORT);
        put16(&mut u, 4, (8 + o) as u16);
        u[8..8 + o].copy_from_slice(&b[..o]);
        let src = self.v6.link_local;
        let hop = self.v6.hop_limit;
        self.send_ip6_from(&src, &ALL_SERVERS, crate::PROTO_UDP, hop, &mut u[..8 + o], Some(6));
        let c = &mut self.dhcp6;
        c.next_send = now + c.interval;
        c.interval = (c.interval * 2).min(120_000);
    }

    pub fn dhcp6_tick(&mut self, now: u64) {
        let c = &self.dhcp6;
        match c.phase {
            Phase::Soliciting | Phase::Requesting | Phase::Informing if now >= c.next_send => {
                // A server that stops answering a Request: start over.
                if c.phase == Phase::Requesting && now - c.started > 30_000 {
                    self.dhcp6_begin(Phase::Soliciting);
                } else {
                    self.dhcp6_send();
                }
            }
            Phase::Bound | Phase::Informed if now >= c.renew_at => {
                let phase =
                    if c.phase == Phase::Bound { Phase::Soliciting } else { Phase::Informing };
                self.dhcp6_begin(phase);
            }
            _ => {}
        }
    }

    pub fn dhcp6_input(&mut self, d: &[u8]) {
        if d.len() < 4 || d[1..4] != self.dhcp6.xid {
            return;
        }
        let kind = d[0];
        let mut server = [0u8; 130];
        let mut server_len = 0;
        let mut addr: Option<(Addr, u32)> = None;
        let mut t1 = 0u32;
        let mut status = 0u16;
        let mut dns = [UNSPECIFIED; 3];
        let mut dns_n = 0;
        let mut o = 4;
        while o + 4 <= d.len() {
            let (code, len) = (be16(d, o), be16(d, o + 2) as usize);
            let Some(v) = d.get(o + 4..o + 4 + len) else { break };
            match code {
                OPT_SERVERID if len <= server.len() => {
                    server[..len].copy_from_slice(v);
                    server_len = len;
                }
                OPT_STATUS if len >= 2 => status = be16(v, 0),
                OPT_DNS => {
                    for (k, slot) in dns.iter_mut().enumerate().take(len / 16) {
                        *slot = addr_at(v, 16 * k);
                        dns_n = k + 1;
                    }
                }
                OPT_IA_NA if len >= 12 && be32(v, 0) == IAID => {
                    t1 = be32(v, 4);
                    let mut s = 12;
                    while s + 4 <= len {
                        let (sc, sl) = (be16(v, s), be16(v, s + 2) as usize);
                        if s + 4 + sl > len {
                            break;
                        }
                        if sc == OPT_IAADDR && sl >= 24 {
                            addr = Some((addr_at(v, s + 4), be32(v, s + 24)));
                        }
                        if sc == OPT_STATUS && sl >= 2 && be16(v, s + 4) != 0 {
                            addr = None;
                        }
                        s += 4 + sl;
                    }
                }
                _ => {}
            }
            o += 4 + len;
        }
        if status != 0 {
            return;
        }
        let now = uptime_ms();
        match (self.dhcp6.phase, kind) {
            (Phase::Soliciting, ADVERTISE) if server_len > 0 => {
                let Some((a, _)) = addr else { return };
                let c = &mut self.dhcp6;
                c.server_id[..server_len].copy_from_slice(&server[..server_len]);
                c.server_id_len = server_len;
                c.offered = a;
                c.phase = Phase::Requesting;
                c.interval = 1000;
                c.started = now;
                self.dhcp6_send();
            }
            (Phase::Requesting, REPLY) => {
                let Some((a, valid)) = addr else { return };
                println!("netd: DHCPv6 address {}", Fmt6(&a));
                self.add_global(a, 128, ORIGIN_DHCP, valid);
                for s in &dns[..dns_n] {
                    self.add_dns6(*s, valid.max(3600));
                }
                let t1 = if t1 == 0 || t1 == u32::MAX { valid / 2 } else { t1 };
                let c = &mut self.dhcp6;
                c.phase = Phase::Bound;
                c.renew_at = now + (t1.max(60) as u64) * 1000;
            }
            (Phase::Informing, REPLY) => {
                for s in &dns[..dns_n] {
                    self.add_dns6(*s, 86_400);
                }
                let c = &mut self.dhcp6;
                c.phase = Phase::Informed;
                // RFC 8415 21.23: refresh after a day by default.
                c.renew_at = now + 86_400_000;
            }
            _ => {}
        }
    }
}
