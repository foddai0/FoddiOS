//! The Health page (System > Health, A2/A3, ADR-0033): what the health
//! monitor sees now, and the repair rules. Each family of incidents has
//! Off / Ask / Automatic; a choice is sent to `healthd`, which saves it.
//! A switch below lets Claude explain each incident in the day's report
//! (ADR-0034, off by default).

use crate::{CONTENT_W, CONTENT_X, Settings, Target};
use core::fmt::Write;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Rect, icons};
use foddi_health::history;
use foddi_locale::{Lang, Text, tr, tr_fmt};
use libfoddi::health::{self, Status};
use libfoddi::ipc::Handle;
use libfoddi::println;
use libfoddi::syscall::ENOENT;

/// healthd's endpoint (Settings' badge).
pub const HEALTH: Handle = 5;

/// The families shown, as in `foddi_health::FAMILIES`.
pub const FAMILIES: [(&str, &str); 7] = [
    ("memory-growth", "settings.health.memory_growth"),
    ("cpu-hog", "settings.health.cpu_hog"),
    ("low-memory", "settings.health.low_memory"),
    ("low-disk", "settings.health.low_disk"),
    ("idle-memory", "settings.health.idle_memory"),
    ("suspicious-file", "settings.health.suspicious_file"),
    ("exposed-service", "settings.health.exposed_service"),
];

/// Families without a rule of their own: only in the history and in the
/// reports.
const NO_RULE: [(&str, &str); 4] = [
    ("malicious-file", "settings.history.malicious_file"),
    ("restart-loop", "settings.health.restart_loop"),
    ("network-down", "settings.health.network_down"),
    ("storage", "settings.nav.optimization"),
];

/// A family's name for the user (as it is written, if it is a new one).
pub fn family_name(l: Lang, family: &str) -> &str {
    let mut known = FAMILIES.iter().chain(&NO_RULE);
    known.find(|(name, _)| *name == family).map_or(family, |(_, key)| tr(l, key))
}

const STATUS_CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 104);
const RULES_Y: i32 = 192;
const RULE_H: i32 = 45;
const SEG_W: i32 = 252;

pub struct Page {
    pub status: Option<Status>,
    /// 0 off, 1 ask, 2 auto per family.
    pub modes: Option<[u64; health::RULE_WORDS]>,
    /// The tail of `FoddiOS/actions.log`, read when History opens.
    history: [u8; HISTORY_BYTES],
    history_len: usize,
}

/// The part of the history read (its end: the newest actions).
const HISTORY_BYTES: usize = 8192;
/// Actions listed at once.
const HISTORY_SHOWN: usize = 7;
const HISTORY_ROW_H: i32 = 68;

impl Page {
    pub const fn new() -> Page {
        Page { status: None, modes: None, history: [0; HISTORY_BYTES], history_len: 0 }
    }

    fn history_text(&self) -> &str {
        core::str::from_utf8(&self.history[..self.history_len]).unwrap_or("")
    }

    pub fn history_count(&self) -> usize {
        history::newest_first(self.history_text()).count()
    }

    pub fn reload(&mut self) {
        self.status = health::status(HEALTH).ok();
        self.modes = health::rules(HEALTH).ok();
    }
}

/// The status card's buttons.
const STATUS_BUTTONS: [(Target, &str); 2] =
    [(Target::HealthHistory, "settings.history"), (Target::HealthEvents, "settings.events")];

/// The buttons at the right of the status card: History (0) and Events (1).
fn status_button(s: &Settings, i: usize) -> Rect {
    let w = |key| ui::button_width(&s.f.medium14, tr(s.lang, key));
    let w = w("settings.history").max(w("settings.events"));
    Rect::new(STATUS_CARD.right() - 20 - w, STATUS_CARD.y + 14 + i as i32 * 42, w, 34)
}

pub fn rule_rect(i: usize) -> Rect {
    Rect::new(CONTENT_X, RULES_Y + 44 + i as i32 * RULE_H, CONTENT_W, RULE_H - 8)
}

/// The row of the diagnosis switch, below the rules.
pub fn diagnose_rect() -> Rect {
    Rect::new(CONTENT_X, RULES_Y + 44 + FAMILIES.len() as i32 * RULE_H, CONTENT_W, 76)
}

pub fn seg_rect(i: usize) -> Rect {
    let r = rule_rect(i);
    Rect::new(r.right() - 20 - SEG_W, r.y + (r.h - 34) / 2, SEG_W, 34)
}

const MIB: u64 = 1 << 20;

