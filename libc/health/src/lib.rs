//! The health monitor's judgement (A2): from regular samples of the
//! system (memory, processor time per process, disk space) it finds
//! incidents: a program whose memory keeps growing, a program that keeps
//! the processor busy, memory or disk space running out.
//!
//! Each incident is reported once when it starts and once when it ends,
//! so the journal and the user are not flooded. The rules are plain
//! thresholds ([`Limits`]); Claude is asked to explain an incident, not
//! to find it.

#![no_std]

pub mod history;
pub mod report;
pub mod signs;

use core::fmt;

/// Processes followed at once.
pub const MAX_PROCS: usize = 96;
/// Samples of memory kept per process.
pub const WINDOW: usize = 6;

/// When something counts as an incident.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Memory growth: at least this many bytes over the whole window, with
    /// no sample lower than the one before and at least two rises (a leak
    /// keeps growing; one jump is a program taking a buffer it needs, such
    /// as a driver's firmware).
    pub grow_bytes: u64,
    /// Processor: a process above this share (thousandths) ...
    pub hog_permille: u32,
    /// ... for this long.
    pub hog_ms: u64,
    /// Free memory below this share (percent) is low; it is fine again
    /// above twice that.
    pub low_memory_percent: u64,
    /// Free disk space below this share (percent) is low; fine again
    /// above twice that.
    pub low_disk_percent: u64,
    /// Memory growth of a program younger than this (since it was first
    /// seen) is its start-up, not a leak.
    pub warm_up_ms: u64,
    /// Idle memory (ADR-0061): a desktop program with no window shown for
    /// at least this long ...
    pub idle_ms: u64,
    /// ... that holds at least this much memory.
    pub idle_bytes: u64,
}

impl Limits {
    pub const DEFAULT: Limits = Limits {
        grow_bytes: 8 << 20,
        hog_permille: 900,
        hog_ms: 30_000,
        low_memory_percent: 8,
        low_disk_percent: 5,
        warm_up_ms: 20_000,
        idle_ms: 15 * 60_000,
        idle_bytes: 128 << 20,
    };

    /// Short limits for the `healthtest` boot, so a test sees an idle
    /// program within seconds.
    pub const TEST: Limits = Limits { idle_ms: 20_000, idle_bytes: 2 << 20, ..Limits::DEFAULT };
}

/// One process in a sample.
#[derive(Clone, Copy, Debug)]
pub struct Proc {
    pub pid: u64,
    pub name: [u8; 32],
    pub memory: u64,
    /// Processor time used since it started, in microseconds.
    pub cpu_us: u64,
    /// For a desktop program (started by the shell): how long it has had
    /// no window on the screen, `Some(0)` while one is shown. `None` for
    /// everything else, which is never idle.
    pub hidden_ms: Option<u64>,
}

impl Proc {
    pub fn new(pid: u64, name: &str, memory: u64, cpu_us: u64) -> Proc {
        let mut n = [0u8; 32];
        let len = name.len().min(32);
        n[..len].copy_from_slice(&name.as_bytes()[..len]);
        Proc { pid, name: n, memory, cpu_us, hidden_ms: None }
    }

    pub fn name(&self) -> &str {
        name_str(&self.name)
    }
}

fn name_str(b: &[u8; 32]) -> &str {
    let n = b.iter().position(|&c| c == 0).unwrap_or(32);
    core::str::from_utf8(&b[..n]).unwrap_or("?")
}

/// A sample of the whole system.
pub struct Sample<'a> {
    /// Milliseconds since boot.
    pub t_ms: u64,
    pub total_ram: u64,
    pub free_ram: u64,
    /// The disk's size and free space, when there is one.
    pub disk: Option<(u64, u64)>,
    pub procs: &'a [Proc],
}

