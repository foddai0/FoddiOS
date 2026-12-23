//! `healthd`: the health monitor (A2, ADR-0033).
//!
//! Every [`PERIOD_MS`] it samples the system: processor use, free memory,
//! the disk's free space and every process's memory and processor time.
//! `foddi_health::Monitor` turns the samples into incidents (memory that
//! only grows, a program that keeps the processor busy, memory or disk
//! space running out). Each incident is printed as a tagged line
//! (`healthd: warning: incident ...`), so `eventd` keeps it in the
//! journal like every other event.
//!
//! Claude (`system_health` tool, through `claude-d`) and Settings ask it
//! for a report or the numbers of the moment (`libfoddi::health`).
//!
//! When the user's rules say `diagnose=on` (ADR-0034), each incident that
//! starts is kept for Claude: healthd signals claude-d, which takes it
//! with `HEALTH_NEXT_DIAGNOSIS` and writes Claude's explanation into the
//! day's report. healthd never calls claude-d, so the two cannot wait on
//! each other.
//!
//! The shell tells it which desktop programs have a window on the screen
//! (`HEALTH_APP_WINDOW`), so a program kept out of sight while it holds a
//! lot of memory becomes an `idle-memory` incident (ADR-0061).
//!
//! Capabilities: 0 = system control, 1 = vfs (SEND), 2 = its endpoint
//! (RECV). Start argument 0 = 1 selects the short test limits.

#![no_std]
#![no_main]

use core::fmt::{self, Write};

use foddi_health::history::{self, How as History};
use foddi_health::signs::Signs;
use foddi_health::{
    FAMILIES, Incident, Kind, Limits, Mode, Monitor, Proc, Repair, Rules, Sample, protected,
};
use foddi_locale::time;
use libfoddi::fs::Mount;
use libfoddi::health::*;
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::syscall::{self, EINVAL, ENOENT, EPERM};
use libfoddi::{println, system};

libfoddi::entry!(main);

const SYSTEM: Handle = 0;
const VFS: Handle = 1;
const ENDPOINT: Handle = 2;
const DISK_BUF: u64 = 0x2000_0000;
/// Report buffers of the clients, one page range each.
const CLIENT_BUF: u64 = 0x3000_0000;
const MAX_CLIENTS: usize = 4;

const PERIOD_MS: u64 = 2000;
/// The user's repair rules (A3), written by Settings.
const RULES_PATH: &str = "FoddiOS/repair-rules";
/// How often they are read again.
const RULES_MS: u64 = 30_000;
const TIMER: u64 = 1;
/// Incidents remembered for the report.
const RECENT: usize = 8;
const MIB: u64 = 1 << 20;
/// Repairs waiting for the user at once.
const MAX_PROPOSALS: usize = 4;
/// Incidents waiting for Claude's diagnosis at once.
const MAX_DIAGNOSES: usize = 4;
/// The families whose fixes securityd logs through `HEALTH_LOG`.
const SECURITY_FAMILIES: [&str; 3] = ["suspicious-file", "malicious-file", "exposed-service"];
/// Desktop programs followed for idle memory.
const MAX_APPS: usize = 16;

/// A desktop program, as the shell reports it.
#[derive(Clone, Copy)]
struct App {
    pid: u64,
    /// Since when (uptime) no window of it is shown; `None` while one is.
    hidden_since: Option<u64>,
}

/// An incident kept for Claude: its description, what was done about it.
#[derive(Clone, Copy)]
struct Diagnosis {
    text: [u8; 400],
    len: usize,
    family: u64,
}

/// An automatic fix that waits for its one-sentence explanation (ADR-0061).
#[derive(Clone, Copy)]
struct Unexplained {
    fix: Fix,
    /// The history line's subject, in full.
    subject: [u8; 160],
    len: usize,
    /// claude-d has it.
    asked: bool,
}

struct Recent {
    line: [u8; 160],
    len: usize,
    /// Local time it was seen.
    at: (u32, u32, u32),
}

