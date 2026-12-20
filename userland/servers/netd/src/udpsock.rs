//! UDP sockets for programs (`UDP_OPEN`, `UDP_SENDTO`, `UDP_RECVFROM`,
//! `UDP_CLOSE`): a socket owns a local port and keeps the datagrams that
//! arrive for it until its client reads them.
//!
//! A datagram is taken when it comes from an address and port the socket
//! has sent to in the last two minutes (an answer), or when the firewall
//! lets it in like any other inbound packet. Apps may not open ports below
//! 1024 or ports the firewall has a rule for (`Stack::port_reserved`). Socket ids follow the TCP ones (`tcp::MAX_SOCKETS` and
//! up), so `NET_WAIT` reports both kinds in one mask. Receiving never
//! waits: a client that wants to block calls `NET_WAIT` first.

use crate::wire::*;
use crate::{Pending, Stack, reply_err, reply_ok};
use libfoddi::net::ENETUNREACH;
use libfoddi::syscall::{EAGAIN, EINVAL, ENOMEM, uptime_ms};

/// Number of UDP sockets; ids `FIRST_ID..FIRST_ID + MAX_SOCKETS`.
pub const MAX_SOCKETS: usize = 16;
pub const FIRST_ID: usize = crate::tcp::MAX_SOCKETS;
/// Largest payload: what fits in one Ethernet frame without fragments.
pub const MAX_DATA: usize = 1472;
/// Datagrams kept per socket; more are dropped, as UDP allows.
const QUEUE: usize = 8;
/// Peers remembered per socket, whose answers pass without the firewall.
const PEERS: usize = 4;
/// A peer that has not been sent to for this long is forgotten: its
/// datagrams go through the firewall again.
const PEER_MS: u64 = 120_000;
const PORT_BASE: u16 = 49152;
const PORT_COUNT: u16 = 16384;

#[derive(Clone, Copy)]
struct Datagram {
    from: Addr,
    port: u16,
    len: usize,
    data: [u8; MAX_DATA],
}

pub struct Socket {
    owner: u64,
    port: u16,
    in_use: bool,
    /// Peers sent to, with the time of the last datagram to them.
    peers: [Option<(Addr, u16, u64)>; PEERS],
    next_peer: usize,
    queue: [Option<Datagram>; QUEUE],
    head: usize,
    count: usize,
}

impl Socket {
    const fn new() -> Socket {
        Socket {
            owner: 0,
            port: 0,
            in_use: false,
            peers: [None; PEERS],
            next_peer: 0,
            queue: [None; QUEUE],
            head: 0,
            count: 0,
        }
    }
}

pub struct Sockets {
    list: [Socket; MAX_SOCKETS],
}

impl Sockets {
    pub const fn new() -> Sockets {
        Sockets { list: [const { Socket::new() }; MAX_SOCKETS] }
    }
}

/// The socket behind client id `id`, if it is `badge`'s.
fn index(st: &Stack, badge: u64, id: u64) -> Option<usize> {
    let i = (id as usize).checked_sub(FIRST_ID)?;
    let s = st.udps.list.get(i)?;
    (s.in_use && s.owner == badge).then_some(i)
}

fn port_taken(st: &Stack, port: u16) -> bool {
    st.udps.list.iter().any(|s| s.in_use && s.port == port)
}

impl Stack {
    /// `UDP_OPEN`: a socket on `port` (0: a free port of the dynamic range).
    /// Reply: socket id, local port.
    pub fn udp_open(&mut self, pending: Pending, port: u16) {
        let Some(i) = self.udps.list.iter().position(|s| !s.in_use) else {
            return reply_err(pending, ENOMEM);
        };
        let port = if port != 0 {
            if self.port_reserved(pending.badge, foddi_netfilter::Proto::Udp, port) {
                return reply_err(pending, libfoddi::syscall::EACCES);
            }
            if port_taken(self, port) {
                return reply_err(pending, libfoddi::net::EADDRINUSE);
            }
            port
        } else {
            let mut r = [0u8; 2];
            libfoddi::syscall::random(&mut r);
            let start = u16::from_le_bytes(r) % PORT_COUNT;
            let free = (0..PORT_COUNT)
                .map(|k| PORT_BASE + (start + k) % PORT_COUNT)
                .find(|p| !port_taken(self, *p));
            let Some(p) = free else { return reply_err(pending, ENOMEM) };
            p
        };
        let s = &mut self.udps.list[i];
        *s = Socket::new();
        s.in_use = true;
        s.owner = pending.badge;
        s.port = port;
        reply_ok(pending, &[(FIRST_ID + i) as u64, port as u64]);
    }