/// What was found.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// A process's memory grew `from` → `to` bytes in `over_ms`.
    MemoryGrowth { from: u64, to: u64, over_ms: u64 },
    /// A process kept the processor busy (`permille` share) for `for_ms`.
    CpuHog { permille: u32, for_ms: u64 },
    /// Little free memory left.
    LowMemory { free: u64, total: u64 },
    /// Little free disk space left.
    LowDisk { free: u64, total: u64 },
    /// A desktop program with no window shown for `hidden_ms` holds
    /// `memory` bytes.
    IdleMemory { memory: u64, hidden_ms: u64 },
    /// A service was restarted three times in `over_ms`, or init gave up on
    /// it (see [`signs`]).
    RestartLoop { over_ms: u64, gave_up: bool },
    /// No network link, or no address, for `for_ms`.
    NetworkDown { no_link: bool, for_ms: u64 },
}

/// An incident starting or ending.
#[derive(Clone, Copy, Debug)]
pub struct Incident {
    pub kind: Kind,
    /// The process concerned (0 and an empty name for the whole system).
    pub pid: u64,
    pub name: [u8; 32],
    /// True when it starts, false when it is over.
    pub started: bool,
}

impl Incident {
    pub fn name(&self) -> &str {
        name_str(&self.name)
    }

    /// The incident's family, as the repair rules (A3) name it.
    pub fn family(&self) -> &'static str {
        match self.kind {
            Kind::MemoryGrowth { .. } => "memory-growth",
            Kind::CpuHog { .. } => "cpu-hog",
            Kind::LowMemory { .. } => "low-memory",
            Kind::LowDisk { .. } => "low-disk",
            Kind::IdleMemory { .. } => "idle-memory",
            Kind::RestartLoop { .. } => "restart-loop",
            Kind::NetworkDown { .. } => "network-down",
        }
    }
}

const MIB: u64 = 1 << 20;

impl fmt::Display for Incident {
    /// One line in English for the journal and for Claude.
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let state = if self.started { "warning" } else { "notice" };
        let over = if self.started { "" } else { "over: " };
        match self.kind {
            Kind::MemoryGrowth { to, .. } if !self.started => write!(
                f,
                "{state}: incident {over}memory-growth: {} (pid {}) at {} MiB",
                self.name(),
                self.pid,
                to / MIB
            ),
            Kind::MemoryGrowth { from, to, over_ms } => write!(
                f,
                "{state}: incident {over}memory-growth: {} (pid {}) grew from {} to {} MiB in {} s",
                self.name(),
                self.pid,
                from / MIB,
                to / MIB,
                over_ms / 1000
            ),
            Kind::CpuHog { permille, for_ms } => write!(
                f,
                "{state}: incident {over}cpu-hog: {} (pid {}) used {}% of the processor for {} s",
                self.name(),
                self.pid,
                permille / 10,
                for_ms / 1000
            ),
            Kind::LowMemory { free, total } => write!(
                f,
                "{state}: incident {over}low-memory: {} of {} MiB free",
                free / MIB,
                total / MIB
            ),
            Kind::LowDisk { free, total } => write!(
                f,
                "{state}: incident {over}low-disk: {} of {} MiB free on the disk",
                free / MIB,
                total / MIB
            ),
            Kind::IdleMemory { memory, hidden_ms } => write!(
                f,
                "{state}: incident {over}idle-memory: {} (pid {}) holds {} MiB with no window shown for {} s",
                self.name(),
                self.pid,
                memory / MIB,
                hidden_ms / 1000
            ),
            Kind::RestartLoop { over_ms, gave_up } => {
                write!(f, "{state}: incident {over}restart-loop: {} ", self.name())?;
                match (self.started, gave_up) {
                    (false, _) => write!(f, "runs again"),
                    (_, true) => write!(f, "failed too often and no longer runs"),
                    _ => write!(f, "was restarted 3 times in {} s", over_ms / 1000),
                }
            }
            Kind::NetworkDown { for_ms, .. } if !self.started => {
                write!(f, "{state}: incident {over}network-down: back after {} s", for_ms / 1000)
            }
            Kind::NetworkDown { no_link, for_ms } => write!(
                f,
                "{state}: incident {over}network-down: no network {} for {} s",
                if no_link { "link" } else { "address" },
                for_ms / 1000
            ),
        }
    }
}

