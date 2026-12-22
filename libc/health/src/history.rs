//! The history of what FoddiOS did by itself (ADR-0061): one line per
//! action in `FoddiOS/actions.log`, written by healthd, shown in Settings
//! > System > Health > History.
//!
//! A line is tab-separated: `YYYY-MM-DD HH:MM`, the family (as in the
//! repair rules), `auto` or `asked` (done under an Automatic rule or after
//! the user said yes), the undo (`-` when it cannot be undone), the action
//! (a word such as `end`, which Settings translates), its subject (a
//! program's name) and the details in English (for Claude and the log).
//! Tabs and line breaks in the text become spaces.
//!
//! The file is kept small: once it passes [`MAX`] bytes, healthd rewrites it
//! with only the newest lines (about [`KEEP`] bytes, see [`kept`]), so it
//! holds roughly the last hundred actions and older ones are dropped.

use core::fmt::{self, Write};

pub const PATH: &str = "FoddiOS/actions.log";

/// The size past which the oldest lines are dropped.
pub const MAX: usize = 16 * 1024;

/// About how much of the newest text is kept when the file is cut.
pub const KEEP: usize = 8 * 1024;

/// The part of `tail` (the last bytes of the file) to keep when it is cut:
/// everything after the first line break, so no cut line survives.
pub fn kept(tail: &[u8]) -> &[u8] {
    match tail.iter().position(|&b| b == b'\n') {
        Some(i) => &tail[i + 1..],
        None => &[],
    }
}

/// How an action came about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum How {
    /// Under an Automatic rule.
    Auto,
    /// The user said yes to a proposal.
    Asked,
}

impl How {
    pub fn name(self) -> &'static str {
        match self {
            How::Auto => "auto",
            How::Asked => "asked",
        }
    }
}

/// One line of the history, borrowed from the file's text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Entry<'a> {
    pub when: &'a str,
    pub family: &'a str,
    pub how: How,
    /// `None` when the action cannot be undone.
    pub undo: Option<&'a str>,
    pub action: &'a str,
    pub subject: &'a str,
    pub detail: &'a str,
}

impl<'a> Entry<'a> {
    pub fn parse(line: &'a str) -> Option<Entry<'a>> {
        let mut f = line.split('\t');
        let when = f.next()?;
        let family = f.next()?;
        let how = match f.next()? {
            "auto" => How::Auto,
            "asked" => How::Asked,
            _ => return None,
        };
        let undo = match f.next()? {
            "-" => None,
            u => Some(u),
        };
        let (action, subject, detail) = (f.next()?, f.next()?, f.next()?);
        (when.len() == 16 && !family.is_empty() && !action.is_empty() && f.next().is_none())
            .then_some(Entry { when, family, how, undo, action, subject, detail })
    }
}

/// Writes text with tabs and line breaks turned into spaces.
struct Flat<'w, W: Write>(&'w mut W);

impl<W: Write> Write for Flat<'_, W> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            self.0.write_char(if c == '\t' || c == '\n' || c == '\r' { ' ' } else { c })?;
        }
        Ok(())
    }
}

/// Writes one line (with its line break) into `out`.
#[allow(clippy::too_many_arguments)]
pub fn write_line(
    out: &mut impl Write,
    (year, month, day, hour, minute): (u32, u32, u32, u32, u32),
    family: &str,
    how: How,
    undo: Option<&str>,
    (action, subject): (&str, &str),
    detail: fmt::Arguments,
) -> fmt::Result {
    write!(out, "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}\t")?;
    Flat(out).write_str(family)?;
    write!(out, "\t{}\t", how.name())?;
    match undo {
        Some(u) if !u.is_empty() => Flat(out).write_str(u)?,
        _ => out.write_str("-")?,
    }
    out.write_str("\t")?;
    Flat(out).write_str(action)?;
    out.write_str("\t")?;
    Flat(out).write_str(subject)?;
    out.write_str("\t")?;
    Flat(out).write_fmt(detail)?;
    out.write_str("\n")
}

/// The action word of a line that explains an earlier one (ADR-0061 step
/// 5b): same family and subject as the fix, the explanation as its detail.
pub const EXPLAIN: &str = "explain";

/// The longest explanation kept, in bytes.
pub const EXPLANATION_MAX: usize = 240;

/// The actions in the file's text, newest first (without the explanations).
pub fn newest_first(text: &str) -> impl Iterator<Item = Entry<'_>> {
    text.lines().rev().filter_map(Entry::parse).filter(|e| e.action != EXPLAIN)
}

