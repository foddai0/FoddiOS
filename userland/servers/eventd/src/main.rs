//! `eventd`: the system journal and its events (ADR-0032).
//!
//! Every program reports by printing lines; the kernel keeps the last
//! 256 KiB of them in its log ring. eventd reads the ring once a second
//! (`log_read`, with the system control capability), and:
//!
//! - appends every line, with the time, to the day's journal
//!   `FoddiOS/journal/YYYY-MM-DD.log` on the disk;
//! - classifies each line (`foddi_events::classify`) and appends the ones
//!   that matter (notice and above) to `FoddiOS/journal/events.log`, the
//!   file Claude reads with its `system_events` tool;
//! - marks each boot in `events.log`, and at start says what the previous
//!   boot recorded, so a crash before a restart is not forgotten.
//!
//! - copies the security events (`foddi_events::security`: refused
//!   connections, wrong passwords, refused requests, refused updates) to
//!   `FoddiOS/security.log`, which Settings shows (SEC6, ADR-0078), and
//!   says the first of each kind in a boot (`eventd: security event: ...`).
//!
//! Day files older than [`KEEP_DAYS`] are removed; `events.log` moves to
//! `events.old.log` when it grows past [`EVENTS_MAX`]. Until the disk can be
//! reached (a live system, or the disk server still starting) lines wait
//! in memory.
//!
//! Capabilities: 0 = system control, 1 = vfs (SEND).

#![no_std]
#![no_main]

use core::fmt::{self, Write};

use foddi_events::{Event, Severity, Stamp, security};
use foddi_locale::time;
use libfoddi::fs::{FileInfo, Mount};
use libfoddi::ipc::Handle;
use libfoddi::syscall::{self, EEXIST, ENOENT};
use libfoddi::{println, system};

libfoddi::entry!(main);

const SYSTEM: Handle = 0;
const VFS: Handle = 1;
const DISK_BUF: u64 = 0x2000_0000;

const DIR: &str = "FoddiOS/journal";
const EVENTS: &str = "FoddiOS/journal/events.log";
const EVENTS_OLD: &str = "FoddiOS/journal/events.old.log";
/// Day files are kept this many days.
const KEEP_DAYS: i64 = 14;
/// `events.log` is rotated beyond this size.
const EVENTS_MAX: u64 = 256 * 1024;
const SECURITY: &str = "FoddiOS/security.log";
const SECURITY_OLD: &str = "FoddiOS/security.old.log";
/// `security.log` is rotated beyond this size.
const SECURITY_MAX: u64 = 128 * 1024;
/// How often the log ring is read, and the disk tried again.
const PERIOD_MS: u64 = 1000;
/// The most of the day file written at a time, and the pause between
/// parts.
const DAY_PART: usize = 16 * 1024;
const PART_MS: u64 = 20;
const RETRY_MS: u64 = 5000;
/// Longest line kept; longer ones are cut.
const LINE_MAX: usize = 512;

/// Text waiting to be written.
struct Pending {
    buf: [u8; 64 * 1024],
    len: usize,
    /// Bytes dropped because the buffer was full.
    dropped: usize,
}

impl Pending {
    const fn new() -> Pending {
        Pending { buf: [0; 64 * 1024], len: 0, dropped: 0 }
    }

    fn bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    /// Removes the first `n` bytes, once they are written.
    fn remove(&mut self, n: usize) {
        self.buf.copy_within(n..self.len, 0);
        self.len -= n;
    }
}

impl Write for Pending {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let room = self.buf.len() - self.len;
        if s.len() > room {
            self.dropped += s.len();
            return Ok(());
        }
        self.buf[self.len..self.len + s.len()].copy_from_slice(s.as_bytes());
        self.len += s.len();
        Ok(())
    }
}

struct State {
    disk: Option<Mount>,
    /// Lines for the day file, and for `events.log`.
    day: Pending,
    events: Pending,
    security: Pending,
    /// Security events seen in this boot, by kind.
    security_seen: [bool; 4],
    /// The day the lines in `day` belong to.
    day_date: (u32, u32, u32),
    /// A line still being read from the ring.
    line: [u8; LINE_MAX],
    line_len: usize,
    /// Events seen in this boot, by severity.
    counts: [u32; 5],
    /// The sources of the errors in `events` not yet on the disk, one a
    /// line: once written, eventd says so (the boot tests wait for it
    /// before they stop the machine and read the journal).
    unsaved: Pending,
    /// The last write failed (said once, until one works again).
    failing: bool,
}

static mut STATE: State = State {
    disk: None,
    day: Pending::new(),
    events: Pending::new(),
    security: Pending::new(),
    security_seen: [false; 4],
    day_date: (0, 0, 0),
    line: [0; LINE_MAX],
    line_len: 0,
    counts: [0; 5],
    unsaved: Pending::new(),
    failing: false,
};

fn now() -> Stamp {
    let t = time::local(syscall::time_zone(), syscall::time_now_ms());
    Stamp {
        year: t.year as u32,
        month: t.month as u32,
        day: t.day as u32,
        hour: t.hour as u32,
        minute: t.minute as u32,
        second: t.second as u32,
    }
}

