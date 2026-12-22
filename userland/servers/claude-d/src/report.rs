//! The day's report, `FoddiOS/reports/YYYY-MM-DD.txt`, and the parts the
//! system's own questions are made of: what the services report, without
//! anything that names the user or other devices (ADR-0042).

use core::fmt::Write;

use foddi_locale::time;
use libfoddi::fs::Mount;
use libfoddi::syscall::{EEXIST, EIO, ENOENT};

use crate::RESULT;
use crate::tools::{self, Out};

const REPORTS_DIR: &str = foddi_health::report::DIR;

/// Adds the health monitor's report to a question.
pub fn put_health(q: &mut Out, scratch: &mut [u8]) {
    let mut r = Out { buf: scratch, len: 0 };
    if tools::system_health(&mut r).is_err() {
        let _ = write!(r, "(the health report is not available)");
    }
    let _ = writeln!(q, "{}\n", r.as_str());
}

/// Adds the newest warnings and errors of the journal, at most `max`
/// bytes of them, to a question, without the lines `skip` picks.
pub fn put_events(
    disk: &mut Mount,
    q: &mut Out,
    scratch: &mut [u8],
    max: usize,
    skip: impl Fn(&str) -> bool,
) {
    let mut r = Out { buf: scratch, len: 0 };
    if tools::system_events(disk, "warning", "", &mut r).is_err() {
        let _ = write!(r, "(the journal is not available)");
    }
    let all = r.as_str();
    // The newest lines, from a line start.
    let mut from = all.len().saturating_sub(max);
    while from > 0 && !all.is_char_boundary(from) {
        from += 1;
    }
    if from > 0 {
        from = all[from..].find('\n').map_or(all.len(), |i| from + i + 1);
    }
    let _ = writeln!(q, "Recent warnings and errors of the system journal:");
    for line in all[from..].lines().filter(|l| !skip(l)) {
        let _ = writeln!(q, "{line}");
    }
}

/// Whether a line holds an IPv4 address.
pub fn has_ipv4(line: &str) -> bool {
    line.split(|c: char| !c.is_ascii_digit() && c != '.').any(|word| {
        let mut parts = 0;
        let whole = word.trim_matches('.').split('.').all(|p| {
            parts += 1;
            p.parse::<u8>().is_ok()
        });
        whole && parts == 4
    })
}

/// Masks MAC addresses and removes IP addresses, the user's name and personal paths
/// from the first `len` bytes of a question: none of it leaves the
/// computer.
pub fn redact(
    disk: &mut Mount,
    question: &'static mut [u8],
    len: usize,
    scratch: &mut [u8],
) -> Result<&'static str, i64> {
    let user = tools::user_name(disk);
    let text = core::str::from_utf8(&question[..len]).map_err(|_| EIO)?;
    let n = foddi_events::redact::redact_addresses(text, user.as_str(), scratch);
    question[..n].copy_from_slice(&scratch[..n]);
    core::str::from_utf8(&question[..n]).map_err(|_| EIO)
}

/// The path of a day's report.
pub struct ReportPath {
    text: [u8; 48],
    len: usize,
}

impl ReportPath {
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.text[..self.len]).unwrap_or("")
    }
}

fn ensure(disk: &mut Mount, dir: &str) -> Result<(), i64> {
    match disk.create(dir, true) {
        Ok(f) => {
            disk.close(f);
            Ok(())
        }
        Err(EEXIST) => Ok(()),
        Err(e) => Err(e),
    }
}

/// Appends an entry to the report of the day `t`: a heading with the time
/// and the entry's kind, then what `body` writes and an empty line.
pub fn append(
    disk: &mut Mount,
    t: &time::DateTime,
    kind: &str,
    body: impl FnOnce(&mut Out),
) -> Result<ReportPath, i64> {
    ensure(disk, "FoddiOS")?;
    ensure(disk, REPORTS_DIR)?;
    let mut path = ReportPath { text: [0; 48], len: 0 };
    let mut p = Out { buf: &mut path.text, len: 0 };
    let _ = write!(p, "{REPORTS_DIR}/{:04}-{:02}-{:02}.txt", t.year, t.month, t.day);
    path.len = p.len;
    let mut f = match disk.open(path.as_str()) {
        Ok(f) => f,
        Err(ENOENT) => disk.create(path.as_str(), false)?,
        Err(e) => return Err(e),
    };
    // SAFETY: one thread; RESULT is scratch, free between questions.
    let scratch = unsafe { &mut *core::ptr::addr_of_mut!(RESULT) };
    let mut out = Out { buf: scratch, len: 0 };
    let _ = writeln!(out, "== {:02}:{:02}:{:02} {kind}", t.hour, t.minute, t.second);
    body(&mut out);
    let _ = writeln!(out);
    let n = out.len;
    let at = f.size;
    let r = disk.write_all(&mut f, at, &scratch[..n]);
    disk.close(f);
    r.map(|()| path)
}
