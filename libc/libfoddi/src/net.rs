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
/// of the address in the lowest byte); `data[1]` [`LINK_KNOWN`] when the
/// driver watches the link and [`LINK_UP`] while there is one; `data[2]`
/// for a Wi-Fi card, a number that changes with the network joined.
pub const NIC_INFO: u64 = 2;
/// NIC: send the Ethernet frame of `data[0]` bytes held in the buffer.
pub const NIC_SEND: u64 = 3;
/// NIC: copy the next received frame into the buffer. Reply: `data[0]` its
/// length, 0 when no frame is waiting.
pub const NIC_RECV: u64 = 4;
/// NIC: `data[0]` 1: also receive the frames for other addresses, which
/// virtual machines on the external switch have; 0: only our own.
pub const NIC_ALL_FRAMES: u64 = 5;
/// Bits of `NIC_INFO`'s `data[1]`.
pub const LINK_KNOWN: u64 = 1;
pub const LINK_UP: u64 = 2;
/// The bit a driver signals on netd's notification when the link comes or
/// goes (bit 0: frames wait).
pub const NIC_LINK_EVENT: u64 = 4;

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
/// the listener's socket id. With [`LISTEN_LOCAL`] in `data[1]` only
/// programs of this computer can connect (127.0.0.1 or ::1), also without
/// a network.
pub const TCP_LISTEN: u64 = 9;
/// Flag for `TCP_LISTEN` (`data[1]`): loopback only.
pub const LISTEN_LOCAL: u64 = 1;
/// The loopback port of the local models' API (ADR-0055), kept from apps
/// so that none can take its place.
pub const MODELS_API_PORT: u16 = 11435;
/// The loopback port of the MCP server (ADR-0101), kept from apps too.
pub const MCP_PORT: u16 = 11436;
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
/// netd: how the computer gets its IPv4 address. `data[0]` 0 automatic
/// (DHCP), 1 manual: `data[1]` address, `data[2]` netmask, `data[3]`
/// gateway (0 = none), `data[4]` DNS server (0 = none). Saved on the
/// disk. Administrators only.
pub const NET_IPV4_SET: u64 = 38;
/// netd: publish TCP port `data[0]` of this computer's IPv4 address to
/// port `data[1]` of the machine with MAC `data[2]` (low 48 bits) on the
/// NAT switch (containers, ADR-0056). Only connections from the local
/// network (this computer's IPv4 subnet) are passed on; the firewall is
/// not asked, the publishing is the user's choice. Only badges with
/// [`BADGE_PUBLISH`]. `EADDRINUSE`-like `EBUSY`: the port is taken (by
/// netd itself, a translated flow range or another publishing); `EINVAL`:
/// below 1024 or in netd's own ranges.
pub const NET_PUBLISH: u64 = 39;
/// netd: stop publishing port `data[0]`, or every port of this badge
/// when it is 0.
pub const NET_UNPUBLISH: u64 = 40;

/// Badge bit of the netd capabilities that may change the firewall. netd
/// keeps one shared buffer per badge, so the shell, which holds netd's
/// endpoint unbadged, mints a badge with this bit for each start of
/// Settings; the badges it gives other programs never have it.
pub const BADGE_ADMIN: u64 = 1 << 63;

/// Badge bit of a look-only netd capability (SEC8): its holder may attach
/// its buffer and read the counters and the status, nothing else. The
/// shell gives one to the Task Manager.
pub const BADGE_LOOK: u64 = 1 << 61;

/// Whether a look-only client may send a request with `label`.
pub const fn look_allows(label: u64) -> bool {
    matches!(label, NET_ATTACH | NET_COUNTERS | NET_STATUS)
}

/// The badge bit of the Security Center's capability: it may close
/// firewall rules and put back exactly the rules it closed, nothing else
/// (ADR-0061). netd keeps the list of what it closed.
pub const BADGE_FIREWALL_CARE: u64 = 1 << 62;

