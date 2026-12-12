//! The two system slots of an installed FoddiOS (ADR-0016).
//!
//! The boot partition holds two copies of the system, `/foddios/a` and
//! `/foddios/b` (kernel, initrd and version each). The state file
//! `/foddios/state` says which slot is current and which version each
//! holds, and whether a slot is on trial (just updated, not yet confirmed
//! by a good boot). The Limine configuration is written from the state:
//! the slot to boot first is entry 1, the other one is offered in the menu
//! as the previous version.
//!
//! State file format, one item per line:
//!
//! ```text
//! current a
//! a 0.19.0 1797039197 54b7295d9d34
//! b 0.19.0 1797000000 0123456789ab
//! trial b
//! ```
//!
//! No heap: text is written into caller buffers.

#![no_std]

use core::fmt::{self, Write};

/// Where the state, the slots and the bootloader files live on the boot
/// partition.
pub const STATE_PATH: &str = "/foddios/state";
pub const LIMINE_CONF_PATH: &str = "/boot/limine/limine.conf";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Slot {
    A,
    B,
}

impl Slot {
    pub fn other(self) -> Slot {
        match self {
            Slot::A => Slot::B,
            Slot::B => Slot::A,
        }
    }

    pub fn letter(self) -> &'static str {
        match self {
            Slot::A => "a",
            Slot::B => "b",
        }
    }

    pub fn from_letter(s: &str) -> Option<Slot> {
        match s {
            "a" => Some(Slot::A),
            "b" => Some(Slot::B),
            _ => None,
        }
    }

    /// The slot's folder on the boot partition, such as `/foddios/a`.
    pub fn dir(self) -> &'static str {
        match self {
            Slot::A => "/foddios/a",
            Slot::B => "/foddios/b",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// A version line (`/boot/version`): `<version> <build> <commit>`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Version {
    name: [u8; 16],
    name_len: usize,
    /// Build number: grows with every release; updates compare it.
    pub build: u64,
    commit: [u8; 16],
    commit_len: usize,
}

impl Version {
    /// Parses `0.19.0 1797039197 54b7295d9d34` (the commit is optional).
    pub fn parse(line: &str) -> Option<Version> {
        let mut words = line.split_whitespace();
        let name = words.next()?;
        let build = words.next()?.parse().ok()?;
        let commit = words.next().unwrap_or("");
        if name.len() > 16 || commit.len() > 16 || !name.bytes().all(|b| b.is_ascii_graphic()) {
            return None;
        }
        let mut v = Version {
            name: [0; 16],
            name_len: name.len(),
            build,
            commit: [0; 16],
            commit_len: commit.len(),
        };
        v.name[..name.len()].copy_from_slice(name.as_bytes());
        v.commit[..commit.len()].copy_from_slice(commit.as_bytes());
        Some(v)
    }

    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("?")
    }

    pub fn commit(&self) -> &str {
        core::str::from_utf8(&self.commit[..self.commit_len]).unwrap_or("")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{} {}", self.name(), self.build)?;
        if self.commit_len > 0 {
            write!(f, " {}", self.commit())?;
        }
        Ok(())
    }
}

/// What the state file says.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct State {
    /// The slot Limine boots first.
    pub current: Slot,
    /// The version in each slot (index 0 = A), if it holds a system.
    pub versions: [Option<Version>; 2],
    /// The current slot was just updated and has not yet booted well.
    pub trial: bool,
    /// Build number of an update that failed its trial boot (0: none);
    /// the updater does not install that build again.
    pub failed: u64,
    /// Boot with `updatetest` (the boot tests' update server and key).
    pub test: bool,
}

impl State {
    /// A fresh installation in slot A.
    pub fn installed(version: Version) -> State {
        State {
            current: Slot::A,
            versions: [Some(version), None],
            trial: false,
            failed: 0,
            test: false,
        }
    }

    pub fn version(&self, slot: Slot) -> Option<&Version> {
        self.versions[slot.index()].as_ref()
    }

    pub fn set_version(&mut self, slot: Slot, v: Option<Version>) {
        self.versions[slot.index()] = v;
    }

    pub fn parse(text: &str) -> Option<State> {
        let mut current = None;
        let mut versions = [None, None];
        let mut trial = false;
        let mut failed = 0;
        let mut test = false;
        for line in text.lines() {
            let line = line.trim();
            if line == "test" {
                test = true;
            }
            let Some((key, rest)) = line.split_once(' ') else { continue };
            match key {
                "current" => current = Slot::from_letter(rest.trim()),
                "trial" => trial = Slot::from_letter(rest.trim()).is_some(),
                "failed" => failed = rest.trim().parse().unwrap_or(0),
                "a" => versions[0] = Version::parse(rest),
                "b" => versions[1] = Version::parse(rest),
                _ => {}
            }
        }
        let current = current?;
        versions[current.index()]?;
        Some(State { current, versions, trial, failed, test })
    }

