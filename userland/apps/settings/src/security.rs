//! The Security page (sidebar > Security, A4 step 5, ADR-0044): the
//! Security Center's score and what it found, one row per kind of
//! finding with what the user can do about it. The counts come from
//! `securityd` (`libfoddi::security::summary`); the score and the bands
//! from `foddi_scan::score`. The score card ends with the last fix FoddiOS
//! made by itself (ADR-0061) and has a button to the History. Claude reads
//! the full report when asked.
//!
//! Its "Security log" button opens the latest security events that
//! eventd keeps in `FoddiOS/security.log` (SEC6, ADR-0078), newest first.

use crate::{CONTENT_W, CONTENT_X, Settings, Target};
use core::fmt::Write;
use foddi_events::security::Kind as EventKind;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Rect, icons};
use foddi_locale::{Text, tr, tr_fmt};
use foddi_scan::score::{self, Band, Kind, Summary};
use libfoddi::ipc::Handle;
use libfoddi::println;

/// securityd's endpoint (Settings' badge).
pub const SECURITY: Handle = 9;

const SCORE_CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 136);
const LIST_CARD: Rect = Rect::new(CONTENT_X, 232, CONTENT_W, 44 + SHOWN as i32 * ROW_H + 8);
const ROW_H: i32 = 44;
/// Rows of findings the window has room for.
const SHOWN: usize = 6;

/// The Security page's "Security log" button.
pub const LOG_BUTTON: Rect = Rect::new(CONTENT_X + CONTENT_W - 20 - 150, 96, 150, 32);
const LOG_CARD: Rect = Rect::new(CONTENT_X, 112, CONTENT_W, 44 + LOG_SHOWN as i32 * LOG_ROW_H + 8);
const LOG_ROW_H: i32 = 44;
/// Events the log view has room for.
pub const LOG_SHOWN: usize = 9;
/// How much of the end of `security.log` is read.
const LOG_TAIL: usize = 8 * 1024;
const LOG: &str = "FoddiOS/security.log";
/// The window of the security log's own mount (the Devices and Network
/// pages keep theirs at `DISK_BUF`).
const LOG_BUF: u64 = 0x2400_0000;

/// One line of `security.log`, split for drawing.
pub struct LogLine {
    pub kind: EventKind,
    /// `YYYY-MM-DD HH:MM`.
    pub when: Text<16>,
    /// `source: text`.
    pub text: Text<160>,
}

/// The end of the security log.
pub struct Log {
    /// Newest first.
    pub lines: [Option<LogLine>; LOG_SHOWN],
    /// Events in the part that was read, by kind.
    pub counts: [u32; 4],
    /// `false` when there is no disk or no log yet.
    pub found: bool,
}

pub struct Page {
    /// `None` when securityd cannot be reached.
    pub summary: Option<Summary>,
    pub log: Log,
}

impl Page {
    pub const fn new() -> Page {
        Page {
            summary: None,
            log: Log { lines: [const { None }; LOG_SHOWN], counts: [0; 4], found: false },
        }
    }

    /// Reads the end of `FoddiOS/security.log`.
    pub fn reload_log(&mut self) {
        self.log = Log { lines: [const { None }; LOG_SHOWN], counts: [0; 4], found: false };
        let Ok(mut m) = libfoddi::fs::Mount::connect(crate::VFS, "disk", LOG_BUF) else {
            return;
        };
        let Ok(f) = m.open(LOG) else {
            m.detach();
            return;
        };
        let mut buf = [0u8; LOG_TAIL];
        let start = f.size.saturating_sub(LOG_TAIL as u64);
        let mut n = 0;
        while n < buf.len() {
            match m.read(&f, start + n as u64, &mut buf[n..]) {
                Ok(0) | Err(_) => break,
                Ok(k) => n += k,
            }
        }
        m.close(f);
        m.detach();
        self.log.found = true;
        let mut text = &buf[..n];
        if start > 0 {
            // The first line was cut by the read.
            let cut = text.iter().position(|&b| b == b'\n').map_or(text.len(), |i| i + 1);
            text = &text[cut..];
        }
        let text = core::str::from_utf8(text).unwrap_or("");
        let mut shown = 0;
        for line in text.lines().rev() {
            let Some(kind) = foddi_events::security::log_kind(line) else { continue };
            self.log.counts[kind as usize] += 1;
            if shown == LOG_SHOWN {
                continue;
            }
            let mut when = Text::new();
            let _ = when.write_str(line.get(..16).unwrap_or(""));
            let rest = line.get(21 + kind.name().len()..).unwrap_or("");
            let mut t = Text::new();
            let _ = t.write_str(rest.get(..rest.len().min(150)).unwrap_or(rest));
            self.log.lines[shown] = Some(LogLine { kind, when, text: t });
            shown += 1;
        }
    }

