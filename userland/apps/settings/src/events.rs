//! The Events page (System > Health > Events, A1/A3): the latest events
//! of the system journal that matter (`FoddiOS/journal/events.log`,
//! ADR-0032), and the daily reports (`FoddiOS/reports`), where the AI
//! agent's diagnoses and the storage optimizer's results are kept.
//! Newest first, a page at a time. Everything is read from the disk when
//! the page opens or turns; nothing leaves the computer.

use crate::health::{family_name, fit};
use crate::{CONTENT_W, CONTENT_X, Settings, Target};
use core::fmt::Write;
use foddi_events::{Severity, journal_severity};
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Color, Rect};
use foddi_health::report::{self, Days};
use foddi_locale::{Text, tr};
use libfoddi::fs::{FileInfo, Mount};
use libfoddi::println;

const EVENTS: &str = "FoddiOS/journal/events.log";
/// How much of the end of a file is read.
const TAIL: usize = 32 * 1024;
/// The text of the journal's end, or of the day's report.
static mut TEXT: [u8; TAIL] = [0; TAIL];

const SEG: Rect = Rect::new(CONTENT_X, 78, 252, 34);
const CARD: Rect = Rect::new(CONTENT_X, 122, CONTENT_W, SHOWN as i32 * ROW_H + 16);
const ROW_H: i32 = 46;
/// Events on a page.
const SHOWN: usize = 10;
const LINE_H: i32 = 19;

pub struct Page {
    /// The daily reports are shown, not the events.
    reports: bool,
    /// Events: the pages turned. Reports: the entries skipped in the day.
    skip: usize,
    /// Bytes of `TEXT` in use.
    len: usize,
    /// Events or report entries in the text.
    count: usize,
    /// The day shown, and the days with a report before and after it.
    days: Days,
}

impl Page {
    pub const fn new() -> Page {
        Page {
            reports: false,
            skip: 0,
            len: 0,
            count: 0,
            days: Days { day: 0, older: 0, newer: 0 },
        }
    }

    fn text(&self) -> &str {
        // SAFETY: Settings has one thread, and TEXT is written only by
        // `read_tail`, whose caller holds `&mut Page`.
        let text = unsafe { &*core::ptr::addr_of!(TEXT) };
        let text = &text[..self.len];
        // A character cut at the end of the file spoils only what follows.
        match core::str::from_utf8(text) {
            Ok(t) => t,
            Err(e) => core::str::from_utf8(&text[..e.valid_up_to()]).unwrap_or(""),
        }
    }

    /// Reads the end of a file, from the start of a line.
    fn read_tail(&mut self, m: &mut Mount, path: &str) {
        self.len = 0;
        // SAFETY: as in `text`; `&mut self` means nobody reads it now.
        let text = unsafe { &mut *core::ptr::addr_of_mut!(TEXT) };
        let Ok(f) = m.open(path) else { return };
        let from = f.size.saturating_sub(TAIL as u64);
        let mut n = 0;
        while n < TAIL {
            match m.read(&f, from + n as u64, &mut text[n..]) {
                Ok(0) | Err(_) => break,
                Ok(k) => n += k,
            }
        }
        m.close(f);
        let start = if from > 0 {
            text[..n].iter().position(|&b| b == b'\n').map_or(n, |p| p + 1)
        } else {
            0
        };
        text.copy_within(start..n, 0);
        self.len = n - start;
    }

    /// Reads the report of the day shown, at its newest entry.
    fn load_day(&mut self, m: &mut Mount) {
        let d = self.days.day;
        let mut path = Text::<40>::new();
        let _ = write!(
            path,
            "{}/{:04}-{:02}-{:02}.txt",
            report::DIR,
            d / 10_000,
            d / 100 % 100,
            d % 100
        );
        self.read_tail(m, path.as_str());
        self.count = report::entries(self.text()).count();
        self.skip = 0;
    }