impl State {
    /// One complete line from the ring.
    fn line(&mut self) {
        let raw = self.line;
        let text = core::str::from_utf8(&raw[..self.line_len]).unwrap_or("(not text)");
        let text = text.trim_end_matches('\r');
        if text.is_empty() {
            return;
        }
        let at = now();
        let date = (at.year, at.month, at.day);
        if date != self.day_date {
            // The lines of the day before go to its own file, all of them
            // (to the new day's file if the disk cannot be written now).
            while self.flush() {}
        }
        self.day_date = date;
        let _ = writeln!(self.day, "{:02}:{:02}:{:02} {text}", at.hour, at.minute, at.second);
        let e = foddi_events::classify(text);
        // eventd's own lines are not events (they would echo for ever).
        if e.source == "eventd" {
            return;
        }
        if let Some(k) = security::kind(&e) {
            let _ = writeln!(self.security, "{at} {} {}: {}", k.name(), e.source, e.text);
            let seen = &mut self.security_seen[k as usize];
            if !*seen {
                *seen = true;
                println!("eventd: security event: {} ({})", k.name(), e.source);
            }
        }
        if e.severity < Severity::Notice {
            return;
        }
        self.counts[e.severity as usize] += 1;
        let _ = foddi_events::write_event(&mut self.events, at, &e);
        if e.severity >= Severity::Error {
            report(&e);
            let _ = writeln!(self.unsaved, "{}", e.source);
        }
    }

    /// Reads what the ring got since `cursor`.
    fn read_ring(&mut self, cursor: &mut u64) {
        let mut chunk = [0u8; 4000];
        loop {
            let Ok((start, n)) = system::log_read(SYSTEM, *cursor, &mut chunk) else { return };
            if start > *cursor {
                let _ = writeln!(self.day, "(eventd: {} log bytes were lost)", start - *cursor);
            }
            for &b in &chunk[..n] {
                if b == b'\n' {
                    self.line();
                    self.line_len = 0;
                } else if self.line_len < LINE_MAX {
                    self.line[self.line_len] = b;
                    self.line_len += 1;
                }
            }
            *cursor = start + n as u64;
            if n < chunk.len() {
                return;
            }
        }
    }

    /// Writes what is waiting: first the events and the security events,
    /// which are few and matter most after a crash, then one part of the
    /// day file, so that a slow disk never keeps the errors waiting behind
    /// a long log. Returns true if more of the day file waits.
    fn flush(&mut self) -> bool {
        let Some(disk) = self.disk.as_mut() else { return false };
        let mut result = Ok(());
        if self.events.len > 0 {
            match append(disk, EVENTS, self.events.bytes()) {
                Ok(()) => {
                    self.events.len = 0;
                    let sources = core::str::from_utf8(self.unsaved.bytes()).unwrap_or("");
                    for source in sources.lines() {
                        println!("eventd: saved the error from {source}");
                    }
                    self.unsaved.len = 0;
                }
                Err(e) => result = Err(e),
            }
        }
        if self.security.len > 0 {
            match append(disk, SECURITY, self.security.bytes()) {
                Ok(()) => self.security.len = 0,
                Err(e) => result = Err(e),
            }
        }
        if self.day.len > 0 {
            let (y, m, d) = self.day_date;
            let mut name = Name::new();
            let _ = write!(name, "{DIR}/{y:04}-{m:02}-{d:02}.log");
            let part = self.day.len.min(DAY_PART);
            match append(disk, name.as_str(), &self.day.bytes()[..part]) {
                Ok(()) => self.day.remove(part),
                Err(e) => result = Err(e),
            }
        }
        // Say it once: this line goes to the journal too.
        if let Err(e) = result
            && !self.failing
        {
            println!("eventd: cannot write the journal: error {e}");
        }
        self.failing = result.is_err();
        !self.failing && self.day.len > 0
    }

    /// The disk was reached: prepare the folder, tidy up old files and
    /// mark the boot.
    fn attached(&mut self) {
        let Some(disk) = self.disk.as_mut() else { return };
        for dir in ["FoddiOS", DIR] {
            match disk.create(dir, true) {
                Ok(f) => disk.close(f),
                Err(EEXIST) => {}
                Err(e) => println!("eventd: cannot create {dir}: error {e}"),
            }
        }
        remove_old_days(disk, now());
        if let Ok(f) = disk.open(EVENTS) {
            let size = f.size;
            let previous = previous_boot(disk, &f);
            disk.close(f);
            match previous {
                Some(c) => println!(
                    "eventd: previous boot recorded {} critical, {} errors, {} warnings",
                    c[4], c[3], c[2]
                ),
                None => println!("eventd: no earlier boot in the journal"),
            }
            if size > EVENTS_MAX {
                let _ = disk.remove(EVENTS_OLD);
                let _ = disk.rename(EVENTS, EVENTS_OLD);
            }
        } else {
            println!("eventd: no earlier boot in the journal");
        }
        if let Ok(f) = disk.open(SECURITY) {
            let size = f.size;
            disk.close(f);
            if size > SECURITY_MAX {
                let _ = disk.remove(SECURITY_OLD);
                let _ = disk.rename(SECURITY, SECURITY_OLD);
            }
        }
        // The boot mark goes before this boot's events.
        let mut mark = Name::new();
        let _ = writeln!(mark, "{} notice eventd: boot", now());
        let _ = append(disk, EVENTS, mark.as_str().as_bytes());
    }
}