#[derive(Clone, Copy)]
struct Track {
    pid: u64,
    name: [u8; 32],
    /// (time, memory) of the last samples, oldest first.
    mem: [(u64, u64); WINDOW],
    len: usize,
    last_cpu: (u64, u64),
    /// When it was first seen.
    first_ms: u64,
    /// Since when it has been above the processor limit.
    busy_since: Option<u64>,
    growing: bool,
    hogging: bool,
    idling: bool,
    seen: bool,
}

impl Track {
    const EMPTY: Track = Track {
        pid: 0,
        name: [0; 32],
        mem: [(0, 0); WINDOW],
        len: 0,
        last_cpu: (0, 0),
        first_ms: 0,
        busy_since: None,
        growing: false,
        hogging: false,
        idling: false,
        seen: false,
    };

    fn push(&mut self, t: u64, memory: u64) {
        if self.len == WINDOW {
            self.mem.copy_within(1.., 0);
            self.len -= 1;
        }
        self.mem[self.len] = (t, memory);
        self.len += 1;
    }
}

/// Follows the system from sample to sample.
pub struct Monitor {
    pub limits: Limits,
    tracks: [Track; MAX_PROCS],
    low_memory: bool,
    low_disk: bool,
}

impl Monitor {
    pub const fn new(limits: Limits) -> Monitor {
        Monitor { limits, tracks: [Track::EMPTY; MAX_PROCS], low_memory: false, low_disk: false }
    }

