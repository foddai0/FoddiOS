//! The home network map (A5 step 1, ADR-0036): with the user's consent,
//! netd asks every address of its own private network who is there (ARP)
//! and remembers who answers. Nothing is swept on a public network, and
//! nothing at all without `on` in `FoddiOS/network-discovery`.

use foddi_lan::{Device, Devices, MAX_DEVICES, RECORD_SIZE};
use libfoddi::println;

use crate::Stack;
use libfoddi::net::Ipv4;

/// The user's consent, written by Settings.
pub const CONSENT: &str = "FoddiOS/network-discovery";
/// The first sweep, after the address is known.
const FIRST_MS: u64 = 3_000;
/// How often the network is swept again.
const EVERY_MS: u64 = 600_000;
/// ARP requests per tick (100 ms): a /24 takes about 6 s.
const PER_TICK: u32 = 4;
/// Answers are waited for this long after the last request.
const GRACE_MS: u64 = 2_000;

pub struct Lan {
    pub devices: Devices,
    /// The next address to ask about and the last one, while sweeping.
    next: u32,
    last: u32,
    /// When the sweep's last request went out.
    done_ms: Option<u64>,
    next_sweep_ms: u64,
    pub consent: bool,
    found_this_sweep: u32,
}

impl Lan {
    pub const fn new() -> Lan {
        Lan {
            devices: Devices::new(),
            next: 0,
            last: 0,
            done_ms: None,
            next_sweep_ms: 0,
            consent: false,
            found_this_sweep: 0,
        }
    }
}

pub struct Mac(pub [u8; 6]);

impl core::fmt::Display for Mac {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let m = self.0;
        write!(f, "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5])
    }
}

impl Lan {
    /// The computer is on another network: whoever was found is not here,
    /// and a sweep under way ends. The user's consent stays.
    pub fn moved(&mut self) {
        *self = Lan { consent: self.consent, ..Lan::new() };
    }
}

impl Stack {
    /// Reads the user's consent from the disk.
    fn lan_consent(&mut self) -> bool {
        let Some(disk) = self.disk.as_mut() else { return false };
        let Ok(f) = disk.open(CONSENT) else { return false };
        let mut b = [0u8; 16];
        let n = disk.read(&f, 0, &mut b).unwrap_or(0);
        disk.close(f);
        core::str::from_utf8(&b[..n]).is_ok_and(|s| s.trim() == "on")
    }

    /// The user's choice from Settings: saved, and a sweep starts at once
    /// when allowed.
    pub fn lan_set_consent(&mut self, on: bool) -> Result<(), i64> {
        let disk = self.disk.as_mut().ok_or(libfoddi::syscall::ENODEV)?;
        if let Ok(f) = disk.create("FoddiOS", true) {
            disk.close(f);
        }
        disk.save(CONSENT, if on { b"on\n" } else { b"off\n" })?;
        self.lan.next_sweep_ms = libfoddi::syscall::uptime_ms();
        if on != self.lan.consent {
            println!(
                "netd: lan: network discovery {} in Settings",
                if on { "allowed by the user" } else { "turned off" }
            );
        }
        self.lan.consent = on;
        if !on {
            self.lan.next = 0;
            self.lan.done_ms = None;
        }
        Ok(())
    }

    /// Periodic work of the map: starts sweeps, sends their requests.
    pub fn lan_tick(&mut self, now: u64) {
        // Only at home: a Wi-Fi network may be a cafe's.
        if !self.has_v4_lease() || self.links.on_wifi() {
            return;
        }
        if self.lan.next_sweep_ms == 0 {
            self.lan.next_sweep_ms = now + FIRST_MS;
        }
        if self.lan.next == 0 && self.lan.done_ms.is_none() && now >= self.lan.next_sweep_ms {
            self.lan.next_sweep_ms = now + EVERY_MS;
            let consent = self.lan_consent();
            if consent != self.lan.consent {
                self.lan.consent = consent;
                println!(
                    "netd: lan: network discovery {}",
                    if consent { "allowed by the user" } else { "off" }
                );
            }
            if !consent {
                return;
            }
            let Some((first, last)) = foddi_lan::sweep_range(self.ip, self.mask) else {
                println!("netd: lan: {} is not a private network, not swept", Ipv4(self.ip));
                return;
            };
            println!("netd: lan: sweeping {} to {}", Ipv4(first), Ipv4(last));
            self.lan.next = first;
            self.lan.last = last;
            self.lan.found_this_sweep = 0;
        }
        if self.lan.next != 0 {
            for _ in 0..PER_TICK {
                let ip = self.lan.next;
                if ip != self.ip {
                    self.arp_request(ip);
                }
                if ip >= self.lan.last {
                    self.lan.next = 0;
                    self.lan.done_ms = Some(now);
                    break;
                }
                self.lan.next = ip + 1;
            }
        } else if let Some(done) = self.lan.done_ms
            && now >= done + GRACE_MS
        {
            self.lan.done_ms = None;
            println!(
                "netd: lan: sweep done, {} device(s) answered, {} known",
                self.lan.found_this_sweep,
                self.lan.devices.len()
            );
        }
    }

    /// An ARP answer for this computer: `ip` is at `mac`.
    pub fn lan_seen(&mut self, ip: u32, mac: [u8; 6]) {
        if !self.lan.consent || self.links.on_wifi() || !foddi_lan::private(ip) {
            return;
        }
        let now = libfoddi::syscall::uptime_ms();
        if self.lan.done_ms.is_some() || self.lan.next != 0 {
            self.lan.found_this_sweep += 1;
        }
        if self.lan.devices.seen(now, ip, mac) {
            println!(
                "netd: lan: found {} ({}, {})",
                Ipv4(ip),
                Mac(mac),
                foddi_lan::vendor(mac).unwrap_or("unknown maker")
            );
        }
    }

    /// The `NET_DEVICES` records; returns how many were written.
    pub fn lan_records(&self, out: &mut [u8]) -> usize {
        let mut list = [Device { ip: 0, mac: [0; 6], first_ms: 0, last_ms: 0 }; MAX_DEVICES];
        let n = self.lan.devices.sorted(&mut list);
        let now = libfoddi::syscall::uptime_ms();
        let mut k = 0;
        for d in &list[..n] {
            let Some(slot) = out.get_mut(k * RECORD_SIZE..(k + 1) * RECORD_SIZE) else { break };
            d.encode(now, slot);
            k += 1;
        }
        k
    }
}
