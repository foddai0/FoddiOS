//! The FoddiOS firewall: the policy `netd` applies to packets that arrive
//! from the network. See `docs/decisions/ADR-0021-firewall.md`.
//!
//! The policy is *default deny* for everything that comes in unasked:
//!
//! - answers to what this computer started (a TCP connection it opened, a
//!   DNS question, a DHCP request, a ping it sent) are recognised by the
//!   network stack, which holds that state, and never reach the firewall;
//! - anything else is a *new* inbound packet. It is accepted only when an
//!   allow rule names its protocol and port (and, for a rule limited to
//!   the local network, when the sender is on it). Echo requests (ping)
//!   follow the ping policy;
//! - what is not accepted is dropped silently: no TCP reset and no ICMP
//!   error goes back, so a scan cannot tell a closed port from a missing
//!   computer. Each refusal is counted and kept in a small log.
//!
//! This crate holds no sockets and does no I/O, so it is tested on the
//! host (`cargo test`).

#![cfg_attr(not(test), no_std)]

pub mod scan;

pub use scan::{Scan, ScanWatch};

/// Protocols the firewall tells apart, by their IPv4 protocol number.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Proto {
    Icmp = 1,
    Tcp = 6,
    Udp = 17,
}

impl Proto {
    pub const fn from_u8(v: u8) -> Option<Proto> {
        match v {
            1 => Some(Proto::Icmp),
            6 => Some(Proto::Tcp),
            17 => Some(Proto::Udp),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Proto::Icmp => "ICMP",
            Proto::Tcp => "TCP",
            Proto::Udp => "UDP",
        }
    }
}

/// Who may use an allowed port, or have its pings answered.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Scope {
    /// Nobody.
    Nobody = 0,
    /// Computers on the same network (same subnet as this one).
    Local = 1,
    /// Anyone, the internet included.
    Anyone = 2,
}

impl Scope {
    pub const fn from_u8(v: u8) -> Option<Scope> {
        match v {
            0 => Some(Scope::Nobody),
            1 => Some(Scope::Local),
            2 => Some(Scope::Anyone),
            _ => None,
        }
    }
}

/// Longest rule name, in bytes.
pub const NAME_MAX: usize = 20;
/// Most allow rules.
pub const MAX_RULES: usize = 16;
/// Entries the log of blocked packets keeps (the oldest is replaced).
pub const LOG_SIZE: usize = 32;

/// An allow rule: a service on this computer that may be reached from the
/// network.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rule {
    pub proto: Proto,
    pub port: u16,
    /// `Local` or `Anyone`.
    pub scope: Scope,
    /// What the rule is for, as shown in Settings (UTF-8).
    pub name: [u8; NAME_MAX],
    pub name_len: u8,
}

impl Rule {
    /// Bytes of an encoded rule.
    pub const SIZE: usize = 4 + 1 + NAME_MAX;

    pub fn new(proto: Proto, port: u16, scope: Scope, name: &str) -> Rule {
        let mut r = Rule { proto, port, scope, name: [0; NAME_MAX], name_len: 0 };
        // Cut on a character boundary.
        let mut n = name.len().min(NAME_MAX);
        while !name.is_char_boundary(n) {
            n -= 1;
        }
        r.name[..n].copy_from_slice(&name.as_bytes()[..n]);
        r.name_len = n as u8;
        r
    }

    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len as usize]).unwrap_or("")
    }

    pub fn encode(&self, out: &mut [u8]) {
        out[0] = self.proto as u8;
        out[1] = self.scope as u8;
        out[2..4].copy_from_slice(&self.port.to_le_bytes());
        out[4] = self.name_len;
        out[5..5 + NAME_MAX].copy_from_slice(&self.name);
    }

    pub fn decode(b: &[u8]) -> Option<Rule> {
        if b.len() < Self::SIZE || b[4] as usize > NAME_MAX {
            return None;
        }
        let mut name = [0; NAME_MAX];
        name.copy_from_slice(&b[5..5 + NAME_MAX]);
        Some(Rule {
            proto: Proto::from_u8(b[0])?,
            scope: Scope::from_u8(b[1])?,
            port: u16::from_le_bytes([b[2], b[3]]),
            name,
            name_len: b[4],
        })
    }
}

