//! `timed`: sets the clock from the network and keeps the time zone
//! (ADR-0045).
//!
//! Once the network has an address, and then every hour, it asks a time
//! server with SNTP (RFC 4330) over netd's `UDP_EXCHANGE` (IPv4 or IPv6,
//! whichever the server's name resolves to). It takes a few samples,
//! keeps the one with the shortest round trip, and moves the clock by its
//! offset (`time_set`, which also writes the CMOS clock). A failed attempt
//! is retried after 30 seconds, then less and less often, up to every 15
//! minutes; a server that sends a Kiss-o'-Death ("RATE", "DENY") is left
//! alone for an hour.
//!
//! At start it reads `FoddiOS/time.conf` from the disk and gives the
//! kernel the time zone, so every program shows local time the same way:
//!
//! ```text
//! auto=1
//! server=time.cloudflare.com
//! zone=Europe/Rome
//! ```
//!
//! Without the file: automatic, `time.cloudflare.com` (with
//! `time.google.com` when it does not answer), Europe/Rome (ADR-0046).
//! Settings
//! reads the status and changes these through `libfoddi::timesvc`; each
//! change is saved.
//!
//! Capabilities: 0 = vfs (SEND), 1 = netd (client badge), 2 = system
//! control (to set the clock and the zone), 3 = its endpoint (RECV).

#![no_std]
#![no_main]

use core::fmt::Write;

use foddi_locale::Text;
use foddi_locale::time::Zone;
use foddi_ntp as ntp;
use libfoddi::fs::Mount;
use libfoddi::ipc::{self, Handle, Message};
use libfoddi::net::{ENETDOWN, IpAddr, Net};
use libfoddi::println;
use libfoddi::syscall::{self, EINVAL, EPERM};
use libfoddi::timesvc::*;

libfoddi::entry!(main);

const VFS: Handle = 0;
const NETD: Handle = 1;
const SYSTEM: Handle = 2;
const ENDPOINT: Handle = 3;

const DISK_BUF: u64 = 0x1000_0000;
const NET_BUF: u64 = 0x1100_0000;

const CONF_DIR: &str = "FoddiOS";
const CONF: &str = "FoddiOS/time.conf";
/// The default time server, and the one asked when it does not answer
/// (ADR-0046): public services that need no registration. Only the
/// default falls back; a server the user picked is asked alone.
const DEFAULT_SERVER: &str = "time.cloudflare.com";
const FALLBACK_SERVER: &str = "time.google.com";
/// The old default (ADR-0045): the NTP Pool asks systems not to use it
/// as their default, so a saved `server=pool.ntp.org` means the default.
const OLD_DEFAULT: &str = "pool.ntp.org";

/// Timer bit of the endpoint's notification.
const TICK: u64 = 1;
/// Between good syncs, plus or minus a random part of `SYNC_JITTER_MS`
/// so that machines do not ask the servers all at the same moment.
const SYNC_EVERY_MS: u64 = 3_600_000;
const SYNC_JITTER_MS: u64 = 300_000;
/// The least time between two syncs that send requests (RFC 4330 section
/// 10 asks for at least 15 s; the NTP Pool asks for reasonable intervals).
const MIN_GAP_MS: u64 = 60_000;
/// The first sync after start waits a random 1 to 10 s. RFC 4330 suggests
/// 1 to 5 minutes; a desktop shows the clock at once, so the wait is short,
/// and it still spreads machines that start together.
const FIRST_WAIT_MS: u64 = 1_000;
const FIRST_WAIT_SPREAD_MS: u64 = 9_000;
/// While there is no address yet.
const NETWORK_WAIT_MS: u64 = 5_000;
/// After a failure: doubled each time, up to the maximum.
const RETRY_FIRST_MS: u64 = 60_000;
const RETRY_MAX_MS: u64 = 900_000;
/// After a Kiss-o'-Death.
const KISS_WAIT_MS: u64 = 3_600_000;
/// Requests per address and sync (one: no bursts), and how long one may
/// take.
const SAMPLES: usize = 1;
const SAMPLE_TIMEOUT_MS: u64 = 2_000;
/// Addresses of a name tried per sync.
const MAX_ADDRESSES: usize = 3;

/// The saved settings.
struct Config {
    auto: bool,
    server: Text<SERVER_MAX>,
    zone: Zone,
}

impl Config {
    fn default() -> Config {
        let mut server = Text::new();
        let _ = server.write_str(DEFAULT_SERVER);
        Config { auto: true, server, zone: Zone::from_id(0) }
    }