/// The badge bit of the capability that may publish ports of machines on
/// the NAT switch ([`NET_PUBLISH`]); init gives it to containersd only.
pub const BADGE_PUBLISH: u64 = 1 << 60;

/// `Status::dhcp_state` of an IPv4 address set by hand (no DHCP).
pub const DHCP_MANUAL: u8 = 5;

/// True when a client's badge may close firewall rules and open them again.
pub const fn is_firewall_care(badge: u64) -> bool {
    badge & BADGE_FIREWALL_CARE != 0
}

/// True when a client's badge may change the firewall.
pub const fn is_admin(badge: u64) -> bool {
    badge & BADGE_ADMIN != 0
}

/// netd badges from this value up belong to apps the shell starts (the
/// badges below it are init's system services). Apps may not take ports
/// below 1024 or ports the firewall has an allow rule for: those are the
/// system services' (`EACCES`).
pub const APP_BADGE_BASE: u64 = 0x1000;

/// Whether `badge` is an app's (not a system service's, not an
/// administrator's or the Security Center's). The bits above the badge
/// number ([`BADGE_PUBLISH`]) do not make a service an app.
pub const fn is_app(badge: u64) -> bool {
    !is_admin(badge) && !is_firewall_care(badge) && badge & !BADGE_PUBLISH >= APP_BADGE_BASE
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

/// netd: resolve the name in the buffer to all its addresses (A and AAAA
/// records). Request as `NET_RESOLVE`. Reply: `data[0]` the number of
/// addresses written to the buffer (16 bytes each, IPv4 as
/// `::ffff:a.b.c.d`), in the order to try them; `data[1]` how many are
/// IPv6.
pub const NET_RESOLVE_ALL: u64 = 12;
/// netd: open a TCP connection to the IPv6 address in `data[0]` (first 8
/// bytes, big endian) and `data[1]`, port `data[2]`; `data[3]` limits the
/// wait in ms (0 = 30 s). `TCP_CONNECT` takes the same limit in `data[2]`.
pub const TCP_CONNECT6: u64 = 13;
/// netd: ICMPv6 echo to the address in `data[0]`, `data[1]`.
pub const NET_PING6: u64 = 14;
/// netd: the full configuration of both families, written to the buffer
/// as described in `docs/abi/net.md`. Reply: `data[0]` its length.
pub const NET_STATUS: u64 = 15;
/// netd: the devices of the home network map (A5), written to the buffer
/// as `foddi_lan` records of 16 bytes (address, MAC, seconds since seen).
/// Reply: `data[0]` how many, `data[1]` 1 when the user allowed discovery.
pub const NET_DEVICES: u64 = 19;
/// netd: allows (`data[0]` = 1) or stops network discovery and saves the
/// choice (administrators only). Allowing starts a sweep at once.
pub const NET_SET_DISCOVERY: u64 = 20;
/// netd: sends one UDP datagram and waits for the answer (ADR-0045). The
/// buffer holds the 16-byte server address, then the datagram;
/// `data[0]` its length (at most 512), `data[1]` the server's port,
/// `data[2]` how long to wait in ms (0 = 2 s, at most 10 s). Only the
/// server, from that port, can answer, to the random local port the
/// datagram left from. Reply: `data[0]` length of the answer, copied to
/// the start of the buffer (`ETIMEDOUT` without one).
pub const UDP_EXCHANGE: u64 = 21;
/// netd: the TCP ports this computer listens on (A4 step 3), written to
/// the buffer as two-byte little-endian ports, each once. Reply:
/// `data[0]` how many. Whether the firewall lets anyone reach them is in
/// its rules (`FW_RULES`).
pub const NET_LISTENING: u64 = 22;
/// netd: traffic on the network card since boot (ADR-0072). Reply:
/// `data[0]` bytes received, `data[1]` bytes sent, `data[2]` frames
/// received, `data[3]` frames sent, `data[4]` 1 when an address is set.
pub const NET_COUNTERS: u64 = 23;
/// netd: a UDP socket on port `data[0]` (0: a free dynamic port).
/// Reply: `data[0]` the socket id (`NET_WAIT` bit), `data[1]` the local
/// port (`EADDRINUSE`).
pub const UDP_OPEN: u64 = 24;
/// netd: sends a datagram from socket `data[0]`: the 16-byte address in the
/// buffer, then `data[1]` bytes (at most `UDP_MAX`); `data[2]` the port.
/// Reply: `data[0]` bytes sent.
pub const UDP_SENDTO: u64 = 25;
/// netd: the oldest datagram of socket `data[0]`, at most `data[1]` bytes,
/// copied after the sender's 16-byte address at the start of the buffer.
/// Reply: `data[0]` bytes copied, `data[1]` the sender's port, `data[2]`
/// the datagram's full length; `EAGAIN` when none waits (never blocks).
pub const UDP_RECVFROM: u64 = 26;
/// netd: closes UDP socket `data[0]`.
pub const UDP_CLOSE: u64 = 27;
/// netd: turn keep-alive on (`data[1]` = 1) or off (0) for connection
/// `data[0]`: when the peer has been silent for two hours, netd checks
/// that it is still there and ends the connection with `ETIMEDOUT` if it
/// does not answer (RFC 1122 4.2.3.6).
pub const TCP_KEEPALIVE: u64 = 28;
/// Largest datagram payload a UDP socket sends or keeps.
pub const UDP_MAX: usize = 1472;
/// Largest datagram of a `UDP_EXCHANGE`.
pub const UDP_EXCHANGE_MAX: usize = 512;
/// Length of the `NET_STATUS` record.
pub const STATUS_SIZE: usize = 240;

/// Error codes specific to networking (negative, like the others).
pub const ETIMEDOUT: i64 = -110;
pub const ECONNREFUSED: i64 = -111;
pub const ENETDOWN: i64 = -100;
pub const EHOSTUNREACH: i64 = -113;
/// No address or route for that family.
pub const ENETUNREACH: i64 = -101;
/// A UDP port already has a socket.
pub const EADDRINUSE: i64 = -98;

/// An IPv4 address in host byte order.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Ipv4(pub u32);

impl Ipv4 {
    /// Parses dotted decimal (`192.168.1.10`).
    pub fn parse(text: &str) -> Option<Ipv4> {
        parse_v4(text)
    }

    /// The netmask of a prefix length (`/24` is 255.255.255.0).
    pub const fn mask(prefix: u32) -> Ipv4 {
        let p = if prefix > 32 { 32 } else { prefix };
        Ipv4(if p == 0 { 0 } else { u32::MAX << (32 - p) })
    }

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

/// An IPv6 address (bytes in network order).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Ipv6(pub [u8; 16]);

impl Ipv6 {
    pub fn segments(&self) -> [u16; 8] {
        let mut s = [0u16; 8];
        for (i, v) in s.iter_mut().enumerate() {
            *v = u16::from_be_bytes([self.0[2 * i], self.0[2 * i + 1]]);
        }
        s
    }

    /// The IPv4 address of an IPv4-mapped address (`::ffff:a.b.c.d`).
    pub fn to_v4(&self) -> Option<Ipv4> {
        let a = &self.0;
        (a[..10] == [0; 10] && a[10] == 0xff && a[11] == 0xff)
            .then(|| Ipv4(u32::from_be_bytes([a[12], a[13], a[14], a[15]])))
    }

    pub fn from_v4(ip: Ipv4) -> Ipv6 {
        let mut a = [0u8; 16];
        a[10] = 0xff;
        a[11] = 0xff;
        a[12..].copy_from_slice(&ip.0.to_be_bytes());
        Ipv6(a)
    }

    pub fn is_unspecified(&self) -> bool {
        self.0 == [0; 16]
    }

    pub fn words(&self) -> (u64, u64) {
        let mut hi = [0u8; 8];
        let mut lo = [0u8; 8];
        hi.copy_from_slice(&self.0[..8]);
        lo.copy_from_slice(&self.0[8..]);
        (u64::from_be_bytes(hi), u64::from_be_bytes(lo))
    }
}

impl core::fmt::Display for Ipv6 {
    /// RFC 5952: lower case, no leading zeros, the longest run of two or
    /// more zero groups (the first if tied) shortened to `::`.
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        if let Some(v4) = self.to_v4() {
            return write!(f, "::ffff:{v4}");
        }
        let s = self.segments();
        let (mut best, mut best_len, mut i) = (8, 0, 0);
        while i < 8 {
            if s[i] == 0 {
                let start = i;
                while i < 8 && s[i] == 0 {
                    i += 1;
                }
                if i - start > best_len && i - start >= 2 {
                    best = start;
                    best_len = i - start;
                }
            } else {
                i += 1;
            }
        }
        let mut k = 0;
        while k < 8 {
            if k == best {
                f.write_str("::")?;
                k += best_len;
                continue;
            }
            if k != 0 && k != best + best_len {
                f.write_str(":")?;
            }
            write!(f, "{:x}", s[k])?;
            k += 1;
        }
        Ok(())
    }
}

/// An address of either family.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum IpAddr {
    V4(Ipv4),
    V6(Ipv6),
}