/// Why a packet was dropped.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Reason {
    /// No rule allows this port.
    NoRule = 1,
    /// A rule allows the port, but only from the local network.
    NotLocal = 2,
    /// Pings are not answered for this sender.
    Ping = 3,
    /// The sender's address cannot be real (this computer's own address,
    /// a broadcast, multicast or loopback address).
    Spoofed = 4,
}

impl Reason {
    pub const fn from_u8(v: u8) -> Option<Reason> {
        match v {
            1 => Some(Reason::NoRule),
            2 => Some(Reason::NotLocal),
            3 => Some(Reason::Ping),
            4 => Some(Reason::Spoofed),
            _ => None,
        }
    }
}

/// A new inbound packet: one that answers nothing this computer sent.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Packet {
    pub proto: Proto,
    /// Sender (IPv4, host order).
    pub src: u32,
    pub src_port: u16,
    /// The port it is for; 0 for a ping.
    pub dst_port: u16,
    /// Sent to a broadcast address rather than to this computer alone.
    pub broadcast: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    Accept,
    Drop(Reason),
}

/// A blocked sender and port in the log. Repeats update the same entry.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Blocked {
    pub proto: Proto,
    pub reason: Reason,
    pub src: u32,
    pub dst_port: u16,
    /// Packets dropped for this entry.
    pub count: u32,
    /// Uptime of the latest one, in milliseconds.
    pub last_ms: u64,
}

impl Blocked {
    /// Bytes of an encoded entry.
    pub const SIZE: usize = 20;

    pub fn encode(&self, out: &mut [u8]) {
        out[0] = self.proto as u8;
        out[1] = self.reason as u8;
        out[2..4].copy_from_slice(&self.dst_port.to_le_bytes());
        out[4..8].copy_from_slice(&self.src.to_le_bytes());
        out[8..12].copy_from_slice(&self.count.to_le_bytes());
        out[12..20].copy_from_slice(&self.last_ms.to_le_bytes());
    }

    pub fn decode(b: &[u8]) -> Option<Blocked> {
        if b.len() < Self::SIZE {
            return None;
        }
        Some(Blocked {
            proto: Proto::from_u8(b[0])?,
            reason: Reason::from_u8(b[1])?,
            dst_port: u16::from_le_bytes([b[2], b[3]]),
            src: u32::from_le_bytes(b[4..8].try_into().ok()?),
            count: u32::from_le_bytes(b[8..12].try_into().ok()?),
            last_ms: u64::from_le_bytes(b[12..20].try_into().ok()?),
        })
    }
}

/// Errors of rule changes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RuleError {
    /// The table is full.
    Full,
    /// Port 0, ICMP, or scope `Nobody`: not something a rule can allow.
    Invalid,
    /// No such rule.
    Missing,
}

/// The longest text [`Firewall::save`] writes.
pub const CONF_MAX: usize = 64 + MAX_RULES * (6 + 4 + 6 + 7 + NAME_MAX + 1);

fn scope_word(scope: Scope) -> &'static str {
    match scope {
        Scope::Nobody => "nobody",
        Scope::Local => "local",
        Scope::Anyone => "anyone",
    }
}

fn parse_scope(word: &str) -> Option<Scope> {
    match word {
        "nobody" => Some(Scope::Nobody),
        "local" => Some(Scope::Local),
        "anyone" => Some(Scope::Anyone),
        _ => None,
    }
}

/// Appends text to a byte buffer, dropping what does not fit.
struct Writer<'a> {
    out: &'a mut [u8],
    len: usize,
}

impl Writer<'_> {
    fn put(&mut self, text: &str) {
        let n = text.len().min(self.out.len() - self.len);
        self.out[self.len..self.len + n].copy_from_slice(&text.as_bytes()[..n]);
        self.len += n;
    }
}