    fn parse(text: &str) -> Config {
        let mut c = Config::default();
        for line in text.lines() {
            match line.trim().split_once('=') {
                Some(("auto", v)) => c.auto = v.trim() != "0",
                Some(("server", v)) if valid_server(v.trim()) && v.trim() != OLD_DEFAULT => {
                    c.server = Text::new();
                    let _ = c.server.write_str(v.trim());
                }
                Some(("zone", v)) => {
                    if let Some(z) = Zone::by_name(v.trim()) {
                        c.zone = z;
                    }
                }
                _ => {}
            }
        }
        c
    }

    fn write(&self, out: &mut Text<160>) {
        let _ = write!(
            out,
            "auto={}\nserver={}\nzone={}\n",
            self.auto as u8,
            self.server.as_str(),
            self.zone.name
        );
    }
}

/// A server name: letters, digits, dots, dashes, colons (a port or an
/// IPv6 address) and brackets.
fn valid_server(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= SERVER_MAX
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:[]_".contains(&b))
}

/// Splits `host`, `host:port`, `[v6]:port` or a bare IPv6 address.
fn split_server(s: &str) -> (&str, u16) {
    if let Some(rest) = s.strip_prefix('[')
        && let Some((host, tail)) = rest.split_once(']')
    {
        let port = tail.strip_prefix(':').and_then(|p| p.parse().ok()).unwrap_or(ntp::PORT);
        return (host, port);
    }
    match s.rsplit_once(':') {
        // One colon: a port. More: an IPv6 address without one.
        Some((host, port)) if !host.contains(':') => (host, port.parse().unwrap_or(ntp::PORT)),
        _ => (s, ntp::PORT),
    }
}

/// How an attempt went.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Synced,
    NoNetwork,
    Failed,
    /// The server asked to be left alone.
    Kissed,
}

struct Timed {
    config: Config,
    disk: Option<Mount>,
    net: Option<Net>,
    status: Status,
    /// When to try next (uptime ms) and the current retry delay.
    next_ms: u64,
    retry_ms: u64,
    /// When the last sync that sent requests ran (uptime ms).
    last_sent_ms: Option<u64>,
    /// Whether that sync worked (its result still holds within the gap).
    last_synced: bool,
}

impl Timed {
    fn load(&mut self) {
        let Some(m) = self.disk.as_mut() else {
            println!("timed: no disk, using the defaults");
            return;
        };
        let Ok(f) = m.open(CONF) else { return };
        let mut buf = [0u8; 256];
        let n = m.read(&f, 0, &mut buf).unwrap_or(0);
        m.close(f);
        self.config = Config::parse(core::str::from_utf8(&buf[..n]).unwrap_or(""));
    }

    fn save(&mut self) {
        let Some(m) = self.disk.as_mut() else { return };
        let mut text = Text::<160>::new();
        self.config.write(&mut text);
        if let Ok(f) = m.create(CONF_DIR, true) {
            m.close(f);
        }
        if let Err(e) = m.save(CONF, text.as_str().as_bytes()) {
            println!("timed: cannot save the settings: error {e}");
        }
    }

    fn apply_zone(&mut self) {
        let id = self.config.zone.id();
        if let Err(e) = syscall::time_zone_set(SYSTEM, id) {
            println!("timed: cannot set the time zone: error {e}");
        }
        self.status.zone = id;
    }

    fn net(&mut self) -> Option<&mut Net> {
        if self.net.is_none() {
            self.net = Net::connect(NETD, NET_BUF).ok();
        }
        self.net.as_mut()
    }

    /// One attempt with the configured server; the default falls back to
    /// `FALLBACK_SERVER` when it gives no time.
    fn sync(&mut self) -> Outcome {
        let mut server = [0u8; SERVER_MAX];
        let len = self.config.server.as_str().len();
        server[..len].copy_from_slice(self.config.server.as_str().as_bytes());
        let name = core::str::from_utf8(&server[..len]).unwrap_or(DEFAULT_SERVER);
        let outcome = self.sync_with(name);
        if name == DEFAULT_SERVER && matches!(outcome, Outcome::Failed | Outcome::Kissed) {
            println!("timed: trying {FALLBACK_SERVER}");
            return match self.sync_with(FALLBACK_SERVER) {
                Outcome::Synced => Outcome::Synced,
                _ => outcome,
            };
        }
        outcome
    }