impl IpAddr {
    /// From the 16-byte form netd uses (IPv4 mapped).
    pub fn from_bytes(b: &[u8]) -> IpAddr {
        let mut a = [0u8; 16];
        a.copy_from_slice(&b[..16]);
        let v6 = Ipv6(a);
        match v6.to_v4() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        }
    }

    /// Parses `a.b.c.d` or an IPv6 address (optionally in brackets).
    pub fn parse(text: &str) -> Option<IpAddr> {
        let t = text.strip_prefix('[').and_then(|t| t.strip_suffix(']')).unwrap_or(text);
        if let Some(v4) = parse_v4(t) {
            return Some(IpAddr::V4(v4));
        }
        parse_v6(t).map(IpAddr::V6)
    }
}

impl core::fmt::Display for IpAddr {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            IpAddr::V4(a) => a.fmt(f),
            IpAddr::V6(a) => a.fmt(f),
        }
    }
}

fn parse_v4(t: &str) -> Option<Ipv4> {
    let mut v = 0u32;
    let mut parts = 0;
    for p in t.split('.') {
        if p.is_empty() || p.len() > 3 || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let n: u32 = p.parse().ok()?;
        if n > 255 {
            return None;
        }
        v = v << 8 | n;
        parts += 1;
    }
    (parts == 4).then_some(Ipv4(v))
}

