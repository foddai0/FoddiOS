//! Networking: the protocol between a network card driver and `netd`, the
//! protocol between programs and `netd`, and a client for programs.
//! See `docs/abi/net.md`.
//!
//! As with filesystems, each client shares one buffer with the server
//! (`ATTACH`), keyed by the badge of its endpoint capability. A reply's
//! label is 0 on success or a negative error code. Calls that wait for the
//! network (DNS, ping, connect, receive) are answered when the result is
//! known or a timeout expires.

use crate::fs::BUF_SIZE;
use crate::ipc::{self, Handle, Message};
use crate::syscall::EINVAL;

/// NIC: attach the shared buffer (`cap` = memory object).
pub const NIC_ATTACH: u64 = 1;
/// NIC: hardware address. Reply: `data[0]` MAC in the low 48 bits (byte 0
/// of the address in the lowest byte).
pub const NIC_INFO: u64 = 2;
/// NIC: send the Ethernet frame of `data[0]` bytes held in the buffer.
pub const NIC_SEND: u64 = 3;
/// NIC: copy the next received frame into the buffer. Reply: `data[0]` its
/// length, 0 when no frame is waiting.
pub const NIC_RECV: u64 = 4;

/// netd: attach the shared buffer.
pub const NET_ATTACH: u64 = 1;
/// netd: configuration. Reply: `data[0]` address, `data[1]` netmask,
/// `data[2]` gateway, `data[3]` DNS server (IPv4, host order), 0 while
/// DHCP has not finished.
pub const NET_INFO: u64 = 2;
/// netd: resolve the host name held in the buffer (`data[0]` length) with
/// DNS. `data[1]`: DNS server to ask (0 = the one from DHCP), `data[2]`
/// its UDP port (0 = 53). Reply: `data[0]` the IPv4 address.
pub const NET_RESOLVE: u64 = 3;
/// netd: ICMP echo to `data[0]` (IPv4). Reply: `data[0]` round trip in ms.
pub const NET_PING: u64 = 4;
/// netd: open a TCP connection to `data[0]` (IPv4) port `data[1]`.
/// Reply: `data[0]` socket id, once connected.
pub const TCP_CONNECT: u64 = 5;
/// netd: queue `data[1]` bytes from the buffer on socket `data[0]`. Reply:
/// `data[0]` bytes accepted (may be fewer when the send buffer is full).
pub const TCP_SEND: u64 = 6;
/// netd: receive up to `data[1]` bytes from socket `data[0]` into the
/// buffer; waits for data. Reply: `data[0]` bytes, 0 when the peer closed.
pub const TCP_RECV: u64 = 7;
/// netd: close socket `data[0]` (a connection or a listener).
pub const TCP_CLOSE: u64 = 8;
/// netd: listen for TCP connections on port `data[0]`. Reply: `data[0]`
/// the listener's socket id.
pub const TCP_LISTEN: u64 = 9;
/// netd: take the next connection of listener `data[0]`; waits for one
/// unless `data[1]` has `NOWAIT` (then `EAGAIN`). Reply: `data[0]` the new
/// socket id, `data[1]` the peer's address, `data[2]` its port.
pub const TCP_ACCEPT: u64 = 10;
/// netd: wait until one of the client's sockets is ready or `data[1]`
/// milliseconds pass (0: just look). `data[0]`: sockets (bit n = socket n)
/// to report when they can take more data. Reply: `data[0]` sockets with
/// data to read, an ended stream or a connection to accept; `data[1]` the
/// requested sockets that can be written.
pub const NET_WAIT: u64 = 11;
/// Flag for `TCP_RECV` (`data[2]`) and `TCP_ACCEPT` (`data[1]`): answer
/// `EAGAIN` at once instead of waiting.
pub const NOWAIT: u64 = 1;

/// netd, virtual switch: connect a virtual machine's network card to the
/// switch as a port with MAC address `data[0]` (low 48 bits, like
/// `NIC_INFO`). `cap` is a notification (send right) that netd signals
/// with bit 0 when frames wait for the port. One port per client badge.
pub const PORT_OPEN: u64 = 16;
/// netd, virtual switch: send the Ethernet frame of `data[0]` bytes held
/// in the buffer from the port.
pub const PORT_SEND: u64 = 17;
/// netd, virtual switch: copy the next frame for the port into the buffer.
/// Reply: `data[0]` its length, 0 when none is waiting.
pub const PORT_RECV: u64 = 18;