    /// Finds the neighbours of `day`, or of the newest one when it is 0.
    fn find_days(&mut self, m: &mut Mount, day: u32) {
        self.days = Days { day, ..Days::default() };
        let Ok(dir) = m.open(report::DIR) else { return };
        if day == 0 {
            each_day(m, &dir, |d| self.days.day = self.days.day.max(d));
        }
        each_day(m, &dir, |d| self.days.see(d));
        m.close(dir);
    }
}

fn each_day(m: &mut Mount, dir: &FileInfo, mut f: impl FnMut(u32)) {
    let mut i = 0;
    while let Ok(Some(e)) = m.read_dir(dir, i) {
        if let Some(d) = report::date(e.name()) {
            f(d);
        }
        i += 1;
    }
}

/// The lines of the journal worth showing, newest first.
fn events(text: &str) -> impl Iterator<Item = (Severity, &str)> {
    text.lines().rev().filter_map(|l| Some((journal_severity(l)?, l)))
}

fn tint(s: Severity) -> Color {
    match s {
        Severity::Critical | Severity::Error => color::danger(),
        Severity::Warning => color::warning(),
        _ => color::muted(),
    }
}

/// The buttons that turn the page: 0 towards older, 1 towards newer.
fn turn_rect(s: &Settings, i: usize) -> Rect {
    let w = |key| ui::button_width(&s.f.medium14, tr(s.lang, key));
    let (older, newer) = (w("settings.events.older"), w("settings.events.newer"));
    let newer_x = CARD.right() - newer;
    match i {
        0 => Rect::new(newer_x - 10 - older, SEG.y, older, SEG.h),
        _ => Rect::new(newer_x, SEG.y, newer, SEG.h),
    }
}