    /// One attempt with the server `name` (`host` or `host:port`).
    fn sync_with(&mut self, name: &str) -> Outcome {
        let (host, port) = split_server(name);
        let Some(net) = self.net() else { return Outcome::NoNetwork };
        let addrs = match net.resolve_all(host, None) {
            Ok(a) => a,
            Err(ENETDOWN) => return Outcome::NoNetwork,
            Err(e) => {
                println!("timed: cannot resolve {host}: error {e}");
                return Outcome::Failed;
            }
        };
        let mut best: Option<(ntp::Sample, u64, IpAddr)> = None;
        let mut kissed = false;
        for addr in addrs.as_slice().iter().take(MAX_ADDRESSES) {
            for _ in 0..SAMPLES {
                match sample(net, *addr, port) {
                    Ok((s, t4)) => {
                        if best.is_none_or(|(b, ..)| s.delay_ms < b.delay_ms) {
                            best = Some((s, t4, *addr));
                        }
                    }
                    Err(Some(ntp::Error::Kiss(code))) => {
                        let code = core::str::from_utf8(&code).unwrap_or("?");
                        println!("timed: {addr} sent a Kiss-o'-Death ({code})");
                        kissed = true;
                        break;
                    }
                    Err(_) => {}
                }
            }
            if best.is_some() {
                break;
            }
        }
        let Some((s, t4, addr)) = best else {
            println!("timed: no answer from {name}");
            return if kissed { Outcome::Kissed } else { Outcome::Failed };
        };
        // The server's time now: its time at T4 plus what passed since.
        let now = syscall::time_now_ms();
        let target = (s.server_now_ms + (now as i64 - t4 as i64)).max(0) as u64;
        if let Err(e) = syscall::time_set(SYSTEM, target) {
            println!("timed: cannot set the clock: error {e}");
            return Outcome::Failed;
        }
        // Whole seconds, rounded half away from zero.
        let secs = (s.offset_ms.abs() + 500) / 1000;
        let mut off = Text::<24>::new();
        let _ = write!(off, "{}{}", if s.offset_ms < 0 { '-' } else { '+' }, secs);
        println!(
            "timed: synced with {name} ({addr}, stratum {}), offset {} s, delay {} ms",
            s.stratum,
            off.as_str(),
            s.delay_ms
        );
        let t = foddi_locale::time::local(self.status.zone, target);
        println!(
            "timed: local time {}-{:02}-{:02} {:02}:{:02} ({})",
            t.year, t.month, t.day, t.hour, t.minute, self.config.zone.name
        );
        self.status.synced_ms = target;
        self.status.offset_ms = s.offset_ms;
        self.status.stratum = s.stratum;
        self.status.delay_ms = s.delay_ms as u64;
        Outcome::Synced
    }

    /// Runs an attempt and plans the next one.
    fn attempt(&mut self) {
        if !self.config.auto {
            self.status.state = State::Manual;
            return;
        }
        let now = syscall::uptime_ms();
        if let Some(last) = self.last_sent_ms
            && now < last + MIN_GAP_MS
        {
            // Too soon after the last requests: keep that result and try
            // again once the gap has passed.
            println!("timed: the last sync was {} s ago, the next one waits", (now - last) / 1000);
            if self.last_synced {
                self.status.state = State::Synced;
            }
            self.next_ms = self.next_ms.max(last + MIN_GAP_MS);
            return;
        }
        let outcome = self.sync();
        if outcome != Outcome::NoNetwork {
            self.last_sent_ms = Some(now);
            self.last_synced = outcome == Outcome::Synced;
        }
        match outcome {
            Outcome::Synced => {
                self.status.state = State::Synced;
                self.retry_ms = RETRY_FIRST_MS;
                self.next_ms =
                    now + SYNC_EVERY_MS - SYNC_JITTER_MS + random_below(2 * SYNC_JITTER_MS);
            }
            Outcome::NoNetwork => {
                if self.status.state != State::NoNetwork {
                    println!("timed: waiting for the network");
                }
                self.status.state = State::NoNetwork;
                self.next_ms = now + NETWORK_WAIT_MS;
            }
            Outcome::Failed => {
                self.status.state = State::Failed;
                self.next_ms = now + self.retry_ms;
                self.retry_ms = (self.retry_ms * 2).min(RETRY_MAX_MS);
            }
            Outcome::Kissed => {
                self.status.state = State::Failed;
                self.next_ms = now + KISS_WAIT_MS;
            }
        }
    }

    fn arm(&self, timer: Handle) {
        if self.config.auto {
            let wait = self.next_ms.saturating_sub(syscall::uptime_ms()).max(1);
            let _ = ipc::notify_after(timer, TICK, wait);
        }
    }