    /// Takes a sample; `report` gets each incident that starts or ends.
    pub fn update(&mut self, s: &Sample, mut report: impl FnMut(Incident)) {
        let system = |kind, started| Incident { kind, pid: 0, name: [0; 32], started };
        if let Some(percent) = (s.free_ram * 100).checked_div(s.total_ram) {
            let kind = Kind::LowMemory { free: s.free_ram, total: s.total_ram };
            if !self.low_memory && percent < self.limits.low_memory_percent {
                self.low_memory = true;
                report(system(kind, true));
            } else if self.low_memory && percent >= 2 * self.limits.low_memory_percent {
                self.low_memory = false;
                report(system(kind, false));
            }
        }
        if let Some((total, free)) = s.disk.filter(|d| d.0 > 0) {
            let percent = free * 100 / total;
            let kind = Kind::LowDisk { free, total };
            if !self.low_disk && percent < self.limits.low_disk_percent {
                self.low_disk = true;
                report(system(kind, true));
            } else if self.low_disk && percent >= 2 * self.limits.low_disk_percent {
                self.low_disk = false;
                report(system(kind, false));
            }
        }

        for t in self.tracks.iter_mut() {
            t.seen = false;
        }
        for p in s.procs {
            let slot = match self.tracks.iter().position(|t| t.pid == p.pid) {
                Some(i) => i,
                None => match self.tracks.iter().position(|t| t.pid == 0) {
                    Some(i) => {
                        self.tracks[i] = Track {
                            pid: p.pid,
                            name: p.name,
                            last_cpu: (s.t_ms, p.cpu_us),
                            first_ms: s.t_ms,
                            ..Track::EMPTY
                        };
                        i
                    }
                    None => continue,
                },
            };
            let limits = self.limits;
            let t = &mut self.tracks[slot];
            t.seen = true;
            // Start-up memory is not kept: the window only begins after
            // the warm-up.
            if s.t_ms.saturating_sub(t.first_ms) >= limits.warm_up_ms {
                t.push(s.t_ms, p.memory);
            }
            let incident =
                |t: &Track, kind, started| Incident { kind, pid: t.pid, name: t.name, started };

            // Memory that only grows over the whole window.
            if t.len == WINDOW {
                let (t0, first) = t.mem[0];
                let (t1, last) = t.mem[WINDOW - 1];
                let rising = t.mem.windows(2).all(|w| w[1].1 >= w[0].1)
                    && t.mem.windows(2).filter(|w| w[1].1 > w[0].1).count() >= 2;
                let kind = Kind::MemoryGrowth { from: first, to: last, over_ms: t1 - t0 };
                let limit = limits.grow_bytes * grow_factor(name_str(&t.name));
                if !t.growing && rising && last >= first + limit {
                    t.growing = true;
                    report(incident(t, kind, true));
                } else if t.growing && t.mem[WINDOW - 2].1 > last {
                    t.growing = false;
                    report(incident(t, kind, false));
                }
            }

            // Processor share since the previous sample.
            let (pt, pc) = t.last_cpu;
            let dt_us = s.t_ms.saturating_sub(pt) * 1000;
            if let Some(share) = (p.cpu_us.saturating_sub(pc) * 1000).checked_div(dt_us) {
                let permille = share.min(1000) as u32;
                if permille >= limits.hog_permille {
                    let since = *t.busy_since.get_or_insert(pt);
                    let for_ms = s.t_ms - since;
                    if !t.hogging && for_ms >= limits.hog_ms {
                        t.hogging = true;
                        report(incident(t, Kind::CpuHog { permille, for_ms }, true));
                    }
                } else {
                    if t.hogging {
                        let for_ms = s.t_ms - t.busy_since.unwrap_or(pt);
                        report(incident(t, Kind::CpuHog { permille, for_ms }, false));
                    }
                    t.hogging = false;
                    t.busy_since = None;
                }
            }
            t.last_cpu = (s.t_ms, p.cpu_us);

            // A desktop program out of sight that holds a lot of memory.
            // It is fine again once a window is shown or half the memory
            // is given back.
            let hidden = p.hidden_ms.unwrap_or(0);
            let kind = Kind::IdleMemory { memory: p.memory, hidden_ms: hidden };
            if !t.idling && hidden >= limits.idle_ms && p.memory >= limits.idle_bytes {
                t.idling = true;
                report(incident(t, kind, true));
            } else if t.idling && (hidden == 0 || p.memory < limits.idle_bytes / 2) {
                t.idling = false;
                report(incident(t, kind, false));
            }
        }
        // Processes that ended: their incidents end with them.
        for t in self.tracks.iter_mut().filter(|t| t.pid != 0 && !t.seen) {
            if t.growing {
                let (from, to) = (t.mem[0].1, t.mem[t.len.max(1) - 1].1);
                report(Incident {
                    kind: Kind::MemoryGrowth { from, to, over_ms: 0 },
                    pid: t.pid,
                    name: t.name,
                    started: false,
                });
            }
            if t.hogging {
                report(Incident {
                    kind: Kind::CpuHog { permille: 0, for_ms: 0 },
                    pid: t.pid,
                    name: t.name,
                    started: false,
                });
            }
            if t.idling {
                report(Incident {
                    kind: Kind::IdleMemory { memory: 0, hidden_ms: 0 },
                    pid: t.pid,
                    name: t.name,
                    started: false,
                });
            }
            *t = Track::EMPTY;
        }
    }

    /// Processes with an incident going on now.
    pub fn active(&self) -> impl Iterator<Item = (u64, &str, bool, bool)> {
        self.tracks
            .iter()
            .filter(|t| t.pid != 0 && (t.growing || t.hogging))
            .map(|t| (t.pid, name_str(&t.name), t.growing, t.hogging))
    }

    pub fn low_memory(&self) -> bool {
        self.low_memory
    }

