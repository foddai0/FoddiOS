//! The two system slots of an installed FoddiOS (ADR-0018).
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
//! a 0.2.0 1797039197 54b7295d9d34
//! b 0.19.0 1797000000 0123456789ab
//! trial b
//! other entry Windows Boot Manager
//! ```
//!
//! `other` lines name the systems FoddiOS was installed next to
//! (ADR-0098); they come after the FoddiOS entries in the start-up menu.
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

/// Other systems the start-up menu lists at most.
pub const MAX_OTHERS: usize = 3;

/// Short text without a heap: names and paths in the state file. Only
/// letters, digits, spaces and `.-_()/` are kept, so that it can stand in
/// the Limine configuration without changing its meaning.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Label {
    bytes: [u8; Label::MAX],
    len: usize,
}

impl Label {
    pub const MAX: usize = 64;

    fn allowed(c: char) -> bool {
        c.is_ascii_alphanumeric() || " .-_()/".contains(c)
    }

    /// A fixed name of letters, digits and spaces, checked by the compiler
    /// when it is a constant.
    pub const fn constant(text: &str) -> Label {
        let from = text.as_bytes();
        assert!(!from.is_empty() && from.len() <= Label::MAX);
        let mut l = Label { bytes: [0; Label::MAX], len: from.len() };
        let mut i = 0;
        while i < from.len() {
            let c = from[i];
            assert!(c.is_ascii_alphanumeric() || (c == b' ' && i > 0 && i + 1 < from.len()));
            l.bytes[i] = c;
            i += 1;
        }
        l
    }

    /// `text` unchanged, or `None` if a character is not allowed, it
    /// starts or ends with a space, is empty or too long.
    pub fn exact(text: &str) -> Option<Label> {
        if text.is_empty()
            || text.len() > Label::MAX
            || text.trim() != text
            || !text.chars().all(Label::allowed)
        {
            return None;
        }
        let mut l = Label { bytes: [0; Label::MAX], len: text.len() };
        l.bytes[..text.len()].copy_from_slice(text.as_bytes());
        Some(l)
    }

    /// `text` without what is not allowed (slashes too: in the menu they
    /// would open a submenu); `None` if nothing is left.
    pub fn cleaned(text: &str) -> Option<Label> {
        let mut b = Buf::<{ Label::MAX }>::default();
        for c in text.chars().filter(|&c| Label::allowed(c) && c != '/') {
            if b.write_char(c).is_err() {
                break;
            }
        }
        Label::exact(b.as_str().trim())
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

/// How the start-up menu starts another system.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Start {
    /// Its own entry in the firmware's boot menu has the system's name:
    /// the computer restarts straight into it, so that it starts exactly
    /// as without FoddiOS.
    Entry,
    /// An EFI program on the partition with this GUID (text form).
    File { partition: Label, path: Label },
    /// BIOS: the boot sector it had before FoddiOS, kept at the start of
    /// this partition of the disk (from 1).
    Sector { partition: u8 },
}

/// Another system on the computer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Other {
    pub name: Label,
    pub start: Start,
}

impl Other {
    /// The part of an `other` line after the key.
    fn parse(text: &str) -> Option<Other> {
        let (kind, rest) = text.trim().split_once(' ')?;
        let (name, start) = match kind {
            "entry" => (rest, Start::Entry),
            "sector" => {
                let (n, name) = rest.split_once(' ')?;
                (name, Start::Sector { partition: n.parse().ok().filter(|&n| n > 0)? })
            }
            "file" => {
                let mut words = rest.splitn(3, ' ');
                let partition = Label::exact(words.next()?)?;
                let path = Label::exact(words.next()?).filter(|p| p.as_str().starts_with('/'))?;
                (words.next()?, Start::File { partition, path })
            }
            _ => return None,
        };
        let name = Label::exact(name).filter(|n| !n.as_str().contains('/'))?;
        Some(Other { name, start })
    }

    fn write<W: Write>(&self, out: &mut W) -> fmt::Result {
        write!(out, "other ")?;
        match &self.start {
            Start::Entry => write!(out, "entry")?,
            Start::Sector { partition } => write!(out, "sector {partition}")?,
            Start::File { partition, path } => {
                write!(out, "file {} {}", partition.as_str(), path.as_str())?
            }
        }
        writeln!(out, " {}", self.name.as_str())
    }