fn parse_v6(t: &str) -> Option<Ipv6> {
    // Up to eight groups around at most one "::"; the last 32 bits may be
    // written as an IPv4 address.
    let (head, tail) = match t.find("::") {
        Some(i) => (&t[..i], Some(&t[i + 2..])),
        None => (t, None),
    };
    let mut groups = [0u16; 8];
    let fill = |part: &str, out: &mut [u16; 8], at: &mut usize| -> Option<()> {
        if part.is_empty() {
            return Some(());
        }
        for g in part.split(':') {
            if g.contains('.') {
                let v4 = parse_v4(g)?;
                if *at + 2 > 8 {
                    return None;
                }
                out[*at] = (v4.0 >> 16) as u16;
                out[*at + 1] = v4.0 as u16;
                *at += 2;
                continue;
            }
            if g.is_empty() || g.len() > 4 || *at >= 8 {
                return None;
            }
            out[*at] = u16::from_str_radix(g, 16).ok()?;
            *at += 1;
        }
        Some(())
    };
    let mut first = [0u16; 8];
    let mut n1 = 0;
    fill(head, &mut first, &mut n1)?;
    let mut second = [0u16; 8];
    let mut n2 = 0;
    if let Some(tail) = tail {
        if tail.contains("::") {
            return None;
        }
        fill(tail, &mut second, &mut n2)?;
        if n1 + n2 > 7 {
            return None;
        }
    } else if n1 != 8 {
        return None;
    }
    groups[..n1].copy_from_slice(&first[..n1]);
    groups[8 - n2..].copy_from_slice(&second[..n2]);
    let mut a = [0u8; 16];
    for (i, g) in groups.iter().enumerate() {
        a[2 * i..2 * i + 2].copy_from_slice(&g.to_be_bytes());
    }
    Some(Ipv6(a))
}

