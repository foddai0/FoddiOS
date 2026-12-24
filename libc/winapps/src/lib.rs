//! Installed Windows programs, as the FoddiOS desktop sees them.
//!
//! Windows programs run in winrun, but the shell and Settings show what
//! their installers left: shortcuts (`.lnk` files) in the Start menu
//! folder and entries under the registry's `Uninstall` key. This crate
//! reads both without winrun and without an allocator:
//!
//! - [`link_target`] finds the target path of a shell link, from Microsoft's
//!   published format ([MS-SHLLINK]): the header, an optional item ID list
//!   (skipped), the LinkInfo structure with the local base path (ANSI, or
//!   Unicode when present), else the relative path string;
//! - [`link_arguments`] reads the arguments a shell link passes;
//! - [`programs`] walks `HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall`
//!   in winrun's hive file (`C:\FoddiOS\Registry\machine.reg`, format in
//!   `userland/win/winrun/src/registry.rs`);
//! - [`foddi_path`] turns `C:\a\b` into `/disk/a/b` (drive `Z:` is the system
//!   image, `Z:\boot` is `/boot`).
//!
//! [MS-SHLLINK]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-shllink/

#![no_std]

/// Where installers put shortcuts for every user, on the FoddiOS disk.
pub const START_MENU: &str = "ProgramData/Microsoft/Windows/Start Menu/Programs";
/// winrun's machine hive, on the FoddiOS disk.
pub const MACHINE_HIVE: &str = "FoddiOS/Registry/machine.reg";
/// The registry key that lists installed programs.
const UNINSTALL: [&str; 6] =
    ["Software", "Microsoft", "Windows", "CurrentVersion", "Uninstall", ""];

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// Copies `s` into `out`; returns its length, or `None` if it does not fit.
fn put(out: &mut [u8], s: &[u8]) -> Option<usize> {
    out.get_mut(..s.len())?.copy_from_slice(s);
    Some(s.len())
}

/// Writes the UTF-16 string of `units` code units at `b[at..]` (stopping
/// at a NUL) into `out` as UTF-8.
fn utf16_into(b: &[u8], at: usize, units: usize, out: &mut [u8]) -> Option<usize> {
    let mut n = 0;
    let iter = (0..units).map_while(|i| u16_at(b, at + 2 * i)).take_while(|&u| u != 0);
    for c in char::decode_utf16(iter) {
        let c = c.unwrap_or(char::REPLACEMENT_CHARACTER);
        let mut buf = [0u8; 4];
        n += put(&mut out[n..], c.encode_utf8(&mut buf).as_bytes())?;
    }
    Some(n)
}

/// Writes the NUL-terminated single-byte string at `b[at..]` into `out`
/// (bytes above 0x7f read as Latin-1).
fn ansi_into(b: &[u8], at: usize, out: &mut [u8]) -> Option<usize> {
    let mut n = 0;
    for &c in b.get(at..)?.iter().take_while(|&&c| c != 0) {
        let mut buf = [0u8; 4];
        n += put(&mut out[n..], char::from(c).encode_utf8(&mut buf).as_bytes())?;
    }
    Some(n)
}

const HAS_ID_LIST: u32 = 0x1;
const HAS_LINK_INFO: u32 = 0x2;
const HAS_NAME: u32 = 0x4;
const HAS_RELATIVE_PATH: u32 = 0x8;
const HAS_WORKING_DIR: u32 = 0x10;
const HAS_ARGUMENTS: u32 = 0x20;
const IS_UNICODE: u32 = 0x80;
const VOLUME_ID_AND_LOCAL_BASE_PATH: u32 = 0x1;

