//! DNS stub resolver (RFC 1035, AAAA records RFC 3596). A name is asked
//! for both A and AAAA records at the same time; the servers come from
//! DHCPv4, router advertisements and DHCPv6, and each retry asks the next
//! one. Every question has a random id and leaves from a random port
//! (RFC 5452), and only the server asked may answer it, on that port.

use crate::wire::*;
use crate::{Pending, Stack, reply_err, reply_ok};
use libfoddi::net::ETIMEDOUT;
use libfoddi::syscall::{EINVAL, ENOENT, ENOMEM, uptime_ms};

/// Local ports of DNS questions: a random one in the dynamic range each.
const PORT_BASE: u16 = 49152;
const PORT_COUNT: u16 = 16384;
const TRY_MS: u64 = 1500;
const MAX_TRIES: u32 = 4;
const MAX_RESULTS: usize = 8;
const TYPE_A: u16 = 1;
const TYPE_AAAA: u16 = 28;

#[derive(Clone, Copy)]
pub struct Query {
    pending: Pending,
    /// Old-style request: answer with the first IPv4 address only.
    legacy: bool,
    /// The client's buffer, for the list of addresses.
    out: *mut u8,
    /// Ids and local ports of the two questions (A, AAAA).
    ids: [u16; 2],
    ports: [u16; 2],
    /// Questions still waiting: A, AAAA.
    want: [bool; 2],
    server: Option<(Addr, u16)>,
    /// The server asked last, and its port: only it may answer.
    asked: (Addr, u16),
    name: [u8; 254],
    name_len: usize,
    next_send: u64,
    tries: u32,
    v4: [u32; MAX_RESULTS],
    n4: usize,
    v6: [Addr; MAX_RESULTS],
    n6: usize,
}

pub struct Resolver {
    queries: [Option<Query>; 8],
}

impl Resolver {
    pub const fn new() -> Resolver {
        Resolver { queries: [None; 8] }
    }
}

impl Stack {
    /// The DNS servers we know, IPv4 ones (DHCP) first.
    pub fn dns_servers(&self, out: &mut [Addr; 6]) -> usize {
        let mut n = 0;
        for s in self.dns4.iter().filter(|s| **s != 0) {
            out[n] = v4_mapped(*s);
            n += 1;
        }
        for d in self.v6.dns.iter().flatten() {
            if n < out.len() && !out[..n].contains(&d.0) {
                out[n] = d.0;
                n += 1;
            }
        }
        n
    }

    /// Starts resolving `name`. `server` overrides the configured servers.
    pub fn resolve(
        &mut self,
        pending: Pending,
        name: &[u8],
        server: Option<(Addr, u16)>,
        legacy: bool,
        out: &mut [u8],
    ) {
        if name.is_empty() || name.len() > 253 {
            return reply_err(pending, EINVAL);
        }
        let Some(slot) = self.dns.queries.iter().position(Option::is_none) else {
            return reply_err(pending, ENOMEM);
        };
        let mut servers = [UNSPECIFIED; 6];
        if server.is_none() && self.dns_servers(&mut servers) == 0 {
            return reply_err(pending, libfoddi::net::ENETDOWN);
        }
        let mut r = [0u8; 8];
        libfoddi::syscall::random(&mut r);
        let word = |k: usize| u16::from_le_bytes([r[2 * k], r[2 * k + 1]]);
        let mut q = Query {
            pending,
            legacy,
            out: out.as_mut_ptr(),
            ids: [word(0), word(1)],
            ports: [PORT_BASE + word(2) % PORT_COUNT, PORT_BASE + word(3) % PORT_COUNT],
            want: [true, !legacy],
            server,
            asked: (UNSPECIFIED, 0),
            name: [0; 254],
            name_len: name.len(),
            next_send: 0,
            tries: 0,
            v4: [0; MAX_RESULTS],
            n4: 0,
            v6: [UNSPECIFIED; MAX_RESULTS],
            n6: 0,
        };
        q.name[..name.len()].copy_from_slice(name);
        self.dns_send(&mut q);
        self.dns.queries[slot] = Some(q);
    }

    fn dns_send(&mut self, q: &mut Query) {
        let mut servers = [UNSPECIFIED; 6];
        let (server, port) = match q.server {
            Some(s) => s,
            None => {
                let n = self.dns_servers(&mut servers);
                if n == 0 {
                    return;
                }
                (servers[q.tries as usize % n], 53)
            }
        };
        q.tries += 1;
        q.next_send = uptime_ms() + TRY_MS;
        q.asked = (server, port);
        for (k, kind) in [TYPE_A, TYPE_AAAA].into_iter().enumerate() {
            if !q.want[k] {
                continue;
            }
            let id = q.ids[k];
            let mut d = [0u8; 300];
            put16(&mut d, 0, id);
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
            put16(&mut d, o + 1, kind);
            put16(&mut d, o + 3, 1); // class IN
            let len = o + 5;
            self.send_udp_to(&server, q.ports[k], port, &d[..len]);
        }
    }