/// An IPv6 address of the interface.
#[derive(Clone, Copy, Debug)]
pub struct Ipv6Address {
    pub address: Ipv6,
    pub prefix_len: u8,
    /// From stateless autoconfiguration (true) or DHCPv6 (false).
    pub slaac: bool,
}

/// Traffic on the network card ([`NET_COUNTERS`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct Counters {
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub rx_frames: u64,
    pub tx_frames: u64,
    pub online: bool,
}

/// Everything netd knows about the interface (`NET_STATUS`).
#[derive(Clone, Copy, Debug)]
pub struct Status {
    pub mac: [u8; 6],
    /// DHCPv4: 0 discovering, 1 requesting, 2 bound, 3 renewing,
    /// 4 rebinding; [`DHCP_MANUAL`] for an address set by hand.
    pub dhcp_state: u8,
    /// `None` without an IPv4 lease.
    pub ipv4: Option<Config>,
    /// Seconds left on the lease (`u32::MAX` = infinite).
    pub lease_left: u32,
    pub link_local: Option<Ipv6>,
    pub router6: Option<Ipv6>,
    pub ipv6: [Option<Ipv6Address>; 4],
    pub dhcp6_state: u8,
    pub mtu6: u16,
    pub dns: [Option<IpAddr>; 6],
    /// The Wi-Fi card is in use, not the cable.
    pub wifi: bool,
    /// The cable is in, or the Wi-Fi network is joined (true too when the
    /// driver cannot tell).
    pub link_up: bool,
}

impl Status {
    /// True once either family has an address that reaches beyond the
    /// link (an IPv4 lease, or a global IPv6 address and a router).
    pub fn online(&self) -> bool {
        self.ipv4.is_some() || (self.ipv6[0].is_some() && self.router6.is_some())
    }

    fn parse(b: &[u8]) -> Status {
        let v4 = |at: usize| Ipv4(u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]));
        let v6 = |at: usize| {
            let mut a = [0u8; 16];
            a.copy_from_slice(&b[at..at + 16]);
            Ipv6(a)
        };
        let mut mac = [0u8; 6];
        mac.copy_from_slice(&b[2..8]);
        let address = v4(8);
        let mut ipv6 = [None; 4];
        for (k, slot) in ipv6.iter_mut().enumerate().take((b[25] as usize).min(4)) {
            let at = 64 + 20 * k;
            *slot = Some(Ipv6Address {
                address: v6(at),
                prefix_len: b[at + 16],
                slaac: b[at + 17] == 1,
            });
        }
        let mut dns = [None; 6];
        for (k, slot) in dns.iter_mut().enumerate().take((b[24] as usize).min(6)) {
            *slot = Some(IpAddr::from_bytes(&b[144 + 16 * k..]));
        }
        let flags = b[26];
        Status {
            mac,
            dhcp_state: b[1],
            ipv4: (address.0 != 0).then(|| Config {
                address,
                netmask: v4(12),
                gateway: v4(16),
                dns: dns
                    .iter()
                    .flatten()
                    .find_map(|d| if let IpAddr::V4(a) = d { Some(*a) } else { None })
                    .unwrap_or_default(),
            }),
            lease_left: u32::from_le_bytes([b[20], b[21], b[22], b[23]]),
            link_local: (flags & 8 != 0).then(|| v6(32)),
            router6: (flags & 1 != 0).then(|| v6(48)),
            ipv6,
            dhcp6_state: b[27],
            mtu6: u16::from_le_bytes([b[28], b[29]]),
            dns,
            wifi: b[30] != 0,
            link_up: b[31] != 0,
        }
    }
}

/// Addresses a name resolved to, in the order to try them.
#[derive(Clone, Copy, Debug)]
pub struct Addresses {
    pub list: [IpAddr; 16],
    pub len: usize,
}

