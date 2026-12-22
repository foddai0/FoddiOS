//! The programs the user allowed (`FoddiOS/mcp.conf`), one line each:
//!
//! ```text
//! on
//! client 1 allow=system,read name=Editor hash=<64 hex digits>
//! folder 1 Documents/Work
//! ```
//!
//! A program that may read or change files reaches only the folders listed
//! for it (`/`: the whole disk); one without any reaches no file.
//! Without the `on` line nobody is served. A token is shown to the user
//! once, when the program is added; the file keeps its SHA-256, which is
//! enough because tokens are 256 random bits.

use core::fmt::Write;

use foddi_crypto::hash::{Hash, Sha256};

/// Programs the user may allow.
pub const MAX: usize = 6;
/// The longest name, in bytes.
pub const NAME_MAX: usize = 24;
/// Every token starts with this, so that people and secret scanners know
/// one when they see it.
pub const PREFIX: &str = "foddios_mcp_";
/// The length of a token.
pub const TOKEN_LEN: usize = PREFIX.len() + 64;

/// What a program may do: a set of these bits.
pub type Allow = u8;
/// Read the state of the system: health, events, security, backups and
/// the devices of the network.
pub const SYSTEM: Allow = 1;
/// List folders and read files.
pub const READ: Allow = 2;
/// Ask to create, write, move and delete files.
pub const CHANGE: Allow = 4;
/// List the windows, and ask to open apps and bring windows forward.
pub const APPS: Allow = 8;
pub const ALL: Allow = SYSTEM | READ | CHANGE | APPS;

const WORDS: [(Allow, &str); 4] =
    [(SYSTEM, "system"), (READ, "read"), (CHANGE, "change"), (APPS, "apps")];

/// Folders one program may use, at most, and the bytes of all their paths.
pub const FOLDERS_MAX: usize = 8;
const FOLDERS_BYTES: usize = 256;
/// The folder that stands for the whole disk.
pub const WHOLE_DISK: &str = "/";

/// The folders a program may use: paths from the disk's root without a
/// slash at the ends, or [`WHOLE_DISK`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Folders {
    /// One path after the other, each ended by a line feed.
    text: [u8; FOLDERS_BYTES],
    len: usize,
}

impl Folders {
    pub const fn new() -> Folders {
        Folders { text: [0; FOLDERS_BYTES], len: 0 }
    }

    /// The paths, one per line.
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.text[..self.len]).unwrap_or("")
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.as_str().split_terminator('\n')
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn has(&self, path: &str) -> bool {
        self.iter().any(|f| f == path)
    }

    /// Adds a folder; false when it is not a path, is there already or
    /// does not fit.
    pub fn add(&mut self, path: &str) -> bool {
        let part = |s: &str| !s.is_empty() && s != "." && s != "..";
        let valid = path == WHOLE_DISK || path.split('/').all(part);
        let end = self.len + path.len() + 1;
        if !valid
            || path.contains(char::is_control)
            || self.has(path)
            || self.iter().count() == FOLDERS_MAX
            || end > FOLDERS_BYTES
        {
            return false;
        }
        self.text[self.len..end - 1].copy_from_slice(path.as_bytes());
        self.text[end - 1] = b'\n';
        self.len = end;
        true
    }

    pub fn remove(&mut self, path: &str) {
        let old = *self;
        *self = Folders::new();
        for f in old.iter().filter(|f| *f != path) {
            self.add(f);
        }
    }

    /// Whether `path` is in one of the folders; the folder itself counts
    /// only without `inside`. Letters must match in case too: a disk may
    /// tell `docs` from `Docs`.
    pub fn allow(&self, path: &str, inside: bool) -> bool {
        self.iter().any(|f| {
            f == WHOLE_DISK
                || match path.strip_prefix(f) {
                    Some("") => !inside,
                    Some(rest) => rest.starts_with('/'),
                    None => false,
                }
        })
    }
}

impl Default for Folders {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Client {
    /// Never used again for another program while this one is in the list.
    pub id: u8,
    pub allow: Allow,
    /// Where [`READ`] and [`CHANGE`] hold.
    pub folders: Folders,
    name: [u8; NAME_MAX],
    len: usize,
    hash: [u8; 32],
}

impl Client {
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.len]).unwrap_or("")
    }
}

/// Whether `name` can name a program: the user must recognise it in a
/// question, so it is short and in visible ASCII without spaces.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= NAME_MAX && name.bytes().all(|b| b.is_ascii_graphic())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Config {
    pub on: bool,
    pub clients: [Option<Client>; MAX],
}

fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    let mut out = [0; 32];
    h.finish(&mut out);
    out
}

