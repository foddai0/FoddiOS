//! What the app keeps on the disk: the accounts, and which messages were
//! told on the desktop (`notices`: numbers only, see
//! `foddi_mail::notices`; the shell reads its first line). The accounts are in
//! `FoddiOS/mail/accounts.conf`, one per line, fields separated by `|`:
//!
//! ```text
//! account=1|imap|Anna Rossi|anna@example.com|anna|imap.example.com|smtp.example.com
//! ```
//!
//! No message is written to the disk, except the attachments the user
//! saves. Passwords are not here (see `foddi_online::secrets`).

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use foddi_mail::notices::Notices;
use libfoddi::fs::Mount;
use libfoddi::home::{DOWNLOADS, Home};
use libfoddi::println;
use libfoddi::syscall::ENOENT;

const DIR: &str = "FoddiOS/mail";
const CONF: &str = "FoddiOS/mail/accounts.conf";
const NOTICES: &str = "FoddiOS/mail/notices";
/// Where Calendar looks for an event that Mail hands over.
const CALENDAR: &str = "FoddiOS/calendar";
const INCOMING: &str = "FoddiOS/calendar/incoming.ics";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Microsoft Graph, signed in with a code.
    Microsoft,
    /// IMAP and SMTP, with user name and password.
    Imap,
}

#[derive(Clone, Debug)]
pub struct Account {
    pub id: u32,
    pub kind: Kind,
    /// The sender's name in the messages written here.
    pub name: String,
    pub email: String,
    pub user: String,
    pub imap: String,
    pub smtp: String,
}

impl Account {
    /// What the account's password or token is for: kept with it, so that
    /// nobody who changes the file gets it sent elsewhere.
    pub fn target(&self) -> String {
        let kind = if self.kind == Kind::Microsoft { "microsoft" } else { "imap" };
        let [user, imap, smtp] = [&self.user, &self.imap, &self.smtp].map(|v| clean(v));
        alloc::format!("{kind}|{}|{user}|{imap}|{smtp}", clean(&self.email))
    }
}

pub struct Store {
    pub disk: Option<Mount>,
    pub accounts: Vec<Account>,
    pub notices: Notices,
}

fn clean(s: &str) -> String {
    s.chars().map(|c| if c == '|' || c.is_control() { ' ' } else { c }).collect()
}

/// A whole file of at most `max` bytes.
pub fn read(m: &mut Mount, path: &str, max: u64) -> Result<Vec<u8>, i64> {
    let f = m.open(path)?;
    let size = f.size;
    m.close(f);
    if size > max {
        return Err(libfoddi::syscall::ENOMEM);
    }
    let mut buf = alloc::vec![0u8; size as usize];
    let n = m.read_file(path, &mut buf)?;
    if n < buf.len() { Err(libfoddi::syscall::EIO) } else { Ok(buf) }
}

fn folder(m: &mut Mount, path: &str) {
    if let Ok(f) = m.create(path, true) {
        m.close(f);
    }
}

impl Store {
    pub fn load(disk: Option<Mount>) -> Store {
        let mut s = Store { disk, accounts: Vec::new(), notices: Notices::default() };
        let Some(m) = s.disk.as_mut() else { return s };
        s.notices = crate::notices::read(m, NOTICES);
        let text = match read(m, CONF, 1 << 20) {
            Err(ENOENT) => read(m, &alloc::format!("{CONF}.new"), 1 << 20),
            r => r,
        };
        match text {
            Ok(b) => s.accounts = String::from_utf8_lossy(&b).lines().filter_map(account).collect(),
            Err(ENOENT) => {}
            Err(e) => println!("mail: cannot read the settings: error {e}"),
        }
        s
    }

    pub fn account(&self, id: u32) -> Option<&Account> {
        self.accounts.iter().find(|a| a.id == id)
    }

    pub fn next_id(&self) -> u32 {
        self.accounts.iter().map(|a| a.id).max().unwrap_or(0) + 1
    }