impl Settings<'_> {
    pub fn draw_health(&self, c: &mut Canvas) {
        let f = self.f;
        let l = self.lang;
        self.crumb_title(c, tr(l, "settings.health"));
        let r = STATUS_CARD;
        Self::card(c, r, State::Normal);
        self.icon(c, r.x + 18, r.y + 18, icons::CPU, true);
        match self.health.status {
            Some(s) => {
                let mut line = Text::<96>::new();
                let _ = write!(
                    line,
                    "{} {}%   {} {}/{} MiB",
                    tr(l, "settings.health.cpu"),
                    s.cpu_permille / 10,
                    tr(l, "settings.health.memory"),
                    (s.total_ram - s.free_ram.min(s.total_ram)) / MIB,
                    s.total_ram / MIB
                );
                if s.disk_total > 0 {
                    let _ = write!(
                        line,
                        "   {} {} MiB",
                        tr(l, "settings.health.disk_free"),
                        s.disk_free / MIB
                    );
                }
                f.medium14.draw(c, r.x + 66, r.y + 32, line.as_str(), color::foreground());
                let key = if s.incidents == 0 {
                    "settings.health.fine"
                } else {
                    "settings.health.incidents"
                };
                f.regular14.draw(c, r.x + 66, r.y + 56, tr(l, key), color::muted());
                f.regular14.draw(
                    c,
                    r.x + 66,
                    r.y + 80,
                    tr(l, "settings.health.history_hint"),
                    color::muted(),
                );
                for (i, (t, key)) in STATUS_BUTTONS.into_iter().enumerate() {
                    let r = status_button(self, i);
                    let state = self.state(t);
                    ui::button(c, &f.medium14, r, tr(l, key), ButtonKind::Secondary, state);
                }
            }
            None => {
                f.regular14.draw(
                    c,
                    r.x + 66,
                    r.y + 40,
                    tr(l, "settings.health.none"),
                    color::muted(),
                );
            }
        }
        let Some(modes) = self.health.modes else { return };
        f.medium16.draw(
            c,
            CONTENT_X,
            RULES_Y + 26,
            tr(l, "settings.health.rules"),
            color::foreground(),
        );
        let labels = [
            tr(l, "settings.health.off"),
            tr(l, "settings.health.ask_first"),
            tr(l, "settings.health.auto"),
        ];
        for (i, (_, key)) in FAMILIES.iter().enumerate() {
            let r = rule_rect(i);
            Self::card(c, r, State::Normal);
            // A family whose repair can lose work, or whose Ask does not
            // ask, says so under its name.
            let note = match FAMILIES[i].0 {
                "idle-memory" => Some(tr(l, "settings.health.idle_memory.note")),
                "suspicious-file" => Some(tr(l, "settings.health.suspicious_file.note")),
                "exposed-service" => Some(tr(l, "settings.health.exposed_service.note")),
                _ => None,
            };
            if let Some(note) = note {
                f.medium14.draw(c, r.x + 20, r.y + 15, tr(l, key), color::foreground());
                f.regular14.draw(c, r.x + 20, r.y + 31, note, color::muted());
            } else {
                f.medium14.draw_centered_v(c, r.x + 20, r.y, r.h, tr(l, key), color::foreground());
            }
            let hover = (0..3).find(|&k| self.hover == Some(Target::HealthRule(i, k)));
            let selected = modes[i].min(2) as usize;
            ui::segmented(c, &f.medium14, seg_rect(i), labels, selected, hover);
        }
        let r = diagnose_rect();
        Self::card(c, r, State::Normal);
        self.toggle_row(
            c,
            r,
            "settings.health.diagnose",
            "settings.health.diagnose_desc",
            modes[health::DIAGNOSE] == 1,
            Target::HealthDiagnose,
            true,
        );
    }

    pub fn health_target(&self, x: i32, y: i32) -> Option<Target> {
        if self.health.status.is_some() {
            let hit = |i: &usize| status_button(self, *i).contains(x, y);
            if let Some(i) = (0..STATUS_BUTTONS.len()).find(hit) {
                return Some(STATUS_BUTTONS[i].0);
            }
        }
        self.health.modes?;
        for i in 0..FAMILIES.len() {
            let segs = ui::segments::<3>(seg_rect(i));
            if let Some(k) = segs.iter().position(|s| s.contains(x, y)) {
                return Some(Target::HealthRule(i, k));
            }
        }
        diagnose_rect().contains(x, y).then_some(Target::HealthDiagnose)
    }

    pub fn health_click(&mut self, family: usize, mode: usize) {
        let Some(mut modes) = self.health.modes else { return };
        modes[family] = mode as u64;
        match health::set_rules(HEALTH, modes) {
            Ok(()) => {
                self.health.modes = Some(modes);
                let name = ["off", "ask", "auto"][mode.min(2)];
                println!("settings: health rule {}={name}", FAMILIES[family].0);
            }
            Err(e) => println!("settings: cannot set the health rule: error {e}"),
        }
    }
}

