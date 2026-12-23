//! `optimd`: automatic disk optimization (ADR-0048).
//!
//! On its schedule (every day at 3:00 by default, see
//! `libfoddi::optimize::Rules`) or when Settings asks, it writes a report
//! on the disks, volumes and memory, and decides what to do:
//! - with Claude (a key saved and the rule on), it sends the report to
//!   `claude-d` as an optimization session; Claude calls the maintenance
//!   tools (analyse, TRIM, defragment, report a finding) and `optimd`
//!   runs each call only if the user's rules allow it, otherwise it
//!   records the call as a proposal and tells Claude so;
//! - without Claude, the built-in rules do the same: TRIM for flash
//!   volumes, defragmentation for hard disk volumes over the threshold.
//!
//! It holds a `storaged` capability with view and maintain rights only
//! (`storage::OPTIMIZE_BADGE`): nothing it does can format, delete or
//! change partitions, volumes or mirrors. The report, Claude's summary,
//! the actions and the proposals go to `FoddiOS/optimization-report.txt`;
//! each action is appended to `FoddiOS/optimization.log`.
//!
//! Capabilities: 0 = own endpoint (receive), 1 = storaged (optimization
//! badge), 2 = claude-d, 3 = vfs.

#![no_std]
#![no_main]

use core::fmt::Write;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use foddi_health::report;
use foddi_json as json;
use foddi_locale::time;
use libfoddi::claude::{AgentName, Claude, Piece};
use libfoddi::fs::{Media, Mount};
use libfoddi::ipc::{self, Handle, Message};
use libfoddi::optimize::{self as opt, Rules};
use libfoddi::println;
use libfoddi::storage::{self as stg, Storage};
use libfoddi::syscall::{self, EINVAL, ENOENT};

libfoddi::entry!(main);

/// Size at which `FoddiOS/optimization.log` is started over.
const LOG_CAP: u64 = 64 * 1024;
const ENDPOINT: Handle = 0;
const STORAGED: Handle = 1;
const CLAUDE: Handle = 2;
const VFS: Handle = 3;

const DISK_BUF: u64 = 0x1000_0000;
const CLAUDE_BUF: u64 = 0x2000_0000;

/// How often the schedule is looked at.
const CHECK_MS: u64 = 10 * 60 * 1000;
/// When Claude is busy with a user's question: try again after this.
const RETRY_MS: u64 = 15 * 60 * 1000;
const DAY_MS: u64 = 24 * 3600 * 1000;
const MAX_DISKS: usize = 8;
const MAX_VOLUMES: usize = 16;
/// Defragmentation calls per volume, at most (16 files each).
const DEFRAG_ROUNDS: usize = 64;
/// Tool calls answered in one session, at most.
const MAX_CALLS: usize = 40;

/// Text built in a fixed buffer.
struct Buf<const N: usize> {
    b: [u8; N],
    len: usize,
}

impl<const N: usize> Buf<N> {
    const fn new() -> Self {
        Buf { b: [0; N], len: 0 }
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.len]).unwrap_or("")
    }
}

impl<const N: usize> Write for Buf<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        // Whole characters only, cut silently when full.
        for c in s.chars() {
            let n = c.len_utf8();
            if self.len + n > N {
                break;
            }
            c.encode_utf8(&mut self.b[self.len..]);
            self.len += n;
        }
        Ok(())
    }
}

/// A volume in the report: where it is and what it is on.
#[derive(Clone, Copy)]
struct Vol {
    number: u32,
    media: Media,
    trim: bool,
    /// Fragmentation in percent.
    frag: u64,
}

/// What one run did.
#[derive(Default)]
struct Outcome {
    actions: u64,
    proposals: u64,
    findings: u64,
}

static mut REPORT: Buf<12288> = Buf::new();
static mut SUMMARY: Buf<8192> = Buf::new();
static mut DONE: Buf<6144> = Buf::new();