/// The target of the shell link `b`, as a Windows path written into `out`
/// (UTF-8). Returns its length.
pub fn link_target(b: &[u8], out: &mut [u8]) -> Option<usize> {
    if u32_at(b, 0)? != 0x4c {
        return None;
    }
    let flags = u32_at(b, 20)?;
    let mut at = 0x4c;
    if flags & HAS_ID_LIST != 0 {
        at += 2 + u16_at(b, at)? as usize;
    }
    if flags & HAS_LINK_INFO != 0 {
        let info = at;
        let size = u32_at(b, info)? as usize;
        let header = u32_at(b, info + 4)?;
        let info_flags = u32_at(b, info + 8)?;
        if info_flags & VOLUME_ID_AND_LOCAL_BASE_PATH != 0 {
            if header >= 0x24 {
                let wide = u32_at(b, info + 28)? as usize;
                if wide != 0 {
                    return utf16_into(b, info + wide, 260, out);
                }
            }
            let ansi = u32_at(b, info + 16)? as usize;
            return ansi_into(b, info + ansi, out);
        }
        at += size;
    }
    // StringData: the name (description), then the relative path.
    let unit = if flags & IS_UNICODE != 0 { 2 } else { 1 };
    if flags & HAS_NAME != 0 {
        at += 2 + unit * u16_at(b, at)? as usize;
    }
    if flags & HAS_RELATIVE_PATH != 0 {
        let len = u16_at(b, at)? as usize;
        return if unit == 2 {
            utf16_into(b, at + 2, len, out)
        } else {
            put(out, b.get(at + 2..at + 2 + len)?)
        };
    }
    None
}

/// The command-line arguments of the shell link `b` (its StringData
/// `COMMAND_LINE_ARGUMENTS`), written into `out` as UTF-8. Returns their
/// length: 0 when the link has none, `None` when `b` is no shell link or
/// they do not fit.
pub fn link_arguments(b: &[u8], out: &mut [u8]) -> Option<usize> {
    if u32_at(b, 0)? != 0x4c {
        return None;
    }
    let flags = u32_at(b, 20)?;
    if flags & HAS_ARGUMENTS == 0 {
        return Some(0);
    }
    let mut at = 0x4c;
    if flags & HAS_ID_LIST != 0 {
        at += 2 + u16_at(b, at)? as usize;
    }
    if flags & HAS_LINK_INFO != 0 {
        at += u32_at(b, at)? as usize;
    }
    // StringData in its fixed order: name, relative path, working
    // directory, then the arguments; each a count of characters first.
    let unit = if flags & IS_UNICODE != 0 { 2 } else { 1 };
    for skip in [HAS_NAME, HAS_RELATIVE_PATH, HAS_WORKING_DIR] {
        if flags & skip != 0 {
            at += 2 + unit * u16_at(b, at)? as usize;
        }
    }
    let len = u16_at(b, at)? as usize;
    if unit == 2 {
        b.get(at + 2..at + 2 + 2 * len)?;
        utf16_into(b, at + 2, len, out)
    } else {
        put(out, b.get(at + 2..at + 2 + len)?)
    }
}

/// The FoddiOS path of Windows path `win` (`C:\a\b` is `/disk/a/b`,
/// `Z:\boot\x` is `/boot/x`), written into `out`.
pub fn foddi_path(win: &str, out: &mut [u8]) -> Option<usize> {
    let w = win.as_bytes();
    if w.len() < 3 || w[1] != b':' || w[2] != b'\\' {
        return None;
    }
    let mut n = match w[0].to_ascii_uppercase() {
        b'C' => put(out, b"/disk/")?,
        b'Z' => put(out, b"/")?,
        _ => return None,
    };
    for &c in &w[3..] {
        n += put(&mut out[n..], &[if c == b'\\' { b'/' } else { c }])?;
    }
    Some(n)
}

/// A program listed under the Uninstall key, with byte ranges into the
/// strings it was read from.
#[derive(Clone, Copy, Default)]
pub struct Program {
    /// The subkey's name.
    pub key: Text,
    pub name: Text,
    pub version: Text,
    pub publisher: Text,
    pub location: Text,
    pub uninstall: Text,
    pub icon: Text,
}

/// A short UTF-8 string held in place.
#[derive(Clone, Copy)]
pub struct Text {
    bytes: [u8; 192],
    len: usize,
}

impl Default for Text {
    fn default() -> Text {
        Text { bytes: [0; 192], len: 0 }
    }
}

impl Text {
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }

    fn from_utf8(b: &[u8]) -> Text {
        let mut t = Text::default();
        let s = core::str::from_utf8(b).unwrap_or("");
        let mut end = s.len().min(t.bytes.len());
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        t.bytes[..end].copy_from_slice(&s.as_bytes()[..end]);
        t.len = end;
        t
    }

    fn from_utf16(b: &[u8]) -> Text {
        let mut t = Text::default();
        let mut buf = [0u8; 192];
        // A string too long for the buffer is cut at the last character
        // that fits.
        let mut units = b.len() / 2;
        loop {
            if let Some(n) = utf16_into(b, 0, units, &mut buf) {
                t.bytes[..n].copy_from_slice(&buf[..n]);
                t.len = n;
                return t;
            }
            units = units.saturating_sub(1);
        }
    }
}