    fn write_limine_entry<W: Write>(&self, out: &mut W) -> fmt::Result {
        writeln!(out)?;
        writeln!(out, "/{}", self.name.as_str())?;
        match &self.start {
            Start::Entry => {
                writeln!(out, "    protocol: efi_boot_entry")?;
                writeln!(out, "    entry: {}", self.name.as_str())
            }
            Start::Sector { partition } => {
                writeln!(out, "    protocol: bios")?;
                writeln!(out, "    partition: {partition}")
            }
            Start::File { partition, path } => {
                writeln!(out, "    protocol: efi")?;
                writeln!(out, "    path: guid({}):{}", partition.as_str(), path.as_str())
            }
        }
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
    /// Systems FoddiOS was installed next to.
    pub others: [Option<Other>; MAX_OTHERS],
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
            others: [None; MAX_OTHERS],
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
        let mut others = [None; MAX_OTHERS];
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
                "other" => {
                    if let Some(free) = others.iter_mut().find(|o| o.is_none()) {
                        *free = Other::parse(rest);
                    }
                }
                _ => {}
            }
        }
        let current = current?;
        versions[current.index()]?;
        Some(State { current, versions, trial, failed, test, others })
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
        for other in self.others.iter().flatten() {
            other.write(out)?;
        }
        Ok(())
    }

    /// Writes the Limine configuration: the slot to boot first is entry 1
    /// (the default), the other slot (if any) follows as the previous
    /// version. `boot_first` is normally `current`; while a trial boot has
    /// not been confirmed the updater points it back at the old slot.
    pub fn write_limine_conf<W: Write>(&self, boot_first: Slot, out: &mut W) -> fmt::Result {
        writeln!(out, "# Written by FoddiOS (see ADR-0018); rewritten by every update.")?;
        // Longer when there is a choice to make.
        let timeout = if self.others.iter().any(Option::is_some) { 8 } else { 3 };
        writeln!(out, "timeout: {timeout}")?;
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
        for other in self.others.iter().flatten() {
            other.write_limine_entry(out)?;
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

    #[test]
    fn other_systems() {
        let name = |s| Label::exact(s).unwrap();
        let mut s = State::installed(v("1.2.0 100 aaa"));
        let guid = "736b5698-5ae1-4dff-be2c-ef8f44a61c52";
        s.others = [
            Some(Other { name: name("Windows Boot Manager"), start: Start::Entry }),
            Some(Other {
                name: name("Linux"),
                start: Start::File { partition: name(guid), path: name("/EFI/BOOT/BOOTX64.EFI") },
            }),
            Some(Other { name: name("Old disk"), start: Start::Sector { partition: 5 } }),
        ];
        let mut b = Buf::<1024>::default();
        s.write(&mut b).unwrap();
        assert!(b.as_str().ends_with(
            "other entry Windows Boot Manager\n\
             other file 736b5698-5ae1-4dff-be2c-ef8f44a61c52 /EFI/BOOT/BOOTX64.EFI Linux\n\
             other sector 5 Old disk\n"
        ));
        assert_eq!(State::parse(b.as_str()), Some(s));
        let mut b = Buf::<2048>::default();
        s.write_limine_conf(Slot::A, &mut b).unwrap();
        let text = b.as_str();
        assert!(text.contains("timeout: 8\n"));
        assert!(text.contains(
            "/Windows Boot Manager\n    protocol: efi_boot_entry\n    entry: Windows Boot Manager\n"
        ));
        assert!(text.contains(
            "/Linux\n    protocol: efi\n    path: guid(736b5698-5ae1-4dff-be2c-ef8f44a61c52):/EFI/BOOT/BOOTX64.EFI\n"
        ));
        assert!(text.contains("/Old disk\n    protocol: bios\n    partition: 5\n"));
        // FoddiOS stays the first entry.
        assert!(text.find("/FoddiOS").unwrap() < text.find("/Windows").unwrap());
    }

    #[test]
    fn labels_cannot_change_the_configuration() {
        for bad in ["", " x", "x ", "a\nb", "${ARCH}", "a: b", "a#b", "caff\u{e8}"] {
            assert!(Label::exact(bad).is_none(), "{bad:?}");
        }
        assert_eq!(Label::cleaned(" //${My} disk\n").unwrap().as_str(), "My disk");
        assert!(Label::cleaned("//\u{65e5}").is_none());
        // Damaged lines are dropped, the rest of the state is kept.
        let text = "current a\na 1.0 5\nother sector 0 X\nother file g x Y\nother what Z\n\
                    other entry A/B\nother entry Good\n";
        let s = State::parse(text).unwrap();
        assert_eq!(s.others.iter().flatten().count(), 1);
    }

    #[test]
    fn the_largest_state_fits_the_updater() {
        let long = Label::exact(&"x".repeat(Label::MAX)).unwrap();
        let mut s = State::installed(v("1234567890123456 18446744073709551615 1234567890123456"));
        s.set_version(Slot::B, s.versions[0]);
        s.trial = true;
        s.failed = u64::MAX;
        s.test = true;
        let other = Other { name: long, start: Start::File { partition: long, path: long } };
        s.others = [Some(other); MAX_OTHERS];
        s.write(&mut Buf::<1024>::default()).unwrap();
        s.write_limine_conf(Slot::A, &mut Buf::<2048>::default()).unwrap();
    }
}
