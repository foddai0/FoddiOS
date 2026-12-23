//! What the app keeps on the disk, in `FoddiOS/calendar`:
//!
//! - `calendars.conf`: the accounts and the calendars, one per line, fields
//!   separated by `|`:
//!
//!   ```text
//!   account=2|caldav|Fastmail|https://caldav.example.com/|anna
//!   calendar=1|0|4f6bdc|show|write|Personal|
//!   ```
//!
//! - `<n>.ics`: the events of calendar `n`; of an online calendar, the copy
//!   shown while there is no connection;
//! - `reminders`: the reminders of the next year, for the shell, which
//!   shows them while the app is closed: `<remind at>\t<start>\t<title>`,
//!   times in UTC seconds, by time.
//!
//! - `incoming.ics`: an event Mail leaves here for the form; read once.
//!
//! Passwords are not here (see `secrets.rs`).

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use foddi_calendar::{Calendar, DAY, Event, ics};
use foddi_locale::time::Zone;
use libfoddi::fs::Mount;
use libfoddi::println;
use libfoddi::syscall::ENOENT;

const DIR: &str = "FoddiOS/calendar";
const CONF: &str = "FoddiOS/calendar/calendars.conf";
/// An event that Mail hands over, for the form.
const INCOMING: &str = "FoddiOS/calendar/incoming.ics";
const REMINDERS: &str = "FoddiOS/calendar/reminders";
/// Room for the reminders file; the shell reads it once a minute.
const REMINDERS_MAX: usize = 48 * 1024;
const MAX_FILE: u64 = 64 << 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Microsoft Graph, signed in with a code.
    Microsoft,
    /// A CalDAV server, with user name and password.
    CalDav,
    /// A published calendar at a (private) address: can only be read.
    Link,
}

impl Kind {
    fn code(self) -> &'static str {
        match self {
            Kind::Microsoft => "microsoft",
            Kind::CalDav => "caldav",
            Kind::Link => "link",
        }
    }
}

#[derive(Clone)]
pub struct Account {
    pub id: u32,
    pub kind: Kind,
    pub name: String,
    /// The server's address (of a link only the host: the rest is secret).
    pub address: String,
    pub user: String,
    /// The last thing that went wrong.
    pub error: Option<foddi_calendar::Error>,
}

impl Account {
    /// What the account's password, token or private address is for: kept
    /// with it, so that nobody who changes the file gets it sent elsewhere.
    pub fn target(&self) -> String {
        alloc::format!("{}|{}|{}", self.kind.code(), clean(&self.address), clean(&self.user))
    }
}

pub struct Cal {
    pub id: u32,
    /// 0: on this computer.
    pub account: u32,
    pub color: u32,
    pub visible: bool,
    pub read_only: bool,
    pub name: String,
    /// Its address or id at the service.
    pub remote: String,
    /// The version of a published calendar.
    pub etag: String,
    pub data: Calendar,
    /// The file could not be read: it is not written over.
    pub damaged: bool,
}

impl Cal {
    pub fn writable(&self) -> bool {
        !self.read_only && !self.damaged
    }
}

pub struct Store {
    pub disk: Option<Mount>,
    pub accounts: Vec<Account>,
    pub calendars: Vec<Cal>,
}

pub fn clean(s: &str) -> String {
    s.chars().map(|c| if c == '|' || c.is_control() { ' ' } else { c }).collect()
}

fn path(id: u32) -> String {
    alloc::format!("{DIR}/{id}.ics")
}

/// A whole file, or `None` when there is none.
pub fn read(m: &mut Mount, path: &str) -> Result<Option<Vec<u8>>, i64> {
    let f = match m.open(path) {
        Ok(f) => f,
        Err(ENOENT) => return Ok(None),
        Err(e) => return Err(e),
    };
    let size = f.size;
    m.close(f);
    if size > MAX_FILE {
        return Err(libfoddi::syscall::ENOMEM);
    }
    let mut buf = alloc::vec![0u8; size as usize];
    let n = m.read_file(path, &mut buf)?;
    if n < buf.len() {
        return Err(libfoddi::syscall::EIO);
    }
    Ok(Some(buf))
}

