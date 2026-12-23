//! The sound settings: volume and mute, the chosen output, and the
//! microphone permissions. `audiod` holds and enforces them; the shell
//! saves them in `FoddiOS/sound` when they change and hands them back at
//! the next start.
//!
//! Format: `volume=<0-100>`, `muted=on|off`, `microphone=on|off`,
//! `output=<id in hex>`, `input=<id in hex>` (0: chosen by the system) and one `allow=<path>`
//! or `deny=<path>` line for each program the user answered for.

/// Programs whose answer is remembered.
pub const MAX_PROGRAMS: usize = 16;
/// The longest program path; a longer one is never allowed to record.
pub const MAX_PATH: usize = 200;
/// Room for the largest settings file.
pub const MAX_FILE: usize = 4096;
/// The volume on a new system: comfortable on speakers and headphones.
pub const DEFAULT_VOLUME: u8 = 70;

/// Whether a program may use the microphone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Program {
    path: [u8; MAX_PATH],
    len: usize,
    pub allowed: bool,
}

impl Program {
    pub fn path(&self) -> &str {
        core::str::from_utf8(&self.path[..self.len]).unwrap_or("")
    }

    /// The file's name, for people.
    pub fn name(&self) -> &str {
        file_name(self.path())
    }
}

/// The last part of a path.
pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Whether `path` can be remembered: not empty, not too long, and nothing
/// in it that would break the settings file's lines.
pub fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_PATH
        && path.trim() == path
        && !path.chars().any(char::is_control)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Settings {
    /// 0 to 100.
    pub volume: u8,
    pub muted: bool,
    /// The switch over every program's microphone permission.
    pub microphone: bool,
    /// The output the user chose (`codec::Port::id`), 0 for the system's
    /// choice.
    pub output: u32,
    /// The input the user chose, likewise.
    pub input: u32,
    programs: [Option<Program>; MAX_PROGRAMS],
}

impl Settings {
    pub const DEFAULT: Settings = Settings {
        volume: DEFAULT_VOLUME,
        muted: false,
        microphone: true,
        output: 0,
        input: 0,
        programs: [None; MAX_PROGRAMS],
    };

    /// The factor for the samples in 1/65536. Hearing is roughly
    /// logarithmic: the square makes the slider's steps sound even.
    pub fn gain(&self) -> u32 {
        if self.muted {
            return 0;
        }
        let v = self.volume.min(100) as u32;
        v * v * 65536 / 10_000
    }

    /// The remembered programs, oldest answer first.
    pub fn programs(&self) -> impl Iterator<Item = &Program> {
        self.programs.iter().flatten()
    }

    /// The user's answer for `path`: allowed, denied, or not asked yet.
    /// FAT names do not distinguish case.
    pub fn answer(&self, path: &str) -> Option<bool> {
        self.programs().find(|p| p.path().eq_ignore_ascii_case(path)).map(|p| p.allowed)
    }

    /// Whether `path` may record now.
    pub fn may_record(&self, path: &str) -> bool {
        self.microphone && self.answer(path) == Some(true)
    }

    /// Remembers the user's answer for `path`. A full list forgets the
    /// oldest answer (that program asks again). False for a path that
    /// cannot be remembered.
    pub fn set(&mut self, path: &str, allowed: bool) -> bool {
        if !valid_path(path) {
            return false;
        }
        for p in self.programs.iter_mut().flatten() {
            if p.path().eq_ignore_ascii_case(path) {
                p.allowed = allowed;
                return true;
            }
        }
        if self.programs[MAX_PROGRAMS - 1].is_some() {
            self.programs.rotate_left(1);
            self.programs[MAX_PROGRAMS - 1] = None;
        }
        let mut p = Program { path: [0; MAX_PATH], len: path.len(), allowed };
        p.path[..path.len()].copy_from_slice(path.as_bytes());
        if let Some(slot) = self.programs.iter_mut().find(|s| s.is_none()) {
            *slot = Some(p);
        }
        true
    }

    /// Forgets the answer for `path`: the program asks again.
    pub fn forget(&mut self, path: &str) -> bool {
        let Some(i) = self
            .programs
            .iter()
            .position(|p| p.as_ref().is_some_and(|p| p.path().eq_ignore_ascii_case(path)))
        else {
            return false;
        };
        self.programs[i..].rotate_left(1);
        self.programs[MAX_PROGRAMS - 1] = None;
        true
    }