struct Optimizer {
    storage: Storage,
    disk: Option<Mount>,
    rules: Rules,
    last_run: u64,
    last: Outcome,
    vols: [Option<Vol>; MAX_VOLUMES],
    /// When this boot started (Unix ms): a system that never ran waits one
    /// interval from here.
    since: u64,
    claude: Option<Claude>,
    /// The agent of the last run.
    agent: Option<AgentName>,
}

fn bytes_text(out: &mut impl Write, bytes: u64) {
    let mb = bytes >> 20;
    let _ = if mb >= 10 * 1024 { write!(out, "{} GB", mb / 1024) } else { write!(out, "{mb} MB") };
}

fn media_name(m: Media) -> &'static str {
    match m {
        Media::Hdd => "hard disk",
        Media::Ssd => "SATA SSD",
        Media::Nvme => "NVMe SSD",
        Media::Virtual => "virtual disk",
        Media::Usb => "USB disk",
        Media::Mirror => "mirror",
        Media::Unknown => "disk",
    }
}

fn stamp(out: &mut impl Write, ms: u64) {
    let t = time::local(syscall::time_zone(), ms);
    let _ = write!(out, "{:04}-{:02}-{:02} {:02}:{:02}", t.year, t.month, t.day, t.hour, t.minute);
}

