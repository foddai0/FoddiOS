//! The user's folder on the disk, `Users/<name>`: the place Windows
//! programs see as `C:\Users\<name>`. What programs save for the user goes
//! below it, so that the encryption of the user's files covers it
//! (ADR-0112).

use crate::fs::Mount;
use crate::syscall::{EEXIST, ENOENT};

/// Where the name is kept (written by the shell).
const PROFILE: &str = "FoddiOS/profile";
const USERS: &str = "Users/";
/// The longest name, as in the setup.
const NAME_MAX: usize = 24;

/// Folders that programs make there when they need them.
pub const DOWNLOADS: &str = "Downloads";
pub const CALENDARS: &str = "Calendars";
/// As `foddi_backup::repo::RESTORED`: never part of a backup.
pub const RESTORED: &str = "Restored backups";

/// The path of the user's folder, from the root of the disk.
#[derive(Clone, Copy)]
pub struct Home {
    buf: [u8; USERS.len() + NAME_MAX],
    len: usize,
}

impl Home {
    /// The folder of the user called `name`, without the characters that a
    /// folder cannot have (winrun leaves out the same).
    pub fn of(name: &str) -> Home {
        let mut clean = [0u8; NAME_MAX];
        let mut n = 0;
        for c in name.chars().filter(|c| !c.is_control() && !"\\/:*?\"<>|".contains(*c)) {
            let Some(room) = clean.get_mut(n..n + c.len_utf8()) else { break };
            c.encode_utf8(room);
            n += c.len_utf8();
        }
        let clean = core::str::from_utf8(&clean[..n]).unwrap_or("");
        let clean = clean.trim().trim_end_matches('.');
        let clean = if clean.is_empty() { "User" } else { clean };
        let mut home = Home { buf: [0; USERS.len() + NAME_MAX], len: USERS.len() + clean.len() };
        home.buf[..USERS.len()].copy_from_slice(USERS.as_bytes());
        home.buf[USERS.len()..home.len].copy_from_slice(clean.as_bytes());
        home
    }

    /// The folder of the user of this computer.
    pub fn load(disk: &mut Mount) -> Result<Home, i64> {
        let mut buf = [0u8; 256];
        let n = match disk.read_file(PROFILE, &mut buf) {
            Ok(n) => n,
            Err(ENOENT) => 0,
            Err(e) => return Err(e),
        };
        let text = core::str::from_utf8(&buf[..n]).unwrap_or("");
        Ok(Home::of(text.lines().find_map(|l| l.strip_prefix("name=")).unwrap_or("")))
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }

    /// Makes the folder and, below it, the folder `sub`, unless they are
    /// there.
    pub fn make(&self, disk: &mut Mount, sub: &str) -> Result<(), i64> {
        make(disk, USERS.trim_end_matches('/'))?;
        make(disk, self.as_str())?;
        let mut path = [0u8; USERS.len() + NAME_MAX + 1 + 32];
        let at = self.len + 1;
        path[..self.len].copy_from_slice(&self.buf[..self.len]);
        path[self.len] = b'/';
        let end = at + sub.len();
        path.get_mut(at..end).ok_or(ENOENT)?.copy_from_slice(sub.as_bytes());
        make(disk, core::str::from_utf8(&path[..end]).unwrap_or(""))
    }
}

fn make(disk: &mut Mount, path: &str) -> Result<(), i64> {
    match disk.create(path, true) {
        Ok(f) => disk.close(f),
        Err(EEXIST) => {}
        Err(e) => return Err(e),
    }
    Ok(())
}