/// netd: firewall state. Reply: `data[0]` packets dropped since start,
/// `data[1]` new inbound packets accepted, `data[2]` whose pings are
/// answered (`Scope`), `data[3]` number of allow rules.
pub const FW_STATUS: u64 = 32;
/// netd: copy the allow rules into the buffer (`Rule::SIZE` bytes each).
/// Reply: `data[0]` their number.
pub const FW_RULES: u64 = 33;
/// netd: copy the log of blocked senders into the buffer, the most recent
/// first (`Blocked::SIZE` bytes each). Reply: `data[0]` their number,
/// `data[1]` netd's uptime clock in milliseconds.
pub const FW_LOG: u64 = 34;
/// netd: allow inbound packets to a port. `data[0]` protocol (6 TCP, 17
/// UDP), `data[1]` port, `data[2]` scope (1 local network, 2 anyone),
/// `data[3]` length of the rule's name held in the buffer. Replaces the
/// rule for the same protocol and port. Administrators only
/// ([`is_admin`]); others get `EPERM`.
pub const FW_ALLOW: u64 = 35;
/// netd: remove the rule for protocol `data[0]`, port `data[1]`.
/// Administrators only.
pub const FW_REMOVE: u64 = 36;
/// netd: choose whose pings are answered: `data[0]` 0 nobody, 1 local
/// network, 2 anyone. Administrators only.
pub const FW_SET_PING: u64 = 37;

/// Badge bit of the netd capabilities that may change the firewall. netd
/// keeps one shared buffer per badge, so the shell, which holds netd's
/// endpoint unbadged, mints a badge with this bit for each start of
/// Settings; the badges it gives other programs never have it.
pub const BADGE_ADMIN: u64 = 1 << 63;

/// True when a client's badge may change the firewall.
pub const fn is_admin(badge: u64) -> bool {
    badge & BADGE_ADMIN != 0
}

pub use foddi_netfilter::{Blocked, MAX_RULES, Proto, Reason, Rule, Scope};

/// The firewall's counters and ping policy.
#[derive(Clone, Copy, Debug)]
pub struct FirewallStatus {
    pub dropped: u64,
    pub accepted: u64,
    pub ping: Scope,
    pub rules: usize,
}

/// Error codes specific to networking (negative, like the others).
pub const ETIMEDOUT: i64 = -110;
pub const ECONNREFUSED: i64 = -111;
pub const ENETDOWN: i64 = -100;
pub const EHOSTUNREACH: i64 = -113;

/// An IPv4 address in host byte order.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Ipv4(pub u32);

impl Ipv4 {
    pub const fn new(a: u8, b: u8, c: u8, d: u8) -> Ipv4 {
        Ipv4((a as u32) << 24 | (b as u32) << 16 | (c as u32) << 8 | d as u32)
    }

    pub const fn octets(self) -> [u8; 4] {
        self.0.to_be_bytes()
    }
}

impl core::fmt::Display for Ipv4 {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        let [a, b, c, d] = self.octets();
        write!(f, "{a}.{b}.{c}.{d}")
    }
}

/// Network configuration from DHCP.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub address: Ipv4,
    pub netmask: Ipv4,
    pub gateway: Ipv4,
    pub dns: Ipv4,
}

/// A connection to `netd`.
pub struct Net {
    server: Handle,
    buf: &'static mut [u8],
}

fn call(server: Handle, msg: &mut Message) -> Result<(), i64> {
    ipc::call(server, msg)?;
    crate::fs::check(msg)
}

impl Net {
    /// Connects to netd through `server`, sharing a buffer mapped at
    /// `buf_addr` (page aligned, `BUF_SIZE` bytes free).
    pub fn connect(server: Handle, buf_addr: u64) -> Result<Net, i64> {
        let mem = ipc::mem_create(BUF_SIZE as u64)?;
        ipc::mem_map(mem, buf_addr)?;
        let mut msg = Message::new(NET_ATTACH);
        msg.cap = mem as u64;
        call(server, &mut msg)?;
        // SAFETY: the object was just mapped there, writable, BUF_SIZE bytes.
        let buf = unsafe { core::slice::from_raw_parts_mut(buf_addr as *mut u8, BUF_SIZE) };
        Ok(Net { server, buf })
    }