    /// Reads a settings file. Lines that make no sense are skipped, so a
    /// damaged file never allows a program by accident.
    pub fn parse(text: &str) -> Settings {
        let mut s = Settings::DEFAULT;
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            match key {
                "volume" => {
                    if let Ok(v) = value.trim().parse::<u8>() {
                        s.volume = v.min(100);
                    }
                }
                "muted" => s.muted = value.trim() == "on",
                "microphone" => s.microphone = value.trim() == "on",
                "output" => s.output = u32::from_str_radix(value.trim(), 16).unwrap_or(0),
                "input" => s.input = u32::from_str_radix(value.trim(), 16).unwrap_or(0),
                "allow" => {
                    s.set(value, true);
                }
                "deny" => {
                    s.set(value, false);
                }
                _ => {}
            }
        }
        s
    }

    /// Writes the settings file into `out`; returns its length.
    pub fn write(&self, out: &mut [u8; MAX_FILE]) -> usize {
        use core::fmt::Write;
        let mut w = Writer { out, len: 0 };
        let on = |b: bool| if b { "on" } else { "off" };
        let _ = write!(
            w,
            "volume={}\nmuted={}\nmicrophone={}\noutput={:x}\ninput={:x}\n",
            self.volume,
            on(self.muted),
            on(self.microphone),
            self.output,
            self.input
        );
        for p in self.programs() {
            let _ = writeln!(w, "{}={}", if p.allowed { "allow" } else { "deny" }, p.path());
        }
        w.len
    }
}

struct Writer<'a> {
    out: &'a mut [u8; MAX_FILE],
    len: usize,
}

impl core::fmt::Write for Writer<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let slot = self.out.get_mut(self.len..self.len + s.len()).ok_or(core::fmt::Error)?;
        slot.copy_from_slice(s.as_bytes());
        self.len += s.len();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_curve() {
        let mut s = Settings::DEFAULT;
        s.volume = 100;
        assert_eq!(s.gain(), 65536);
        s.volume = 50;
        assert_eq!(s.gain(), 16384);
        s.volume = 0;
        assert_eq!(s.gain(), 0);
        s.volume = 100;
        s.muted = true;
        assert_eq!(s.gain(), 0);
    }

    #[test]
    fn nobody_records_until_allowed() {
        let mut s = Settings::DEFAULT;
        assert_eq!(s.answer("/disk/a.exe"), None);
        assert!(!s.may_record("/disk/a.exe"));
        assert!(s.set("/disk/a.exe", true));
        assert!(s.may_record("/disk/A.EXE"));
        assert!(!s.may_record("/disk/b.exe"));
        s.microphone = false;
        assert!(!s.may_record("/disk/a.exe"));
        s.microphone = true;
        s.set("/disk/a.exe", false);
        assert_eq!(s.answer("/disk/a.exe"), Some(false));
        assert!(!s.may_record("/disk/a.exe"));
        assert!(s.forget("/disk/a.exe"));
        assert_eq!(s.answer("/disk/a.exe"), None);
        assert!(!s.forget("/disk/a.exe"));
    }

    #[test]
    fn a_path_cannot_forge_a_line() {
        let mut s = Settings::DEFAULT;
        assert!(!s.set("/disk/x\nallow=/disk/evil.exe", false));
        assert!(!s.set("", true));
        assert!(!s.set(" /disk/x", true));
        assert!(!s.set(&"x".repeat(MAX_PATH + 1), true));
        assert_eq!(s.programs().count(), 0);
    }

    #[test]
    fn a_full_list_forgets_the_oldest() {
        let mut s = Settings::DEFAULT;
        for i in 0..MAX_PROGRAMS + 1 {
            assert!(s.set(&format!("/disk/{i}.exe"), true));
        }
        assert_eq!(s.programs().count(), MAX_PROGRAMS);
        assert_eq!(s.answer("/disk/0.exe"), None);
        assert_eq!(s.answer("/disk/16.exe"), Some(true));
    }

    #[test]
    fn file_round_trip() {
        let mut s = Settings::DEFAULT;
        s.volume = 35;
        s.muted = true;
        s.output = 0x1_0103;
        s.input = 0x1_0105;
        s.set("/disk/Programs/Recorder = 2/rec.exe", true);
        s.set("/disk/perché.exe", false);
        let mut out = [0; MAX_FILE];
        let n = s.write(&mut out);
        assert_eq!(Settings::parse(std::str::from_utf8(&out[..n]).unwrap()), s);
        // The largest list fits.
        for i in 0..MAX_PROGRAMS {
            s.set(&format!("/{i:02}{}", "y".repeat(MAX_PATH - 3)), true);
        }
        let n = s.write(&mut out);
        assert_eq!(Settings::parse(std::str::from_utf8(&out[..n]).unwrap()), s);
    }

    #[test]
    fn damaged_files() {
        assert_eq!(Settings::parse(""), Settings::DEFAULT);
        let s = Settings::parse("volume=900\nmuted\nmicrophone=perhaps\noutput=zz\nallow=\n=\n");
        assert_eq!(s.volume, DEFAULT_VOLUME);
        assert!(!s.muted && !s.microphone);
        assert_eq!((s.output, s.programs().count()), (0, 0));
        assert_eq!(Settings::parse("volume=200").volume, 100);
    }
}