/// The explanation of the `nth` action of [`newest_first`]: the first
/// explanation of the same family and subject written after it, unless a
/// newer action of the same kind comes in between.
pub fn explanation(text: &str, nth: usize) -> Option<&str> {
    let mut left = nth;
    let mut lines = text.lines().rev().filter_map(Entry::parse);
    let mut action = None;
    let mut newer = 0;
    for e in lines.by_ref() {
        if e.action == EXPLAIN {
            newer += 1;
        } else if left == 0 {
            action = Some(e);
            break;
        } else {
            left -= 1;
            newer += 1;
        }
    }
    let action = action?;
    let same = |e: &Entry| e.family == action.family && e.subject == action.subject;
    // The lines after the action, oldest first.
    let after = text.lines().filter_map(Entry::parse);
    let total = text.lines().filter_map(Entry::parse).count();
    after
        .skip(total - newer)
        .find(|e| same(e) && e.undo.is_none() && !matches!(e.action, "restore" | "allow"))
        .filter(|e| e.action == EXPLAIN)
        .map(|e| e.detail)
}

/// An answer made fit for the history: its first paragraph, without
/// surrounding quotes, cut at a word when longer than [`EXPLANATION_MAX`].
pub fn one_line(answer: &str) -> &str {
    let line = answer.trim().lines().next().unwrap_or("").trim();
    let line = line.strip_prefix('"').and_then(|l| l.strip_suffix('"')).unwrap_or(line);
    if line.len() <= EXPLANATION_MAX {
        return line;
    }
    let mut end = EXPLANATION_MAX;
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    line[..end].rfind(' ').map_or(&line[..end], |i| &line[..i])
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    struct S([u8; 256], usize);
    impl Write for S {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            self.0[self.1..self.1 + s.len()].copy_from_slice(s.as_bytes());
            self.1 += s.len();
            Ok(())
        }
    }

    #[test]
    fn line_round_trips() {
        let mut s = S([0; 256], 0);
        let t = (2026, 12, 18, 1, 2);
        let end = |p| ("end", p);
        write_line(
            &mut s,
            t,
            "memory-growth",
            How::Auto,
            None,
            end("leak"),
            format_args!("pid\t31"),
        )
        .unwrap();
        write_line(
            &mut s,
            t,
            "cpu-hog",
            How::Asked,
            Some("start spin"),
            end("spin"),
            format_args!(""),
        )
        .unwrap();
        let text = core::str::from_utf8(&s.0[..s.1]).unwrap();
        assert_eq!(
            text,
            "2026-12-18 01:02\tmemory-growth\tauto\t-\tend\tleak\tpid 31\n2026-12-18 01:02\tcpu-hog\tasked\tstart spin\tend\tspin\t\n"
        );
        let mut e = newest_first(text);
        let first = e.next().unwrap();
        assert_eq!(
            (first.family, first.how, first.undo),
            ("cpu-hog", How::Asked, Some("start spin"))
        );
        let second = e.next().unwrap();
        assert_eq!((second.subject, second.detail, second.undo), ("leak", "pid 31", None));
        assert!(e.next().is_none());
    }

    #[test]
    fn explanations_belong_to_their_fix() {
        let text = "2026-12-18 01:02\tidle-memory\tauto\t-\tend\tfiles\tpid 3\n\
                    2026-12-18 01:03\tmemory-growth\tauto\t-\tend\tleak\tpid 4\n\
                    2026-12-18 01:03\tidle-memory\tauto\t-\texplain\tfiles\tIt was hidden.\n\
                    2026-12-18 01:09\tidle-memory\tauto\t-\tend\tfiles\tpid 9\n";
        assert_eq!(newest_first(text).count(), 3);
        // The newest fix of "files" has no explanation yet; the first one has.
        assert_eq!(explanation(text, 0), None);
        assert_eq!(explanation(text, 1), None);
        assert_eq!(explanation(text, 2), Some("It was hidden."));
        assert_eq!(explanation(text, 3), None);
        assert_eq!(explanation("", 0), None);
    }

    #[test]
    fn answers_become_one_line() {
        assert_eq!(one_line("  \"A leak.\"\n\nMore."), "A leak.");
        let long = "perché ".repeat(60);
        let cut = one_line(&long);
        assert!(cut.len() <= EXPLANATION_MAX && cut.ends_with("perché"));
    }

    #[test]
    fn bad_lines_are_skipped() {
        assert!(Entry::parse("").is_none());
        assert!(Entry::parse("2026-12-18 01:02\tx\tmaybe\t-\tend\ta\tb").is_none());
        assert!(Entry::parse("2026-12-18\tx\tauto\t-\tend\ta\tb").is_none());
    }

    #[test]
    fn cut_keeps_whole_lines() {
        assert_eq!(kept(b"ld line\nnew 1\nnew 2\n"), b"new 1\nnew 2\n");
        assert_eq!(kept(b"no break"), b"");
    }
}
