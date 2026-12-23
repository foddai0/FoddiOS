//! Incidents read from the system log (A2): a service that keeps being
//! restarted and a network that went away. The numbers healthd samples do not
//! show them, but init, the network drivers and netd say so in their lines
//! (the log is the event bus, ADR-0032).
//!
//! Any program can print such a line, so these incidents never lead to a
//! repair: they are only reported and explained.

use crate::{Incident, Kind};

/// Services followed at once.
const SERVICES: usize = 8;
/// This many restarts ...
const RESTARTS: usize = 3;
/// ... within this time are a loop; it is over after as long without one.
const LOOP_MS: u64 = 5 * 60_000;
/// The network has to be gone this long: a cable moved to another socket or
/// a router that restarts its port is no incident.
const DOWN_MS: u64 = 30_000;

#[derive(Clone, Copy)]
struct Service {
    name: [u8; 32],
    /// Times of the last restarts, oldest first (0: none yet).
    at: [u64; RESTARTS],
    active: bool,
    gave_up: bool,
}

impl Service {
    const EMPTY: Service =
        Service { name: [0; 32], at: [0; RESTARTS], active: false, gave_up: false };

    fn incident(&self, over_ms: u64, started: bool) -> Incident {
        let kind = Kind::RestartLoop { over_ms, gave_up: self.gave_up };
        Incident { kind, pid: 0, name: self.name, started }
    }
}

/// Follows the log.
pub struct Signs {
    services: [Service; SERVICES],
    /// Since when the network is gone, and whether that was reported.
    down_since: Option<u64>,
    down: bool,
    /// The cable (or the card's link) is out, not only the address.
    no_link: bool,
}

impl Signs {
    pub const fn new() -> Signs {
        Signs {
            services: [Service::EMPTY; SERVICES],
            down_since: None,
            down: false,
            no_link: false,
        }
    }

    fn service(&mut self, name: &str) -> &mut Service {
        let mut n = [0u8; 32];
        let len = name.len().min(32);
        n[..len].copy_from_slice(&name.as_bytes()[..len]);
        let i = self
            .services
            .iter()
            .position(|s| s.name == n)
            .or_else(|| self.services.iter().position(|s| s.name[0] == 0))
            .unwrap_or_else(|| {
                // Full: the service that has been quiet longest makes room.
                let quiet =
                    self.services.iter().enumerate().min_by_key(|(_, s)| s.at[RESTARTS - 1]);
                quiet.map_or(0, |(i, _)| i)
            });
        if self.services[i].name != n {
            self.services[i] = Service { name: n, ..Service::EMPTY };
        }
        &mut self.services[i]
    }

    /// Reads one line of the log, printed at about `t` ms since start.
    pub fn line(&mut self, t: u64, line: &str, mut report: impl FnMut(Incident)) {
        let Some((source, text)) = line.split_once(": ") else { return };
        if source == "init" {
            if let Some(name) =
                text.strip_prefix("restarted ").and_then(|r| r.split(' ').next())
                // An update's restart is wanted.
                && !text.contains(" from its update")
            {
                let s = self.service(name);
                s.at.rotate_left(1);
                s.at[RESTARTS - 1] = t.max(1);
                let over_ms = t.saturating_sub(s.at[0]);
                if !s.active && s.at[0] != 0 && over_ms <= LOOP_MS {
                    s.active = true;
                    report(s.incident(over_ms, true));
                }
            } else if let Some(name) = text.strip_suffix(" failed too often, giving up") {
                let s = self.service(name);
                s.gave_up = true;
                s.active = true;
                // Said even when the loop was reported: the service is gone.
                report(s.incident(0, true));
            }
        } else if text.starts_with("link down") {
            self.no_link = true;
            self.down_since.get_or_insert(t);
        } else if text.starts_with("link up") {
            self.no_link = false;
            self.back(t, &mut report);
        } else if source == "netd" && text.starts_with("IPv4 address ") {
            if text.ends_with(" given up") {
                self.down_since.get_or_insert(t);
            }
        } else if source == "netd" && text.starts_with("DHCP lease ") && !self.no_link {
            self.back(t, &mut report);
        }
    }

    fn back(&mut self, t: u64, report: &mut impl FnMut(Incident)) {
        let since = self.down_since.take();
        if core::mem::take(&mut self.down) {
            report(self.network(t.saturating_sub(since.unwrap_or(t)), false));
        }
    }

    fn network(&self, for_ms: u64, started: bool) -> Incident {
        let kind = Kind::NetworkDown { no_link: self.no_link, for_ms };
        Incident { kind, pid: 0, name: [0; 32], started }
    }

