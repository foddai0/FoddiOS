//! System events (ADR-0032): how a line of the system log becomes an
//! event with a source and a severity, and the format of the journal that
//! `eventd` keeps on the disk.
//!
//! Every FoddiOS program reports by printing lines of the form
//! `source: text` (the kernel prints `[kernel] ...` or untagged lines).
//! [`classify`] reads such a line and decides how serious it is. The rules
//! are deliberately simple and conservative; programs that want an exact
//! severity start their text with a tag such as `error:` or `warning:`.

#![no_std]

pub mod redact;
pub mod security;

use core::fmt::{self, Write};

/// How serious an event is, from least to most.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Severity {
    Info,
    Notice,
    Warning,
    Error,
    Critical,
}

impl Severity {
    pub const ALL: [Severity; 5] =
        [Severity::Info, Severity::Notice, Severity::Warning, Severity::Error, Severity::Critical];

    /// The name used in the journal and in Claude's tool.
    pub fn name(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Notice => "notice",
            Severity::Warning => "warning",
            Severity::Error => "error",
            Severity::Critical => "critical",
        }
    }

    pub fn from_name(name: &str) -> Option<Severity> {
        Severity::ALL.into_iter().find(|s| s.name() == name)
    }
}

/// A classified log line.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Event<'a> {
    pub severity: Severity,
    /// The program that printed it ("init", "netd", "kernel"...).
    pub source: &'a str,
    /// The rest of the line.
    pub text: &'a str,
}

/// Splits `source: text`. A source is one word of at most 24 characters.
fn split_source(line: &str) -> (&str, &str) {
    if let Some(rest) = line.strip_prefix("[kernel] ") {
        return ("kernel", rest);
    }
    if let Some(rest) = line.strip_prefix("[ warn ] ") {
        return ("kernel", rest);
    }
    if let Some(rest) = line.strip_prefix("[  ok  ] ") {
        return ("kernel", rest);
    }
    if let Some(i) = line.find(": ") {
        let source = &line[..i];
        if !source.is_empty()
            && source.len() <= 24
            && source.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            return (source, &line[i + 2..]);
        }
    }
    ("kernel", line)
}

/// Case-insensitive search for an ASCII word or phrase.
fn has(text: &str, needle: &str) -> bool {
    let (t, n) = (text.as_bytes(), needle.as_bytes());
    n.len() <= t.len() && t.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

/// The exit code at the end of "... with code N", if any.
fn exit_code(text: &str) -> Option<i64> {
    let i = text.rfind("with code ")?;
    let digits = text[i + 10..].split(|c: char| !(c == '-' || c.is_ascii_digit())).next()?;
    digits.parse().ok()
}

/// Reads one log line (without its line break).
pub fn classify(line: &str) -> Event<'_> {
    let line = line.trim_end_matches(['\r', '\n']);
    let (source, text) = split_source(line);
    let severity = severity(line, source, text);
    Event { severity, source, text }
}

fn severity(line: &str, source: &str, text: &str) -> Severity {
    // What the guest of a virtual machine prints on its console is the
    // user's content, whatever it says: it never becomes an error of the
    // system, which a diagnosis could send to an AI service.
    if source
        .strip_prefix("vm")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return Severity::Info;
    }
    // The kernel repeats the end of the log of a start that panicked
    // (ADR-0088): those lines were judged then.
    if source == "kernel" && text.starts_with("before the panic: ") {
        return Severity::Info;
    }
    // The thread dump (kernel/src/diag.rs) names programs, whose names
    // may hold any word: it is a diagnostic, never an event to keep.
    if source == "kernel" && (text.starts_with("dump: ") || text.starts_with("thread dump")) {
        return Severity::Info;
    }
    // What a web page's scripts print, and how their requests went, are
    // the page's own doing (D10): never errors of the system.
    if source == "browser"
        && ["console ", "script request ", "module "].iter().any(|p| text.starts_with(p))
    {
        return Severity::Info;
    }
    // So are the files, pages and names an agent works with: their words
    // say nothing about the system.
    if matches!(source, "claude" | "claude-d" | "terminal")
        && ["tool ", "action ", "asking to confirm", "asking the user to confirm "]
            .iter()
            .any(|p| text.starts_with(p))
    {
        return Severity::Info;
    }
    // Explicit tags win.
    for s in Severity::ALL.into_iter().rev() {
        let tag = s.name();
        if text.len() > tag.len()
            && text.as_bytes()[tag.len()] == b':'
            && text[..tag.len()].eq_ignore_ascii_case(tag)
        {
            return s;
        }
    }
    if has(line, "KERNEL PANIC") || has(text, "failed too often") || has(text, "giving up") {
        return Severity::Critical;
    }
    // What Windows programs print and what the test programs report is
    // their own output, not the system's health.
    if source.ends_with(".exe") || source.ends_with("-check") {
        return if has(text, "FAIL") { Severity::Error } else { Severity::Info };
    }
    // States and echoes that only sound like failures: the boot flags, the
    // counts of the security log, a live system without its own volume.
    if (source == "kernel" && text.starts_with("Command line: "))
        || (source == "settings" && text.starts_with("security log: "))
        || text.starts_with("no FAT32 volume ")
    {
        return Severity::Info;
    }
    // Without a network every name lookup fails; netd tells the cause.
    if has(text, "cannot resolve ") {
        return Severity::Warning;
    }
    if line.starts_with("[ warn ]") {
        return Severity::Warning;
    }
    if source == "kernel" && has(text, ") killed: ") {
        return Severity::Error;
    }
    if source == "init" && has(text, " exited with code ") {
        // A service that should keep running ended: a crash unless it
        // returned 0.
        return if exit_code(text) == Some(0) { Severity::Warning } else { Severity::Error };
    }
    if source == "init" && has(text, "restarted ") {
        return Severity::Warning;
    }
    if has(text, " exited with code ") || has(text, " finished with code ") {
        return if exit_code(text).unwrap_or(0) == 0 { Severity::Info } else { Severity::Notice };
    }
    if has(text, "panic")
        || has(text, "failed")
        || has(text, "cannot ")
        || has(text, "can't ")
        || has(text, "error")
    {
        return Severity::Error;
    }
    if has(text, "refused")
        || has(text, "timed out")
        || has(text, "timeout")
        || has(text, "not responding")
        || has(text, "warning")
    {
        return Severity::Warning;
    }
    Severity::Info
}

