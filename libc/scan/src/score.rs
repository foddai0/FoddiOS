//! The Security Center's score (A4 step 5, ADR-0044).
//!
//! `securityd` counts what it found ([`Summary`]); the Security page of
//! Settings turns the counts into a score from 0 to 100 and a short list
//! of findings. The counts travel in three IPC words ([`Summary::pack`]).
//!
//! The score starts at 100 and each kind of finding takes points off
//! ([`score`]); it is a rough guide for the user, not a measurement.

/// What securityd found, counted.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Summary {
    /// Files on the list of known malicious files (since start).
    pub known: u16,
    /// Programs disguised as documents or pictures.
    pub disguised: u16,
    /// Scripts in downloads folders.
    pub script: u16,
    /// Port scans seen in the recent journal.
    pub intrusion: u16,
    /// Home network risks, high and medium.
    pub lan_high: u16,
    pub lan_medium: u16,
    /// Known exploited vulnerabilities (CISA KEV) that may affect a device.
    pub kev: u16,
    /// Devices with a critical record in NVD (CVSS 9.0 or more).
    pub nvd_critical: u16,
    /// Firewall ports open to anyone.
    pub open_anyone: u16,
    /// TCP ports this computer listens on, and how many of them the
    /// firewall lets other devices reach (not findings: shown as a fact).
    pub listening: u16,
    pub exposed: u16,
    /// Whether the disk was scanned once and the home network probed.
    pub scanned: bool,
    pub probed: bool,
}

/// A kind of finding, in the order the Security page lists them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Known,
    Disguised,
    Script,
    Intrusion,
    LanHigh,
    LanMedium,
    Kev,
    NvdCritical,
    OpenAnyone,
}

impl Kind {
    pub const ALL: [Kind; 9] = [
        Kind::Kev,
        Kind::Known,
        Kind::LanHigh,
        Kind::Disguised,
        Kind::NvdCritical,
        Kind::Intrusion,
        Kind::OpenAnyone,
        Kind::LanMedium,
        Kind::Script,
    ];

    /// Points taken off for one finding of this kind, and at most.
    fn cost(self) -> (u32, u32) {
        match self {
            Kind::Known => (5, 20),
            Kind::Disguised => (10, 30),
            Kind::Script => (3, 15),
            Kind::Intrusion => (10, 20),
            Kind::LanHigh => (15, 45),
            Kind::LanMedium => (5, 15),
            Kind::Kev => (20, 40),
            Kind::NvdCritical => (10, 30),
            Kind::OpenAnyone => (5, 15),
        }
    }

    /// A stable name, used for the catalog keys of the page.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Known => "known",
            Kind::Disguised => "disguised",
            Kind::Script => "script",
            Kind::Intrusion => "intrusion",
            Kind::LanHigh => "lan_high",
            Kind::LanMedium => "lan_medium",
            Kind::Kev => "kev",
            Kind::NvdCritical => "nvd_critical",
            Kind::OpenAnyone => "open_anyone",
        }
    }
}

/// The score's three bands.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Band {
    Good,
    Fair,
    AtRisk,
}

impl Band {
    pub fn name(self) -> &'static str {
        match self {
            Band::Good => "good",
            Band::Fair => "fair",
            Band::AtRisk => "at_risk",
        }
    }
}

impl Summary {
    pub fn count(&self, k: Kind) -> u16 {
        match k {
            Kind::Known => self.known,
            Kind::Disguised => self.disguised,
            Kind::Script => self.script,
            Kind::Intrusion => self.intrusion,
            Kind::LanHigh => self.lan_high,
            Kind::LanMedium => self.lan_medium,
            Kind::Kev => self.kev,
            Kind::NvdCritical => self.nvd_critical,
            Kind::OpenAnyone => self.open_anyone,
        }
    }

    /// The number of findings of all kinds.
    pub fn findings(&self) -> u32 {
        Kind::ALL.iter().map(|&k| u32::from(self.count(k))).sum()
    }

    /// The counts as three IPC words.
    pub fn pack(&self) -> [u64; 3] {
        let w = |a: u16, b: u16, c: u16, d: u16| {
            u64::from(a) | u64::from(b) << 16 | u64::from(c) << 32 | u64::from(d) << 48
        };
        let flags = u16::from(self.scanned) | u16::from(self.probed) << 1;
        [
            w(self.known, self.disguised, self.script, self.intrusion),
            w(self.lan_high, self.lan_medium, self.kev, self.nvd_critical),
            w(self.open_anyone, flags, self.listening, self.exposed),
        ]
    }

    pub fn unpack(words: [u64; 3]) -> Summary {
        let f = |w: u64, i: u32| (w >> (16 * i)) as u16;
        let flags = f(words[2], 1);
        Summary {
            known: f(words[0], 0),
            disguised: f(words[0], 1),
            script: f(words[0], 2),
            intrusion: f(words[0], 3),
            lan_high: f(words[1], 0),
            lan_medium: f(words[1], 1),
            kev: f(words[1], 2),
            nvd_critical: f(words[1], 3),
            open_anyone: f(words[2], 0),
            listening: f(words[2], 2),
            exposed: f(words[2], 3),
            scanned: flags & 1 != 0,
            probed: flags & 2 != 0,
        }
    }
}

/// The score, 0 to 100.
pub fn score(s: &Summary) -> u32 {
    let off: u32 = Kind::ALL
        .iter()
        .map(|&k| {
            let (each, max) = k.cost();
            (u32::from(s.count(k)) * each).min(max)
        })
        .sum();
    100u32.saturating_sub(off)
}

pub fn band(score: u32) -> Band {
    match score {
        90.. => Band::Good,
        70.. => Band::Fair,
        _ => Band::AtRisk,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_is_full_marks() {
        let s = Summary::default();
        assert_eq!(score(&s), 100);
        assert_eq!(band(100), Band::Good);
        assert_eq!(s.findings(), 0);
    }

    #[test]
    fn deductions_add_up() {
        let s = Summary {
            known: 1,
            disguised: 1,
            lan_high: 1,
            kev: 1,
            nvd_critical: 1,
            ..Summary::default()
        };
        assert_eq!(score(&s), 40);
        assert_eq!(s.findings(), 5);
        assert_eq!(band(40), Band::AtRisk);
        assert_eq!(band(75), Band::Fair);
        assert_eq!(band(90), Band::Good);
    }

    #[test]
    fn capped_and_clamped() {
        let s = Summary { script: 100, ..Summary::default() };
        assert_eq!(score(&s), 85);
        let all = Summary {
            known: 9,
            disguised: 9,
            script: 9,
            intrusion: 9,
            lan_high: 9,
            lan_medium: 9,
            kev: 9,
            nvd_critical: 9,
            open_anyone: 9,
            listening: 9,
            exposed: 9,
            scanned: true,
            probed: true,
        };
        assert_eq!(score(&all), 0);
    }

    #[test]
    fn pack_round_trips() {
        let s = Summary {
            known: 1,
            disguised: 2,
            script: 3,
            intrusion: 4,
            lan_high: 5,
            lan_medium: 6,
            kev: 7,
            nvd_critical: 8,
            open_anyone: 9,
            listening: 10,
            exposed: 11,
            scanned: true,
            probed: false,
        };
        assert_eq!(Summary::unpack(s.pack()), s);
    }
}