    /// Says what the log view shows (the boot tests look for it).
    pub fn report_log(&self) {
        let c = self.log.counts;
        if !self.log.found {
            println!("settings: security log: none yet");
            return;
        }
        println!(
            "settings: security log: {} refused, {} sign-in, {} denied, {} update",
            c[EventKind::Refused as usize],
            c[EventKind::SignIn as usize],
            c[EventKind::Denied as usize],
            c[EventKind::Update as usize]
        );
    }

    pub fn reload(&mut self) {
        self.summary = libfoddi::security::summary(SECURITY).ok().map(Summary::unpack);
    }
}

/// The History button, left of the "Security log" one.
fn history_rect(s: &Settings) -> Rect {
    let w = ui::button_width(&s.f.medium14, tr(s.lang, "settings.history"));
    Rect::new(LOG_BUTTON.x - 10 - w, LOG_BUTTON.y, w, LOG_BUTTON.h)
}

/// The catalog keys of a kind's title and advice.
fn keys(k: Kind) -> (&'static str, &'static str) {
    match k {
        Kind::Known => ("settings.security.known", "settings.security.known_do"),
        Kind::Disguised => ("settings.security.disguised", "settings.security.disguised_do"),
        Kind::Script => ("settings.security.script", "settings.security.script_do"),
        Kind::Intrusion => ("settings.security.intrusion", "settings.security.intrusion_do"),
        Kind::LanHigh => ("settings.security.lan_high", "settings.security.lan_high_do"),
        Kind::LanMedium => ("settings.security.lan_medium", "settings.security.lan_medium_do"),
        Kind::Kev => ("settings.security.kev", "settings.security.kev_do"),
        Kind::NvdCritical => ("settings.security.nvd", "settings.security.nvd_do"),
        Kind::OpenAnyone => ("settings.security.open", "settings.security.open_do"),
    }
}

impl Settings<'_> {
    pub fn security_target(&self, x: i32, y: i32) -> Option<Target> {
        if LOG_BUTTON.contains(x, y) {
            return Some(Target::SecurityLog);
        }
        history_rect(self).contains(x, y).then_some(Target::SecurityHistory)
    }

    pub fn draw_security(&self, c: &mut Canvas) {
        let f = self.f;
        let l = self.lang;
        self.title(c, tr(l, "settings.nav.security"));
        let r = SCORE_CARD;
        Self::card(c, r, State::Normal);
        let label = tr(l, "settings.security.log");
        let state = self.state(Target::SecurityLog);
        ui::button(c, &f.medium14, LOG_BUTTON, label, ButtonKind::Secondary, state);
        let Some(s) = self.security.summary else {
            let none = tr(l, "settings.security.none");
            f.regular14.draw_centered_v(c, r.x + 20, r.y, r.h, none, color::muted());
            return;
        };
        let points = score::score(&s);
        let band = score::band(points);
        let (tint, key) = match band {
            Band::Good => (color::success(), "settings.security.good"),
            Band::Fair => (color::warning(), "settings.security.fair"),
            Band::AtRisk => (color::danger(), "settings.security.at_risk"),
        };
        let mut n = Text::<8>::new();
        let _ = write!(n, "{points}");
        let w = f.medium44.width(n.as_str());
        f.medium44.draw(c, r.x + 24, r.y + 80, n.as_str(), tint);
        f.regular14.draw(
            c,
            r.x + 30 + w,
            r.y + 80,
            tr(l, "settings.security.out_of"),
            color::muted(),
        );
        let x = r.x + 160;
        f.semibold16.draw(c, x, r.y + 44, tr(l, key), tint);
        let mut count = Text::<8>::new();
        let _ = write!(count, "{}", s.findings());
        let mut buf = [0u8; 96];
        let found = tr_fmt(l, "settings.security.findings", count.as_str(), &mut buf);
        f.regular14.draw(c, x, r.y + 68, found, color::foreground());
        // What FoddiOS fixed by itself last (ADR-0061), with the History one click away.
        let mut buf = [0u8; 192];
        let line = match (s.scanned, s.probed, self.last_security_fix()) {
            (false, _, None) => tr(l, "settings.security.not_scanned"),
            (true, false, None) => tr(l, "settings.security.no_network"),
            (true, true, None) => tr(l, "settings.security.no_fix"),
            (_, _, Some(e)) => {
                let mut what = [0u8; 128];
                let what = tr_fmt(l, crate::health::action_key(&e), e.subject, &mut what);
                let mut fix = Text::<160>::new();
                let _ = write!(fix, "{} \u{2022} {what}", e.when);
                tr_fmt(l, "settings.security.last_fix", fix.as_str(), &mut buf)
            }
        };
        let button = history_rect(self);
        f.regular14.draw_wrapped(c, x, r.y + 92, r.right() - 20 - x, 18, line, color::muted());
        let label = tr(l, "settings.history");
        let state = self.state(Target::SecurityHistory);
        ui::button(c, &f.medium14, button, label, ButtonKind::Secondary, state);

        let r = LIST_CARD;
        Self::card(c, r, State::Normal);
        // The score is a rough guide, and the page says so.
        let note = tr(l, "settings.security.disclaimer");
        f.regular14.draw_wrapped(c, r.x + 4, r.bottom() + 24, r.w - 8, 18, note, color::muted());
        f.medium14.draw(
            c,
            r.x + 20,
            r.y + 30,
            tr(l, "settings.security.list"),
            color::foreground(),
        );
        // What this computer offers to the network: a fact, not a finding.
        let mut n = Text::<8>::new();
        let _ = write!(n, "{}", s.listening);
        let mut b1 = [0u8; 64];
        let listening = tr_fmt(l, "settings.security.listening", n.as_str(), &mut b1);
        let mut n = Text::<8>::new();
        let _ = write!(n, "{}", s.exposed);
        let mut b2 = [0u8; 64];
        let reachable = tr_fmt(l, "settings.security.reachable", n.as_str(), &mut b2);
        let mut line = Text::<160>::new();
        let _ = write!(line, "{listening} \u{2022} {reachable}");
        let w = f.regular14.width(line.as_str());
        f.regular14.draw(c, r.right() - 20 - w, r.y + 30, line.as_str(), color::muted());
        if s.findings() == 0 {
            let clean = tr(l, "settings.security.clean");
            f.regular14.draw(c, r.x + 20, r.y + 58, clean, color::muted());
            self.icon(c, r.right() - 52, r.y + 12, icons::CHECK, true);
        }
        let rows = Kind::ALL.iter().filter(|&&k| s.count(k) > 0).take(SHOWN);
        for (i, &k) in rows.enumerate() {
            let y = r.y + 44 + i as i32 * ROW_H;
            let (title, advice) = keys(k);
            let mut head = Text::<96>::new();
            let _ = write!(head, "{} ({})", tr(l, title), s.count(k));
            c.fill_circle(r.x + 26, y + 12, 4, tint_of(k));
            f.medium14.draw(c, r.x + 40, y + 16, head.as_str(), color::foreground());
            f.regular14.draw(c, r.x + 40, y + 36, tr(l, advice), color::muted());
        }
    }
}

