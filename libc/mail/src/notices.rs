//! Which messages are new, for the notifications on the desktop.
//!
//! The app remembers the newest messages of each inbox in a small file, so
//! that each new one is told once, also after a restart. The file holds
//! whether the user wants notifications, and numbers: never an address, a
//! subject or the id of a message.
//!
//! ```text
//! notices=on
//! seen=1|1767000000|00f3a9…,81c4d2…
//! ```

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use crate::Summary;

/// Messages remembered for each inbox.
const KEEP: usize = 50;

/// The first line of the file when the user wants notifications.
pub const ON: &str = "notices=on";
const OFF: &str = "notices=off";

/// A number for a message: the same for the same message of an account.
pub fn mark(account: u32, id: &str) -> u64 {
    // FNV-1a, 64 bits.
    let bytes = account.to_le_bytes().into_iter().chain(id.bytes());
    let h = bytes.fold(0xcbf2_9ce4_8422_2325, |h: u64, b| {
        (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3)
    });
    // 0 says "no message".
    h.max(1)
}

/// The newest messages of an inbox when it was last looked at.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Seen {
    account: u32,
    /// The date of the newest one.
    until: i64,
    marks: Vec<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Notices {
    /// What the user chose; `None` before the question was answered.
    pub on: Option<bool>,
    seen: Vec<Seen>,
}

impl Notices {
    pub fn parse(text: &str) -> Notices {
        let mut n = Notices::default();
        for line in text.lines() {
            match line {
                ON => n.on = Some(true),
                OFF => n.on = Some(false),
                l => n.seen.extend(l.strip_prefix("seen=").and_then(seen)),
            }
        }
        n
    }

    pub fn write(&self) -> String {
        let mut o = String::new();
        if let Some(on) = self.on {
            o.push_str(if on { ON } else { OFF });
            o.push('\n');
        }
        for s in &self.seen {
            let _ = write!(o, "seen={}|{}|", s.account, s.until);
            for (i, m) in s.marks.iter().enumerate() {
                let _ = write!(o, "{}{m:016x}", if i > 0 { "," } else { "" });
            }
            o.push('\n');
        }
        o
    }

    /// Takes the user's choice. What was seen is forgotten: turned on again,
    /// nothing that came in between is told.
    pub fn choose(&mut self, on: bool) {
        self.on = Some(on);
        self.seen.clear();
    }

    /// The account was removed.
    pub fn forget(&mut self, account: u32) {
        self.seen.retain(|s| s.account != account);
    }

    /// The messages of `page`, the newest of an inbox with the last to
    /// arrive first, that came since the last [`Notices::saw`] and nobody
    /// has read. None the first time: they were there before.
    pub fn unseen<'a>(&self, account: u32, page: &'a [Summary]) -> Vec<&'a Summary> {
        let Some(s) = self.seen.iter().find(|s| s.account == account) else {
            return Vec::new();
        };
        let known = |m: &Summary| s.marks.contains(&mark(account, &m.id));
        // What follows a message seen before is older. When all those are
        // gone, the date tells.
        let any = page.iter().any(known);
        page.iter()
            .take_while(|m| !known(m))
            .filter(|m| !m.seen && (any || m.date > s.until))
            .collect()
    }

    /// Remembers `page`; true when that changed something.
    pub fn saw(&mut self, account: u32, page: &[Summary]) -> bool {
        let old = self.seen.iter().position(|s| s.account == account);
        let before = old.map_or(0, |i| self.seen[i].until);
        // An inbox that was emptied: what was there may not come back as new.
        let until = page.iter().map(|m| m.date).max().unwrap_or(before);
        let marks = page.iter().take(KEEP).map(|m| mark(account, &m.id)).collect();
        let new = Seen { account, until, marks };
        match old {
            Some(i) if self.seen[i] == new => return false,
            Some(i) => self.seen[i] = new,
            None => self.seen.push(new),
        }
        true
    }
}

fn seen(line: &str) -> Option<Seen> {
    let mut f = line.splitn(3, '|');
    let account = f.next()?.parse().ok()?;
    let until = f.next()?.parse().ok()?;
    let marks = f.next()?.split(',').take(KEEP);
    let marks = marks.filter_map(|m| u64::from_str_radix(m, 16).ok()).collect();
    Some(Seen { account, until, marks })
}