impl Optimizer {
    fn load(&mut self) {
        let Some(m) = self.disk.as_mut() else { return };
        let Ok(f) = m.open(opt::CONF_PATH) else { return };
        let mut text = [0u8; 256];
        let n = m.read(&f, 0, &mut text).unwrap_or(0);
        m.close(f);
        for line in core::str::from_utf8(&text[..n]).unwrap_or("").lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let Ok(v) = v.trim().parse::<u64>() else { continue };
            match k.trim() {
                "rules" => self.rules = Rules::unpack(v),
                "last_run" => self.last_run = v,
                _ => {}
            }
        }
    }

    fn save(&mut self) {
        let mut text = Buf::<128>::new();
        let _ = write!(text, "rules={}\nlast_run={}\n", self.rules.pack(), self.last_run);
        if let Some(m) = self.disk.as_mut() {
            let _ = m.save(opt::CONF_PATH, &text.b[..text.len]);
        }
    }

    fn log(&mut self, line: &str) {
        println!("optimd: {line}");
        let Some(m) = self.disk.as_mut() else { return };
        let mut full = Buf::<512>::new();
        stamp(&mut full, syscall::time_now_ms());
        let _ = writeln!(full, " {line}");
        let file = match m.open(opt::LOG_PATH) {
            Ok(f) => Ok(f),
            Err(ENOENT) => m.create(opt::LOG_PATH, false),
            Err(e) => Err(e),
        };
        if let Ok(mut f) = file {
            // Keep the log small: once it passes the cap, start it over.
            if f.size >= LOG_CAP {
                let _ = m.truncate(&mut f, 0);
            }
            let at = f.size;
            let _ = m.write_all(&mut f, at, &full.b[..full.len]);
            m.close(f);
        }
    }

    /// Writes the state of the disks and volumes into `out`, and notes the
    /// volumes for the tool calls.
    fn report(&mut self, out: &mut Buf<12288>) {
        self.vols = [None; MAX_VOLUMES];
        let mut nv = 0;
        let _ = write!(out, "FoddiOS storage report, ");
        stamp(out, syscall::time_now_ms());
        let _ = writeln!(out, "\n");
        let count = self.storage.disks().unwrap_or(0).min(MAX_DISKS);
        for d in 0..count {
            let Ok(disk) = self.storage.disk(d) else { continue };
            let id = self.storage.identify(d).unwrap_or_default();
            let _ = write!(out, "Disk {}: {}", d + 1, media_name(id.media));
            if !disk.model().is_empty() {
                let _ = write!(out, " '{}'", disk.model());
            }
            let _ = write!(out, ", ");
            bytes_text(out, disk.sectors * 512);
            if id.trim() {
                let _ = write!(out, ", TRIM");
            }
            if disk.flags & stg::DISK_SYSTEM != 0 {
                let _ = write!(out, ", system disk");
            }
            if disk.flags & stg::DISK_EJECTED != 0 {
                let _ = write!(out, ", ejected");
            }
            let _ = writeln!(out);
            match self.storage.health(d).ok().filter(|h| h.monitored) {
                Some(h) => {
                    let verdict = match stg::verdict(&h) {
                        stg::Verdict::Good => "good",
                        stg::Verdict::Attention => "needs attention",
                        stg::Verdict::Failing => "FAILING",
                    };
                    let _ = write!(out, "  health: {verdict}");
                    if let Some(t) = h.temperature {
                        let _ = write!(out, ", {t} C");
                    }
                    if let Some(v) = h.power_on_hours {
                        let _ = write!(out, ", {v} hours on");
                    }
                    if let Some(v) = h.wear {
                        let _ = write!(out, ", {v}% of rated life used");
                    }
                    if let Some(v) = h.reallocated {
                        let _ = write!(out, ", {v} reallocated sectors");
                    }
                    if let Some(v) = h.pending {
                        let _ = write!(out, ", {v} pending sectors");
                    }
                    if let Some(v) = h.media_errors {
                        let _ = write!(out, ", {v} media errors");
                    }
                    let _ = writeln!(out);
                }
                None => {
                    let _ = writeln!(out, "  health: not reported");
                }
            }
            for k in 0..16 {
                let Ok(Some(item)) = self.storage.item(d, k) else { break };
                let number = if item.flags & stg::ITEM_SYSTEM_VOLUME != 0 {
                    0
                } else if item.volume != 0 {
                    item.volume
                } else {
                    continue;
                };
                let mirror = item.kind == stg::KIND_MIRROR;
                // A Windows disk is only read: nothing to optimize there.
                let read_only = item.kind == stg::KIND_NTFS;
                let known = self.vols.iter().flatten().any(|v| v.number == number);
                let (total, free) = self.storage.volume_space(number).unwrap_or((0, 0));
                let frag = self.storage.analyze(number).map(|f| f.percent()).unwrap_or(0);
                let _ = write!(out, "  volume {number} ");
                let _ = if number == 0 {
                    write!(out, "(/disk, system)")
                } else {
                    write!(out, "(/vol{number}, '{}')", item.name())
                };
                if mirror {
                    let _ = write!(out, ", RAID 1 mirror");
                    if item.flags & stg::ITEM_DEGRADED != 0 {
                        let _ = write!(out, " DEGRADED");
                    }
                }
                let _ = write!(out, ": ");
                bytes_text(out, total - free.min(total));
                let _ = write!(out, " used of ");
                bytes_text(out, total);
                let _ = match read_only {
                    true => writeln!(out, ", a Windows disk, read-only"),
                    false => writeln!(out, ", {frag}% fragmented"),
                };
                if !read_only && !known && nv < MAX_VOLUMES {
                    // A mirror on a hard disk and an SSD counts as a hard
                    // disk: it is not trimmed, but it may be defragmented.
                    let media = if mirror { Media::Mirror } else { id.media };
                    let trim = id.trim() && !mirror;
                    self.vols[nv] = Some(Vol { number, media, trim, frag });
                    nv += 1;
                }
            }
        }
        let info = libfoddi::system::info();
        let _ = write!(out, "\nMemory: ");
        bytes_text(out, info.total_ram - info.free_ram.min(info.total_ram));
        let _ = write!(out, " used of ");
        bytes_text(out, info.total_ram);
        let _ = writeln!(out, ", uptime {} hours.", info.uptime_us / 3_600_000_000);
        let r = self.rules;
        let _ = writeln!(
            out,
            "\nThe user's rules: mode {}; TRIM {}; defragmentation {} (threshold {}%).",
            if r.automatic { "automatic" } else { "suggest only" },
            if r.trim { "allowed" } else { "not allowed" },
            if r.defrag { "allowed" } else { "not allowed" },
            r.threshold
        );
    }

    fn vol(&self, number: u32) -> Option<Vol> {
        self.vols.iter().flatten().find(|v| v.number == number).copied()
    }

    /// Runs (or only records) one maintenance call; writes what happened
    /// into `result`. Returns false for a call that failed.
    fn call(
        &mut self,
        name: &str,
        input: &[u8],
        result: &mut Buf<512>,
        out: &mut Outcome,
        done: &mut Buf<6144>,
    ) -> bool {
        if name == "report_finding" {
            let mut text = [0u8; 400];
            let n =
                json::field(input, "text").and_then(|v| json::string(v, &mut text)).unwrap_or(0);
            let mut sev = [0u8; 16];
            let s =
                json::field(input, "severity").and_then(|v| json::string(v, &mut sev)).unwrap_or(0);
            let text = core::str::from_utf8(&text[..n]).unwrap_or("");
            let sev = core::str::from_utf8(&sev[..s]).unwrap_or("info");
            let _ = writeln!(done, "Finding ({sev}): {text}");
            out.findings += 1;
            let mut line = Buf::<480>::new();
            let _ = write!(line, "finding ({sev}): {text}");
            self.log(line.as_str());
            let _ = write!(result, "Recorded for the user.");
            return true;
        }
        let number = json::field(input, "volume")
            .and_then(|v| core::str::from_utf8(v).ok())
            .and_then(|v| v.trim().parse::<u32>().ok());
        let Some(vol) = number.and_then(|n| self.vol(n)) else {
            let _ = write!(result, "There is no such volume in the report.");
            return false;
        };
        let n = vol.number;
        let r = self.rules;
        // What the rules say about this call.
        let refused = match name {
            "analyze_volume" => None,
            "trim_volume" if !vol.trim => Some("this volume's disk cannot trim"),
            "trim_volume" if !r.trim => Some("the user's rules do not allow TRIM"),
            "defragment_volume" if vol.media.is_flash() || vol.trim => {
                Some("this volume is on flash or a disk that gets TRIM instead")
            }
            "defragment_volume" if !r.defrag => {
                Some("the user's rules do not allow defragmentation")
            }
            "trim_volume" | "defragment_volume" if !r.automatic => {
                Some("the user's rules allow only suggestions")
            }
            "trim_volume" | "defragment_volume" => None,
            _ => {
                let _ = write!(result, "Unknown tool.");
                return false;
            }
        };
        if let Some(why) = refused {
            let _ = write!(result, "Not run: {why}. Recorded as a proposal for the user.");
            let _ = writeln!(done, "Proposal: {name} on volume {n} (not run: {why})");
            out.proposals += 1;
            let mut line = Buf::<200>::new();
            let _ = write!(line, "proposal: {name} {n} ({why})");
            self.log(line.as_str());
            return true;
        }
        let ok = match name {
            "analyze_volume" => match self.storage.analyze(n) {
                Ok(f) => {
                    let _ = write!(
                        result,
                        "Volume {n}: {}% fragmented ({} of {} files in pieces, {} free runs).",
                        f.percent(),
                        f.fragmented,
                        f.files,
                        f.free_runs
                    );
                    true
                }
                Err(e) => {
                    let _ = write!(result, "The analysis failed (error {e}).");
                    false
                }
            },
            "trim_volume" => match self.storage.trim(n) {
                Ok(sectors) => {
                    let _ = write!(result, "Done: {} MiB of free space trimmed.", sectors / 2048);
                    let _ = writeln!(done, "TRIM of volume {n}: {} MiB", sectors / 2048);
                    true
                }
                Err(e) => {
                    let _ = write!(result, "TRIM failed (error {e}).");
                    false
                }
            },
            _ => {
                let mut moved = 0;
                let mut failed = None;
                for _ in 0..DEFRAG_ROUNDS {
                    match self.storage.defrag(n, 16) {
                        Ok(step) => {
                            moved += step.moved;
                            if step.moved == 0 || step.left == 0 {
                                break;
                            }
                        }
                        Err(e) => {
                            failed = Some(e);
                            break;
                        }
                    }
                }
                let after = self.storage.analyze(n).map(|f| f.percent()).unwrap_or(0);
                match failed {
                    Some(e) if moved == 0 => {
                        let _ = write!(result, "Defragmentation failed (error {e}).");
                        false
                    }
                    _ => {
                        let _ =
                            write!(result, "Done: {moved} files moved, {after}% fragmented now.");
                        let _ =
                            writeln!(done, "Defragmentation of volume {n}: {moved} files moved");
                        true
                    }
                }
            }
        };
        if ok && name != "analyze_volume" {
            out.actions += 1;
        }
        let mut line = Buf::<640>::new();
        let _ = write!(line, "{name} {n}: {}", result.as_str());
        self.log(line.as_str());
        ok
    }

    /// The built-in rules, used without an agent: the same calls it would
    /// make for routine maintenance.
    fn built_in(&mut self, out: &mut Outcome, done: &mut Buf<6144>) {
        let threshold = self.rules.threshold as u64;
        for i in 0..MAX_VOLUMES {
            let Some(v) = self.vols[i] else { continue };
            let mut input = Buf::<32>::new();
            let _ = write!(input, "{{\"volume\":{}}}", v.number);
            let mut result = Buf::<512>::new();
            if v.trim {
                self.call("trim_volume", &input.b[..input.len], &mut result, out, done);
            } else if !v.media.is_flash() && v.frag >= threshold {
                self.call("defragment_volume", &input.b[..input.len], &mut result, out, done);
            }
        }
    }

    /// Asks the agent of the optimization task (Claude, unless the user
    /// chose others); returns false when none could be asked (no key, no
    /// network) so the built-in rules run instead. `Err(EAGAIN)`: claude-d
    /// is busy with a user's question.
    fn with_claude(
        &mut self,
        report: &str,
        summary: &mut Buf<8192>,
        out: &mut Outcome,
        done: &mut Buf<6144>,
    ) -> Result<bool, i64> {
        // Connect once: the shared buffer stays mapped for later runs.
        if self.claude.is_none() {
            self.claude = Claude::connect(CLAUDE, CLAUDE_BUF).ok();
        }
        let Some(mut c) = self.claude.take() else { return Ok(false) };
        let result = self.claude_session(&mut c, report, summary, out, done);
        self.claude = Some(c);
        result
    }

    fn claude_session(
        &mut self,
        c: &mut Claude,
        report: &str,
        summary: &mut Buf<8192>,
        out: &mut Outcome,
        done: &mut Buf<6144>,
    ) -> Result<bool, i64> {
        if !c.can_optimize().unwrap_or(false) {
            self.log("no AI agent is ready for this: using the built-in rules");
            return Ok(false);
        }
        self.agent = None;
        let agent = match c.optimize(report) {
            Err(libfoddi::syscall::EDQUOT) => {
                self.log("the budget for AI work is used up: using the built-in rules");
                return Ok(false);
            }
            r => r?,
        };
        self.agent = Some(agent);
        let mut calls = 0;
        loop {
            let mut name = Buf::<64>::new();
            let mut input = [0u8; 1024];
            let input_len;
            match c.next() {
                Ok(Piece::Text(t)) => {
                    let _ = summary.write_str(t);
                    continue;
                }
                Ok(Piece::Tool(n, i)) => {
                    let _ = name.write_str(n);
                    input_len = i.len().min(input.len());
                    input[..input_len].copy_from_slice(&i.as_bytes()[..input_len]);
                }
                Ok(Piece::Done(_)) => return Ok(true),
                Ok(Piece::Error(t)) => {
                    let mut line = Buf::<300>::new();
                    let _ = write!(line, "{} reported an error: {t}", agent.as_str());
                    self.log(line.as_str());
                    return Ok(summary.len > 0);
                }
                Ok(_) => continue,
                Err(e) => {
                    let mut line = Buf::<80>::new();
                    let _ =
                        write!(line, "the answer from {} broke off (error {e})", agent.as_str());
                    self.log(line.as_str());
                    return Ok(summary.len > 0 || calls > 0);
                }
            }
            calls += 1;
            let mut result = Buf::<512>::new();
            let ok = if calls > MAX_CALLS {
                let _ = write!(result, "Too many calls in one session.");
                false
            } else {
                self.call(name.as_str(), &input[..input_len], &mut result, out, done)
            };
            c.tool_result(result.as_str(), !ok)?;
        }
    }

    /// Appends the run to the day's report, next to the AI agent's
    /// diagnoses (A3); the format is in `foddi_health::report`.
    fn add_to_report(&mut self, done: &str, summary: &str) -> Result<(), i64> {
        let Some(m) = self.disk.as_mut() else { return Ok(()) };
        let t = time::local(syscall::time_zone(), syscall::time_now_ms());
        let mut path = Buf::<48>::new();
        let _ = write!(path, "{}/{:04}-{:02}-{:02}.txt", report::DIR, t.year, t.month, t.day);
        let mut text = Buf::<16384>::new();
        let _ = writeln!(text, "== {:02}:{:02}:{:02} storage", t.hour, t.minute, t.second);
        let done = if done.is_empty() { "Nothing needed." } else { done.trim_end() };
        let _ = writeln!(text, "{done}");
        if !summary.is_empty() {
            let _ = writeln!(text, "Claude's summary:\n{}", summary.trim());
        }
        let _ = writeln!(text);
        let mut f = match m.open(path.as_str()) {
            Ok(f) => f,
            Err(ENOENT) => {
                if m.open(report::DIR).map(|d| m.close(d)).is_err() {
                    m.create(report::DIR, true).map(|d| m.close(d))?;
                }
                m.create(path.as_str(), false)?
            }
            Err(e) => return Err(e),
        };
        let at = f.size;
        let r = m.write_all(&mut f, at, &text.b[..text.len]);
        m.close(f);
        r
    }

    /// One optimization run. `Err(EAGAIN)` when Claude is busy.
    fn run(&mut self) -> Result<(), i64> {
        // SAFETY: only the worker thread runs, one run at a time; these
        // buffers are used only during a run.
        let (report, summary, done) = unsafe {
            (
                &mut *core::ptr::addr_of_mut!(REPORT),
                &mut *core::ptr::addr_of_mut!(SUMMARY),
                &mut *core::ptr::addr_of_mut!(DONE),
            )
        };
        report.len = 0;
        summary.len = 0;
        done.len = 0;
        self.report(report);
        let mut out = Outcome::default();
        let asked = if self.rules.claude {
            match self.with_claude(report.as_str(), summary, &mut out, done) {
                Err(libfoddi::syscall::EAGAIN) => return Err(libfoddi::syscall::EAGAIN),
                Err(_) => false,
                Ok(asked) => asked,
            }
        } else {
            false
        };
        if !asked {
            self.built_in(&mut out, done);
        }
        // The report file: the report, then what was done and the agent's
        // words.
        let by = self.agent.as_ref().map_or("Claude", |a| a.as_str());
        let mut how = Buf::<40>::new();
        let _ = match asked {
            true => write!(how, "with {by}"),
            false => write!(how, "built-in rules"),
        };
        let mut file = Buf::<28672>::new();
        let _ = write!(file, "{}", report.as_str());
        let _ = writeln!(file, "\n== Done ({}) ==", how.as_str());
        if done.len == 0 {
            let _ = writeln!(file, "Nothing needed.");
        } else {
            let _ = write!(file, "{}", done.as_str());
        }
        if summary.len > 0 {
            let _ = writeln!(file, "\n== {by} ==\n{}", summary.as_str());
        }
        if let Some(m) = self.disk.as_mut() {
            let _ = m.save(opt::REPORT_PATH, &file.b[..file.len]);
        }
        if let Err(e) = self.add_to_report(done.as_str(), summary.as_str()) {
            println!("optimd: cannot write the day's report: error {e}");
        }
        self.last_run = syscall::time_now_ms();
        let mut line = Buf::<160>::new();
        let _ = write!(
            line,
            "run finished ({}): {} action(s), {} proposal(s), {} finding(s)",
            how.as_str(),
            out.actions,
            out.proposals,
            out.findings
        );
        self.log(line.as_str());
        self.last = out;
        self.save();
        Ok(())
    }

    /// Whether a scheduled run is due now.
    fn due(&self, now: u64) -> bool {
        if !self.rules.enabled {
            return false;
        }
        let t = time::local(syscall::time_zone(), now);
        if t.hour < self.rules.hour as u32 {
            return false;
        }
        let last = self.last_run.max(self.since);
        // A little slack, so a run at 3:02 does not push the next one to 3:12.
        let gap = self.rules.every_days as u64 * DAY_MS - 3600 * 1000;
        now.saturating_sub(last) >= gap
    }
}