pub struct Firewall {
    rules: [Option<Rule>; MAX_RULES],
    /// Whose pings are answered.
    ping: Scope,
    /// This computer's address and netmask, 0 while there is none.
    ip: u32,
    mask: u32,
    log: [Option<Blocked>; LOG_SIZE],
    /// Slot the next new log entry goes to.
    log_next: usize,
    /// Packets dropped since start, broadcasts included.
    dropped: u64,
    /// New inbound packets accepted by a rule or the ping policy.
    accepted: u64,
    /// Port scans among the dropped packets (A4).
    scans: ScanWatch,
    /// A scan found by the last `inbound`, until taken.
    scan: Option<Scan>,
}

impl Default for Firewall {
    fn default() -> Self {
        Self::new()
    }
}

impl Firewall {
    /// No rules: nothing comes in. Pings are answered on the local
    /// network only.
    pub const fn new() -> Firewall {
        Firewall {
            rules: [None; MAX_RULES],
            ping: Scope::Local,
            ip: 0,
            mask: 0,
            log: [None; LOG_SIZE],
            log_next: 0,
            dropped: 0,
            accepted: 0,
            scans: ScanWatch::new(),
            scan: None,
        }
    }

    /// Tells the firewall this computer's address, which defines the
    /// local network.
    pub fn set_address(&mut self, ip: u32, mask: u32) {
        self.ip = ip;
        self.mask = mask;
    }

    pub fn ping(&self) -> Scope {
        self.ping
    }