    /// The passing of time: a network gone long enough, a loop that ended.
    pub fn tick(&mut self, t: u64, mut report: impl FnMut(Incident)) {
        if let Some(since) = self.down_since
            && !self.down
            && t.saturating_sub(since) >= DOWN_MS
        {
            self.down = true;
            report(self.network(t - since, true));
        }
        for s in self.services.iter_mut().filter(|s| s.active && !s.gave_up) {
            if t.saturating_sub(s.at[RESTARTS - 1]) > LOOP_MS {
                report(s.incident(0, false));
                *s = Service::EMPTY;
            }
        }
    }

    /// Services restarting or given up now.
    pub fn failing(&self) -> impl Iterator<Item = (&str, bool)> {
        self.services.iter().filter(|s| s.active).map(|s| (crate::name_str(&s.name), s.gave_up))
    }

    pub fn network_down(&self) -> bool {
        self.down
    }
}

impl Default for Signs {
    fn default() -> Signs {
        Signs::new()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::{String, ToString};
    use std::vec::Vec;

    fn feed(s: &mut Signs, t: u64, line: &str) -> Vec<String> {
        let mut out = Vec::new();
        s.line(t, line, |i| out.push(i.to_string()));
        s.tick(t, |i| out.push(i.to_string()));
        out
    }

    #[test]
    fn restart_loop() {
        let mut s = Signs::new();
        assert!(feed(&mut s, 1000, "init: restarted ps2 (pid 40)").is_empty());
        assert!(feed(&mut s, 2000, "init: restarted timed (pid 41)").is_empty());
        assert!(feed(&mut s, 3000, "init: restarted ps2 (pid 42)").is_empty());
        assert_eq!(
            feed(&mut s, 9000, "init: restarted ps2 (pid 43)"),
            ["warning: incident restart-loop: ps2 was restarted 3 times in 8 s"]
        );
        // Once only; init gives up.
        assert!(feed(&mut s, 10_000, "init: restarted ps2 (pid 44)").is_empty());
        assert_eq!(
            feed(&mut s, 11_000, "init: ps2 failed too often, giving up"),
            ["warning: incident restart-loop: ps2 failed too often and no longer runs"]
        );
        assert_eq!(s.failing().collect::<Vec<_>>(), [("ps2", true)]);
        // A service given up stays an incident.
        assert!(feed(&mut s, 2_000_000, "netd: hello").is_empty());
    }

    #[test]
    fn rare_restarts_and_updates_are_fine() {
        let mut s = Signs::new();
        for k in 1..10u64 {
            assert!(feed(&mut s, k * 200_000, "init: restarted netd (pid 9)").is_empty());
            assert!(
                feed(&mut s, k * 200_000 + 1, "init: restarted weather from its update (pid 9)")
                    .is_empty()
            );
        }
    }

    #[test]
    fn a_loop_ends() {
        let mut s = Signs::new();
        for t in [1000, 2000, 3000] {
            feed(&mut s, t, "init: restarted ps2 (pid 40)");
        }
        assert_eq!(s.failing().count(), 1);
        assert_eq!(
            feed(&mut s, 400_000, "x"),
            ["notice: incident over: restart-loop: ps2 runs again"]
        );
        assert_eq!(s.failing().count(), 0);
    }

    #[test]
    fn network_down_and_back() {
        let mut s = Signs::new();
        // A short break is nothing.
        assert!(feed(&mut s, 1000, "e1000: link down").is_empty());
        assert!(feed(&mut s, 9000, "e1000: link up, 1000 Mb/s").is_empty());
        assert!(feed(&mut s, 60_000, "x").is_empty());
        // A long one is.
        assert!(feed(&mut s, 70_000, "r8169: link down").is_empty());
        assert_eq!(
            feed(&mut s, 101_000, "x"),
            ["warning: incident network-down: no network link for 31 s"]
        );
        assert!(s.network_down());
        assert_eq!(
            feed(&mut s, 130_000, "r8169: link up, 1000 Mb/s"),
            ["notice: incident over: network-down: back after 60 s"]
        );
        // The address is lost, the link is there.
        assert!(feed(&mut s, 200_000, "netd: IPv4 address 10.0.2.15 given up").is_empty());
        assert_eq!(
            feed(&mut s, 230_000, "x"),
            ["warning: incident network-down: no network address for 30 s"]
        );
        let lease = "netd: DHCP lease 10.0.2.15, netmask 255.255.255.0";
        assert_eq!(feed(&mut s, 231_000, lease).len(), 1);
        assert!(!s.network_down());
    }
}
