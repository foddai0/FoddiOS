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
use foddi_locale::{Text, tr, tr_fmt};
use libfoddi::health::{self, Status};
use libfoddi::ipc::Handle;
use libfoddi::println;
use libfoddi::syscall::ENOENT;

/// healthd's endpoint (Settings' badge).
pub const HEALTH: Handle = 5;

/// The families shown, as in `foddi_health::FAMILIES`.
pub const FAMILIES: [(&str, &str); 5] = [
    ("memory-growth", "settings.health.memory_growth"),
    ("cpu-hog", "settings.health.cpu_hog"),
    ("low-memory", "settings.health.low_memory"),
    ("low-disk", "settings.health.low_disk"),
    ("idle-memory", "settings.health.idle_memory"),
];

const STATUS_CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 104);
const RULES_Y: i32 = 200;
const RULE_H: i32 = 52;
const SEG_W: i32 = 252;

pub struct Page {
    pub status: Option<Status>,
    /// 0 off, 1 ask, 2 auto per family.
    pub modes: Option<[u64; 6]>,
    /// The tail of `FoddiOS/actions.log`, read when History opens.
    history: [u8; HISTORY_BYTES],
    history_len: usize,
}

/// The part of the history read (its end: the newest actions).
const HISTORY_BYTES: usize = 4096;
/// Actions listed at once.
const HISTORY_SHOWN: usize = 9;
const HISTORY_ROW_H: i32 = 52;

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

/// The History button at the right of the status card.
pub fn history_rect(s: &Settings) -> Rect {
    let w = ui::button_width(&s.f.medium14, tr(s.lang, "settings.history"));
    Rect::new(STATUS_CARD.right() - 20 - w, STATUS_CARD.y + (STATUS_CARD.h - 34) / 2, w, 34)
}

pub fn rule_rect(i: usize) -> Rect {
    Rect::new(CONTENT_X, RULES_Y + 44 + i as i32 * RULE_H, CONTENT_W, RULE_H - 8)
}

/// The row of the diagnosis switch, below the rules.
pub fn diagnose_rect() -> Rect {
    Rect::new(CONTENT_X, RULES_Y + 44 + FAMILIES.len() as i32 * RULE_H, CONTENT_W, 108)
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
                let state = self.state(Target::HealthHistory);
                let label = tr(l, "settings.history");
                ui::button(c, &f.medium14, history_rect(self), label, ButtonKind::Secondary, state);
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
            // A family whose repair can lose work says so under its name.
            let note =
                (FAMILIES[i].0 == "idle-memory").then(|| tr(l, "settings.health.idle_memory.note"));
            if let Some(note) = note {
                f.medium14.draw(c, r.x + 20, r.y + 18, tr(l, key), color::foreground());
                f.regular14.draw(c, r.x + 20, r.y + 36, note, color::muted());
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
        if self.health.status.is_some() && history_rect(self).contains(x, y) {
            return Some(Target::HealthHistory);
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
        for (i, e) in history::newest_first(text).take(HISTORY_SHOWN).enumerate() {
            any = true;
            let y = r.y + 44 + i as i32 * HISTORY_ROW_H;
            let family = FAMILIES
                .iter()
                .find(|(name, _)| *name == e.family)
                .map_or(e.family, |(_, key)| tr(l, key));
            let how = match e.how {
                history::How::Auto => tr(l, "settings.history.auto"),
                history::How::Asked => tr(l, "settings.history.asked"),
            };
            let mut head = Text::<160>::new();
            let _ = write!(head, "{} \u{2022} {family} \u{2022} {how}", e.when);
            f.medium14.draw(c, r.x + 20, y + 20, head.as_str(), color::foreground());
            let key = match e.action {
                "end" => "settings.history.end",
                _ => "settings.history.other",
            };
            let mut buf = [0u8; 128];
            let what = tr_fmt(l, key, e.subject, &mut buf);
            f.regular14.draw(c, r.x + 20, y + 40, what, color::muted());
        }
        if !any {
            let none = tr(l, "settings.history.none");
            f.regular14.draw(c, r.x + 20, r.y + 70, none, color::muted());
        }
    }
}