    /// The configuration, or `None` while DHCP is still running.
    pub fn config(&mut self) -> Result<Option<Config>, i64> {
        let mut msg = Message::new(NET_INFO);
        call(self.server, &mut msg)?;
        if msg.data[0] == 0 {
            return Ok(None);
        }
        Ok(Some(Config {
            address: Ipv4(msg.data[0] as u32),
            netmask: Ipv4(msg.data[1] as u32),
            gateway: Ipv4(msg.data[2] as u32),
            dns: Ipv4(msg.data[3] as u32),
        }))
    }

    /// Resolves `name` to an IPv4 address. `server` overrides the DNS
    /// server from DHCP (address and UDP port).
    pub fn resolve(&mut self, name: &str, server: Option<(Ipv4, u16)>) -> Result<Ipv4, i64> {
        let bytes = name.as_bytes();
        if bytes.is_empty() || bytes.len() > 253 {
            return Err(EINVAL);
        }
        self.buf[..bytes.len()].copy_from_slice(bytes);
        let mut msg = Message::new(NET_RESOLVE);
        msg.data[0] = bytes.len() as u64;
        if let Some((ip, port)) = server {
            msg.data[1] = ip.0 as u64;
            msg.data[2] = port as u64;
        }
        call(self.server, &mut msg)?;
        Ok(Ipv4(msg.data[0] as u32))
    }

    /// Sends an ICMP echo and returns the round trip time in milliseconds.
    pub fn ping(&mut self, to: Ipv4) -> Result<u64, i64> {
        let mut msg = Message::new(NET_PING);
        msg.data[0] = to.0 as u64;
        call(self.server, &mut msg)?;
        Ok(msg.data[0])
    }

    /// Opens a TCP connection.
    pub fn tcp_connect(&mut self, to: Ipv4, port: u16) -> Result<u64, i64> {
        let mut msg = Message::new(TCP_CONNECT);
        msg.data[0] = to.0 as u64;
        msg.data[1] = port as u64;
        call(self.server, &mut msg)?;
        Ok(msg.data[0])
    }

    /// Sends all of `data` on a socket.
    pub fn tcp_send(&mut self, socket: u64, mut data: &[u8]) -> Result<(), i64> {
        while !data.is_empty() {
            let n = data.len().min(self.buf.len());
            self.buf[..n].copy_from_slice(&data[..n]);
            let mut msg = Message::new(TCP_SEND);
            msg.data[0] = socket;
            msg.data[1] = n as u64;
            call(self.server, &mut msg)?;
            let sent = (msg.data[0] as usize).min(n);
            if sent == 0 {
                crate::syscall::sleep_ms(10);
            }
            data = &data[sent..];
        }
        Ok(())
    }

    /// Receives into `out`; waits for data. Returns 0 when the peer closed.
    pub fn tcp_recv(&mut self, socket: u64, out: &mut [u8]) -> Result<usize, i64> {
        let mut msg = Message::new(TCP_RECV);
        msg.data[0] = socket;
        msg.data[1] = out.len().min(self.buf.len()) as u64;
        call(self.server, &mut msg)?;
        let n = (msg.data[0] as usize).min(out.len());
        out[..n].copy_from_slice(&self.buf[..n]);
        Ok(n)
    }

    /// Receives into `out` without waiting: `EAGAIN` when nothing is
    /// there. Returns 0 when the peer closed.
    pub fn tcp_recv_now(&mut self, socket: u64, out: &mut [u8]) -> Result<usize, i64> {
        let mut msg = Message::new(TCP_RECV);
        msg.data[0] = socket;
        msg.data[1] = out.len().min(self.buf.len()) as u64;
        msg.data[2] = NOWAIT;
        call(self.server, &mut msg)?;
        let n = (msg.data[0] as usize).min(out.len());
        out[..n].copy_from_slice(&self.buf[..n]);
        Ok(n)
    }

    /// Queues as much of `data` as fits in the socket's send buffer
    /// without waiting; returns the count (0 when it is full).
    pub fn tcp_send_some(&mut self, socket: u64, data: &[u8]) -> Result<usize, i64> {
        let n = data.len().min(self.buf.len());
        self.buf[..n].copy_from_slice(&data[..n]);
        let mut msg = Message::new(TCP_SEND);
        msg.data[0] = socket;
        msg.data[1] = n as u64;
        call(self.server, &mut msg)?;
        Ok((msg.data[0] as usize).min(n))
    }