struct State {
    monitor: Monitor,
    signs: Signs,
    /// How far the system log was read, and a line still being read.
    log_at: u64,
    log_line: [u8; 200],
    log_len: usize,
    procs: [system::Process; 256],
    count: usize,
    last_info: Option<system::Info>,
    status: Status,
    disk: Option<Mount>,
    next_disk_try: u64,
    rules: Rules,
    next_rules: u64,
    recent: [Option<Recent>; RECENT],
    next_recent: usize,
    clients: [Option<(u64, &'static mut [u8])>; MAX_CLIENTS],
    proposals: [Option<Proposal>; MAX_PROPOSALS],
    next_id: u64,
    /// The desktop's notification and bits, signalled when proposals change.
    watcher: Option<(Handle, u64)>,
    diagnoses: [Option<Diagnosis>; MAX_DIAGNOSES],
    /// claude-d's notification and bits, signalled when one waits.
    diagnosis_watcher: Option<(Handle, u64)>,
    apps: [Option<App>; MAX_APPS],
    /// The newest automatic fix, for the desktop's notice (ADR-0061 step 2).
    last_fix: Option<Fix>,
    /// The newest fixes without an explanation, oldest first.
    unexplained: [Option<Unexplained>; MAX_DIAGNOSES],
}

static mut STATE: State = State {
    monitor: Monitor::new(Limits::DEFAULT),
    signs: Signs::new(),
    log_at: 0,
    log_line: [0; 200],
    log_len: 0,
    procs: [system::Process::EMPTY; 256],
    count: 0,
    last_info: None,
    status: Status {
        cpu_permille: 0,
        free_ram: 0,
        total_ram: 0,
        disk_free: 0,
        disk_total: 0,
        incidents: 0,
    },
    disk: None,
    next_disk_try: 0,
    rules: Rules::DEFAULT,
    next_rules: 0,
    recent: [const { None }; RECENT],
    next_recent: 0,
    clients: [const { None }; MAX_CLIENTS],
    proposals: [None; MAX_PROPOSALS],
    next_id: 1,
    watcher: None,
    diagnoses: [None; MAX_DIAGNOSES],
    diagnosis_watcher: None,
    apps: [None; MAX_APPS],
    last_fix: None,
    unexplained: [None; MAX_DIAGNOSES],
};

// A known malicious file comes right after the families with rules.
const _: () = assert!(FAMILIES.len() as u64 == FAMILY_MALICIOUS);

/// The rules as one line, for the log: ` memory-growth=ask ... diagnose=off`.
fn rules_line(rules: &Rules, out: &mut Out) {
    for (f, m) in FAMILIES.iter().zip(rules.modes) {
        let _ = write!(out, " {f}={}", m.name());
    }
    let on = |s| if s { "on" } else { "off" };
    let _ = write!(out, " diagnose={}", on(rules.diagnose));
    let _ = write!(out, " explain-fixes={}", on(rules.explain));
}

fn mode_code(m: Mode) -> u64 {
    match m {
        Mode::Off => 0,
        Mode::Ask => 1,
        Mode::Auto => 2,
    }
}

/// Text written into a fixed buffer, cut when full.
struct Out<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl Write for Out<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let mut n = s.len().min(self.buf.len() - self.len);
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

impl State {
    fn sample(&mut self) {
        let info = system::info();
        if let Some(before) = self.last_info {
            let interval = info.uptime_us.saturating_sub(before.uptime_us);
            let idle = info.idle_us.saturating_sub(before.idle_us);
            self.status.cpu_permille =
                (interval.saturating_sub(idle) * 1000).checked_div(interval).unwrap_or(0).min(1000);
        }
        self.last_info = Some(info);
        self.status.free_ram = info.free_ram;
        self.status.total_ram = info.total_ram;

        let now = syscall::uptime_ms();
        if self.disk.is_none() && now >= self.next_disk_try {
            self.next_disk_try = now + 10_000;
            self.disk = Mount::connect(VFS, "disk", DISK_BUF).ok();
        }
        if self.disk.is_some() && now >= self.next_rules {
            self.next_rules = now + RULES_MS;
            self.load_rules();
        }
        let disk = self.disk.as_mut().and_then(|d| d.statfs().ok());
        let took = syscall::uptime_ms().saturating_sub(now);
        if took >= 2000 {
            // Callers (the shell among them) wait for healthd meanwhile.
            println!("healthd: the disk took {took} ms to answer");
        }
        if let Some((total, free)) = disk {
            self.status.disk_total = total;
            self.status.disk_free = free;
        }

        self.count = system::processes(SYSTEM, &mut self.procs).unwrap_or(0);
        let mut procs = [Proc::new(0, "", 0, 0); foddi_health::MAX_PROCS];
        let n = self.count.min(procs.len());
        for (p, s) in procs.iter_mut().zip(&self.procs[..n]) {
            *p = Proc::new(s.pid, s.name(), s.memory, s.cpu_us);
            if let Some(a) = self.apps.iter().flatten().find(|a| a.pid == s.pid) {
                p.hidden_ms = Some(a.hidden_since.map_or(0, |t| now.saturating_sub(t)));
            }
        }
        // Programs that ended are no longer followed.
        for slot in self.apps.iter_mut() {
            if slot.is_some_and(|a| !self.procs[..self.count].iter().any(|q| q.pid == a.pid)) {
                *slot = None;
            }
        }
        let sample = Sample {
            t_ms: now,
            total_ram: info.total_ram,
            free_ram: info.free_ram,
            disk,
            procs: &procs[..n],
        };
        let mut found = [None; 8];
        let mut k = 0;
        self.monitor.update(&sample, |i| {
            if k < found.len() {
                found[k] = Some(i);
                k += 1;
            }
        });
        for i in found.iter().flatten() {
            self.incident(i);
        }
        self.read_log(now);
        self.forget_ended();
        self.status.incidents = self.monitor.active().count() as u64
            + u64::from(self.monitor.low_memory())
            + u64::from(self.monitor.low_disk())
            + self.signs.failing().count() as u64
            + u64::from(self.signs.network_down());
    }

    /// Looks for incidents in what the log got since the last sample.
    fn read_log(&mut self, now: u64) {
        let mut found = [None; 8];
        let mut k = 0;
        let mut report = |i| {
            if k < found.len() {
                found[k] = Some(i);
                k += 1;
            }
        };
        let mut chunk = [0u8; 4000];
        while let Ok((start, n)) = system::log_read(SYSTEM, self.log_at, &mut chunk) {
            if start != self.log_at {
                // Lines were lost: the piece kept belongs to one of them.
                self.log_len = 0;
            }
            for &b in &chunk[..n] {
                if b == b'\n' {
                    let line = core::str::from_utf8(&self.log_line[..self.log_len]).unwrap_or("");
                    self.signs.line(now, line, &mut report);
                    self.log_len = 0;
                } else if self.log_len < self.log_line.len() {
                    self.log_line[self.log_len] = b;
                    self.log_len += 1;
                }
            }
            self.log_at = start + n as u64;
            if n < chunk.len() {
                break;
            }
        }
        self.signs.tick(now, &mut report);
        for i in found.iter().flatten() {
            self.incident(i);
        }
    }

    /// Reads the repair rules from the disk (the defaults when missing).
    fn load_rules(&mut self) {
        let Some(disk) = self.disk.as_mut() else { return };
        let mut buf = [0u8; 512];
        let rules = match disk.open(RULES_PATH) {
            Ok(f) => {
                let n = disk.read(&f, 0, &mut buf).unwrap_or(0);
                disk.close(f);
                Rules::parse(core::str::from_utf8(&buf[..n]).unwrap_or(""))
            }
            Err(_) => Rules::DEFAULT,
        };
        if rules != self.rules {
            self.rules = rules;
            let mut text = [0u8; 200];
            let mut out = Out { buf: &mut text, len: 0 };
            rules_line(&rules, &mut out);
            let n = out.len;
            println!("healthd: repair rules:{}", core::str::from_utf8(&text[..n]).unwrap_or(""));
        }
    }

    /// Applies the user's rules to an incident that started; says what
    /// was done in `action` (for Claude's diagnosis).
    fn repair(&mut self, i: &Incident, action: &mut Out) {
        let Some((repair, now)) = foddi_health::decide(&self.rules, i) else {
            let _ = match self.rules.mode(i.family()) {
                Mode::Off => write!(action, "none: the user turned repairs off for this kind"),
                _ => write!(action, "none: FoddiOS has no automatic repair for this kind"),
            };
            return;
        };
        let mode = self.rules.mode(i.family()).name();
        match repair {
            Repair::End { pid } if now => match system::kill(SYSTEM, pid) {
                Ok(()) => {
                    println!(
                        "healthd: repair: ended {} (pid {pid}) after the {} incident (rule {}={mode})",
                        i.name(),
                        i.family(),
                        i.family()
                    );
                    let _ = write!(action, "the program was ended automatically (user's rule)");
                    self.log_action(
                        i.family(),
                        History::Auto,
                        ("end", i.name()),
                        format_args!("pid {pid}: {i}"),
                    );
                }
                Err(e) => {
                    println!("healthd: error: cannot end {} (pid {pid}): error {e}", i.name());
                    let _ = write!(action, "ending the program failed with error {e}");
                }
            },
            Repair::End { pid } => {
                let _ = if protected(i.name()) && mode == "auto" {
                    write!(action, "a system service: ending it was proposed to the user, not done")
                } else {
                    write!(action, "ending the program was proposed to the user")
                };
                println!(
                    "healthd: notice: proposal: end {} (pid {pid}) after the {} incident (rule {}={mode})",
                    i.name(),
                    i.family(),
                    i.family()
                );
                let family = FAMILIES.iter().position(|f| *f == i.family()).unwrap_or(0) as u64;
                if let Some(slot) = self.proposals.iter_mut().find(|p| p.is_none()) {
                    *slot = Some(Proposal::new(self.next_id, pid, family, i.name()));
                    self.next_id += 1;
                    self.signal();
                }
            }
        }
    }

    /// Tells the desktop that the proposals changed.
    fn signal(&self) {
        if let Some((n, bits)) = self.watcher {
            let _ = ipc::notify_signal(n, bits);
        }
    }

    /// Drops the proposals about processes that are gone.
    fn forget_ended(&mut self) {
        let mut changed = false;
        for slot in self.proposals.iter_mut() {
            if let Some(p) = slot
                && !self.procs[..self.count].iter().any(|q| q.pid == p.pid)
            {
                *slot = None;
                changed = true;
            }
        }
        if changed {
            self.signal();
        }
    }

    /// Saves the rules where Settings and the next start find them.
    /// Adds a line to the history of what FoddiOS did (ADR-0061).
    fn log_action(
        &mut self,
        family: &str,
        how: History,
        action: (&str, &str),
        detail: fmt::Arguments,
    ) {
        let t = time::local(syscall::time_zone(), syscall::time_now_ms());
        let mut line = [0u8; 512];
        let mut out = Out { buf: &mut line, len: 0 };
        let when = (t.year as u32, t.month, t.day, t.hour, t.minute);
        let _ = history::write_line(&mut out, when, family, how, None, action, detail);
        let n = out.len;
        self.append_history(&line[..n], family);
    }

    /// Appends one history line, keeping the file small.
    fn append_history(&mut self, line: &[u8], family: &str) {
        let n = line.len();
        let Some(disk) = self.disk.as_mut() else { return };
        let saved = (|| {
            let mut f = match disk.open(history::PATH) {
                Ok(f) => f,
                Err(ENOENT) => disk.create(history::PATH, false)?,
                Err(e) => return Err(e),
            };
            let mut at = f.size;
            if at as usize + n > history::MAX {
                // Keep only the newest lines (ADR-0061: the history is small).
                let mut tail = [0u8; history::KEEP];
                let from = at.saturating_sub(history::KEEP as u64);
                let got = disk.read(&f, from, &mut tail)?;
                let keep = history::kept(&tail[..got]);
                disk.truncate(&mut f, 0)?;
                disk.write_all(&mut f, 0, keep)?;
                at = keep.len() as u64;
            }
            let r = disk.write_all(&mut f, at, line);
            disk.close(f);
            r
        })();
        match saved {
            Ok(()) => println!("healthd: history: {family} action saved in {}", history::PATH),
            Err(e) => println!("healthd: history: cannot save: error {e}"),
        }
        self.note_fix(line);
    }

    /// Keeps an automatic fix for the desktop's notice and tells the shell.
    /// What the user did (said yes on the card, undid a fix) is no news to
    /// them, so it is not told.
    fn note_fix(&mut self, line: &[u8]) {
        let Some(e) = core::str::from_utf8(line)
            .ok()
            .and_then(|t| t.strip_suffix('\n'))
            .and_then(history::Entry::parse)
        else {
            return;
        };
        if e.how != History::Auto || matches!(e.action, "restore" | "allow" | history::EXPLAIN) {
            return;
        }
        let family = match FAMILIES.iter().position(|&f| f == e.family) {
            Some(i) => i as u64,
            None if e.family == "malicious-file" => FAMILY_MALICIOUS,
            None => return,
        };
        let action = match e.action {
            "end" => FIX_END,
            "quarantine" => FIX_QUARANTINE,
            "close" => FIX_CLOSE,
            _ => FIX_OTHER,
        };
        // A file is named without its folder, so the name fits the notice.
        let name = e.subject.rsplit('/').next().unwrap_or(e.subject);
        let seq = self.last_fix.map_or(1, |f| f.seq + 1);
        self.last_fix = Some(Fix::new(seq, family, action, name));
        // A file's name stays out of the log, which Claude may read.
        let shown = if action == FIX_QUARANTINE { "a file" } else { name };
        println!("healthd: notice: fix {seq}: {} {shown}", e.action);
        self.signal();
        if self.rules.explains() {
            self.want_explanation(Fix::new(seq, family, action, name), e.subject);
        }
    }

    /// Queues a fix for claude-d; the oldest one makes room.
    fn want_explanation(&mut self, fix: Fix, subject: &str) {
        if self.unexplained.iter().all(|u| u.is_some()) {
            self.unexplained[0] = None;
        }
        // Keep the queue in order, free places last.
        let mut n = 0;
        for i in 0..self.unexplained.len() {
            if let Some(u) = self.unexplained[i].take() {
                self.unexplained[n] = Some(u);
                n += 1;
            }
        }
        let mut u = Unexplained { fix, subject: [0; 160], len: 0, asked: false };
        let mut out = Out { buf: &mut u.subject, len: 0 };
        let _ = out.write_str(subject);
        u.len = out.len;
        self.unexplained[n] = Some(u);
        if let Some((n, bits)) = self.diagnosis_watcher {
            let _ = ipc::notify_signal(n, bits);
        }
    }

    /// Adds the explanation of fix `seq` to the history.
    fn explained(&mut self, seq: u64, text: &str) -> Result<(), i64> {
        let slot = self
            .unexplained
            .iter()
            .position(|u| u.is_some_and(|u| u.fix.seq == seq && u.asked))
            .ok_or(ENOENT)?;
        let u = self.unexplained[slot].take().ok_or(ENOENT)?;
        let text = history::one_line(text);
        if text.is_empty() {
            return Err(EINVAL);
        }
        let family = FAMILIES.get(u.fix.family as usize).copied().unwrap_or("malicious-file");
        let subject = core::str::from_utf8(&u.subject[..u.len]).unwrap_or("?");
        let action = (history::EXPLAIN, subject);
        self.log_action(family, History::Auto, action, format_args!("{text}"));
        println!("healthd: history: fix {seq} explained");
        Ok(())
    }

    fn save_rules(&mut self) -> Result<(), i64> {
        let mut text = [0u8; 256];
        let mut out = Out { buf: &mut text, len: 0 };
        let _ = self.rules.write(&mut out);
        let n = out.len;
        let disk = self.disk.as_mut().ok_or(EINVAL)?;
        disk.save(RULES_PATH, &text[..n])
    }

    fn incident(&mut self, i: &Incident) {
        println!("healthd: {i}");
        let mut action = [0u8; 120];
        let mut a = Out { buf: &mut action, len: 0 };
        if i.started {
            self.repair(i, &mut a);
        }
        let t = time::local(syscall::time_zone(), syscall::time_now_ms());
        // Without a network nobody can be asked: that incident is explained
        // once it is over.
        let ask = i.started != matches!(i.kind, Kind::NetworkDown { .. });
        if !i.started && ask {
            let _ = write!(a, "none was needed");
        }
        let action_len = a.len;
        if ask && self.rules.diagnose {
            let mut d = Diagnosis { text: [0; 400], len: 0, family: 0 };
            d.family =
                foddi_health::INCIDENTS.iter().position(|f| *f == i.family()).unwrap_or(0) as u64;
            let mut out = Out { buf: &mut d.text, len: 0 };
            let _ = write!(
                out,
                "{i}\nseen at {:02}:{:02}:{:02} local time\naction taken: {}",
                t.hour,
                t.minute,
                t.second,
                core::str::from_utf8(&action[..action_len]).unwrap_or("")
            );
            d.len = out.len;
            match self.diagnoses.iter_mut().find(|d| d.is_none()) {
                Some(slot) => {
                    *slot = Some(d);
                    println!("healthd: the {} incident waits for a diagnosis", i.family());
                    if let Some((n, bits)) = self.diagnosis_watcher {
                        let _ = ipc::notify_signal(n, bits);
                    }
                }
                None => println!("healthd: too many incidents wait for a diagnosis, one left out"),
            }
        }
        let mut r = Recent { line: [0; 160], len: 0, at: (t.hour, t.minute, t.second) };
        let mut out = Out { buf: &mut r.line, len: 0 };
        let _ = write!(out, "{i}");
        r.len = out.len;
        self.recent[self.next_recent % RECENT] = Some(r);
        self.next_recent += 1;
    }

    /// The report for Claude: the numbers, the busiest and largest
    /// programs, and the incidents.
    fn report(&self, out: &mut Out) {
        let s = &self.status;
        let up = self.last_info.map_or(0, |i| i.uptime_us / 1_000_000);
        let _ = writeln!(out, "FoddiOS health report");
        let _ = writeln!(out, "uptime: {} h {} min", up / 3600, up / 60 % 60);
        let _ = writeln!(
            out,
            "processor: {}% busy over the last {} s",
            s.cpu_permille / 10,
            PERIOD_MS / 1000
        );
        let _ = writeln!(out, "memory: {} of {} MiB free", s.free_ram / MIB, s.total_ram / MIB);
        if s.disk_total > 0 {
            let _ = writeln!(out, "disk: {} of {} MiB free", s.disk_free / MIB, s.disk_total / MIB);
        } else {
            let _ = writeln!(out, "disk: not available");
        }
        let _ = writeln!(out, "processes: {}", self.count);
        let mut order = [0usize; 256];
        let n = self.count.min(order.len());
        for (i, o) in order.iter_mut().enumerate().take(n) {
            *o = i;
        }
        order[..n].sort_unstable_by(|&a, &b| self.procs[b].memory.cmp(&self.procs[a].memory));
        let _ = write!(out, "largest programs:");
        for &i in order[..n.min(6)].iter() {
            let p = &self.procs[i];
            let _ = write!(out, " {} (pid {}) {} KiB;", p.name(), p.pid, p.memory / 1024);
        }
        let _ = writeln!(out);
        let mut active = 0;
        for (pid, name, growing, hogging) in self.monitor.active() {
            let what = match (growing, hogging) {
                (true, true) => "memory keeps growing and it keeps the processor busy",
                (true, false) => "memory keeps growing",
                _ => "keeps the processor busy",
            };
            let _ = writeln!(out, "incident now: {name} (pid {pid}): {what}");
            active += 1;
        }
        if self.monitor.low_memory() {
            let _ = writeln!(out, "incident now: memory is running out");
            active += 1;
        }
        if self.monitor.low_disk() {
            let _ = writeln!(out, "incident now: the disk is almost full");
            active += 1;
        }
        for (name, gave_up) in self.signs.failing() {
            let what = if gave_up { "failed too often, not running" } else { "keeps restarting" };
            let _ = writeln!(out, "incident now: service {name}: {what}");
            active += 1;
        }
        if self.signs.network_down() {
            let _ = writeln!(out, "incident now: the network is not available");
            active += 1;
        }
        if active == 0 {
            let _ = writeln!(out, "no incident now");
        }
        let total = self.next_recent.min(RECENT);
        for k in 0..total {
            let idx = (self.next_recent - total + k) % RECENT;
            if let Some(r) = &self.recent[idx] {
                let text = core::str::from_utf8(&r.line[..r.len]).unwrap_or("");
                let _ =
                    writeln!(out, "earlier at {:02}:{:02}:{:02}: {text}", r.at.0, r.at.1, r.at.2);
            }
        }
    }

    fn handle(&mut self, badge: u64, msg: &Message) -> Result<Message, i64> {
        let mut reply = Message::new(0);
        match msg.label {
            HEALTH_ATTACH if msg.cap != NO_CAP => {
                let slot = self
                    .clients
                    .iter()
                    .position(|c| c.as_ref().is_some_and(|c| c.0 == badge))
                    .or_else(|| self.clients.iter().position(|c| c.is_none()))
                    .ok_or(EINVAL)?;
                if self.clients[slot].is_some() {
                    // A restarted client attaches again: drop the old buffer.
                    let _ = ipc::mem_unmap(CLIENT_BUF + (slot as u64) * 0x10_0000);
                    self.clients[slot] = None;
                }
                let addr = CLIENT_BUF + (slot as u64) * 0x10_0000;
                let size = ipc::mem_map(msg.cap as Handle, addr)? as usize;
                if size < REPORT_SIZE {
                    let _ = ipc::mem_unmap(addr);
                    return Err(EINVAL);
                }
                // SAFETY: just mapped there, writable, REPORT_SIZE bytes or
                // more, and this range is used for this client only.
                let buf = unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, REPORT_SIZE) };
                self.clients[slot] = Some((badge, buf));
            }
            HEALTH_REPORT => {
                let i = self
                    .clients
                    .iter()
                    .position(|c| c.as_ref().is_some_and(|c| c.0 == badge))
                    .ok_or(ENOENT)?;
                // The report is written into a scratch copy, then to the
                // client's buffer (which `self` also holds).
                let mut text = [0u8; REPORT_SIZE];
                let mut out = Out { buf: &mut text, len: 0 };
                self.report(&mut out);
                let n = out.len;
                if let Some((_, buf)) = self.clients[i].as_mut() {
                    buf[..n].copy_from_slice(&text[..n]);
                }
                reply.data[0] = n as u64;
            }
            HEALTH_STATUS => self.status.encode(&mut reply),
            HEALTH_WATCH if msg.cap != NO_CAP => {
                if let Some((old, _)) = self.watcher.take() {
                    let _ = ipc::cap_close(old);
                }
                self.watcher = Some((msg.cap as Handle, msg.data[0]));
            }
            HEALTH_LAST_FIX => {
                if let Some(f) = self.last_fix {
                    f.encode(&mut reply);
                }
            }
            HEALTH_PROPOSAL => {
                if let Some(p) = self.proposals.iter().flatten().next() {
                    p.encode(&mut reply);
                }
            }
            HEALTH_DECIDE => {
                let slot = self
                    .proposals
                    .iter()
                    .position(|p| p.is_some_and(|p| p.id == msg.data[0]))
                    .ok_or(ENOENT)?;
                let p = self.proposals[slot].take().ok_or(ENOENT)?;
                if msg.data[1] == 1 {
                    system::kill(SYSTEM, p.pid)?;
                    println!(
                        "healthd: repair: ended {} (pid {}) at the user's request",
                        p.name(),
                        p.pid
                    );
                    let family = FAMILIES.get(p.family as usize).copied().unwrap_or("repair");
                    self.log_action(
                        family,
                        History::Asked,
                        ("end", p.name()),
                        format_args!("pid {}, at the user's request", p.pid),
                    );
                } else {
                    println!("healthd: the user left {} (pid {}) running", p.name(), p.pid);
                }
                self.signal();
            }
            HEALTH_RULES => {
                let mut modes = [0u64; RULE_WORDS];
                for (w, m) in modes.iter_mut().zip(self.rules.modes) {
                    *w = mode_code(m);
                }
                modes[DIAGNOSE] = u64::from(self.rules.diagnose);
                pack_rules(&modes, &mut reply.data);
            }
            HEALTH_LOG => {
                if badge != BADGE_SECURITY {
                    return Err(EPERM);
                }
                let buf = self
                    .clients
                    .iter()
                    .flatten()
                    .find(|c| c.0 == badge)
                    .map(|c| &c.1[..])
                    .ok_or(ENOENT)?;
                let mut line = [0u8; 512];
                let n = (msg.data[0] as usize).min(buf.len()).min(line.len());
                line[..n].copy_from_slice(&buf[..n]);
                let text = core::str::from_utf8(&line[..n]).map_err(|_| EINVAL)?;
                // One whole line from one of securityd's families.
                let entry = text
                    .strip_suffix('\n')
                    .filter(|t| !t.contains('\n'))
                    .and_then(history::Entry::parse)
                    .filter(|e| SECURITY_FAMILIES.contains(&e.family))
                    .ok_or(EINVAL)?;
                let family = entry.family;
                let mut fam = [0u8; 32];
                let fl = family.len().min(32);
                fam[..fl].copy_from_slice(&family.as_bytes()[..fl]);
                self.append_history(&line[..n], core::str::from_utf8(&fam[..fl]).unwrap_or("?"));
            }
            HEALTH_WATCH_DIAGNOSIS if msg.cap != NO_CAP => {
                if badge != BADGE_CLAUDE {
                    return Err(EPERM);
                }
                if let Some((old, _)) = self.diagnosis_watcher.take() {
                    let _ = ipc::cap_close(old);
                }
                self.diagnosis_watcher = Some((msg.cap as Handle, msg.data[0]));
                if self.diagnoses.iter().any(|d| d.is_some()) {
                    let _ = ipc::notify_signal(msg.cap as Handle, msg.data[0]);
                }
            }
            HEALTH_NEXT_DIAGNOSIS => {
                if badge != BADGE_CLAUDE {
                    return Err(EPERM);
                }
                let c = self
                    .clients
                    .iter()
                    .position(|c| c.as_ref().is_some_and(|c| c.0 == badge))
                    .ok_or(ENOENT)?;
                if self.rules.diagnose
                    && let Some(d) = self.diagnoses[0].take()
                {
                    self.diagnoses.rotate_left(1);
                    if let Some((_, buf)) = self.clients[c].as_mut() {
                        buf[..d.len].copy_from_slice(&d.text[..d.len]);
                    }
                    reply.data[0] = d.len as u64;
                    reply.data[1] = d.family;
                }
            }
            HEALTH_NEXT_EXPLANATION => {
                if badge != BADGE_CLAUDE {
                    return Err(EPERM);
                }
                let next = self.unexplained.iter_mut().flatten().find(|u| !u.asked);
                if let Some(u) = next.filter(|_| self.rules.diagnose) {
                    u.asked = true;
                    // The names of the user's files stay on the computer.
                    let name = if u.fix.action == FIX_END { u.fix.name() } else { "" };
                    Fix::new(u.fix.seq, u.fix.family, u.fix.action, name).encode(&mut reply);
                }
            }
            HEALTH_EXPLAINED => {
                if badge != BADGE_CLAUDE {
                    return Err(EPERM);
                }
                let mut text = [0u8; 1024];
                let buf = self
                    .clients
                    .iter()
                    .flatten()
                    .find(|c| c.0 == badge)
                    .map(|c| &c.1[..])
                    .ok_or(ENOENT)?;
                let n = (msg.data[0] as usize).min(buf.len()).min(text.len());
                text[..n].copy_from_slice(&buf[..n]);
                let text = core::str::from_utf8(&text[..n]).map_err(|_| EINVAL)?;
                self.explained(msg.data[1], text)?;
            }
            HEALTH_APP_WINDOW => {
                if badge != BADGE_SETTINGS {
                    return Err(EPERM);
                }
                let (pid, shown) = (msg.data[0], msg.data[1] == 1);
                let now = syscall::uptime_ms();
                let slot = match self.apps.iter().position(|a| a.is_some_and(|a| a.pid == pid)) {
                    Some(i) => i,
                    None => self.apps.iter().position(|a| a.is_none()).ok_or(syscall::ENOMEM)?,
                };
                let before = self.apps[slot].map(|a| a.hidden_since);
                let hidden_since = match before {
                    Some(Some(t)) if !shown => Some(t),
                    _ if shown => None,
                    _ => Some(now),
                };
                if before.is_none_or(|b| b.is_some() != hidden_since.is_some()) {
                    let state = if shown { "shown" } else { "out of sight" };
                    println!("healthd: desktop program pid {pid}: {state}");
                }
                self.apps[slot] = Some(App { pid, hidden_since });
            }
            HEALTH_SET_RULES => {
                if badge != BADGE_SETTINGS {
                    return Err(EPERM);
                }
                let mut rules = self.rules;
                rules.switch_diagnosis(msg.data[1] & 1 == 1);
                let codes = (0..RULE_WORDS - 1).map(|i| msg.data[0] >> (2 * i) & 3);
                for (m, w) in rules.modes.iter_mut().zip(codes) {
                    *m = match w {
                        0 => Mode::Off,
                        2 => Mode::Auto,
                        _ => Mode::Ask,
                    };
                }
                self.rules = rules;
                if !rules.diagnose {
                    // What still waits for an agent must not be sent if
                    // the user turned the switch off, not even later.
                    self.diagnoses.iter_mut().for_each(|d| *d = None);
                    self.unexplained.iter_mut().for_each(|u| *u = None);
                }
                self.save_rules()?;
                let mut text = [0u8; 200];
                let mut out = Out { buf: &mut text, len: 0 };
                rules_line(&rules, &mut out);
                let n = out.len;
                println!(
                    "healthd: repair rules set:{}",
                    core::str::from_utf8(&text[..n]).unwrap_or("")
                );
            }
            _ => return Err(EINVAL),
        }
        Ok(reply)
    }
}