/// Says that an error event was recorded (this goes to the log too, and
/// the boot tests look for it).
fn report(e: &Event) {
    let text: &str = if e.text.len() > 160 {
        let mut end = 160;
        while !e.text.is_char_boundary(end) {
            end -= 1;
        }
        &e.text[..end]
    } else {
        e.text
    };
    println!("eventd: recorded {} from {}: {}", e.severity.name(), e.source, text);
}

/// Counts by severity of the events after the last boot mark in
/// `events.log` (the previous boot), or `None` if there is no mark.
fn previous_boot(disk: &mut Mount, f: &FileInfo) -> Option<[u32; 5]> {
    // The tail of the file is enough: a boot rarely writes more.
    let mut buf = [0u8; 32 * 1024];
    let from = f.size.saturating_sub(buf.len() as u64);
    let n = disk.read(f, from, &mut buf).ok()?;
    let text = core::str::from_utf8(&buf[..n]).ok().or_else(|| {
        // Cut in the middle of a character: start after the first line.
        let i = buf[..n].iter().position(|&b| b == b'\n')? + 1;
        core::str::from_utf8(&buf[i..n]).ok()
    })?;
    let mut counts = None;
    for line in text.lines() {
        if foddi_events::is_boot_mark(line) {
            counts = Some([0u32; 5]);
        } else if let (Some(c), Some(s)) = (&mut counts, foddi_events::journal_severity(line)) {
            c[s as usize] += 1;
        }
    }
    counts
}

/// Removes day files older than [`KEEP_DAYS`].
fn remove_old_days(disk: &mut Mount, today: Stamp) {
    let Ok(dir) = disk.open(DIR) else { return };
    let today = foddi_events::day_number(today.year, today.month, today.day);
    let mut old: [Option<Name>; 8] = [const { None }; 8];
    let mut found = 0;
    let mut index = 0;
    while let Ok(Some(entry)) = disk.read_dir(&dir, index) {
        index += 1;
        let Some((y, m, d)) = foddi_events::file_date(entry.name()) else { continue };
        if today - foddi_events::day_number(y, m, d) > KEEP_DAYS && found < old.len() {
            let mut path = Name::new();
            let _ = write!(path, "{DIR}/{}", entry.name());
            old[found] = Some(path);
            found += 1;
        }
    }
    disk.close(dir);
    for path in old.iter().flatten() {
        if disk.remove(path.as_str()).is_ok() {
            println!("eventd: removed the old journal {}", path.as_str());
        }
    }
}

/// Appends `data` to the file at `path`, creating it.
fn append(disk: &mut Mount, path: &str, data: &[u8]) -> Result<(), i64> {
    let mut f = match disk.open(path) {
        Ok(f) => f,
        Err(ENOENT) => disk.create(path, false)?,
        Err(e) => return Err(e),
    };
    let at = f.size;
    let r = disk.write_all(&mut f, at, data);
    disk.close(f);
    r
}

/// A short text built with `write!`.
struct Name {
    b: [u8; 160],
    len: usize,
}

impl Name {
    fn new() -> Name {
        Name { b: [0; 160], len: 0 }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.len]).unwrap_or("")
    }
}

impl Write for Name {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let n = s.len().min(self.b.len() - self.len);
        self.b[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

fn main() -> i32 {
    // SAFETY: the only reference to STATE, taken once (single thread).
    let s = unsafe { &mut *core::ptr::addr_of_mut!(STATE) };
    let mut cursor = 0u64;
    if let Err(e) = system::log_read(SYSTEM, 0, &mut [0u8; 16]) {
        println!("eventd: cannot read the kernel log: error {e}");
        return 1;
    }
    println!("eventd: ready");
    let mut next_try = 0u64;
    loop {
        s.read_ring(&mut cursor);
        let t = syscall::uptime_ms();
        if s.disk.is_none() && t >= next_try {
            next_try = t + RETRY_MS;
            if let Ok(m) = Mount::connect(VFS, "disk", DISK_BUF) {
                s.disk = Some(m);
                s.attached();
                println!("eventd: journal on the disk in {DIR}");
            }
        }
        let more = s.flush();
        if s.day.dropped > 0 && s.day.len == 0 && s.disk.is_some() {
            let dropped = s.day.dropped;
            let _ = writeln!(s.day, "(eventd: {dropped} bytes dropped while waiting)");
            s.day.dropped = 0;
        }
        syscall::sleep_ms(if more { PART_MS } else { PERIOD_MS });
    }
}