    fn request(&mut self, msg: &Message) -> Result<(), i64> {
        match msg.label {
            TIME_STATUS | TIME_SERVER => Ok(()),
            TIME_SET_AUTO => {
                let on = msg.data[0] & 1 != 0;
                if on != self.config.auto {
                    self.config.auto = on;
                    self.status.auto = on;
                    println!("timed: automatic time {}", if on { "on" } else { "off" });
                    self.save();
                    if on {
                        self.status.state = State::Waiting;
                        self.retry_ms = RETRY_FIRST_MS;
                        self.attempt();
                    } else {
                        self.status.state = State::Manual;
                    }
                }
                Ok(())
            }
            TIME_SET_ZONE => {
                let Some(z) = foddi_locale::time::ZONES.get((msg.data[0] as usize).wrapping_sub(1))
                else {
                    return Err(EINVAL);
                };
                self.config.zone = *z;
                self.apply_zone();
                println!("timed: time zone {}", z.name);
                self.save();
                Ok(())
            }
            TIME_SET_SERVER => {
                let mut b = [0u8; SERVER_MAX];
                let n = unpack_name(&msg.data, &mut b);
                let name = core::str::from_utf8(&b[..n]).map_err(|_| EINVAL)?;
                if !valid_server(name) {
                    return Err(EINVAL);
                }
                self.config.server = Text::new();
                let _ = self.config.server.write_str(name);
                println!("timed: time server {name}");
                self.save();
                if self.config.auto {
                    self.retry_ms = RETRY_FIRST_MS;
                    self.attempt();
                }
                Ok(())
            }
            TIME_SYNC => {
                if !self.config.auto {
                    return Err(EPERM);
                }
                println!("timed: sync asked by the user");
                self.retry_ms = RETRY_FIRST_MS;
                self.attempt();
                Ok(())
            }
            TIME_SET_CLOCK => {
                if self.config.auto {
                    return Err(EPERM);
                }
                syscall::time_set(SYSTEM, msg.data[0])?;
                println!("timed: clock set by hand");
                Ok(())
            }
            _ => Err(EINVAL),
        }
    }
}

/// One request and its answer; the sample and T4 (client clock).
fn sample(
    net: &mut Net,
    addr: IpAddr,
    port: u16,
) -> Result<(ntp::Sample, u64), Option<ntp::Error>> {
    let mut nonce = [0u8; 4];
    syscall::random(&mut nonce);
    let t1 = syscall::time_now_ms();
    let (req, sent) = ntp::request(t1 as i64, u32::from_le_bytes(nonce));
    let mut answer = [0u8; 128];
    let n = net.udp_exchange(addr, port, &req, SAMPLE_TIMEOUT_MS, &mut answer).map_err(|_| None)?;
    let t4 = syscall::time_now_ms();
    let s = ntp::parse(&answer[..n], sent, t1 as i64, t4 as i64).map_err(Some)?;
    Ok((s, t4))
}

/// A random number below `n` (n > 0) from the kernel's random source.
fn random_below(n: u64) -> u64 {
    let mut b = [0u8; 8];
    syscall::random(&mut b);
    u64::from_le_bytes(b) % n
}

fn main() -> i32 {
    let mut t = Timed {
        config: Config::default(),
        disk: Mount::connect(VFS, "disk", DISK_BUF).ok(),
        net: None,
        status: Status {
            state: State::Waiting,
            auto: true,
            zone: 0,
            synced_ms: 0,
            offset_ms: 0,
            stratum: 0,
            delay_ms: 0,
        },
        next_ms: 0,
        retry_ms: RETRY_FIRST_MS,
        last_sent_ms: None,
        last_synced: false,
    };
    t.load();
    t.status.auto = t.config.auto;
    if !t.config.auto {
        t.status.state = State::Manual;
    }
    t.apply_zone();
    t.next_ms = syscall::uptime_ms() + FIRST_WAIT_MS + random_below(FIRST_WAIT_SPREAD_MS);
    println!(
        "timed: ready, time zone {}, {}",
        t.config.zone.name,
        if t.config.auto { "automatic time" } else { "time set by hand" }
    );
    if t.config.auto {
        println!("timed: time server {}", t.config.server.as_str());
    }

    let timer = ipc::notify_create().and_then(|n| ipc::notify_bind(ENDPOINT, n).map(|_| n));
    let Ok(timer) = timer else {
        println!("timed: cannot set up the timer");
        return 1;
    };
    t.arm(timer);
    let mut msg = Message::new(0);
    loop {
        let Ok(token) = ipc::recv(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == ipc::NOTIFICATION {
            if t.config.auto && syscall::uptime_ms() >= t.next_ms {
                t.attempt();
            }
            t.arm(timer);
            continue;
        }
        let label = t.request(&msg).err().unwrap_or(0);
        let mut reply = Message::new(label as u64);
        t.status.encode(&mut reply);
        if msg.label == TIME_SERVER && label == 0 {
            pack_name(t.config.server.as_str(), &mut reply.data);
        }
        let _ = ipc::reply(token, &reply);
        t.arm(timer);
    }
}