    /// Writes the state file.
    pub fn write<W: Write>(&self, out: &mut W) -> fmt::Result {
        writeln!(out, "current {}", self.current.letter())?;
        for slot in [Slot::A, Slot::B] {
            if let Some(v) = self.version(slot) {
                writeln!(out, "{} {v}", slot.letter())?;
            }
        }
        if self.trial {
            writeln!(out, "trial {}", self.current.letter())?;
        }
        if self.failed != 0 {
            writeln!(out, "failed {}", self.failed)?;
        }
        if self.test {
            writeln!(out, "test")?;
        }
        Ok(())
    }

    /// Writes the Limine configuration: the slot to boot first is entry 1
    /// (the default), the other slot (if any) follows as the previous
    /// version. `boot_first` is normally `current`; while a trial boot has
    /// not been confirmed the updater points it back at the old slot.
    pub fn write_limine_conf<W: Write>(&self, boot_first: Slot, out: &mut W) -> fmt::Result {
        writeln!(out, "# Written by FoddiOS (see ADR-0016); rewritten by every update.")?;
        writeln!(out, "timeout: 3")?;
        writeln!(out, "serial: yes")?;
        writeln!(out, "default_entry: 1")?;
        for (i, slot) in [boot_first, boot_first.other()].into_iter().enumerate() {
            let Some(v) = self.version(slot) else { continue };
            writeln!(out)?;
            let note = if i == 0 { "" } else { " (previous)" };
            writeln!(out, "/FoddiOS {}{note}", v.name())?;
            writeln!(out, "    protocol: limine")?;
            writeln!(out, "    path: boot():{}/kernel", slot.dir())?;
            writeln!(out, "    module_path: boot():{}/initrd.tar", slot.dir())?;
            let test = if self.test { " updatetest" } else { "" };
            writeln!(out, "    cmdline: slot={}{test}", slot.letter())?;
        }
        Ok(())
    }
}

/// A fixed buffer that collects text.
pub struct Buf<const N: usize> {
    pub bytes: [u8; N],
    pub len: usize,
}

impl<const N: usize> Default for Buf<N> {
    fn default() -> Self {
        Buf { bytes: [0; N], len: 0 }
    }
}

impl<const N: usize> Buf<N> {
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(self.as_bytes()).unwrap_or("")
    }
}

impl<const N: usize> Write for Buf<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.len.checked_add(s.len()).filter(|&e| e <= N).ok_or(fmt::Error)?;
        self.bytes[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    #[test]
    fn versions() {
        let x = v("0.19.0 1797039197 54b7295d9d34");
        assert_eq!((x.name(), x.build, x.commit()), ("0.19.0", 1797039197, "54b7295d9d34"));
        assert_eq!(v("1.0 5").commit(), "");
        assert!(Version::parse("1.0").is_none());
        assert!(Version::parse("1.0 x").is_none());
        let mut b = Buf::<64>::default();
        write!(b, "{x}").unwrap();
        assert_eq!(b.as_str(), "0.19.0 1797039197 54b7295d9d34");
    }

    #[test]
    fn state_round_trip() {
        let mut s = State::installed(v("0.19.0 100 aaa"));
        s.set_version(Slot::B, Some(v("0.19.1 200 bbb")));
        s.current = Slot::B;
        s.trial = true;
        s.failed = 150;
        s.test = true;
        let mut b = Buf::<256>::default();
        s.write(&mut b).unwrap();
        assert_eq!(
            b.as_str(),
            "current b\na 0.19.0 100 aaa\nb 0.19.1 200 bbb\ntrial b\nfailed 150\ntest\n"
        );
        assert_eq!(State::parse(b.as_str()), Some(s));
        // The current slot must hold a version.
        assert!(State::parse("current b\na 0.19.0 100\n").is_none());
        assert!(State::parse("").is_none());
    }

    #[test]
    fn limine_conf() {
        let mut s = State::installed(v("0.19.0 100 aaa"));
        let mut b = Buf::<1024>::default();
        s.write_limine_conf(Slot::A, &mut b).unwrap();
        assert!(b.as_str().contains("default_entry: 1\n\n/FoddiOS 0.19.0\n"));
        assert!(b.as_str().contains("path: boot():/foddios/a/kernel\n"));
        assert!(!b.as_str().contains("previous"));
        s.set_version(Slot::B, Some(v("0.20.0 200 bbb")));
        let mut b = Buf::<1024>::default();
        s.write_limine_conf(Slot::B, &mut b).unwrap();
        let text = b.as_str();
        let first = text.find("/FoddiOS 0.20.0\n").unwrap();
        let second = text.find("/FoddiOS 0.19.0 (previous)\n").unwrap();
        assert!(first < second);
        assert!(text.contains("cmdline: slot=b\n") && text.contains("cmdline: slot=a\n"));
    }
}