    pub fn set_ping(&mut self, scope: Scope) {
        self.ping = scope;
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Takes the port scan found by the last `inbound`, if any.
    pub fn take_scan(&mut self) -> Option<Scan> {
        self.scan.take()
    }

    /// Port scans found since start.
    pub fn scans(&self) -> u64 {
        self.scans.found()
    }

    pub fn accepted(&self) -> u64 {
        self.accepted
    }

    pub fn rules(&self) -> impl Iterator<Item = &Rule> {
        self.rules.iter().flatten()
    }

    /// Blocked senders, the most recent first.
    pub fn log(&self) -> impl Iterator<Item = &Blocked> {
        (0..LOG_SIZE)
            .filter_map(move |i| self.log[(self.log_next + LOG_SIZE - 1 - i) % LOG_SIZE].as_ref())
    }

    /// Adds a rule, or replaces the one for the same protocol and port.
    pub fn allow(&mut self, rule: Rule) -> Result<(), RuleError> {
        if rule.port == 0 || rule.proto == Proto::Icmp || rule.scope == Scope::Nobody {
            return Err(RuleError::Invalid);
        }
        let same =
            |r: &Option<Rule>| r.is_some_and(|r| r.proto == rule.proto && r.port == rule.port);
        let slot = match self.rules.iter().position(same) {
            Some(i) => i,
            None => self.rules.iter().position(Option::is_none).ok_or(RuleError::Full)?,
        };
        self.rules[slot] = Some(rule);
        Ok(())
    }

    pub fn remove(&mut self, proto: Proto, port: u16) -> Result<(), RuleError> {
        let slot = self
            .rules
            .iter()
            .position(|r| r.is_some_and(|r| r.proto == proto && r.port == port))
            .ok_or(RuleError::Missing)?;
        self.rules[slot] = None;
        Ok(())
    }

    /// Writes the rules and the ping policy as text into `out` (the file
    /// format of `FoddiOS/firewall.conf`); returns the length. `out` must
    /// hold `CONF_MAX` bytes.
    ///
    /// ```text
    /// # FoddiOS firewall
    /// ping local
    /// allow tcp 8080 local Web panel
    /// ```
    pub fn save(&self, out: &mut [u8]) -> usize {
        let mut w = Writer { out, len: 0 };
        w.put("# FoddiOS firewall: written by netd, see ADR-0021\n");
        w.put("ping ");
        w.put(scope_word(self.ping));
        w.put("\n");
        for r in self.rules() {
            w.put("allow ");
            w.put(if r.proto == Proto::Tcp { "tcp " } else { "udp " });
            let mut digits = [0u8; 5];
            let mut n = r.port;
            let mut i = digits.len();
            loop {
                i -= 1;
                digits[i] = b'0' + (n % 10) as u8;
                n /= 10;
                if n == 0 {
                    break;
                }
            }
            w.put(core::str::from_utf8(&digits[i..]).unwrap_or("0"));
            w.put(" ");
            w.put(scope_word(r.scope));
            if !r.name().is_empty() {
                w.put(" ");
                w.put(r.name());
            }
            w.put("\n");
        }
        w.len
    }

    /// Reads rules and the ping policy saved by [`Firewall::save`],
    /// replacing the current ones. Lines that do not parse are skipped.
    /// Returns the number of rules loaded.
    pub fn load(&mut self, text: &[u8]) -> usize {
        self.rules = [None; MAX_RULES];
        self.ping = Scope::Local;
        let text = core::str::from_utf8(text).unwrap_or("");
        for line in text.lines() {
            let line = line.trim();
            let mut words = line.splitn(5, ' ');
            match words.next() {
                Some("ping") => {
                    if let Some(scope) = words.next().and_then(parse_scope) {
                        self.ping = scope;
                    }
                }
                Some("allow") => {
                    let proto = match words.next() {
                        Some("tcp") => Proto::Tcp,
                        Some("udp") => Proto::Udp,
                        _ => continue,
                    };
                    let Some(port) = words.next().and_then(|p| p.parse::<u16>().ok()) else {
                        continue;
                    };
                    let Some(scope) = words.next().and_then(parse_scope) else { continue };
                    let name = words.next().unwrap_or("");
                    let _ = self.allow(Rule::new(proto, port, scope, name));
                }
                _ => {}
            }
        }
        self.rules().count()
    }

    /// True when `src` is on this computer's network.
    pub fn is_local(&self, src: u32) -> bool {
        self.mask != 0 && src & self.mask == self.ip & self.mask
    }

    /// A sender address no real computer on the network can have.
    fn is_spoofed(&self, src: u32) -> bool {
        let first = src >> 24;
        (self.ip != 0 && src == self.ip)
            || src == 0xffff_ffff
            || first == 127
            || first >= 224
            || (self.mask != 0 && self.is_local(src) && src | self.mask == 0xffff_ffff)
    }

    /// Decides about a new inbound packet. `now_ms` is the uptime, for
    /// the log. Returns the verdict and whether the drop opened a new
    /// log entry (worth one line on the system log; repeats are not).
    pub fn inbound(&mut self, now_ms: u64, p: &Packet) -> (Verdict, bool) {
        let verdict = self.judge(p);
        match verdict {
            Verdict::Accept => {
                self.accepted += 1;
                (verdict, false)
            }
            Verdict::Drop(reason) => {
                self.dropped += 1;
                // Broadcast chatter of a normal network (name lookups,
                // device discovery) is counted but kept out of the log.
                let new = !p.broadcast && self.record(now_ms, p, reason);
                if !p.broadcast
                    && p.proto != Proto::Icmp
                    && let Some(scan) = self.scans.note(now_ms, p.src, p.dst_port)
                {
                    self.scan = Some(scan);
                }
                (verdict, new)
            }
        }
    }

    fn judge(&self, p: &Packet) -> Verdict {
        // A DHCP server answers a computer that has no address yet, from
        // any address, so the stack handles those before the firewall.
        if self.is_spoofed(p.src) {
            return Verdict::Drop(Reason::Spoofed);
        }
        let allowed = |scope: Scope| match scope {
            Scope::Nobody => false,
            Scope::Local => self.is_local(p.src),
            Scope::Anyone => true,
        };
        if p.proto == Proto::Icmp {
            return if allowed(self.ping) { Verdict::Accept } else { Verdict::Drop(Reason::Ping) };
        }
        match self.rules().find(|r| r.proto == p.proto && r.port == p.dst_port) {
            Some(r) if allowed(r.scope) => Verdict::Accept,
            Some(_) => Verdict::Drop(Reason::NotLocal),
            None => Verdict::Drop(Reason::NoRule),
        }
    }

    /// Notes a dropped packet. Returns true for a new entry.
    fn record(&mut self, now_ms: u64, p: &Packet, reason: Reason) -> bool {
        let same = |b: &Option<Blocked>| {
            b.is_some_and(|b| b.proto == p.proto && b.src == p.src && b.dst_port == p.dst_port)
        };
        if let Some(b) = self.log.iter_mut().find(|b| same(b)).and_then(Option::as_mut) {
            b.count = b.count.saturating_add(1);
            b.last_ms = now_ms;
            b.reason = reason;
            return false;
        }
        self.log[self.log_next] = Some(Blocked {
            proto: p.proto,
            reason,
            src: p.src,
            dst_port: p.dst_port,
            count: 1,
            last_ms: now_ms,
        });
        self.log_next = (self.log_next + 1) % LOG_SIZE;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ip(a: u8, b: u8, c: u8, d: u8) -> u32 {
        u32::from_be_bytes([a, b, c, d])
    }

    const ME: u32 = ip(192, 168, 1, 50);
    const MASK: u32 = ip(255, 255, 255, 0);
    const NEIGHBOUR: u32 = ip(192, 168, 1, 7);
    const OUTSIDE: u32 = ip(203, 0, 113, 9);

    fn fw() -> Firewall {
        let mut f = Firewall::new();
        f.set_address(ME, MASK);
        f
    }

    fn tcp(src: u32, port: u16) -> Packet {
        Packet { proto: Proto::Tcp, src, src_port: 40000, dst_port: port, broadcast: false }
    }

    fn udp(src: u32, port: u16) -> Packet {
        Packet { proto: Proto::Udp, src, src_port: 40000, dst_port: port, broadcast: false }
    }

    fn ping(src: u32) -> Packet {
        Packet { proto: Proto::Icmp, src, src_port: 0, dst_port: 0, broadcast: false }
    }

    #[test]
    fn everything_is_closed_by_default() {
        let mut f = fw();
        for port in [1, 22, 80, 139, 443, 445, 3389, 8080, 65535] {
            for src in [NEIGHBOUR, OUTSIDE] {
                assert_eq!(f.inbound(0, &tcp(src, port)).0, Verdict::Drop(Reason::NoRule));
                assert_eq!(f.inbound(0, &udp(src, port)).0, Verdict::Drop(Reason::NoRule));
            }
        }
        assert_eq!(f.dropped(), 36);
        assert_eq!(f.accepted(), 0);
    }

    #[test]
    fn a_rule_opens_one_port_of_one_protocol() {
        let mut f = fw();
        f.allow(Rule::new(Proto::Tcp, 8080, Scope::Anyone, "Web panel")).unwrap();
        assert_eq!(f.inbound(0, &tcp(OUTSIDE, 8080)).0, Verdict::Accept);
        assert_eq!(f.inbound(0, &tcp(NEIGHBOUR, 8080)).0, Verdict::Accept);
        assert_eq!(f.inbound(0, &udp(OUTSIDE, 8080)).0, Verdict::Drop(Reason::NoRule));
        assert_eq!(f.inbound(0, &tcp(OUTSIDE, 8081)).0, Verdict::Drop(Reason::NoRule));
        assert_eq!(f.accepted(), 2);
    }

    #[test]
    fn a_local_rule_keeps_the_internet_out() {
        let mut f = fw();
        f.allow(Rule::new(Proto::Tcp, 445, Scope::Local, "File sharing")).unwrap();
        assert_eq!(f.inbound(0, &tcp(NEIGHBOUR, 445)).0, Verdict::Accept);
        assert_eq!(f.inbound(0, &tcp(OUTSIDE, 445)).0, Verdict::Drop(Reason::NotLocal));
    }

    #[test]
    fn without_an_address_nobody_is_local() {
        let mut f = Firewall::new();
        f.allow(Rule::new(Proto::Tcp, 445, Scope::Local, "File sharing")).unwrap();
        assert_eq!(f.inbound(0, &tcp(NEIGHBOUR, 445)).0, Verdict::Drop(Reason::NotLocal));
        assert_eq!(f.inbound(0, &ping(NEIGHBOUR)).0, Verdict::Drop(Reason::Ping));
    }

    #[test]
    fn ping_policy() {
        let mut f = fw();
        assert_eq!(f.ping(), Scope::Local);
        assert_eq!(f.inbound(0, &ping(NEIGHBOUR)).0, Verdict::Accept);
        assert_eq!(f.inbound(0, &ping(OUTSIDE)).0, Verdict::Drop(Reason::Ping));
        f.set_ping(Scope::Nobody);
        assert_eq!(f.inbound(0, &ping(NEIGHBOUR)).0, Verdict::Drop(Reason::Ping));
        f.set_ping(Scope::Anyone);
        assert_eq!(f.inbound(0, &ping(OUTSIDE)).0, Verdict::Accept);
    }

    #[test]
    fn impossible_senders_are_dropped_even_on_an_open_port() {
        let mut f = fw();
        f.allow(Rule::new(Proto::Tcp, 80, Scope::Anyone, "Web")).unwrap();
        f.set_ping(Scope::Anyone);
        for src in [
            ME,
            ip(127, 0, 0, 1),
            ip(224, 0, 0, 251),
            ip(255, 255, 255, 255),
            ip(192, 168, 1, 255),
            ip(240, 1, 2, 3),
        ] {
            assert_eq!(f.inbound(0, &tcp(src, 80)).0, Verdict::Drop(Reason::Spoofed), "{src:#x}");
            assert_eq!(f.inbound(0, &ping(src)).0, Verdict::Drop(Reason::Spoofed));
        }
    }

    #[test]
    fn rules_are_replaced_removed_and_limited() {
        let mut f = fw();
        f.allow(Rule::new(Proto::Tcp, 80, Scope::Anyone, "Web")).unwrap();
        f.allow(Rule::new(Proto::Tcp, 80, Scope::Local, "Web, local")).unwrap();
        assert_eq!(f.rules().count(), 1);
        assert_eq!(f.rules().next().unwrap().name(), "Web, local");
        assert_eq!(f.inbound(0, &tcp(OUTSIDE, 80)).0, Verdict::Drop(Reason::NotLocal));
        assert_eq!(f.remove(Proto::Udp, 80), Err(RuleError::Missing));
        f.remove(Proto::Tcp, 80).unwrap();
        assert_eq!(f.inbound(0, &tcp(NEIGHBOUR, 80)).0, Verdict::Drop(Reason::NoRule));

        assert_eq!(f.allow(Rule::new(Proto::Tcp, 0, Scope::Anyone, "")), Err(RuleError::Invalid));
        assert_eq!(f.allow(Rule::new(Proto::Icmp, 8, Scope::Anyone, "")), Err(RuleError::Invalid));
        assert_eq!(f.allow(Rule::new(Proto::Tcp, 80, Scope::Nobody, "")), Err(RuleError::Invalid));
        for port in 1..=MAX_RULES as u16 {
            f.allow(Rule::new(Proto::Udp, port, Scope::Local, "x")).unwrap();
        }
        assert_eq!(f.allow(Rule::new(Proto::Udp, 999, Scope::Local, "x")), Err(RuleError::Full));
        // Replacing still works when full.
        f.allow(Rule::new(Proto::Udp, 3, Scope::Anyone, "y")).unwrap();
    }

    #[test]
    fn the_log_groups_repeats_and_keeps_the_latest() {
        let mut f = fw();
        assert_eq!(f.inbound(100, &tcp(OUTSIDE, 22)), (Verdict::Drop(Reason::NoRule), true));
        assert_eq!(f.inbound(200, &tcp(OUTSIDE, 22)), (Verdict::Drop(Reason::NoRule), false));
        assert_eq!(f.inbound(300, &udp(OUTSIDE, 22)), (Verdict::Drop(Reason::NoRule), true));
        let log: Vec<Blocked> = f.log().copied().collect();
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].proto, Proto::Udp);
        assert_eq!((log[1].count, log[1].last_ms, log[1].dst_port), (2, 200, 22));

        // A scan of many ports pushes the oldest entries out.
        for port in 1000..1000 + LOG_SIZE as u16 {
            f.inbound(400, &tcp(OUTSIDE, port));
        }
        let log: Vec<Blocked> = f.log().copied().collect();
        assert_eq!(log.len(), LOG_SIZE);
        assert_eq!(log[0].dst_port, 1000 + LOG_SIZE as u16 - 1);
        assert!(log.iter().all(|b| b.dst_port >= 1000));
        assert_eq!(f.dropped(), 3 + LOG_SIZE as u64);
    }