    /// Listens for connections on `port`; returns the listener's id.
    pub fn tcp_listen(&mut self, port: u16) -> Result<u64, i64> {
        let mut msg = Message::new(TCP_LISTEN);
        msg.data[0] = port as u64;
        call(self.server, &mut msg)?;
        Ok(msg.data[0])
    }

    /// Takes the next connection of a listener: (socket, peer address,
    /// peer port). With `wait` false, `EAGAIN` when none is waiting.
    pub fn tcp_accept(&mut self, listener: u64, wait: bool) -> Result<(u64, Ipv4, u16), i64> {
        let mut msg = Message::new(TCP_ACCEPT);
        msg.data[0] = listener;
        msg.data[1] = if wait { 0 } else { NOWAIT };
        call(self.server, &mut msg)?;
        Ok((msg.data[0], Ipv4(msg.data[1] as u32), msg.data[2] as u16))
    }

    /// Waits up to `ms` milliseconds for one of this client's sockets to
    /// be ready. Returns (sockets to read or accept, sockets in
    /// `want_write` that can be written), bit n for socket n.
    pub fn wait(&mut self, want_write: u64, ms: u64) -> Result<(u64, u64), i64> {
        let mut msg = Message::new(NET_WAIT);
        msg.data[0] = want_write;
        msg.data[1] = ms;
        call(self.server, &mut msg)?;
        Ok((msg.data[0], msg.data[1]))
    }

    pub fn tcp_close(&mut self, socket: u64) {
        let mut msg = Message::new(TCP_CLOSE);
        msg.data[0] = socket;
        let _ = ipc::call(self.server, &mut msg);
    }

    /// The firewall's counters and ping policy.
    pub fn firewall(&mut self) -> Result<FirewallStatus, i64> {
        let mut msg = Message::new(FW_STATUS);
        call(self.server, &mut msg)?;
        Ok(FirewallStatus {
            dropped: msg.data[0],
            accepted: msg.data[1],
            ping: Scope::from_u8(msg.data[2] as u8).ok_or(EINVAL)?,
            rules: msg.data[3] as usize,
        })
    }

    /// Copies the allow rules into `out`; returns how many.
    pub fn firewall_rules(&mut self, out: &mut [Option<Rule>]) -> Result<usize, i64> {
        let mut msg = Message::new(FW_RULES);
        call(self.server, &mut msg)?;
        let n = (msg.data[0] as usize).min(out.len());
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = if i < n { Rule::decode(&self.buf[i * Rule::SIZE..]) } else { None };
        }
        Ok(n)
    }

    /// Copies the log of blocked senders into `out`, the most recent
    /// first; returns how many and netd's clock (uptime, milliseconds).
    pub fn firewall_log(&mut self, out: &mut [Option<Blocked>]) -> Result<(usize, u64), i64> {
        let mut msg = Message::new(FW_LOG);
        call(self.server, &mut msg)?;
        let n = (msg.data[0] as usize).min(out.len());
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = if i < n { Blocked::decode(&self.buf[i * Blocked::SIZE..]) } else { None };
        }
        Ok((n, msg.data[1]))
    }

    /// Allows inbound packets to a port (administrators only).
    pub fn firewall_allow(&mut self, rule: &Rule) -> Result<(), i64> {
        let name = rule.name().as_bytes();
        self.buf[..name.len()].copy_from_slice(name);
        let mut msg = Message::new(FW_ALLOW);
        msg.data[0] = rule.proto as u64;
        msg.data[1] = rule.port as u64;
        msg.data[2] = rule.scope as u64;
        msg.data[3] = name.len() as u64;
        call(self.server, &mut msg)
    }

    /// Removes an allow rule (administrators only).
    pub fn firewall_remove(&mut self, proto: Proto, port: u16) -> Result<(), i64> {
        let mut msg = Message::new(FW_REMOVE);
        msg.data[0] = proto as u64;
        msg.data[1] = port as u64;
        call(self.server, &mut msg)
    }

    /// Chooses whose pings are answered (administrators only).
    pub fn firewall_set_ping(&mut self, scope: Scope) -> Result<(), i64> {
        let mut msg = Message::new(FW_SET_PING);
        msg.data[0] = scope as u64;
        call(self.server, &mut msg)
    }
}