impl Settings<'_> {
    pub fn health_diagnose_click(&mut self) {
        let Some(mut modes) = self.health.modes else { return };
        let on = modes[health::DIAGNOSE] != 1;
        modes[health::DIAGNOSE] = u64::from(on);
        match health::set_rules(HEALTH, modes) {
            Ok(()) => {
                self.health.modes = Some(modes);
                println!("settings: health diagnosis {}", if on { "on" } else { "off" });
            }
            Err(e) => println!("settings: cannot set the health diagnosis: error {e}"),
        }
    }
}

impl Settings<'_> {
    /// Reads the end of the history from the disk.
    pub fn load_history(&mut self) {
        self.health.history_len = 0;
        let mut m = match crate::disk() {
            Ok(m) => m,
            Err(e) => return println!("settings: history: no disk: error {e}"),
        };
        match m.open(history::PATH) {
            Err(ENOENT) => {}
            Err(e) => println!("settings: history: cannot read: error {e}"),
            Ok(f) => {
                let from = f.size.saturating_sub(HISTORY_BYTES as u64);
                let mut n = 0;
                while n < HISTORY_BYTES {
                    match m.read(&f, from + n as u64, &mut self.health.history[n..]) {
                        Ok(0) | Err(_) => break,
                        Ok(k) => n += k,
                    }
                }
                m.close(f);
                // A cut first line is dropped: keep from the first line break.
                let start = if from > 0 {
                    self.health.history[..n].iter().position(|&b| b == b'\n').map_or(n, |p| p + 1)
                } else {
                    0
                };
                self.health.history.copy_within(start..n, 0);
                self.health.history_len = n - start;
            }
        }
    }

    pub fn draw_history(&self, c: &mut Canvas) {
        let f = self.f;
        let l = self.lang;
        self.crumb_title(c, tr(l, "settings.history"));
        let text = self.health.history_text();
        let r = Rect::new(CONTENT_X, 80, CONTENT_W, 44 + HISTORY_SHOWN as i32 * HISTORY_ROW_H + 8);
        Self::card(c, r, State::Normal);
        f.regular14.draw_wrapped(
            c,
            r.x + 20,
            r.y + 30,
            r.w - 40,
            18,
            tr(l, "settings.history.desc"),
            color::muted(),
        );
        let mut any = false;
        let mut can_undo = false;
        for (i, e) in history::newest_first(text).take(HISTORY_SHOWN).enumerate() {
            any = true;
            let y = r.y + 44 + i as i32 * HISTORY_ROW_H;
            let family = family_name(l, e.family);
            let how = match e.how {
                _ if matches!(e.action, "restore" | "allow") => tr(l, "settings.history.by_you"),
                history::How::Auto => tr(l, "settings.history.auto"),
                history::How::Asked => tr(l, "settings.history.asked"),
            };
            let mut head = Text::<160>::new();
            let _ = write!(head, "{} \u{2022} {family} \u{2022} {how}", e.when);
            f.medium14.draw(c, r.x + 20, y + 20, head.as_str(), color::foreground());
            let key = action_key(&e);
            match undo_state(text, &e) {
                Undo::Can => {
                    can_undo = true;
                    let t = Target::HistoryUndo(i);
                    let label = tr(l, "settings.history.undo");
                    ui::button(
                        c,
                        &f.medium14,
                        undo_rect(self, i),
                        label,
                        ButtonKind::Secondary,
                        self.state(t),
                    );
                }
                Undo::Done => {
                    let done = tr(l, "settings.history.undone");
                    let w = f.regular14.width(done);
                    f.regular14.draw(c, r.right() - 20 - w, y + 30, done, color::muted());
                }
                Undo::None => {}
            }
            let mut buf = [0u8; 128];
            let what = tr_fmt(l, key, e.subject, &mut buf);
            f.regular14.draw(c, r.x + 20, y + 40, what, color::muted());
            // What the AI agent said about it, when it was asked (ADR-0061).
            if let Some(why) = history::explanation(text, i) {
                let w = r.w - 40;
                let mut buf = [0u8; 512];
                let why = tr_fmt(l, "settings.history.by_ai", why, &mut buf);
                let end = fit(why, |t| f.regular14.width(t) <= w);
                f.regular14.draw(c, r.x + 20, y + 58, end, color::muted());
            }
        }
        if can_undo {
            let hint = tr(l, "settings.history.undo_hint");
            f.regular14.draw(c, r.x + 20, r.bottom() - 16, hint, color::muted());
        }
        if !any {
            let none = tr(l, "settings.history.none");
            f.regular14.draw(c, r.x + 20, r.y + 70, none, color::muted());
        }
    }
}