    pub fn low_disk(&self) -> bool {
        self.low_disk
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::ToString;
    use std::vec::Vec;

    fn run(
        m: &mut Monitor,
        t: u64,
        free: u64,
        disk: Option<(u64, u64)>,
        procs: &[Proc],
    ) -> Vec<Incident> {
        let mut out = Vec::new();
        m.update(&Sample { t_ms: t, total_ram: 256 * MIB, free_ram: free, disk, procs }, |i| {
            out.push(i)
        });
        out
    }

    #[test]
    fn memory_growth_once_then_over() {
        let mut m = Monitor::new(Limits::DEFAULT);
        let mut all = Vec::new();
        for k in 0..20u64 {
            let p = [Proc::new(7, "leak", (4 + 2 * k) * MIB, 0), Proc::new(8, "calm", 5 * MIB, 0)];
            all.extend(run(&mut m, k * 2000, 200 * MIB, None, &p));
        }
        assert_eq!(all.len(), 1);
        assert!(all[0].started && all[0].pid == 7);
        let line = all[0].to_string();
        assert_eq!(
            line,
            "warning: incident memory-growth: leak (pid 7) grew from 24 to 34 MiB in 10 s"
        );
        assert_eq!(m.active().count(), 1);
        // It ends.
        let over = run(&mut m, 50_000, 200 * MIB, None, &[Proc::new(8, "calm", 5 * MIB, 0)]);
        assert_eq!(over.len(), 1);
        assert!(!over[0].started);
        assert!(over[0].to_string().starts_with("notice: incident over: memory-growth: leak"));
        assert_eq!(m.active().count(), 0);
    }

    #[test]
    fn idle_desktop_program() {
        let mut m = Monitor::new(Limits::TEST);
        let app = |memory, hidden| Proc { hidden_ms: hidden, ..Proc::new(9, "files", memory, 0) };
        // A service is never idle, a shown window is not idle.
        assert!(run(&mut m, 0, 200 * MIB, None, &[Proc::new(3, "netd", 64 * MIB, 0)]).is_empty());
        assert!(run(&mut m, 1000, 200 * MIB, None, &[app(64 * MIB, Some(0))]).is_empty());
        // Hidden, but not long enough, then long enough.
        assert!(run(&mut m, 2000, 200 * MIB, None, &[app(64 * MIB, Some(10_000))]).is_empty());
        let all = run(&mut m, 3000, 200 * MIB, None, &[app(64 * MIB, Some(20_000))]);
        assert_eq!(all.len(), 1);
        assert!(all[0].started);
        assert_eq!(all[0].family(), "idle-memory");
        assert_eq!(
            all[0].to_string(),
            "warning: incident idle-memory: files (pid 9) holds 64 MiB with no window shown for 20 s"
        );
        // Once only, then over when its window is shown again.
        assert!(run(&mut m, 4000, 200 * MIB, None, &[app(64 * MIB, Some(21_000))]).is_empty());
        let all = run(&mut m, 5000, 200 * MIB, None, &[app(64 * MIB, Some(0))]);
        assert_eq!(all.len(), 1);
        assert!(!all[0].started);
        // Small programs are left alone.
        assert!(run(&mut m, 6000, 200 * MIB, None, &[app(MIB, Some(60_000))]).is_empty());
    }

    #[test]
    fn start_up_is_not_a_leak() {
        let mut m = Monitor::new(Limits::DEFAULT);
        let mut all = Vec::new();
        // A desktop program maps its windows in its first seconds, then stays.
        for k in 0..30u64 {
            let mem = (k * MIB).min(10 * MIB);
            all.extend(run(&mut m, k * 2000, 200 * MIB, None, &[Proc::new(16, "shell", mem, 0)]));
        }
        assert!(all.is_empty(), "{all:?}");
    }

    #[test]
    fn one_allocation_is_not_a_leak() {
        let mut m = Monitor::new(Limits::DEFAULT);
        let mut all = Vec::new();
        // A driver takes 64 MiB for firmware in one go, long after it started.
        for k in 0..30u64 {
            let mem = if k < 20 { MIB } else { 65 * MIB };
            all.extend(run(&mut m, k * 2000, 200 * MIB, None, &[Proc::new(30, "nvgpu", mem, 0)]));
        }
        assert!(all.is_empty(), "{all:?}");
    }

    #[test]
    fn windows_on_two_screens_are_not_a_leak() {
        let grow = |name, step| {
            let mut m = Monitor::new(Limits::DEFAULT);
            let mut all = Vec::new();
            for k in 0..60u64 {
                let mem = 20 * MIB + k * step;
                all.extend(run(&mut m, k * 2000, 200 * MIB, None, &[Proc::new(2, name, mem, 0)]));
            }
            all.len()
        };
        let limit = Limits::DEFAULT.grow_bytes / (WINDOW as u64 - 1);
        assert_eq!(grow("files", 2 * limit), 1);
        assert_eq!(grow("display", 2 * limit), 0);
        assert_eq!(grow("display", 5 * limit), 1);
    }

    #[test]
    fn small_or_uneven_growth_is_fine() {
        let mut m = Monitor::new(Limits::DEFAULT);
        let mut all = Vec::new();
        for k in 0..20u64 {
            let wobble = if k % 3 == 0 { 0 } else { 3 * MIB };
            let p = [
                Proc::new(3, "browser", 20 * MIB + wobble + k * MIB, 0),
                Proc::new(4, "netd", 3 * MIB + k * 100, 0),
            ];
            all.extend(run(&mut m, k * 2000, 200 * MIB, None, &p));
        }
        assert!(all.is_empty(), "{all:?}");
    }

    #[test]
    fn cpu_hog() {
        let mut m = Monitor::new(Limits::DEFAULT);
        let mut all = Vec::new();
        for k in 0..30u64 {
            // 95% busy every 2 s.
            let p = [Proc::new(9, "spin", 0, k * 1_900_000)];
            all.extend(run(&mut m, k * 2000, 200 * MIB, None, &p));
        }
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].family(), "cpu-hog");
        assert!(all[0].to_string().contains("spin (pid 9) used 95% of the processor for 30 s"));
        // Quiet again.
        let quiet =
            run(&mut m, 62_000, 200 * MIB, None, &[Proc::new(9, "spin", 0, 29 * 1_900_000)]);
        assert_eq!(quiet.len(), 1);
        assert!(!quiet[0].started);
    }

    #[test]
    fn low_memory_and_disk() {
        let mut m = Monitor::new(Limits::DEFAULT);
        assert!(run(&mut m, 0, 100 * MIB, Some((1000 * MIB, 500 * MIB)), &[]).is_empty());
        let a = run(&mut m, 2000, 10 * MIB, Some((1000 * MIB, 20 * MIB)), &[]);
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].to_string(), "warning: incident low-memory: 10 of 256 MiB free");
        assert_eq!(a[1].to_string(), "warning: incident low-disk: 20 of 1000 MiB free on the disk");
        // Still low: nothing new; a little better: still nothing (hysteresis).
        assert!(run(&mut m, 4000, 25 * MIB, Some((1000 * MIB, 60 * MIB)), &[]).is_empty());
        let b = run(&mut m, 6000, 100 * MIB, Some((1000 * MIB, 500 * MIB)), &[]);
        assert_eq!(b.len(), 2);
        assert!(b.iter().all(|i| !i.started));
    }
}