    /// Answers the client: the list of addresses (preferred family first),
    /// or the first IPv4 address for old-style requests.
    fn dns_finish(&mut self, q: &Query) {
        if q.n4 + q.n6 == 0 {
            return reply_err(q.pending, if q.tries > MAX_TRIES { ETIMEDOUT } else { ENOENT });
        }
        if q.legacy {
            return if q.n4 > 0 {
                reply_ok(q.pending, &[q.v4[0] as u64])
            } else {
                reply_err(q.pending, ENOENT)
            };
        }
        // IPv6 first when it can reach anywhere (RFC 6724, simplified).
        let v6_first = self.v6.global().is_some() && self.v6.router.is_some();
        let mut list = [UNSPECIFIED; 2 * MAX_RESULTS];
        let mut n = 0;
        let put_v4 = |list: &mut [Addr; 16], n: &mut usize| {
            for ip in &q.v4[..q.n4] {
                list[*n] = v4_mapped(*ip);
                *n += 1;
            }
        };
        if !v6_first {
            put_v4(&mut list, &mut n);
        }
        for a in &q.v6[..q.n6] {
            list[n] = *a;
            n += 1;
        }
        if v6_first {
            put_v4(&mut list, &mut n);
        }
        // SAFETY: `out` is the client's shared buffer (64 KiB), mapped for
        // the life of netd; 16 addresses take 256 bytes.
        let out = unsafe { core::slice::from_raw_parts_mut(q.out, n * 16) };
        for (k, a) in list[..n].iter().enumerate() {
            out[16 * k..16 * k + 16].copy_from_slice(a);
        }
        reply_ok(q.pending, &[n as u64, q.n6 as u64]);
    }

    /// The question a datagram from `src:src_port` to `dst_port` answers.
    pub fn dns_match(&self, src: &Addr, src_port: u16, dst_port: u16) -> Option<(usize, usize)> {
        self.dns.queries.iter().enumerate().find_map(|(slot, q)| {
            let q = q.as_ref()?;
            if q.asked != (*src, src_port) {
                return None;
            }
            (0..2).find(|&k| q.want[k] && q.ports[k] == dst_port).map(|k| (slot, k))
        })
    }

    /// An answer to question `k` of query `slot`.
    pub fn dns_input(&mut self, slot: usize, k: usize, d: &[u8]) {
        // An answer with another id is not ours: keep waiting.
        if d.len() < 12 || self.dns.queries[slot].is_none_or(|q| q.ids[k] != be16(d, 0)) {
            return;
        }
        let mut q = self.dns.queries[slot].unwrap();
        let flags = be16(d, 2);
        if flags & 0x8000 == 0 {
            return;
        }
        q.want[k] = false;
        if flags & 0xf == 3 {
            // NXDOMAIN: the name does not exist at all.
            q.want = [false, false];
        }
        let answers = be16(d, 6);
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
        if flags & 0xf == 0
            && let Some(mut o) = skip_name(12).map(|o| o + 4)
        {
            for _ in 0..answers {
                let Some(n) = skip_name(o) else { break };
                if n + 10 > d.len() {
                    break;
                }
                let (kind, rdlen) = (be16(d, n), be16(d, n + 8) as usize);
                if n + 10 + rdlen > d.len() {
                    break;
                }
                if kind == TYPE_A && rdlen == 4 && q.n4 < MAX_RESULTS {
                    q.v4[q.n4] = be32(d, n + 10);
                    q.n4 += 1;
                } else if kind == TYPE_AAAA && rdlen == 16 && q.n6 < MAX_RESULTS {
                    q.v6[q.n6] = addr_at(d, n + 10);
                    q.n6 += 1;
                }
                o = n + 10 + rdlen;
            }
        }
        if q.want == [false, false] {
            self.dns.queries[slot] = None;
            self.dns_finish(&q);
        } else {
            self.dns.queries[slot] = Some(q);
        }
    }

    pub fn dns_tick(&mut self, now: u64) {
        for i in 0..self.dns.queries.len() {
            let Some(mut q) = self.dns.queries[i] else { continue };
            if now < q.next_send {
                continue;
            }
            // One question answered and the other is late: use what we have.
            if q.n4 + q.n6 > 0 || q.tries >= MAX_TRIES {
                if q.tries >= MAX_TRIES {
                    q.tries += 1;
                }
                self.dns.queries[i] = None;
                self.dns_finish(&q);
                continue;
            }
            self.dns_send(&mut q);
            self.dns.queries[i] = Some(q);
        }
    }
}
