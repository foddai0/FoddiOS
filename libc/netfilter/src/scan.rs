//! Port scan detection (A4, ADR-0035): a sender whose packets are dropped
//! on many different ports within a short time is scanning this computer.
//! Each scan is reported once, then again only after a quiet period, so a
//! long scan does not flood the journal.

/// Distinct ports within [`WINDOW_MS`] that make a scan.
pub const SCAN_PORTS: usize = 10;
/// The time those ports must fall within.
pub const WINDOW_MS: u64 = 10_000;
/// A sender reported once is reported again only after this long.
pub const QUIET_MS: u64 = 300_000;
/// Senders followed at once; the stalest one makes room for a new one.
const SENDERS: usize = 8;

/// A scan found: who, how many ports, over how long.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Scan {
    pub src: u32,
    pub ports: usize,
    pub over_ms: u64,
}

#[derive(Clone, Copy)]
struct Sender {
    src: u32,
    /// Ports tried in the current window, in order.
    ports: [u16; SCAN_PORTS],
    count: usize,
    first_ms: u64,
    last_ms: u64,
    /// When it was last reported, if ever.
    reported_ms: Option<u64>,
}

pub struct ScanWatch {
    senders: [Option<Sender>; SENDERS],
    found: u64,
}

impl Default for ScanWatch {
    fn default() -> Self {
        Self::new()
    }
}

impl ScanWatch {
    pub const fn new() -> ScanWatch {
        ScanWatch { senders: [None; SENDERS], found: 0 }
    }

    /// Scans found since start.
    pub fn found(&self) -> u64 {
        self.found
    }

    /// Notes a dropped packet from `src` to `port`. Returns the scan when
    /// this packet makes one that is worth reporting.
    pub fn note(&mut self, now_ms: u64, src: u32, port: u16) -> Option<Scan> {
        let i = match self.senders.iter().position(|s| s.is_some_and(|s| s.src == src)) {
            Some(i) => i,
            None => {
                let i = self.senders.iter().position(Option::is_none).unwrap_or_else(|| {
                    let mut oldest = 0;
                    for (k, s) in self.senders.iter().enumerate() {
                        if let (Some(s), Some(o)) = (s, &self.senders[oldest])
                            && s.last_ms < o.last_ms
                        {
                            oldest = k;
                        }
                    }
                    oldest
                });
                self.senders[i] = Some(Sender {
                    src,
                    ports: [0; SCAN_PORTS],
                    count: 0,
                    first_ms: now_ms,
                    last_ms: now_ms,
                    reported_ms: None,
                });
                i
            }
        };
        let s = self.senders[i].as_mut()?;
        if now_ms.saturating_sub(s.first_ms) > WINDOW_MS {
            // A new window.
            s.count = 0;
            s.first_ms = now_ms;
        }
        s.last_ms = now_ms;
        if s.ports[..s.count].contains(&port) {
            return None;
        }
        if s.count < SCAN_PORTS {
            s.ports[s.count] = port;
            s.count += 1;
        }
        if s.count < SCAN_PORTS {
            return None;
        }
        if s.reported_ms.is_some_and(|r| now_ms.saturating_sub(r) < QUIET_MS) {
            return None;
        }
        s.reported_ms = Some(now_ms);
        self.found += 1;
        Some(Scan { src, ports: s.count, over_ms: now_ms - s.first_ms })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn many_ports_are_a_scan_once() {
        let mut w = ScanWatch::new();
        for p in 0..9u16 {
            assert_eq!(w.note(100 * p as u64, 7, 20 + p), None);
        }
        // Repeats of a port are not new ports.
        assert_eq!(w.note(950, 7, 20), None);
        let scan = w.note(1000, 7, 80).unwrap();
        assert_eq!(scan, Scan { src: 7, ports: SCAN_PORTS, over_ms: 1000 });
        // The rest of the scan stays quiet...
        for p in 100..200u16 {
            assert_eq!(w.note(2000 + p as u64, 7, p), None);
        }
        // ... until the quiet period is over.
        let mut again = None;
        for p in 0..20u16 {
            again = again.or(w.note(QUIET_MS + 20_000 + p as u64, 7, 1000 + p));
        }
        assert!(again.is_some());
        assert_eq!(w.found(), 2);
    }

    #[test]
    fn slow_or_few_ports_are_not() {
        let mut w = ScanWatch::new();
        // A few services tried again and again.
        for k in 0..100u64 {
            assert_eq!(w.note(k * 500, 9, [22, 23, 445][k as usize % 3]), None);
        }
        // Many ports, but one every 2 s: never 10 within 10 s.
        for p in 0..50u16 {
            assert_eq!(w.note(100_000 + p as u64 * 2000, 10, p), None);
        }
        // Senders are told apart.
        for s in 0..9u32 {
            assert_eq!(w.note(500_000, 100 + s, 8080), None);
        }
        assert_eq!(w.found(), 0);
    }
}
