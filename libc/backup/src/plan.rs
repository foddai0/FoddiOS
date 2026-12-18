//! Backup plans: what to back up, when, how long to keep it, and the
//! destinations in order (the first is the primary, the others replicas),
//! stored as a small text file (`FoddiOS/backup/plan`):
//!
//! ```text
//! name System
//! source /disk
//! exclude /disk/FoddiOS/backup
//! schedule daily 02:30
//! keep last=7 daily=14 weekly=8 monthly=12 yearly=3
//! destination folder /usb/FoddiOS-Backup
//! destination s3 https://s3.example.org/bucket/foddios
//! destination webdav https://nas.local/dav/Backup
//! ```
//!
//! Credentials are never in a plan; they are kept apart and never backed
//! up. [`run`] carries out one run over the destinations it can reach.

use crate::prune::PruneStats;
use crate::replicate::{ReplicateStats, mirror, replicate};
use crate::repo::{BackupOptions, CONFIG, KeyCache, Repository, Stats};
use crate::retention::Policy;
use crate::store::Store;
use crate::tree::Source;
use crate::{Error, Id, Rng};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// The kinds of destination (ADR-0058, in the order they are built).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DestKind {
    /// A folder on a FoddiOS volume: a USB disk, a second disk, a mirror.
    Folder,
    /// WebDAV over HTTPS (Nextcloud, ownCloud, NAS boxes).
    WebDav,
    /// S3-compatible object storage (Signature Version 4).
    S3,
    /// An SMB share on another machine.
    Smb,
    Dropbox,
    GoogleDrive,
    OneDrive,
}

const KINDS: [(DestKind, &str); 7] = [
    (DestKind::Folder, "folder"),
    (DestKind::WebDav, "webdav"),
    (DestKind::S3, "s3"),
    (DestKind::Smb, "smb"),
    (DestKind::Dropbox, "dropbox"),
    (DestKind::GoogleDrive, "gdrive"),
    (DestKind::OneDrive, "onedrive"),
];