/// A reader of winrun's hive format.
struct Hive<'a> {
    b: &'a [u8],
    at: usize,
}

const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;

impl<'a> Hive<'a> {
    fn u32(&mut self) -> Option<u32> {
        let v = u32_at(self.b, self.at)?;
        self.at += 4;
        Some(v)
    }

    fn blob(&mut self) -> Option<&'a [u8]> {
        let len = self.u32()? as usize;
        let v = self.b.get(self.at..self.at + len)?;
        self.at += len;
        Some(v)
    }

    /// Skips the values and subkeys of a key whose name was read.
    fn skip_rest(&mut self, depth: usize) -> Option<()> {
        if depth > 32 {
            return None;
        }
        for _ in 0..self.u32()? {
            self.blob()?;
            self.u32()?;
            self.blob()?;
        }
        for _ in 0..self.u32()? {
            self.blob()?;
            self.skip_rest(depth + 1)?;
        }
        Some(())
    }

    /// Reads the values of a key whose name was read into a [`Program`],
    /// and skips its subkeys.
    fn program(&mut self, key: &[u8], depth: usize) -> Option<Program> {
        let mut p = Program { key: Text::from_utf8(key), ..Program::default() };
        for _ in 0..self.u32()? {
            let name = self.blob()?;
            let kind = self.u32()?;
            let data = self.blob()?;
            if kind != REG_SZ && kind != REG_EXPAND_SZ {
                continue;
            }
            let slot = match () {
                _ if name.eq_ignore_ascii_case(b"DisplayName") => &mut p.name,
                _ if name.eq_ignore_ascii_case(b"DisplayVersion") => &mut p.version,
                _ if name.eq_ignore_ascii_case(b"Publisher") => &mut p.publisher,
                _ if name.eq_ignore_ascii_case(b"InstallLocation") => &mut p.location,
                _ if name.eq_ignore_ascii_case(b"UninstallString") => &mut p.uninstall,
                _ if name.eq_ignore_ascii_case(b"DisplayIcon") => &mut p.icon,
                _ => continue,
            };
            *slot = Text::from_utf16(data);
        }
        for _ in 0..self.u32()? {
            self.blob()?;
            self.skip_rest(depth + 1)?;
        }
        Some(p)
    }
}

/// Calls `found` with each program of the Uninstall key in hive file
/// `hive` that has a display name, as Windows' list of apps shows them.
/// Returns how many there were.
pub fn programs(hive: &[u8], mut found: impl FnMut(&Program)) -> usize {
    let mut h = Hive { b: hive, at: 8 };
    if hive.get(..8) != Some(b"FODREG1\0".as_slice()) || h.blob().is_none() {
        return 0;
    }
    walk(&mut h, 0, &mut found).unwrap_or(0)
}

/// In a key whose name was read: finds the next part of the Uninstall
/// path among the subkeys (`depth` parts already matched).
fn walk(h: &mut Hive, depth: usize, found: &mut impl FnMut(&Program)) -> Option<usize> {
    for _ in 0..h.u32()? {
        h.blob()?;
        h.u32()?;
        h.blob()?;
    }
    let mut count = 0;
    for _ in 0..h.u32()? {
        let name = h.blob()?;
        if depth == UNINSTALL.len() - 1 {
            let p = h.program(name, depth)?;
            if !p.name.as_str().is_empty() {
                found(&p);
                count += 1;
            }
        } else if name.eq_ignore_ascii_case(UNINSTALL[depth].as_bytes()) {
            count += walk(h, depth + 1, found)?;
        } else {
            h.skip_rest(depth + 1)?;
        }
    }
    Some(count)
}

/// Splits a command line such as `"C:\a b\x.exe" /uninstall` into the
/// program and its arguments.
pub fn split_command(cmd: &str) -> (&str, &str) {
    let cmd = cmd.trim_start();
    if let Some(rest) = cmd.strip_prefix('"') {
        return match rest.find('"') {
            Some(end) => (&rest[..end], rest[end + 1..].trim_start()),
            None => (rest, ""),
        };
    }
    match cmd.find(' ') {
        Some(end) => (&cmd[..end], cmd[end + 1..].trim_start()),
        None => (cmd, ""),
    }
}

#[cfg(test)]
mod tests;