/// Replaces a file so that a power cut leaves the old or the new one: the
/// new text goes to `<path>.new` first.
fn replace(m: &mut Mount, path: &str, text: &[u8]) -> Result<(), i64> {
    let new = alloc::format!("{path}.new");
    m.save(&new, text)?;
    match m.remove(path) {
        Ok(()) | Err(ENOENT) => {}
        Err(e) => return Err(e),
    }
    m.rename(&new, path)
}

/// Reads a file that [`replace`] writes.
fn read_kept(m: &mut Mount, path: &str) -> Result<Option<Vec<u8>>, i64> {
    match read(m, path)? {
        Some(b) => Ok(Some(b)),
        None => read(m, &alloc::format!("{path}.new")),
    }
}

impl Store {
    pub fn load(disk: Option<Mount>) -> Store {
        let mut s = Store { disk, accounts: Vec::new(), calendars: Vec::new() };
        let conf = match s.disk.as_mut().map(|m| read_kept(m, CONF)) {
            Some(Ok(Some(b))) => String::from_utf8_lossy(&b).into_owned(),
            Some(Err(e)) => {
                println!("calendar: cannot read the settings: error {e}");
                String::new()
            }
            _ => String::new(),
        };
        for line in conf.lines() {
            s.line(line);
        }
        for i in 0..s.calendars.len() {
            s.load_events(i);
        }
        s
    }

    fn line(&mut self, line: &str) -> Option<()> {
        let (key, v) = line.split_once('=')?;
        let f: Vec<&str> = v.split('|').collect();
        let own = |i: usize| f.get(i).map(|s| String::from(*s));
        let id = f.first()?.parse().ok().filter(|n| *n > 0)?;
        match key {
            "account" => {
                let kind = [Kind::Microsoft, Kind::CalDav, Kind::Link]
                    .into_iter()
                    .find(|k| Some(&k.code()) == f.get(1))?;
                let (name, address, user) = (own(2)?, own(3)?, own(4)?);
                self.accounts.push(Account { id, kind, name, address, user, error: None });
            }
            "calendar" => self.calendars.push(Cal {
                id,
                account: f.get(1)?.parse().ok()?,
                color: u32::from_str_radix(f.get(2)?, 16).ok()?,
                visible: *f.get(3)? == "show",
                read_only: *f.get(4)? == "read",
                name: own(5)?,
                remote: own(6)?,
                etag: own(7).unwrap_or_default(),
                data: Calendar::default(),
                damaged: false,
            }),
            _ => {}
        }
        Some(())
    }

    fn load_events(&mut self, i: usize) {
        let (Some(m), Some(c)) = (self.disk.as_mut(), self.calendars.get_mut(i)) else { return };
        let bad = match read_kept(m, &path(c.id)) {
            Ok(None) => return,
            Ok(Some(b)) => match ics::parse(&String::from_utf8_lossy(&b), true) {
                Ok(f) => {
                    c.data.events = f.events;
                    f.skipped > 0
                }
                Err(_) => true,
            },
            Err(_) => true,
        };
        if bad {
            println!("calendar: the file of calendar {} is damaged", c.id);
            // A copy of an online calendar is simply fetched again.
            if c.account == 0 {
                c.damaged = true;
            } else {
                c.data.events.clear();
                c.etag.clear();
            }
        }
    }

    pub fn account(&self, id: u32) -> Option<&Account> {
        self.accounts.iter().find(|a| a.id == id)
    }

    pub fn account_mut(&mut self, id: u32) -> Option<&mut Account> {
        self.accounts.iter_mut().find(|a| a.id == id)
    }

    pub fn calendar(&self, id: u32) -> Option<&Cal> {
        self.calendars.iter().find(|c| c.id == id)
    }

    pub fn calendar_mut(&mut self, id: u32) -> Option<&mut Cal> {
        self.calendars.iter_mut().find(|c| c.id == id)
    }

    /// A number no account and no calendar has.
    pub fn next_id(&self) -> u32 {
        let a = self.accounts.iter().map(|a| a.id);
        a.chain(self.calendars.iter().map(|c| c.id)).max().unwrap_or(0) + 1
    }