// ---- shared between the two threads -------------------------------------
//
// The main thread answers Settings at once, even during a run (which may
// wait for Claude for minutes); the worker thread does everything that
// touches the disks, the files and claude-d. They share only these words.

/// The rules ([`Rules::pack`]).
static RULES: AtomicU64 = AtomicU64::new(0);
/// Set when Settings changed the rules: the worker saves them.
static RULES_CHANGED: AtomicBool = AtomicBool::new(false);
/// Set when Settings asked for a run.
static RUN_ASKED: AtomicBool = AtomicBool::new(false);
static RUNNING: AtomicBool = AtomicBool::new(false);
static LAST_RUN: AtomicU64 = AtomicU64::new(0);
static ACTIONS: AtomicU64 = AtomicU64::new(0);
static PROPOSALS: AtomicU64 = AtomicU64::new(0);
static FINDINGS: AtomicU64 = AtomicU64::new(0);
/// The worker sleeps on this futex word; the main thread bumps it.
static WAKE: AtomicU32 = AtomicU32::new(0);

const WORKER_STACK: u64 = 0x5000_0000;
const WORKER_STACK_SIZE: u64 = 256 * 1024;

fn wake_worker() {
    WAKE.fetch_add(1, Ordering::Release);
    syscall::futex_wake(WAKE.as_ptr(), 1);
}