    /// Saves the accounts so that a power cut leaves the old or the new
    /// list.
    pub fn save(&mut self) -> bool {
        let mut o = String::new();
        for a in &self.accounts {
            let kind = if a.kind == Kind::Microsoft { "microsoft" } else { "imap" };
            let _ = write!(o, "account={}|{kind}", a.id);
            for v in [&a.name, &a.email, &a.user, &a.imap, &a.smtp] {
                let _ = write!(o, "|{}", clean(v));
            }
            o.push('\n');
        }
        let Some(m) = self.disk.as_mut() else { return false };
        folder(m, "FoddiOS");
        folder(m, DIR);
        let new = alloc::format!("{CONF}.new");
        let r = m.save(&new, o.as_bytes()).and_then(|()| match m.remove(CONF) {
            Ok(()) | Err(ENOENT) => m.rename(&new, CONF),
            Err(e) => Err(e),
        });
        r.inspect_err(|e| println!("mail: settings not saved: error {e}")).is_ok()
    }

    pub fn save_notices(&mut self) -> bool {
        let text = self.notices.write();
        let Some(m) = self.disk.as_mut() else { return false };
        folder(m, "FoddiOS");
        folder(m, DIR);
        let r = m.save(NOTICES, text.as_bytes());
        r.inspect_err(|e| println!("mail: notifications not saved: error {e}")).is_ok()
    }

    /// Saves an attachment in the user's Downloads under a name not taken yet, and
    /// returns its path.
    pub fn save_attachment(&mut self, name: &str, data: &[u8]) -> Option<String> {
        let m = self.disk.as_mut()?;
        let home = Home::load(m).and_then(|h| h.make(m, DOWNLOADS).map(|()| h));
        let home =
            home.inspect_err(|e| println!("mail: no folder for attachments: error {e}")).ok()?;
        let dir = alloc::format!("{}/{DOWNLOADS}", home.as_str());
        let (stem, end) = match name.rfind('.') {
            Some(i) if i > 0 => name.split_at(i),
            _ => (name, ""),
        };
        for n in 1..1000 {
            let path = if n == 1 {
                alloc::format!("{dir}/{stem}{end}")
            } else {
                alloc::format!("{dir}/{stem} ({n}){end}")
            };
            match m.open(&path) {
                Ok(f) => m.close(f),
                Err(ENOENT) => {
                    let r = m.save(&path, data);
                    let _ = r.inspect_err(|e| println!("mail: attachment not saved: error {e}"));
                    return r.is_ok().then_some(path);
                }
                Err(_) => return None,
            }
        }
        None
    }

    /// Leaves an event for Calendar, which shows it in its form.
    pub fn hand_over(&mut self, ics: &str) -> bool {
        let Some(m) = self.disk.as_mut() else { return false };
        folder(m, "FoddiOS");
        folder(m, CALENDAR);
        m.save(INCOMING, ics.as_bytes()).is_ok()
    }

    /// The user's folder, where picking a file starts; the root of the
    /// disk when it is not there.
    pub fn home(&mut self) -> String {
        let home = self.disk.as_mut().and_then(|m| {
            let home = Home::load(m).ok()?;
            m.open(home.as_str()).map(|f| m.close(f)).ok()?;
            Some(String::from(home.as_str()))
        });
        home.unwrap_or_default()
    }

    /// What is in a folder: folders first, by name, without the system's.
    pub fn list(&mut self, dir: &str) -> Vec<(String, bool)> {
        let mut out = Vec::new();
        let Some(m) = self.disk.as_mut() else { return out };
        let Ok(d) = m.open(dir) else { return out };
        let mut i = 0;
        while let Ok(Some(e)) = m.read_dir(&d, i) {
            i += 1;
            let system = dir.is_empty() && e.name().eq_ignore_ascii_case("FoddiOS");
            if !e.name().starts_with('.') && !system && out.len() < 1000 {
                out.push((String::from(e.name()), e.is_dir));
            }
        }
        m.close(d);
        out.sort_by_key(|(n, dir)| (!dir, n.to_lowercase()));
        out
    }
}

fn account(line: &str) -> Option<Account> {
    let f: Vec<&str> = line.strip_prefix("account=")?.split('|').collect();
    let own = |i: usize| f.get(i).map(|s| String::from(*s));
    Some(Account {
        id: f[0].parse().ok().filter(|n| *n > 0)?,
        kind: match *f.get(1)? {
            "microsoft" => Kind::Microsoft,
            "imap" => Kind::Imap,
            _ => return None,
        },
        name: own(2)?,
        email: own(3)?,
        user: own(4)?,
        imap: own(5)?,
        smtp: own(6)?,
    })
}