/// What the user allows for a family of incidents (A3).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Only record it.
    Off,
    /// Propose the repair and wait for the user.
    Ask,
    /// Repair at once, then tell the user.
    Auto,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Off => "off",
            Mode::Ask => "ask",
            Mode::Auto => "auto",
        }
    }

    fn parse(s: &str) -> Option<Mode> {
        match s.trim() {
            "off" => Some(Mode::Off),
            "ask" => Some(Mode::Ask),
            "auto" => Some(Mode::Auto),
            _ => None,
        }
    }
}

/// The families of incidents that have a repair, in the order Settings
/// shows them.
pub const FAMILIES: [&str; 7] = [
    "memory-growth",
    "cpu-hog",
    "low-memory",
    "low-disk",
    "idle-memory",
    "suspicious-file",
    "exposed-service",
];

/// Every family an incident can have: the ones with a repair, then the ones
/// that are only reported. healthd names a diagnosis' family by its place here.
pub const INCIDENTS: [&str; FAMILIES.len() + 2] = {
    let mut all = [""; FAMILIES.len() + 2];
    let mut i = 0;
    while i < FAMILIES.len() {
        all[i] = FAMILIES[i];
        i += 1;
    }
    all[i] = "restart-loop";
    all[i + 1] = "network-down";
    all
};