fn publish(o: &Optimizer) {
    LAST_RUN.store(o.last_run, Ordering::Relaxed);
    ACTIONS.store(o.last.actions, Ordering::Relaxed);
    PROPOSALS.store(o.last.proposals, Ordering::Relaxed);
    FINDINGS.store(o.last.findings, Ordering::Relaxed);
}

/// The worker thread: loads the rules, then runs on the schedule and when
/// asked.
extern "C" fn worker(_arg: u64) -> ! {
    let disk = Mount::connect(VFS, "disk", DISK_BUF).ok();
    let mut o = Optimizer {
        storage: Storage(STORAGED),
        disk,
        rules: Rules::DEFAULT,
        last_run: 0,
        last: Outcome::default(),
        vols: [None; MAX_VOLUMES],
        since: 0,
        claude: None,
        agent: None,
    };
    o.load();
    // Never run here: count the first interval from this boot, so a fresh
    // system (or a test boot) is not optimized as it starts.
    o.since = syscall::time_now_ms();
    if !RULES_CHANGED.load(Ordering::Acquire) {
        RULES.store(o.rules.pack(), Ordering::Release);
    }
    publish(&o);
    let r = Rules::unpack(RULES.load(Ordering::Acquire));
    println!(
        "optimd: ready, {} at {:02}:00 every {} day(s), {}{}",
        if r.enabled { "on" } else { "off" },
        r.hour,
        r.every_days,
        if r.automatic { "automatic" } else { "suggestions only" },
        if r.claude { ", with an AI agent" } else { "" }
    );
    // When a run may next start (uptime), after Claude was busy.
    let mut not_before = 0;
    loop {
        let seen = WAKE.load(Ordering::Acquire);
        if RULES_CHANGED.swap(false, Ordering::AcqRel) {
            o.rules = Rules::unpack(RULES.load(Ordering::Acquire));
            o.save();
        }
        let asked = RUN_ASKED.swap(false, Ordering::AcqRel);
        let now = syscall::uptime_ms();
        if asked || (now >= not_before && o.due(syscall::time_now_ms())) {
            if !asked {
                println!("optimd: scheduled run");
            }
            RUNNING.store(true, Ordering::Release);
            let result = o.run();
            RUNNING.store(false, Ordering::Release);
            if result == Err(syscall::EAGAIN) {
                println!("optimd: Claude is busy, trying again later");
                not_before = syscall::uptime_ms() + RETRY_MS;
            }
            publish(&o);
        }
        syscall::futex_wait(WAKE.as_ptr(), seen, CHECK_MS);
    }
}