    #[test]
    fn broadcasts_are_counted_but_not_logged() {
        let mut f = fw();
        let mut p = udp(NEIGHBOUR, 137);
        p.broadcast = true;
        assert_eq!(f.inbound(0, &p), (Verdict::Drop(Reason::NoRule), false));
        assert_eq!(f.dropped(), 1);
        assert_eq!(f.log().count(), 0);
    }

    #[test]
    fn rules_survive_saving_and_loading() {
        let mut f = fw();
        f.set_ping(Scope::Nobody);
        f.allow(Rule::new(Proto::Tcp, 8080, Scope::Local, "Web panel")).unwrap();
        f.allow(Rule::new(Proto::Udp, 65535, Scope::Anyone, "Giochi è sì")).unwrap();
        f.allow(Rule::new(Proto::Tcp, 7, Scope::Anyone, "")).unwrap();
        let mut out = [0u8; CONF_MAX];
        let n = f.save(&mut out);
        let text = core::str::from_utf8(&out[..n]).unwrap();
        assert!(text.contains("\nping nobody\n"));
        assert!(text.contains("\nallow tcp 8080 local Web panel\n"));
        assert!(text.contains("\nallow udp 65535 anyone Giochi è sì\n"));
        assert!(text.contains("\nallow tcp 7 anyone\n"));

        let mut g = fw();
        assert_eq!(g.load(&out[..n]), 3);
        assert_eq!(g.ping(), Scope::Nobody);
        let a: Vec<Rule> = f.rules().copied().collect();
        let b: Vec<Rule> = g.rules().copied().collect();
        assert_eq!(a, b);

        // A full table fits in CONF_MAX.
        let mut full = fw();
        for port in 0..MAX_RULES as u16 {
            let name = "nnnnnnnnnnnnnnnnnnnn";
            full.allow(Rule::new(Proto::Udp, 60000 + port, Scope::Anyone, name)).unwrap();
        }
        let n = full.save(&mut out);
        assert!(n < CONF_MAX);
        assert_eq!(fw().load(&out[..n]), MAX_RULES);
    }