/// The user's repair rules, one mode per family, and whether Claude is
/// asked to explain incidents. Saved as lines `family=mode` and
/// `diagnose=on|off` and `explain-fixes=on|off` in `FoddiOS/repair-rules`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rules {
    pub modes: [Mode; FAMILIES.len()],
    /// Send each incident to Claude for a diagnosis (ADR-0034). Off by
    /// default: it sends system data to the API and uses the user's key.
    pub diagnose: bool,
    /// Also send each automatic fix for a one-sentence explanation
    /// (ADR-0061). The same switch turns it on, but it is saved apart:
    /// who turned the switch on when it spoke only of incidents did not
    /// agree to this.
    pub explain: bool,
}

impl Rules {
    /// Everything asks first; no diagnosis.
    pub const DEFAULT: Rules =
        Rules { modes: [Mode::Ask; FAMILIES.len()], diagnose: false, explain: false };

    /// The switch in Settings, as it stands now. Turning it on agrees to
    /// both; a switch that was on already says nothing new.
    pub fn switch_diagnosis(&mut self, on: bool) {
        if on != self.diagnose {
            self.diagnose = on;
            self.explain = on;
        }
    }

    /// Whether automatic fixes are sent to be explained.
    pub fn explains(&self) -> bool {
        self.diagnose && self.explain
    }

    /// Reads the saved rules; unknown lines are ignored, missing families
    /// keep the default.
    pub fn parse(text: &str) -> Rules {
        let mut r = Rules::DEFAULT;
        for line in text.lines() {
            let Some((family, mode)) = line.split_once('=') else { continue };
            let switch = match family.trim() {
                "diagnose" => Some(&mut r.diagnose),
                "explain-fixes" => Some(&mut r.explain),
                _ => None,
            };
            if let Some(s) = switch {
                match mode.trim() {
                    "on" => *s = true,
                    "off" => *s = false,
                    _ => {}
                }
                continue;
            }
            if let (Some(i), Some(m)) =
                (FAMILIES.iter().position(|f| *f == family.trim()), Mode::parse(mode))
            {
                r.modes[i] = m;
            }
        }
        r
    }

    pub fn mode(&self, family: &str) -> Mode {
        FAMILIES.iter().position(|f| *f == family).map_or(Mode::Ask, |i| self.modes[i])
    }

    /// Writes the rules in the saved form.
    pub fn write(&self, out: &mut impl fmt::Write) -> fmt::Result {
        for (f, m) in FAMILIES.iter().zip(self.modes) {
            writeln!(out, "{f}={}", m.name())?;
        }
        let on = |s| if s { "on" } else { "off" };
        writeln!(out, "diagnose={}", on(self.diagnose))?;
        writeln!(out, "explain-fixes={}", on(self.explain))
    }
}

/// The display server and the desktop hold the pictures of windows and of
/// every screen: a few windows opened one after the other, or a second
/// screen, are not a leak, so their limit for growth is higher.
fn grow_factor(name: &str) -> u64 {
    if name == "display" || name == "shell" { 4 } else { 1 }
}

/// System programs that are never ended automatically, whatever the rules
/// say: ending them could take the desktop, the disk or the network with
/// them. A repair for them is only proposed.
pub fn protected(name: &str) -> bool {
    const SYSTEM: [&str; 26] = [
        "init",
        "display",
        "ps2",
        "devmgr",
        "initfs",
        "fat",
        "vfs",
        "storaged",
        "mirror",
        "netd",
        "wifid",
        "eventd",
        "healthd",
        "securityd",
        "claude-d",
        "authd",
        "shell",
        "updated",
        "virtio-blk",
        "ahci",
        "nvme",
        "xhci",
        "virtio-net",
        "e1000",
        "virtio-gpu",
        "nvgpu",
    ];
    SYSTEM.contains(&name) || name == "r8169"
}

