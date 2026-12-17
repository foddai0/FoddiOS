//! The Health page (System > Health, A2/A3, ADR-0033): what the health
//! monitor sees now, and the repair rules. Each family of incidents has
//! Off / Ask / Automatic; a choice is sent to `healthd`, which saves it.
//! A switch below lets Claude explain each incident in the day's report
//! (ADR-0034, off by default).

use crate::{CONTENT_W, CONTENT_X, Settings, Target};
use core::fmt::Write;
use foddi_gfx::ui::{self, State, color};
use foddi_gfx::{Canvas, Rect, icons};
use foddi_locale::{Text, tr};
use libfoddi::health::{self, Status};
use libfoddi::ipc::Handle;
use libfoddi::println;

/// healthd's endpoint (Settings' badge).
pub const HEALTH: Handle = 5;

/// The families shown, as in `foddi_health::FAMILIES`.
pub const FAMILIES: [(&str, &str); 4] = [
    ("memory-growth", "settings.health.memory_growth"),
    ("cpu-hog", "settings.health.cpu_hog"),
    ("low-memory", "settings.health.low_memory"),
    ("low-disk", "settings.health.low_disk"),
];

const STATUS_CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 104);
const RULES_Y: i32 = 200;
const RULE_H: i32 = 60;
const SEG_W: i32 = 252;

pub struct Page {
    pub status: Option<Status>,
    /// 0 off, 1 ask, 2 auto per family.
    pub modes: Option<[u64; 6]>,
}

impl Page {
    pub const fn new() -> Page {
        Page { status: None, modes: None }
    }

    pub fn reload(&mut self) {
        self.status = health::status(HEALTH).ok();
        self.modes = health::rules(HEALTH).ok();
    }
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
                    tr(l, "settings.health.ask"),
                    color::muted(),
                );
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
            f.medium14.draw_centered_v(c, r.x + 20, r.y, r.h, tr(l, key), color::foreground());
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