    #[test]
    fn loading_skips_what_it_does_not_understand() {
        let mut f = fw();
        f.allow(Rule::new(Proto::Tcp, 1, Scope::Anyone, "old")).unwrap();
        let text = b"# comment\nping sometimes\nallow icmp 8 local x\nallow tcp 0 local zero\n\
                     allow tcp 99999 local big\nallow udp 53 everyone\nallow tcp 22\n\
                     deny tcp 23 local\n  allow tcp 445 local File sharing  \n\xff\n";
        assert_eq!(f.load(text), 0, "invalid UTF-8 loads nothing");
        assert_eq!(f.load(&text[..text.len() - 2]), 1);
        assert_eq!(f.ping(), Scope::Local);
        let r = f.rules().next().unwrap();
        assert_eq!(
            (r.proto, r.port, r.scope, r.name()),
            (Proto::Tcp, 445, Scope::Local, "File sharing")
        );
        assert_eq!(f.load(b""), 0);
    }

    #[test]
    fn records_survive_encoding() {
        let rule = Rule::new(Proto::Udp, 2049, Scope::Local, "Condivisione perché sì, lunga");
        assert!(rule.name().len() <= NAME_MAX);
        assert!(rule.name().starts_with("Condivisione perch"));
        let mut b = [0u8; Rule::SIZE];
        rule.encode(&mut b);
        assert_eq!(Rule::decode(&b), Some(rule));
        assert_eq!(Rule::decode(&b[..Rule::SIZE - 1]), None);
        b[0] = 99;
        assert_eq!(Rule::decode(&b), None);

        let entry = Blocked {
            proto: Proto::Tcp,
            reason: Reason::NotLocal,
            src: OUTSIDE,
            dst_port: 445,
            count: 70_000,
            last_ms: 1 << 40,
        };
        let mut b = [0u8; Blocked::SIZE];
        entry.encode(&mut b);
        assert_eq!(Blocked::decode(&b), Some(entry));
        b[1] = 0;
        assert_eq!(Blocked::decode(&b), None);
    }
}