/// The dot before a finding: red for the urgent kinds.
fn tint_of(k: Kind) -> foddi_gfx::Color {
    match k {
        Kind::Kev | Kind::Known | Kind::LanHigh | Kind::Disguised | Kind::NvdCritical => {
            color::danger()
        }
        _ => color::warning(),
    }
}

/// The catalog key of an event kind's name.
fn event_key(k: EventKind) -> &'static str {
    match k {
        EventKind::Refused => "settings.security.log.refused",
        EventKind::SignIn => "settings.security.log.sign_in",
        EventKind::Denied => "settings.security.log.denied",
        EventKind::Update => "settings.security.log.update",
    }
}

impl Settings<'_> {
    /// Security > Security log: the latest events, newest first.
    pub fn draw_security_log(&self, c: &mut Canvas) {
        let f = self.f;
        let l = self.lang;
        self.crumb_title(c, tr(l, "settings.security.log"));
        let log = &self.security.log;
        let r = LOG_CARD;
        Self::card(c, r, State::Normal);
        let note = tr(l, "settings.security.log.note");
        f.regular14.draw_wrapped(c, r.x + 4, r.bottom() + 24, r.w - 8, 18, note, color::muted());
        let total: u32 = log.counts.iter().sum();
        if total == 0 {
            let none = tr(l, "settings.security.log.none");
            f.regular14.draw(c, r.x + 20, r.y + 30, none, color::muted());
            return;
        }
        // "3 refused · 2 sign-in · ...": only the kinds that occur.
        let mut head = Text::<160>::new();
        for k in EventKind::ALL {
            let n = log.counts[k as usize];
            if n > 0 {
                if !head.as_str().is_empty() {
                    let _ = head.write_str(" \u{2022} ");
                }
                let _ = write!(head, "{n} {}", tr(l, event_key(k)));
            }
        }
        f.medium14.draw(c, r.x + 20, r.y + 30, head.as_str(), color::foreground());
        let text_w = r.w - 40 - 172;
        for (i, e) in log.lines.iter().flatten().enumerate() {
            let y = r.y + 44 + i as i32 * LOG_ROW_H;
            let tint = match e.kind {
                EventKind::SignIn | EventKind::Update => color::danger(),
                _ => color::warning(),
            };
            c.fill_circle(r.x + 26, y + 18, 4, tint);
            f.medium14.draw(c, r.x + 40, y + 16, tr(l, event_key(e.kind)), color::foreground());
            f.regular14.draw(c, r.x + 40, y + 36, e.when.as_str(), color::muted());
            let mut end = e.text.as_str().len();
            let text = e.text.as_str();
            while end > 0 && f.regular14.width(&text[..end]) > text_w {
                end -= 1;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
            }
            f.regular14.draw(c, r.x + 212, y + 26, &text[..end], color::foreground());
        }
    }
}