fn main() -> i32 {
    // SAFETY: the only reference to STATE, taken once (single thread).
    let s = unsafe { &mut *core::ptr::addr_of_mut!(STATE) };
    if libfoddi::start_args()[0] == 1 {
        s.monitor.limits = Limits::TEST;
        println!("healthd: test limits (idle programs after 20 s)");
    }
    let timer = match ipc::notify_create().and_then(|n| ipc::notify_bind(ENDPOINT, n).map(|_| n)) {
        Ok(n) => n,
        Err(e) => {
            println!("healthd: no timer: error {e}");
            return 1;
        }
    };
    s.sample();
    println!(
        "healthd: ready, {} processes, {} of {} MiB free",
        s.count,
        s.status.free_ram / MIB,
        s.status.total_ram / MIB
    );
    let _ = ipc::notify_after(timer, TIMER, PERIOD_MS);
    let mut msg = Message::new(0);
    let Ok((mut token, mut badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
    loop {
        if msg.label == ipc::NOTIFICATION {
            if msg.data[0] & TIMER != 0 {
                s.sample();
                let _ = ipc::notify_after(timer, TIMER, PERIOD_MS);
            }
            match ipc::recv_badged(ENDPOINT, &mut msg) {
                Ok((t, b)) => (token, badge) = (t, b),
                Err(_) => return 1,
            }
            continue;
        }
        let reply = s.handle(badge, &msg).unwrap_or_else(|e| Message::new(e as u64));
        msg = reply;
        // Answer and wait for the next call.
        let _ = ipc::reply(token, &msg);
        match ipc::recv_badged(ENDPOINT, &mut msg) {
            Ok((t, b)) => (token, badge) = (t, b),
            Err(_) => return 1,
        }
    }
}