/// The repair for an incident, if it has one that FoddiOS can do itself.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Repair {
    /// End the process.
    End { pid: u64 },
}

/// What to do about an incident that started, under `rules`: the repair,
/// and whether it may run without asking.
pub fn decide(rules: &Rules, i: &Incident) -> Option<(Repair, bool)> {
    if !i.started {
        return None;
    }
    let mode = rules.mode(i.family());
    let repair = match i.kind {
        Kind::MemoryGrowth { .. } | Kind::CpuHog { .. } | Kind::IdleMemory { .. } if i.pid != 0 => {
            Repair::End { pid: i.pid }
        }
        _ => return None,
    };
    match mode {
        Mode::Off => None,
        Mode::Ask => Some((repair, false)),
        Mode::Auto => Some((repair, !protected(i.name()))),
    }
}

#[cfg(test)]
mod rule_tests {
    extern crate std;
    use super::*;
    use std::string::String;

    fn growth(pid: u64, name: &str) -> Incident {
        Incident {
            kind: Kind::MemoryGrowth { from: 0, to: 20 << 20, over_ms: 10_000 },
            pid,
            name: Proc::new(pid, name, 0, 0).name,
            started: true,
        }
    }

    #[test]
    fn parse_and_write() {
        let r = Rules::parse("memory-growth=auto\ncpu-hog = off\nbogus=auto\nlow-disk=maybe\n");
        assert_eq!(r.mode("memory-growth"), Mode::Auto);
        assert_eq!(r.mode("cpu-hog"), Mode::Off);
        assert_eq!(r.mode("low-disk"), Mode::Ask);
        let mut s = String::new();
        r.write(&mut s).unwrap();
        assert_eq!(
            s,
            "memory-growth=auto\ncpu-hog=off\nlow-memory=ask\nlow-disk=ask\nidle-memory=ask\nsuspicious-file=ask\nexposed-service=ask\ndiagnose=off\nexplain-fixes=off\n"
        );
        assert_eq!(Rules::parse(&s), r);
        assert!(!r.diagnose);
        assert!(Rules::parse("diagnose = on\n").diagnose);
        assert!(!Rules::parse("diagnose=maybe\n").diagnose);
        // Consent given before fixes were sent does not cover them.
        let mut old = Rules::parse("diagnose=on\n");
        assert!(old.diagnose && !old.explains());
        old.switch_diagnosis(true);
        assert!(!old.explains());
        old.switch_diagnosis(false);
        old.switch_diagnosis(true);
        assert!(old.explains());
        assert!(!Rules::parse("explain-fixes=on\n").explains());
    }

    #[test]
    fn decisions() {
        let auto = Rules::parse("memory-growth=auto");
        let idle = Incident {
            kind: Kind::IdleMemory { memory: 200 * MIB, hidden_ms: 1_000_000 },
            ..growth(8, "files")
        };
        assert_eq!(decide(&Rules::DEFAULT, &idle), Some((Repair::End { pid: 8 }, false)));
        assert_eq!(decide(&auto, &growth(7, "leak")), Some((Repair::End { pid: 7 }, true)));
        // System services are only proposed, never ended automatically.
        assert_eq!(decide(&auto, &growth(3, "netd")), Some((Repair::End { pid: 3 }, false)));
        assert_eq!(
            decide(&Rules::DEFAULT, &growth(7, "leak")),
            Some((Repair::End { pid: 7 }, false))
        );
        let off = Rules::parse("memory-growth=off");
        assert_eq!(decide(&off, &growth(7, "leak")), None);
        let mut over = growth(7, "leak");
        over.started = false;
        assert_eq!(decide(&auto, &over), None);
        let disk = Incident {
            kind: Kind::LowDisk { free: 1, total: 100 },
            pid: 0,
            name: [0; 32],
            started: true,
        };
        assert_eq!(decide(&auto, &disk), None);
    }
}