/// The longest beginning of `text` that fits.
pub fn fit(text: &str, fits: impl Fn(&str) -> bool) -> &str {
    let mut end = text.len();
    while end > 0 && !fits(&text[..end]) {
        end -= 1;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
    }
    &text[..end]
}

/// The catalog key of a history line's action (its `{}` is the subject).
pub fn action_key(e: &history::Entry) -> &'static str {
    match e.action {
        "end" => "settings.history.end",
        "quarantine" if e.undo.is_some() => "settings.history.quarantine",
        "quarantine" => "settings.history.quarantine_known",
        "restore" => "settings.history.restore",
        "close" => "settings.history.close",
        "allow" => "settings.history.allow",
        _ => "settings.history.other",
    }
}

/// The families of securityd's fixes (what the Security page's "Last fix" line shows).
const SECURITY_FAMILIES: [&str; 3] = ["suspicious-file", "malicious-file", "exposed-service"];

impl Settings<'_> {
    /// The newest fix FoddiOS made by itself for a security problem (not the user's own undo).
    pub fn last_security_fix(&self) -> Option<history::Entry<'_>> {
        history::newest_first(self.health.history_text()).find(|e| {
            SECURITY_FAMILIES.contains(&e.family) && !matches!(e.action, "restore" | "allow")
        })
    }
}

/// Whether a history line can still be undone.
enum Undo {
    None,
    Can,
    Done,
}

/// The undo of a line that securityd can undo (`restore:` a file,
/// `allow:` firewall rules).
fn restorable<'a>(e: &history::Entry<'a>) -> Option<&'a str> {
    e.undo.filter(|u| u.starts_with("restore:") || u.starts_with("allow:"))
}

fn undo_state(text: &str, e: &history::Entry) -> Undo {
    let Some(token) = restorable(e) else { return Undo::None };
    // An undo is logged with the undone line's token as its detail.
    if history::newest_first(text).any(|r| r.undo.is_none() && r.detail == token) {
        Undo::Done
    } else {
        Undo::Can
    }
}

/// The Undo button of the `i`-th row shown.
fn undo_rect(s: &Settings, i: usize) -> Rect {
    let w = ui::button_width(&s.f.medium14, tr(s.lang, "settings.history.undo"));
    let y = 80 + 44 + i as i32 * HISTORY_ROW_H;
    Rect::new(CONTENT_X + CONTENT_W - 20 - w, y + 9, w, 34)
}

/// The security buffer Settings hands to securityd for restore requests.
const SECURITY_BUF: u64 = 0x2400_0000;
static mut SECURITY_ATTACHED: Option<&'static mut [u8]> = None;

impl Settings<'_> {
    pub fn history_target(&self, x: i32, y: i32) -> Option<Target> {
        let text = self.health.history_text();
        history::newest_first(text)
            .take(HISTORY_SHOWN)
            .enumerate()
            .find(|(i, e)| {
                matches!(undo_state(text, e), Undo::Can) && undo_rect(self, *i).contains(x, y)
            })
            .map(|(i, _)| Target::HistoryUndo(i))
    }

    /// Undoes the `i`-th row shown: puts its file back from the quarantine
    /// or opens its firewall rules again.
    pub fn history_undo(&mut self, i: usize) {
        let text = self.health.history_text();
        let Some(stored) = history::newest_first(text).nth(i).as_ref().and_then(restorable) else {
            return;
        };
        let mut name = [0u8; 200];
        let n = stored.len().min(name.len());
        name[..n].copy_from_slice(&stored.as_bytes()[..n]);
        let stored = core::str::from_utf8(&name[..n]).unwrap_or("");
        // SAFETY: one thread; SECURITY_ATTACHED is only touched here.
        let slot = unsafe { &mut *core::ptr::addr_of_mut!(SECURITY_ATTACHED) };
        if slot.is_none() {
            *slot = libfoddi::security::attach(crate::security::SECURITY, SECURITY_BUF).ok();
        }
        let r = match slot.as_mut() {
            Some(buf) => libfoddi::security::undo(crate::security::SECURITY, buf, stored),
            None => Err(ENOENT),
        };
        match r {
            // The file's name stays out of the log.
            Ok(()) => println!("settings: history: undo: put back"),
            Err(e) => println!("settings: history: cannot undo: error {e}"),
        }
        self.load_history();
        println!("settings: history: {} action(s)", self.health.history_count());
    }
}