/// Compares without telling by the time taken where two hashes differ.
fn same(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

fn unhex(s: &str) -> Option<[u8; 32]> {
    let b = s.as_bytes();
    if b.len() != 64 {
        return None;
    }
    let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out = [0; 32];
    for (o, p) in out.iter_mut().zip(b.chunks_exact(2)) {
        *o = digit(p[0])? << 4 | digit(p[1])?;
    }
    Some(out)
}

/// The token made of 32 random bytes.
pub fn token(random: &[u8; 32], out: &mut [u8; TOKEN_LEN]) {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    out[..PREFIX.len()].copy_from_slice(PREFIX.as_bytes());
    for (o, b) in out[PREFIX.len()..].chunks_exact_mut(2).zip(random) {
        o[0] = DIGITS[usize::from(b >> 4)];
        o[1] = DIGITS[usize::from(b & 15)];
    }
}

impl Config {
    pub const fn new() -> Config {
        Config { on: false, clients: [None; MAX] }
    }

    /// Reads the file. A line that is not understood allows nobody.
    pub fn parse(text: &str) -> Config {
        let mut c = Config::new();
        for line in text.lines() {
            // A folder's name may end with a space, so it is not trimmed.
            if let Some((id, path)) =
                line.strip_prefix("folder ").and_then(|rest| rest.split_once(' '))
            {
                let id = id.parse().unwrap_or(0);
                if let Some(c) = c.clients.iter_mut().flatten().find(|c| c.id == id) {
                    c.folders.add(path);
                }
                continue;
            }
            let line = line.trim();
            if line == "on" {
                c.on = true;
            } else if let Some(new) = line.strip_prefix("client ").and_then(client)
                && c.by_id(new.id).is_none()
                && let Some(slot) = c.clients.iter_mut().find(|s| s.is_none())
            {
                *slot = Some(new);
            }
        }
        c
    }

    /// Writes the file, or, without `hashes`, what Settings shows.
    pub fn write(&self, out: &mut impl Write, hashes: bool) -> core::fmt::Result {
        if self.on {
            writeln!(out, "on")?;
        }
        for c in self.clients.iter().flatten() {
            write!(out, "client {} allow=", c.id)?;
            let mut sep = "";
            for (_, word) in WORDS.iter().filter(|(bit, _)| c.allow & bit != 0) {
                write!(out, "{sep}{word}")?;
                sep = ",";
            }
            write!(out, " name={}", c.name())?;
            if hashes {
                write!(out, " hash=")?;
                for b in c.hash {
                    write!(out, "{b:02x}")?;
                }
            }
            writeln!(out)?;
            for f in c.folders.iter() {
                writeln!(out, "folder {} {f}", c.id)?;
            }
        }
        Ok(())
    }

    pub fn by_id(&self, id: u8) -> Option<&Client> {
        self.clients.iter().flatten().find(|c| c.id == id)
    }

    /// The program that holds `token`.
    pub fn by_token(&self, token: &str) -> Option<&Client> {
        if token.len() != TOKEN_LEN {
            return None;
        }
        let hash = sha256(token.as_bytes());
        self.clients.iter().flatten().find(|c| same(&c.hash, &hash))
    }

    /// Allows one more program; `None` when the list is full, the name
    /// is not valid or taken, `allow` is empty, or it opens files without
    /// saying in which folders.
    pub fn add(&mut self, name: &str, allow: Allow, folders: &Folders, token: &str) -> Option<u8> {
        let taken = |n: &str| self.clients.iter().flatten().any(|c| c.name() == n);
        if !valid_name(name) || taken(name) || allow & ALL == 0 {
            return None;
        }
        let files = allow & (READ | CHANGE) != 0;
        if files && folders.is_empty() {
            return None;
        }
        let id = (1..=u8::MAX).find(|&i| self.by_id(i).is_none())?;
        let mut c = Client {
            id,
            allow: allow & ALL,
            folders: if files { *folders } else { Folders::new() },
            name: [0; NAME_MAX],
            len: name.len(),
            hash: [0; 32],
        };
        c.name[..name.len()].copy_from_slice(name.as_bytes());
        c.hash = sha256(token.as_bytes());
        *self.clients.iter_mut().find(|s| s.is_none())? = Some(c);
        Some(id)
    }

    pub fn remove(&mut self, id: u8) -> bool {
        match self.clients.iter_mut().find(|s| s.is_some_and(|c| c.id == id)) {
            Some(slot) => {
                *slot = None;
                true
            }
            None => false,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self::new()
    }
}

fn client(line: &str) -> Option<Client> {
    let mut words = line.split_whitespace();
    let id = words.next()?.parse().ok().filter(|&i| i > 0)?;
    let mut c = Client {
        id,
        allow: 0,
        folders: Folders::new(),
        name: [0; NAME_MAX],
        len: 0,
        hash: [0; 32],
    };
    for w in words {
        match w.split_once('=')? {
            ("allow", list) => {
                for word in list.split(',').filter(|w| !w.is_empty()) {
                    c.allow |= WORDS.iter().find(|(_, w)| *w == word)?.0;
                }
            }
            ("name", n) if valid_name(n) => {
                c.name[..n.len()].copy_from_slice(n.as_bytes());
                c.len = n.len();
            }
            // Settings' copy has none; it never serves anybody.
            ("hash", h) => c.hash = unhex(h)?,
            _ => return None,
        }
    }
    (c.len > 0).then_some(c)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::String;

    fn made(seed: u8) -> String {
        let mut t = [0; TOKEN_LEN];
        token(&[seed; 32], &mut t);
        String::from_utf8(t.to_vec()).unwrap()
    }

    fn docs() -> Folders {
        let mut f = Folders::new();
        assert!(f.add("docs"));
        f
    }

    #[test]
    fn a_program_reaches_only_its_folders() {
        let mut f = docs();
        assert!(f.add("Lavoro/casa mia"));
        for path in ["docs", "docs/a.txt", "docs/b/c", "Lavoro/casa mia/x"] {
            assert!(f.allow(path, false), "{path}");
        }
        for path in ["", "/", "doc", "docs2", "docs2/a", "Docs/a", "Lavoro", "Lavoro/casa", "x"] {
            assert!(!f.allow(path, false), "{path}");
        }
        // The folder itself cannot be moved or deleted, what is in it can.
        assert!(!f.allow("docs", true) && f.allow("docs/a", true));
        f.remove("docs");
        assert!(!f.allow("docs/a", false) && f.has("Lavoro/casa mia"));
        for bad in ["", "a/", "/a", "a//b", "a/../b", ".", "a\nb", "Lavoro/casa mia"] {
            assert!(!f.add(bad), "{bad}");
        }
        assert!(!f.add(&"x".repeat(FOLDERS_BYTES)));
        let mut all = Folders::new();
        assert!(all.add(WHOLE_DISK));
        assert!(all.allow("", false) && all.allow("docs/a", true));
        assert!(!Folders::new().allow("docs", false));
    }

    #[test]
    fn files_need_a_folder() {
        let mut c = Config::new();
        assert_eq!(c.add("A", READ, &Folders::new(), &made(1)), None);
        assert_eq!(c.add("A", CHANGE, &Folders::new(), &made(1)), None);
        assert_eq!(c.add("A", SYSTEM, &docs(), &made(1)), Some(1));
        assert!(c.by_id(1).unwrap().folders.is_empty());
        // A line without its folders reaches no file.
        let c = Config::parse("client 1 allow=read name=A\nfolder 2 docs\nfolder 1 a \n");
        let f = c.by_id(1).unwrap().folders;
        assert!(f.allow("a /x", false) && !f.allow("docs", false));
    }

    #[test]
    fn finds_a_program_by_its_token_only() {
        let mut c = Config::new();
        let (a, b) = (made(1), made(2));
        assert_eq!(c.add("Editor", READ, &docs(), &a), Some(1));
        assert_eq!(c.add("Agent", ALL, &docs(), &b), Some(2));
        assert_eq!(c.by_token(&a).unwrap().name(), "Editor");
        assert_eq!(c.by_token(&b).unwrap().id, 2);
        assert!(c.by_token(&made(3)).is_none());
        assert!(c.by_token("").is_none());
        assert!(c.by_token(&a[..a.len() - 1]).is_none());
        // Removed: its token opens nothing, and the other one still does.
        assert!(c.remove(1) && !c.remove(1));
        assert!(c.by_token(&a).is_none() && c.by_token(&b).is_some());
    }

    #[test]
    fn keeps_the_list_but_never_a_token() {
        let mut c = Config::new();
        let t = made(7);
        c.on = true;
        c.add("Editor", READ | SYSTEM, &docs(), &t).unwrap();
        let mut file = String::new();
        c.write(&mut file, true).unwrap();
        assert!(!file.contains(&t) && !file.contains(&t[PREFIX.len()..]));
        assert_eq!(Config::parse(&file), c);
        let mut shown = String::new();
        c.write(&mut shown, false).unwrap();
        assert_eq!(shown, "on\nclient 1 allow=system,read name=Editor\nfolder 1 docs\n");
        // The copy without hashes lets nobody in.
        assert!(Config::parse(&shown).by_token(&t).is_none());
    }

    #[test]
    fn a_damaged_file_allows_nobody() {
        for text in [
            "",
            "client x allow=read name=A",
            "client 0 allow=read name=A",
            "client 1 allow=everything name=A",
            "client 1 allow=read",
            "client 1 allow=read name=A hash=12",
            "client 1 allow read name=A",
        ] {
            let c = Config::parse(text);
            assert!(!c.on && c.clients.iter().all(Option::is_none), "{text}");
        }
    }

    #[test]
    fn names_are_short_visible_and_different() {
        let mut c = Config::new();
        for bad in ["", "due parole", "a\nb", "caff\u{e8}", "123456789012345678901234567"] {
            assert_eq!(c.add(bad, READ, &docs(), &made(1)), None, "{bad}");
        }
        assert_eq!(c.add("A", 0, &docs(), &made(1)), None);
        for i in 0..MAX as u8 {
            let name = [b'A' + i];
            assert!(c.add(core::str::from_utf8(&name).unwrap(), READ, &docs(), &made(i)).is_some());
        }
        assert_eq!(c.add("Z", READ, &docs(), &made(99)), None);
        c.remove(3);
        assert_eq!(c.add("A", READ, &docs(), &made(99)), None);
        assert_eq!(c.add("Z", READ, &docs(), &made(99)), Some(3));
    }
}