impl Addresses {
    pub fn as_slice(&self) -> &[IpAddr] {
        &self.list[..self.len]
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

    /// Everything about the interface, both families.
    /// Traffic on the network card since boot ([`NET_COUNTERS`]).
    pub fn counters(&mut self) -> Result<Counters, i64> {
        let mut msg = Message::new(NET_COUNTERS);
        call(self.server, &mut msg)?;
        let d = msg.data;
        Ok(Counters {
            rx_bytes: d[0],
            tx_bytes: d[1],
            rx_frames: d[2],
            tx_frames: d[3],
            online: d[4] == 1,
        })
    }

    pub fn status(&mut self) -> Result<Status, i64> {
        let mut msg = Message::new(NET_STATUS);
        call(self.server, &mut msg)?;
        Ok(Status::parse(&self.buf[..STATUS_SIZE]))
    }

    /// Resolves `name` to all its addresses (IPv6 and IPv4), in the order
    /// to try them. A literal address is returned as it is.
    pub fn resolve_all(
        &mut self,
        name: &str,
        server: Option<(Ipv4, u16)>,
    ) -> Result<Addresses, i64> {
        let mut out = Addresses { list: [IpAddr::V4(Ipv4(0)); 16], len: 0 };
        if let Some(a) = IpAddr::parse(name) {
            out.list[0] = a;
            out.len = 1;
            return Ok(out);
        }
        let bytes = name.as_bytes();
        if bytes.is_empty() || bytes.len() > 253 {
            return Err(EINVAL);
        }
        self.buf[..bytes.len()].copy_from_slice(bytes);
        let mut msg = Message::new(NET_RESOLVE_ALL);
        msg.data[0] = bytes.len() as u64;
        if let Some((ip, port)) = server {
            msg.data[1] = ip.0 as u64;
            msg.data[2] = port as u64;
        }
        call(self.server, &mut msg)?;
        out.len = (msg.data[0] as usize).min(16);
        for k in 0..out.len {
            out.list[k] = IpAddr::from_bytes(&self.buf[16 * k..]);
        }
        Ok(out)
    }

    /// Opens a TCP connection to an address of either family; `timeout_ms`
    /// limits the wait for the peer (0 = netd's default, 30 s).
    pub fn tcp_connect_addr(&mut self, to: IpAddr, port: u16, timeout_ms: u64) -> Result<u64, i64> {
        let mut msg = match to {
            IpAddr::V4(v4) => {
                let mut m = Message::new(TCP_CONNECT);
                m.data[0] = v4.0 as u64;
                m.data[1] = port as u64;
                m.data[2] = timeout_ms;
                m
            }
            IpAddr::V6(v6) => {
                let mut m = Message::new(TCP_CONNECT6);
                (m.data[0], m.data[1]) = v6.words();
                m.data[2] = port as u64;
                m.data[3] = timeout_ms;
                m
            }
        };
        call(self.server, &mut msg)?;
        Ok(msg.data[0])
    }

    /// Resolves `host` and connects to the first address that answers:
    /// IPv6 first when the network has it, each attempt but the last
    /// limited to a few seconds (a simple form of RFC 8305 "Happy
    /// Eyeballs"). `dns` overrides the DNS server. Returns the socket and
    /// the address it reached.
    pub fn connect_host(
        &mut self,
        host: &str,
        port: u16,
        dns: Option<(Ipv4, u16)>,
    ) -> Result<(u64, IpAddr), i64> {
        let addrs = self.resolve_all(host, dns)?;
        self.connect_any(&addrs, port)
    }

    /// Connects to the first of `addrs` that answers (see `connect_host`).
    pub fn connect_any(&mut self, addrs: &Addresses, port: u16) -> Result<(u64, IpAddr), i64> {
        let list = addrs.as_slice();
        let mut last = crate::syscall::ENOENT;
        for (k, a) in list.iter().enumerate() {
            let timeout = if k + 1 < list.len() { 4000 } else { 0 };
            match self.tcp_connect_addr(*a, port, timeout) {
                Ok(s) => return Ok((s, *a)),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// Sends `data` to `to`:`port` over UDP and copies the answer into
    /// `out` (see `UDP_EXCHANGE`); returns its length.
    pub fn udp_exchange(
        &mut self,
        to: IpAddr,
        port: u16,
        data: &[u8],
        timeout_ms: u64,
        out: &mut [u8],
    ) -> Result<usize, i64> {
        if data.len() > UDP_EXCHANGE_MAX {
            return Err(EINVAL);
        }
        let addr = match to {
            IpAddr::V4(v4) => Ipv6::from_v4(v4).0,
            IpAddr::V6(v6) => v6.0,
        };
        self.buf[..16].copy_from_slice(&addr);
        self.buf[16..16 + data.len()].copy_from_slice(data);
        let mut msg = Message::new(UDP_EXCHANGE);
        msg.data[0] = data.len() as u64;
        msg.data[1] = port as u64;
        msg.data[2] = timeout_ms;
        call(self.server, &mut msg)?;
        let n = (msg.data[0] as usize).min(out.len()).min(UDP_EXCHANGE_MAX);
        out[..n].copy_from_slice(&self.buf[..n]);
        Ok(n)
    }

    /// Opens a UDP socket on `port` (0: any); returns (id, local port).
    pub fn udp_open(&mut self, port: u16) -> Result<(u64, u16), i64> {
        let mut msg = Message::new(UDP_OPEN);
        msg.data[0] = port as u64;
        call(self.server, &mut msg)?;
        Ok((msg.data[0], msg.data[1] as u16))
    }

    /// Sends `data` from UDP socket `socket` to `to`:`port`.
    pub fn udp_sendto(
        &mut self,
        socket: u64,
        to: IpAddr,
        port: u16,
        data: &[u8],
    ) -> Result<usize, i64> {
        if data.len() > UDP_MAX {
            return Err(EINVAL);
        }
        let addr = match to {
            IpAddr::V4(v4) => Ipv6::from_v4(v4).0,
            IpAddr::V6(v6) => v6.0,
        };
        self.buf[..16].copy_from_slice(&addr);
        self.buf[16..16 + data.len()].copy_from_slice(data);
        let mut msg = Message::new(UDP_SENDTO);
        msg.data[0] = socket;
        msg.data[1] = data.len() as u64;
        msg.data[2] = port as u64;
        call(self.server, &mut msg)?;
        Ok(msg.data[0] as usize)
    }

    /// The oldest datagram of UDP socket `socket`, copied into `out`:
    /// (bytes copied, sender, sender's port, full length); `EAGAIN` when
    /// none waits.
    pub fn udp_recvfrom(
        &mut self,
        socket: u64,
        out: &mut [u8],
    ) -> Result<(usize, IpAddr, u16, usize), i64> {
        let mut msg = Message::new(UDP_RECVFROM);
        msg.data[0] = socket;
        msg.data[1] = out.len().min(UDP_MAX) as u64;
        call(self.server, &mut msg)?;
        let n = (msg.data[0] as usize).min(out.len()).min(UDP_MAX);
        out[..n].copy_from_slice(&self.buf[16..16 + n]);
        let from = IpAddr::from_bytes(&self.buf[..16]);
        Ok((n, from, msg.data[1] as u16, msg.data[2] as usize))
    }

    /// Closes UDP socket `socket`.
    pub fn udp_close(&mut self, socket: u64) {
        let mut msg = Message::new(UDP_CLOSE);
        msg.data[0] = socket;
        let _ = call(self.server, &mut msg);
    }

    /// Sends an ICMP or ICMPv6 echo; returns the round trip in ms.
    pub fn ping_addr(&mut self, to: IpAddr) -> Result<u64, i64> {
        let mut msg = match to {
            IpAddr::V4(v4) => {
                let mut m = Message::new(NET_PING);
                m.data[0] = v4.0 as u64;
                m
            }
            IpAddr::V6(v6) => {
                let mut m = Message::new(NET_PING6);
                (m.data[0], m.data[1]) = v6.words();
                m
            }
        };
        call(self.server, &mut msg)?;
        Ok(msg.data[0])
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

    /// Like [`Net::tcp_listen`], for programs of this computer only.
    pub fn tcp_listen_local(&mut self, port: u16) -> Result<u64, i64> {
        let mut msg = Message::new(TCP_LISTEN);
        msg.data[0] = port as u64;
        msg.data[1] = LISTEN_LOCAL;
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

    /// Turns keep-alive on or off for `socket` ([`TCP_KEEPALIVE`]).
    pub fn tcp_keepalive(&mut self, socket: u64, on: bool) -> Result<(), i64> {
        let mut msg = Message::new(TCP_KEEPALIVE);
        msg.data[0] = socket;
        msg.data[1] = on as u64;
        call(self.server, &mut msg)?;
        Ok(())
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

    /// The devices of the home network map, as `foddi_lan` records in the
    /// buffer: how many, and whether the user allowed discovery.
    pub fn devices(&mut self) -> Result<(usize, bool, &[u8]), i64> {
        let mut msg = Message::new(NET_DEVICES);
        call(self.server, &mut msg)?;
        let n = (msg.data[0] as usize).min(self.buf.len() / 16);
        Ok((n, msg.data[1] == 1, &self.buf[..n * 16]))
    }

    /// The TCP ports this computer listens on, written into `out`; how many.
    pub fn listening(&mut self, out: &mut [u16]) -> Result<usize, i64> {
        let mut msg = Message::new(NET_LISTENING);
        call(self.server, &mut msg)?;
        let n = (msg.data[0] as usize).min(self.buf.len() / 2).min(out.len());
        for (i, p) in out.iter_mut().take(n).enumerate() {
            *p = u16::from_le_bytes([self.buf[2 * i], self.buf[2 * i + 1]]);
        }
        Ok(n)
    }

    /// Allows or stops network discovery (administrators only).
    pub fn set_discovery(&mut self, on: bool) -> Result<(), i64> {
        let mut msg = Message::new(NET_SET_DISCOVERY);
        msg.data[0] = u64::from(on);
        call(self.server, &mut msg)
    }

    /// Publishes TCP port `outer` of this computer to port `inner` of the
    /// NAT machine with MAC `mac` ([`NET_PUBLISH`]).
    pub fn publish(&mut self, outer: u16, inner: u16, mac: [u8; 6]) -> Result<(), i64> {
        let mut msg = Message::new(NET_PUBLISH);
        msg.data[0] = outer as u64;
        msg.data[1] = inner as u64;
        msg.data[2] = mac.iter().enumerate().fold(0, |a, (i, b)| a | (*b as u64) << (8 * i));
        call(self.server, &mut msg)
    }

    /// Stops publishing `outer`, or every port this client published (0).
    pub fn unpublish(&mut self, outer: u16) -> Result<(), i64> {
        let mut msg = Message::new(NET_UNPUBLISH);
        msg.data[0] = outer as u64;
        call(self.server, &mut msg)
    }

    /// Chooses whose pings are answered (administrators only).
    pub fn firewall_set_ping(&mut self, scope: Scope) -> Result<(), i64> {
        let mut msg = Message::new(FW_SET_PING);
        msg.data[0] = scope as u64;
        call(self.server, &mut msg)
    }

    /// Sets the IPv4 address by hand, or (`None`) goes back to DHCP
    /// (administrators only).
    pub fn set_ipv4(&mut self, manual: Option<Config>) -> Result<(), i64> {
        let mut msg = Message::new(NET_IPV4_SET);
        if let Some(c) = manual {
            msg.data[..5].copy_from_slice(&[
                1,
                c.address.0 as u64,
                c.netmask.0 as u64,
                c.gateway.0 as u64,
                c.dns.0 as u64,
            ]);
        }
        call(self.server, &mut msg)
    }
}