impl DestKind {
    pub fn name(self) -> &'static str {
        KINDS.iter().find(|(k, _)| *k == self).map(|(_, n)| *n).unwrap_or("")
    }
    pub fn parse(s: &str) -> Option<DestKind> {
        KINDS.iter().find(|(_, n)| *n == s).map(|(k, _)| *k)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Destination {
    pub kind: DestKind,
    /// A path for folders, a URL for the network kinds, a folder name in
    /// the user's app folder for the cloud drives.
    pub address: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Schedule {
    Manual,
    /// Every hour at this minute.
    Hourly(u8),
    /// Every day at hour, minute (local time).
    Daily(u8, u8),
    /// On a weekday (0 = Monday) at hour, minute (local time).
    Weekly(u8, u8, u8),
}

const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

impl Schedule {
    /// The first scheduled moment after `t` (seconds since 1970, UTC), with
    /// local time `offset` seconds ahead of UTC; `None` for manual plans.
    pub fn next_after(&self, t: u64, offset: i64) -> Option<u64> {
        let local = t as i64 + offset;
        let day = local.div_euclid(86_400);
        let next = match *self {
            Schedule::Manual => return None,
            Schedule::Hourly(m) => {
                let hour = local.div_euclid(3600);
                let c = hour * 3600 + m as i64 * 60;
                if c > local { c } else { c + 3600 }
            }
            Schedule::Daily(h, m) => {
                let c = day * 86_400 + h as i64 * 3600 + m as i64 * 60;
                if c > local { c } else { c + 86_400 }
            }
            Schedule::Weekly(wd, h, m) => {
                let today = (day + 3).rem_euclid(7);
                let mut c = (day + (wd as i64 - today).rem_euclid(7)) * 86_400
                    + h as i64 * 3600
                    + m as i64 * 60;
                if c <= local {
                    c += 7 * 86_400;
                }
                c
            }
        };
        Some((next - offset).max(0) as u64)
    }

    /// Whether a run is due at `now` when the last one was at `last`.
    pub fn due(&self, last: Option<u64>, now: u64, offset: i64) -> bool {
        match (self, last) {
            (Schedule::Manual, _) => false,
            (_, None) => true,
            (s, Some(l)) => s.next_after(l, offset).is_some_and(|n| n <= now),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub name: String,
    pub sources: Vec<String>,
    pub exclude: Vec<String>,
    pub schedule: Schedule,
    pub keep: Policy,
    /// The first is the primary.
    pub destinations: Vec<Destination>,
}

/// A line of a plan that could not be read (1-based) and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub line: usize,
    pub what: &'static str,
}

fn hh_mm(s: &str) -> Option<(u8, u8)> {
    let (h, m) = s.split_once(':')?;
    let (h, m) = (h.parse::<u8>().ok()?, m.parse::<u8>().ok()?);
    (h < 24 && m < 60).then_some((h, m))
}

impl Plan {
    pub fn parse(text: &str) -> Result<Plan, ParseError> {
        let mut plan = Plan {
            name: String::new(),
            sources: Vec::new(),
            exclude: Vec::new(),
            schedule: Schedule::Manual,
            keep: Policy::DEFAULT,
            destinations: Vec::new(),
        };
        for (i, raw) in text.lines().enumerate() {
            let err = |what| ParseError { line: i + 1, what };
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, rest) =
                line.split_once(' ').map(|(k, r)| (k, r.trim())).unwrap_or((line, ""));
            match key {
                "name" => plan.name = String::from(rest),
                "source" | "exclude" => {
                    if !rest.starts_with('/') {
                        return Err(err("paths must start with /"));
                    }
                    let list = if key == "source" { &mut plan.sources } else { &mut plan.exclude };
                    list.push(String::from(rest));
                }
                "schedule" => {
                    let w: Vec<&str> = rest.split_whitespace().collect();
                    plan.schedule = match w.as_slice() {
                        ["manual"] => Schedule::Manual,
                        ["hourly", m] => Schedule::Hourly(
                            m.parse().ok().filter(|m| *m < 60).ok_or(err("minute"))?,
                        ),
                        ["daily", t] => {
                            let (h, m) = hh_mm(t).ok_or(err("time"))?;
                            Schedule::Daily(h, m)
                        }
                        ["weekly", d, t] => {
                            let wd = DAYS.iter().position(|x| x == d).ok_or(err("weekday"))? as u8;
                            let (h, m) = hh_mm(t).ok_or(err("time"))?;
                            Schedule::Weekly(wd, h, m)
                        }
                        _ => return Err(err("schedule")),
                    };
                }
                "keep" => {
                    let mut p = Policy::default();
                    for item in rest.split_whitespace() {
                        let (k, v) = item.split_once('=').ok_or(err("keep"))?;
                        let v: u32 = v.parse().map_err(|_| err("keep count"))?;
                        match k {
                            "last" => p.last = v,
                            "daily" => p.daily = v,
                            "weekly" => p.weekly = v,
                            "monthly" => p.monthly = v,
                            "yearly" => p.yearly = v,
                            _ => return Err(err("keep")),
                        }
                    }
                    plan.keep = p;
                }
                "destination" => {
                    let (kind, address) = rest.split_once(' ').ok_or(err("destination"))?;
                    let kind = DestKind::parse(kind).ok_or(err("destination kind"))?;
                    plan.destinations
                        .push(Destination { kind, address: String::from(address.trim()) });
                }
                _ => return Err(err("unknown setting")),
            }
        }
        if plan.sources.is_empty() {
            return Err(ParseError { line: 0, what: "no source" });
        }
        if plan.destinations.is_empty() {
            return Err(ParseError { line: 0, what: "no destination" });
        }
        Ok(plan)
    }

    pub fn to_text(&self) -> String {
        let mut s = format!("name {}\n", self.name);
        for p in &self.sources {
            s += &format!("source {}\n", p);
        }
        for p in &self.exclude {
            s += &format!("exclude {}\n", p);
        }
        s += &match self.schedule {
            Schedule::Manual => String::from("schedule manual\n"),
            Schedule::Hourly(m) => format!("schedule hourly {}\n", m),
            Schedule::Daily(h, m) => format!("schedule daily {:02}:{:02}\n", h, m),
            Schedule::Weekly(d, h, m) => {
                format!("schedule weekly {} {:02}:{:02}\n", DAYS[d as usize % 7], h, m)
            }
        };
        let k = &self.keep;
        s += &format!(
            "keep last={} daily={} weekly={} monthly={} yearly={}\n",
            k.last, k.daily, k.weekly, k.monthly, k.yearly
        );
        for d in &self.destinations {
            s += &format!("destination {} {}\n", d.kind.name(), d.address);
        }
        s
    }
}

/// What happened to one destination in a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DestOutcome {
    /// Not reachable this time; the next run brings it in line.
    Unreachable,
    /// The run's snapshot was written here and this destination was pruned.
    Written,
    /// Made an exact copy of the written destination.
    Mirrored { copied: u64, bytes: u64, deleted: u64 },
    /// Reached, but copying to or from it failed.
    Failed(Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunReport {
    pub snapshot: Id,
    pub stats: Stats,
    pub prune: PruneStats,
    /// One per destination, in plan order.
    pub outcomes: Vec<DestOutcome>,
}

fn two<'a>(
    stores: &'a mut [Option<&mut dyn Store>],
    a: usize,
    b: usize,
) -> (&'a mut dyn Store, &'a mut dyn Store) {
    debug_assert!(a != b);
    let (x, y) = if a < b {
        let (l, r) = stores.split_at_mut(b);
        (&mut l[a], &mut r[0])
    } else {
        let (l, r) = stores.split_at_mut(a);
        (&mut r[0], &mut l[b])
    };
    let (x, y) = (x.as_deref_mut(), y.as_deref_mut());
    (x.expect("reachable"), y.expect("reachable"))
}

fn has_config(store: &mut dyn Store) -> Result<bool, Error> {
    match store.get(CONFIG) {
        Ok(_) => Ok(true),
        Err(Error::NotFound(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// One run of a plan. `stores` follows the plan's destinations; `None`
/// marks one that cannot be reached now. The run writes to the first
/// reachable destination (the primary, or a replica while the primary is
/// away), first pulling into it what the others have that it lacks, then
/// backs up, prunes, and mirrors it to every other reachable destination.
/// The repository must exist on at least one of them (made with
/// [`Repository::init`] when the plan is set up). `cache` keeps the keys
/// between runs.
pub fn run(
    stores: &mut [Option<&mut dyn Store>],
    passphrase: &str,
    cache: &mut KeyCache,
    source: &mut dyn Source,
    opts: &BackupOptions,
    keep: &Policy,
    rng: &mut dyn Rng,
) -> Result<RunReport, Error> {
    let mut outcomes: Vec<DestOutcome> = stores
        .iter()
        .map(|s| if s.is_some() { DestOutcome::Written } else { DestOutcome::Unreachable })
        .collect();
    let w = stores
        .iter()
        .position(|s| s.is_some())
        .ok_or(Error::Io(String::from("no destination can be reached")))?;
    for j in 0..stores.len() {
        if j == w || stores[j].is_none() {
            continue;
        }
        let (dst, src) = two(stores, w, j);
        let pulled = match has_config(src) {
            Ok(true) => replicate(src, dst).map(|_| ()),
            Ok(false) => Ok(()),
            Err(e) => Err(e),
        };
        if let Err(e) = pulled {
            outcomes[j] = DestOutcome::Failed(e);
        }
    }
    let (snapshot, stats, prune) = {
        let store: &mut dyn Store = stores[w].as_deref_mut().expect("reachable");
        let mut repo = Repository::open_cached(store, passphrase, cache)?;
        let (id, snap) = repo.backup(source, opts, rng)?;
        let prune = repo.prune(keep, rng)?;
        (id, snap.stats, prune)
    };
    for j in 0..stores.len() {
        if j == w || stores[j].is_none() || matches!(outcomes[j], DestOutcome::Failed(_)) {
            continue;
        }
        let (src, dst) = two(stores, w, j);
        outcomes[j] = match mirror(src, dst) {
            Ok((ReplicateStats { copied, bytes }, deleted)) => {
                DestOutcome::Mirrored { copied, bytes, deleted }
            }
            Err(e) => DestOutcome::Failed(e),
        };
    }
    Ok(RunReport { snapshot, stats, prune, outcomes })
}