/// A local date and time, as the journal writes it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Stamp {
    pub year: u32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

impl fmt::Display for Stamp {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }
}

/// Writes the journal line of an event: `YYYY-MM-DD HH:MM:SS severity
/// source: text`.
pub fn write_event(out: &mut impl Write, at: Stamp, e: &Event) -> fmt::Result {
    writeln!(out, "{at} {} {}: {}", e.severity.name(), e.source, e.text)
}

/// The severity of a line of the event journal, as written by
/// [`write_event`].
pub fn journal_severity(line: &str) -> Option<Severity> {
    Severity::from_name(line.get(20..)?.split(' ').next()?)
}

/// Whether a line of the event journal is the mark `eventd` leaves when
/// FoddiOS starts. The text of other sources (a program's output, a
/// virtual machine's console) may quote it, so the fields are compared,
/// not the line.
pub fn is_boot_mark(line: &str) -> bool {
    line.get(20..).is_some_and(|event| event.starts_with("notice eventd: boot"))
}

/// The day number of a date (days since 1970-01-01), for retention.
pub fn day_number(year: u32, month: u32, day: u32) -> i64 {
    // Howard Hinnant's days_from_civil.
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date in a daily journal file name `YYYY-MM-DD.log`.
pub fn file_date(name: &str) -> Option<(u32, u32, u32)> {
    let name = name.strip_suffix(".log").or_else(|| name.strip_suffix(".LOG"))?;
    let b = name.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let num = |s: &str| s.parse::<u32>().ok();
    let (y, m, d) = (num(&name[..4])?, num(&name[5..7])?, num(&name[8..])?);
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then_some((y, m, d))
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::String;

    fn sev(line: &str) -> Severity {
        classify(line).severity
    }

    #[test]
    fn what_an_agent_works_with_is_not_a_system_event() {
        for line in [
            "claude-d: asking the user to confirm Lettere/failed exam.txt (origin: web 'a.example/error')",
            "claude: asking to confirm Lettere/failed exam.txt",
            "claude: action 2 error diary.txt (done)",
            "claude-d: tool read panic.txt (ok)",
        ] {
            assert_eq!(classify(line).severity, Severity::Info, "{line}");
        }
        assert_eq!(classify("claude-d: cannot reach the disk: error 5").severity, Severity::Error);
    }

    #[test]
    fn what_a_web_page_does_is_not_a_system_event() {
        for line in [
            "browser: console error: Uncaught TypeError: x is undefined",
            "browser: script request GET http://a.example/x failed: insecure request from a secure page",
            "browser: module https://a.example/m.js failed: status 404",
        ] {
            assert_eq!(classify(line).severity, Severity::Info, "{line}");
        }
        assert_eq!(
            classify("browser: cannot reach the network: error 3").severity,
            Severity::Error
        );
    }

    #[test]
    fn sources() {
        let e = classify("netd: DHCP lease 10.0.2.15");
        assert_eq!(
            (e.source, e.text, e.severity),
            ("netd", "DHCP lease 10.0.2.15", Severity::Info)
        );
        let e = classify("[kernel] process 4 (devmgr) exited with code 0");
        assert_eq!(e.source, "kernel");
        assert_eq!(classify("Real-time clock: day 17").source, "kernel");
        assert_eq!(classify("FoddiOS M17: kernel boot complete").source, "kernel");
    }

    #[test]
    fn crashes_and_restarts() {
        assert_eq!(sev("init: ps2 (pid 3) exited with code -1"), Severity::Error);
        assert_eq!(sev("init: shell (pid 14) exited with code 0"), Severity::Warning);
        assert_eq!(sev("init: restarted ps2 (pid 40)"), Severity::Warning);
        assert_eq!(sev("init: ps2 failed too often, giving up"), Severity::Critical);
        assert_eq!(sev("init: started ps2 (pid 3)"), Severity::Info);
        assert_eq!(sev("init: fat (pid 7) finished with code -5"), Severity::Notice);
        assert_eq!(
            sev("[kernel] process 9 (ps2) killed: Page fault at address 0x0, rip 0x401000"),
            Severity::Error
        );
        assert_eq!(
            sev("[kernel] process 19 (winrun) exited with code -1073741511"),
            Severity::Notice
        );
        assert_eq!(sev("*** KERNEL PANIC ***"), Severity::Critical);
        assert_eq!(sev("[  ok  ] Command line: \"panictest\""), Severity::Info);
        assert_eq!(sev("settings: security log: 1 refused, 0 sign-in"), Severity::Info);
        assert_eq!(sev("fat-system: no FAT32 volume on the disk: error -2"), Severity::Info);
        assert_eq!(sev("timed: cannot resolve pool.example: error -110"), Severity::Warning);
        assert_eq!(
            sev("[kernel] critical: the last session ended in a kernel panic: x at y:1"),
            Severity::Critical
        );
        assert_eq!(sev("[kernel] before the panic: netd: error: x"), Severity::Info);
        assert_eq!(sev("[kernel] dump: t9 error-tool.exe (pid 4): blocked"), Severity::Info);
        assert_eq!(sev("[kernel] thread dump: 40 threads"), Severity::Info);
    }

    #[test]
    fn keywords_and_tags() {
        assert_eq!(sev("devmgr: cannot set up MSI-X for virtio-net"), Severity::Error);
        assert_eq!(sev("updated: manifest refused: Signature"), Severity::Warning);
        assert_eq!(sev("[ warn ] Virtualization: AMD-V found but unusable"), Severity::Warning);
        assert_eq!(sev("storaged: warning: disk 2 needs attention"), Severity::Warning);
        assert_eq!(sev("healthd: critical: disk full"), Severity::Critical);
        assert_eq!(sev("hello.exe: Missing DLL reported: error 126"), Severity::Info);
        assert_eq!(sev("vm32: login error for mario"), Severity::Info);
        assert_eq!(sev("vm32: error: disk full"), Severity::Info);
        assert_eq!(sev("vmmd: cannot start machine 1: error -5"), Severity::Error);
        assert_eq!(sev("fs-check: no USB disk (error -19)"), Severity::Info);
        assert_eq!(sev("net-check: FAIL ping"), Severity::Error);
    }

    #[test]
    fn journal_lines() {
        let at = Stamp { year: 2026, month: 12, day: 17, hour: 1, minute: 2, second: 3 };
        let mut s = String::new();
        write_event(&mut s, at, &classify("init: ps2 (pid 3) exited with code -1")).unwrap();
        assert_eq!(s, "2026-12-17 01:02:03 error init: ps2 (pid 3) exited with code -1\n");
        assert_eq!(journal_severity(&s), Some(Severity::Error));
        assert_eq!(journal_severity("short"), None);
        assert!(is_boot_mark("2026-12-21 10:00:00 notice eventd: boot 5 of FoddiOS"));
        assert!(!is_boot_mark("2026-12-21 10:00:00 info vm32: notice eventd: boot"));
        assert!(!is_boot_mark("2026-12-21 10:00:00 info vm32: 2026 notice eventd: boot"));
        assert!(!is_boot_mark("short"));
    }

    #[test]
    fn dates() {
        assert_eq!(day_number(1970, 1, 1), 0);
        assert_eq!(day_number(2000, 3, 1), 11_017);
        assert_eq!(day_number(2026, 12, 17) - day_number(2026, 12, 3), 14);
        assert_eq!(day_number(2027, 1, 1) - day_number(2026, 12, 31), 1);
        assert_eq!(file_date("2026-12-17.log"), Some((2026, 12, 17)));
        assert_eq!(file_date("events.log"), None);
        assert_eq!(file_date("2026-13-01.log"), None);
    }
}