    /// `UDP_SENDTO`: `data` from socket `id` to `to`:`port`.
    pub fn udp_sendto(&mut self, pending: Pending, id: u64, to: Addr, port: u16, data: &[u8]) {
        let Some(i) = index(self, pending.badge, id) else { return reply_err(pending, EINVAL) };
        if port == 0 || data.len() > MAX_DATA {
            return reply_err(pending, EINVAL);
        }
        if !self.reachable(&to) {
            return reply_err(pending, ENETUNREACH);
        }
        let local = self.udps.list[i].port;
        let now = uptime_ms();
        let s = &mut self.udps.list[i];
        if let Some(p) = s.peers.iter_mut().flatten().find(|p| p.0 == to && p.1 == port) {
            p.2 = now;
        } else {
            s.peers[s.next_peer] = Some((to, port, now));
            s.next_peer = (s.next_peer + 1) % PEERS;
        }
        // A next hop without a known hardware address loses the datagram,
        // which UDP allows; the program sees it as sent.
        let _ = self.send_udp_to(&to, local, port, data);
        reply_ok(pending, &[data.len() as u64]);
    }

    /// `UDP_RECVFROM`: the oldest datagram of socket `id`, at most `max`
    /// bytes of it, written to `out` after the sender's 16-byte address.
    /// Reply: its length, the sender's port, the full length (`EAGAIN`
    /// when none waits).
    pub fn udp_recvfrom(&mut self, pending: Pending, id: u64, max: usize, out: &mut [u8]) {
        let Some(i) = index(self, pending.badge, id) else { return reply_err(pending, EINVAL) };
        let s = &mut self.udps.list[i];
        if s.count == 0 {
            return reply_err(pending, EAGAIN);
        }
        let d = s.queue[s.head].take().unwrap();
        s.head = (s.head + 1) % QUEUE;
        s.count -= 1;
        let n = d.len.min(max).min(out.len().saturating_sub(16));
        out[..16].copy_from_slice(&d.from);
        out[16..16 + n].copy_from_slice(&d.data[..n]);
        reply_ok(pending, &[n as u64, d.port as u64, d.len as u64]);
    }

    /// `UDP_CLOSE`.
    pub fn udp_close(&mut self, pending: Pending, id: u64) {
        let Some(i) = index(self, pending.badge, id) else { return reply_err(pending, EINVAL) };
        self.udps.list[i] = Socket::new();
        reply_ok(pending, &[]);
    }

    /// The socket a datagram to `dst_port` is for, and whether it answers
    /// something the socket sent (then the firewall is not asked).
    pub fn udp_socket_for(
        &self,
        src: &Addr,
        src_port: u16,
        dst_port: u16,
    ) -> Option<(usize, bool)> {
        let i = self.udps.list.iter().position(|s| s.in_use && s.port == dst_port)?;
        let now = uptime_ms();
        let answer = self.udps.list[i]
            .peers
            .iter()
            .flatten()
            .any(|p| p.0 == *src && p.1 == src_port && now.saturating_sub(p.2) < PEER_MS);
        Some((i, answer))
    }

    /// Queues a datagram for socket `i`; a full queue drops it.
    pub fn udp_deliver(&mut self, i: usize, src: &Addr, src_port: u16, data: &[u8]) {
        let s = &mut self.udps.list[i];
        if s.count == QUEUE || data.len() > MAX_DATA {
            return;
        }
        let mut d = Datagram { from: *src, port: src_port, len: data.len(), data: [0; MAX_DATA] };
        d.data[..data.len()].copy_from_slice(data);
        let at = (s.head + s.count) % QUEUE;
        s.queue[at] = Some(d);
        s.count += 1;
    }

    /// `NET_WAIT` bits of `badge`'s UDP sockets: readable when a datagram
    /// waits, always writable.
    pub fn udp_ready(&self, badge: u64, want_write: u64) -> (u64, u64) {
        let (mut r, mut w) = (0, 0);
        for (i, s) in self.udps.list.iter().enumerate() {
            if !s.in_use || s.owner != badge {
                continue;
            }
            let bit = 1u64 << (FIRST_ID + i);
            if s.count > 0 {
                r |= bit;
            }
            if want_write & bit != 0 {
                w |= bit;
            }
        }
        (r, w)
    }
}