    /// Saves the list of accounts and calendars.
    pub fn save(&mut self) -> bool {
        let mut o = String::new();
        for a in &self.accounts {
            let _ = writeln!(
                o,
                "account={}|{}|{}|{}|{}",
                a.id,
                a.kind.code(),
                clean(&a.name),
                clean(&a.address),
                clean(&a.user)
            );
        }
        for c in &self.calendars {
            let _ = writeln!(
                o,
                "calendar={}|{}|{:06x}|{}|{}|{}|{}|{}",
                c.id,
                c.account,
                c.color,
                if c.visible { "show" } else { "hide" },
                if c.read_only { "read" } else { "write" },
                clean(&c.name),
                clean(&c.remote),
                clean(&c.etag)
            );
        }
        let Some(m) = self.disk.as_mut() else { return false };
        for d in ["FoddiOS", DIR] {
            if let Ok(f) = m.create(d, true) {
                m.close(f);
            }
        }
        replace(m, CONF, o.as_bytes())
            .inspect_err(|e| println!("calendar: settings not saved: error {e}"))
            .is_ok()
    }

    /// Saves the events of a calendar.
    pub fn save_events(&mut self, id: u32, now: i64) -> bool {
        let Some(m) = self.disk.as_mut() else { return false };
        let Some(c) = self.calendars.iter().find(|c| c.id == id && !c.damaged) else {
            return false;
        };
        let text = ics::write(Some(&c.name), c.data.events.iter(), now, true);
        replace(m, &path(id), text.as_bytes())
            .inspect_err(|e| println!("calendar: calendar {id} not saved: error {e}"))
            .is_ok()
    }

    /// The event Mail left, if any; it is taken away.
    pub fn incoming(&mut self) -> Option<Event> {
        let m = self.disk.as_mut()?;
        let b = read(m, INCOMING).ok()??;
        let _ = m.remove(INCOMING);
        let file = ics::parse(&String::from_utf8_lossy(&b), false).ok()?;
        file.events.into_iter().next()
    }

    /// Takes a calendar and its file away.
    pub fn remove_calendar(&mut self, id: u32) {
        self.calendars.retain(|c| c.id != id);
        if let Some(m) = self.disk.as_mut() {
            let p = path(id);
            let _ = m.remove(&p);
            let _ = m.remove(&alloc::format!("{p}.new"));
        }
    }

    /// Writes the reminders of the next year for the shell.
    pub fn save_reminders(&mut self, now: i64, here: &Zone) {
        let mut all: Vec<(i64, i64, String)> = Vec::new();
        let from = foddi_calendar::zone_from_utc(here, now) - DAY;
        for c in self.calendars.iter().filter(|c| c.visible) {
            for o in c.data.occurrences(from, from + 400 * DAY, here) {
                let e = &c.data.events[o.event];
                let Some(m) = e.alarm else { continue };
                if o.utc > now {
                    let title: String = clean(&e.title).chars().take(60).collect();
                    all.push((o.utc - m as i64 * 60, o.utc, title));
                }
            }
        }
        all.sort();
        let mut o = String::new();
        for (at, start, title) in &all {
            if o.len() + title.len() + 48 > REMINDERS_MAX {
                break;
            }
            let _ = writeln!(o, "{at}\t{start}\t{title}");
        }
        if let Some(m) = self.disk.as_mut()
            && let Err(e) = m.save(REMINDERS, o.as_bytes())
        {
            println!("calendar: reminders not saved: error {e}");
        }
    }
}

/// The calendar files (`.ics`) on a volume, without the system's folders:
/// at most 40, four folders deep.
pub fn find_files(m: &mut Mount) -> Vec<String> {
    let mut found = Vec::new();
    let mut dirs = alloc::vec![(String::new(), 0)];
    let mut seen = 0;
    while let Some((dir, depth)) = dirs.pop() {
        let Ok(d) = m.open(&dir) else { continue };
        let mut i = 0;
        while let Ok(Some(e)) = m.read_dir(&d, i) {
            i += 1;
            seen += 1;
            if seen > 4000 || found.len() >= 40 {
                break;
            }
            let name = e.name();
            if name.starts_with('.') {
                continue;
            }
            let p =
                if dir.is_empty() { String::from(name) } else { alloc::format!("{dir}/{name}") };
            if e.is_dir {
                let system = ["FoddiOS", "Windows", "Program Files", "Program Files (x86)"]
                    .iter()
                    .any(|s| s.eq_ignore_ascii_case(&p));
                if depth < 4 && !system {
                    dirs.push((p, depth + 1));
                }
            } else if name.len() > 4
                && name.get(name.len() - 4..).is_some_and(|x| x.eq_ignore_ascii_case(".ics"))
            {
                found.push(p);
            }
        }
        m.close(d);
    }
    found.sort();
    found
}