fn main() -> i32 {
    RULES.store(Rules::DEFAULT.pack(), Ordering::Release);
    let started = ipc::mem_create(WORKER_STACK_SIZE)
        .and_then(|mem| ipc::mem_map(mem, WORKER_STACK).map(|_| mem))
        .map(|mem| {
            let _ = ipc::cap_close(mem);
            // As after a call: the stack pointer is 8 below a multiple of 16.
            let top = WORKER_STACK + WORKER_STACK_SIZE - 8;
            syscall::thread_create(worker as *const () as u64, top, 0) > 0
        });
    if started != Ok(true) {
        println!("optimd: no worker thread");
        return 1;
    }
    let mut msg = Message::new(0);
    let Ok(mut token) = ipc::recv(ENDPOINT, &mut msg) else { return 1 };
    loop {
        let mut reply = Message::new(0);
        match msg.label {
            opt::OPT_STATUS => {
                reply.data = [
                    RULES.load(Ordering::Acquire),
                    LAST_RUN.load(Ordering::Relaxed),
                    ACTIONS.load(Ordering::Relaxed),
                    PROPOSALS.load(Ordering::Relaxed),
                    FINDINGS.load(Ordering::Relaxed),
                    RUNNING.load(Ordering::Acquire) as u64,
                ];
            }
            opt::OPT_SET_RULES => {
                let r = Rules::unpack(msg.data[0]);
                RULES.store(r.pack(), Ordering::Release);
                RULES_CHANGED.store(true, Ordering::Release);
                wake_worker();
                println!(
                    "optimd: rules changed: {}, {}, every {} day(s), TRIM {}, defragmentation {}, Claude {}",
                    if r.enabled { "on" } else { "off" },
                    if r.automatic { "automatic" } else { "suggestions only" },
                    r.every_days,
                    r.trim,
                    r.defrag,
                    r.claude
                );
            }
            opt::OPT_RUN_NOW => {
                if RUNNING.load(Ordering::Acquire) {
                    reply.label = syscall::EAGAIN as u64;
                } else {
                    println!("optimd: run requested");
                    RUN_ASKED.store(true, Ordering::Release);
                    wake_worker();
                }
            }
            _ => reply.label = EINVAL as u64,
        }
        let _ = ipc::reply(token, &reply);
        match ipc::recv(ENDPOINT, &mut msg) {
            Ok(t) => token = t,
            Err(_) => return 1,
        }
    }
}
