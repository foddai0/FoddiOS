//! The daily report `FoddiOS/reports/YYYY-MM-DD.txt` (A3): what claude-d and
//! optimd append, and how Settings reads it back.
//!
//! An entry starts with `== HH:MM:SS family` and runs to the next one. The
//! entry of a diagnosis holds the incident in English, then a line that
//! ends in `'s diagnosis:` or `'s summary:` and the answer in the user's language.

pub const DIR: &str = "FoddiOS/reports";

/// One entry of a report, borrowed from the file's text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Entry<'a> {
    /// `HH:MM:SS`.
    pub time: &'a str,
    pub family: &'a str,
    /// Who wrote the answer ("Claude"), when there is one.
    pub by: Option<&'a str>,
    /// The answer, or the whole entry when nobody was asked.
    pub text: &'a str,
    /// The facts before the answer (empty without one).
    pub facts: &'a str,
}

/// The time and family of an entry's first line.
fn header(line: &str) -> Option<(&str, &str)> {
    let (time, family) = line.strip_prefix("== ")?.split_once(' ')?;
    let b = time.as_bytes();
    let digits = |r: core::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    (b.len() == 8 && b[2] == b':' && b[5] == b':' && digits(0..2) && digits(3..5) && digits(6..8))
        .then_some((time, family.trim()))
}

/// Who wrote the answer that follows this line.
fn signed(line: &str) -> Option<&str> {
    line.strip_suffix("'s diagnosis:").or_else(|| line.strip_suffix("'s summary:"))
}

fn entry<'a>(time: &'a str, family: &'a str, body: &'a str) -> Entry<'a> {
    let mut at = 0;
    for line in body.split_inclusive('\n') {
        if let Some(by) = signed(line.trim_end()) {
            let (facts, text) = (body[..at].trim(), body[at + line.len()..].trim());
            return Entry { time, family, by: Some(by), text, facts };
        }
        at += line.len();
    }
    Entry { time, family, by: None, text: body.trim(), facts: "" }
}

/// The entries of a report, oldest first. Text before the first header (the
/// file was read from its middle) is left out.
pub fn entries(text: &str) -> impl Iterator<Item = Entry<'_>> {
    let mut rest = text;
    core::iter::from_fn(move || {
        loop {
            if rest.is_empty() {
                return None;
            }
            let end = rest.find('\n').map_or(rest.len(), |i| i + 1);
            let (line, after) = rest.split_at(end);
            rest = after;
            let Some((time, family)) = header(line.trim_end()) else { continue };
            // The body: up to the next header line.
            let mut n = 0;
            for l in rest.split_inclusive('\n') {
                if header(l.trim_end()).is_some() {
                    break;
                }
                n += l.len();
            }
            let (body, next) = rest.split_at(n);
            rest = next;
            return Some(entry(time, family, body));
        }
    })
}

/// The date of a report's file name `YYYY-MM-DD.txt` as the number
/// `YYYYMMDD` (the short-name case of a FAT disk is accepted too).
pub fn date(name: &str) -> Option<u32> {
    let d = name.strip_suffix(".txt").or_else(|| name.strip_suffix(".TXT"))?;
    if d.len() != 10 {
        return None;
    }
    let mut n = 0;
    for (i, c) in d.bytes().enumerate() {
        match (i, c) {
            (4 | 7, b'-') => {}
            (4 | 7, _) => return None,
            (_, b'0'..=b'9') => n = n * 10 + u32::from(c - b'0'),
            _ => return None,
        }
    }
    (n > 0).then_some(n)
}

/// A day with a report, and the days with one before and after it (0 when
/// there is none).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Days {
    pub day: u32,
    pub older: u32,
    pub newer: u32,
}

impl Days {
    /// Looks at one more report while searching the neighbours of `day`.
    pub fn see(&mut self, date: u32) {
        if date < self.day {
            self.older = self.older.max(date);
        } else if date > self.day && (self.newer == 0 || date < self.newer) {
            self.newer = date;
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    #[test]
    fn reads_entries() {
        let text = "cut line\n== 10:02:03 memory-growth\nwarning: x\nseen at 10:02\nClaude's diagnosis:\nÈ una perdita.\n\nSeconda riga.\n\n== 11:00:00 storage\nTrimmed volume 0.\n== not a header\n\n== 12:00:00 storage\nTrimmed volume 1.\nClaude's summary:\nAll well.\n\n";
        let e: Vec<_> = entries(text).collect();
        assert_eq!(e.len(), 3);
        assert_eq!((e[2].by, e[2].text), (Some("Claude"), "All well."));
        assert_eq!(
            (e[0].time, e[0].family, e[0].by),
            ("10:02:03", "memory-growth", Some("Claude"))
        );
        assert_eq!(e[0].text, "È una perdita.\n\nSeconda riga.");
        assert_eq!(e[0].facts, "warning: x\nseen at 10:02");
        assert_eq!((e[1].family, e[1].by), ("storage", None));
        assert_eq!(e[1].text, "Trimmed volume 0.\n== not a header");
        assert_eq!(entries("").count(), 0);
        assert_eq!(entries("no header\n").count(), 0);
    }

    #[test]
    fn file_names() {
        assert_eq!(date("2026-12-21.txt"), Some(20_261_221));
        assert_eq!(date("notes.txt"), None);
        assert_eq!(date("2026-12-21.log"), None);
        assert_eq!(date("2026-12+21.txt"), None);
    }

    #[test]
    fn neighbours() {
        let mut d = Days { day: 20, ..Days::default() };
        for n in [5, 20, 31, 18, 25, 11] {
            d.see(n);
        }
        assert_eq!(d, Days { day: 20, older: 18, newer: 25 });
    }
}