impl Settings<'_> {
    /// Reads what the page shows and says it (the boot tests look for it).
    pub fn load_events(&mut self) {
        let p = &mut self.events;
        (p.skip, p.len, p.count) = (0, 0, 0);
        match crate::disk() {
            Ok(mut m) if !p.reports => {
                p.read_tail(&mut m, EVENTS);
                p.count = events(p.text()).count();
            }
            Ok(mut m) => {
                p.find_days(&mut m, 0);
                p.load_day(&mut m);
            }
            Err(e) => println!("settings: events: no disk: error {e}"),
        }
        let p = &self.events;
        if p.reports {
            println!("settings: events: {} report entries on the last day", p.count);
        } else {
            println!("settings: events: {} in the journal", p.count);
        }
    }

    /// Whether the page can turn towards older (0) or newer (1).
    fn can_turn(&self, i: usize) -> bool {
        let p = &self.events;
        match (p.reports, i) {
            (false, 0) => (p.skip + 1) * SHOWN < p.count,
            (true, 0) => p.skip + 1 < p.count || p.days.older != 0,
            (false, _) => p.skip > 0,
            (true, _) => p.skip > 0 || p.days.newer != 0,
        }
    }

    pub fn events_click(&mut self, t: Target) {
        match t {
            Target::EventsTab(i) => {
                self.events.reports = i == 1;
                self.load_events();
            }
            Target::EventsTurn(i) if self.can_turn(i) => {
                let p = &mut self.events;
                let day = if i == 0 { p.days.older } else { p.days.newer };
                if i == 0 && (!p.reports || p.skip + 1 < p.count) {
                    p.skip += 1;
                } else if i == 1 && p.skip > 0 {
                    p.skip -= 1;
                } else if let Ok(mut m) = crate::disk() {
                    p.find_days(&mut m, day);
                    p.load_day(&mut m);
                    // Going forward, the oldest entry of the next day comes first.
                    p.skip = if i == 0 { 0 } else { p.count.saturating_sub(1) };
                }
            }
            _ => {}
        }
    }

    pub fn events_target(&self, x: i32, y: i32) -> Option<Target> {
        if let Some(i) = ui::segments::<2>(SEG).iter().position(|s| s.contains(x, y)) {
            return Some(Target::EventsTab(i));
        }
        (0..2)
            .find(|&i| turn_rect(self, i).contains(x, y) && self.can_turn(i))
            .map(Target::EventsTurn)
    }

    pub fn draw_events(&self, c: &mut Canvas) {
        let f = self.f;
        let l = self.lang;
        self.crumb_title(c, tr(l, "settings.events"));
        let labels = [tr(l, "settings.events.events"), tr(l, "settings.events.reports")];
        let hover = (0..2).find(|&i| self.hover == Some(Target::EventsTab(i)));
        let p = &self.events;
        ui::segmented(c, &f.medium14, SEG, labels, usize::from(p.reports), hover);
        for (i, key) in ["settings.events.older", "settings.events.newer"].into_iter().enumerate() {
            let state =
                if self.can_turn(i) { self.state(Target::EventsTurn(i)) } else { State::Disabled };
            let r = turn_rect(self, i);
            ui::button(c, &f.medium14, r, tr(l, key), ButtonKind::Secondary, state);
        }
        Self::card(c, CARD, State::Normal);
        if p.count == 0 {
            let key =
                if p.reports { "settings.events.no_reports" } else { "settings.events.no_events" };
            f.regular14.draw(c, CARD.x + 20, CARD.y + 32, tr(l, key), color::muted());
        } else if p.reports {
            self.draw_report(c);
        } else {
            self.draw_event_rows(c);
        }
    }

    fn draw_event_rows(&self, c: &mut Canvas) {
        let f = self.f;
        let p = &self.events;
        let w = CARD.w - 60;
        for (i, (severity, line)) in events(p.text()).skip(p.skip * SHOWN).take(SHOWN).enumerate() {
            let y = CARD.y + 8 + i as i32 * ROW_H;
            let (when, rest) = line.split_at_checked(19).unwrap_or(("", line));
            let rest = rest.trim_start();
            let rest = rest.strip_prefix(severity.name()).unwrap_or(rest).trim_start();
            let (source, what) = rest.split_once(": ").unwrap_or(("", rest));
            // The dot already says how bad it is.
            let what = what
                .strip_prefix(severity.name())
                .and_then(|w| w.strip_prefix(": "))
                .unwrap_or(what);
            c.fill_circle(CARD.x + 26, y + 14, 4, tint(severity));
            f.medium14.draw(c, CARD.x + 40, y + 18, source, color::foreground());
            let when_x = CARD.right() - 20 - f.regular14.width(when);
            f.regular14.draw(c, when_x, y + 18, when, color::muted());
            let what = fit(what, |t| f.regular14.width(t) <= w);
            f.regular14.draw(c, CARD.x + 40, y + 37, what, color::muted());
        }
    }

    /// One entry of a day's report: the answer, then the facts it is about.
    fn draw_report(&self, c: &mut Canvas) {
        let f = self.f;
        let l = self.lang;
        let p = &self.events;
        // The entries are in the file's order, oldest first.
        let Some(e) = report::entries(p.text()).nth(p.count - 1 - p.skip) else { return };
        let mut head = Text::<160>::new();
        let d = p.days.day;
        let _ = write!(
            head,
            "{:04}-{:02}-{:02} {} \u{2022} {}",
            d / 10_000,
            d / 100 % 100,
            d % 100,
            e.time,
            family_name(l, e.family)
        );
        if let Some(by) = e.by {
            let _ = write!(head, " \u{2022} {by}");
        }
        f.medium14.draw(c, CARD.x + 20, CARD.y + 32, head.as_str(), color::foreground());
        let mut y = CARD.y + 40;
        for (text, ink) in [(e.text, color::foreground()), (e.facts, color::muted())] {
            y += 4;
            for line in text.lines() {
                f.regular14.wrap(line, CARD.w - 40, |line| {
                    y += LINE_H;
                    if y < CARD.bottom() - 10 {
                        f.regular14.draw(c, CARD.x + 20, y, line, ink);
                    }
                });
            }
        }
        if y >= CARD.bottom() - 10 {
            let more = tr(l, "settings.events.more");
            f.regular14.draw(c, CARD.x + 4, CARD.bottom() + 20, more, color::muted());
        }
    }
}
