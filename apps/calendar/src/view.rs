//! Draws the window: the bar at the top, the side panel and the day, week
//! and month views. Whatever can be clicked is noted down while it is
//! drawn (`Layout::hits`), the last one on top.

use alloc::string::String;
use alloc::vec::Vec;

use foddi_calendar::{DAY, Error};
use foddi_gfx::fonts::Fonts;
use foddi_gfx::icon::{self, Icon};
use foddi_gfx::ui::{self, ButtonKind, State, color, size};
use foddi_gfx::{Canvas, Color, Font, Rect, icons};
use foddi_locale::time::{civil_from_days, weekday};
use foddi_locale::tr_dyn;

use crate::form::time_text;
use crate::{App, Field, Layout, Mode, Shown, Target, dialogs, month_start};

pub const TOP_H: i32 = 60;
pub const SIDE_W: i32 = 244;
/// An hour in the day and week views.
pub const HOUR_H: i32 = 48;
/// The column with the hours.
const HOURS_W: i32 = 62;
/// An event in the month view and in the all-day strip.
const CHIP_H: i32 = 20;
const NOTE_H: i32 = 34;

pub struct Painter<'a, 'b> {
    pub c: &'a mut Canvas<'b>,
    pub f: &'a Fonts,
    pub app: &'a App,
    pub out: Layout,
}

/// `text`, cut with "…" to fit in `w`.
pub fn fit(f: &Font, text: &str, w: i32) -> String {
    if f.width(text) <= w {
        return String::from(text);
    }
    let mut s = String::from(text);
    while s.pop().is_some() {
        let short = alloc::format!("{}…", s.trim_end());
        if f.width(&short) <= w {
            return short;
        }
    }
    s
}

/// With a capital first letter: Italian months and days have none.
pub fn capital(s: &str) -> String {
    let mut it = s.chars();
    it.next().map_or(String::new(), |c| c.to_uppercase().chain(it).collect())
}

/// Black or white, whichever reads better on `c`.
pub fn ink(c: Color) -> Color {
    let light = 299 * c.r() + 587 * c.g() + 114 * c.b();
    if light > 150_000 { Color::hex(0x10_1828) } else { Color::hex(0xff_ffff) }
}

/// A name from the shared catalog, such as `month.full.12`.
pub fn name(app: &App, kind: &str, n: u32) -> String {
    let key = alloc::format!("{kind}.{n}");
    String::from(tr_dyn(app.lang, &key))
}

/// "Monday 21 December"; with the year when it is not this one.
pub fn day_text(app: &App, day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    let mut s = alloc::format!(
        "{} {d} {}",
        capital(&name(app, "day.full", weekday(day))),
        name(app, "month.full", m)
    );
    if y != civil_from_days(app.today()).0 {
        s.push_str(&alloc::format!(" {y}"));
    }
    s
}

/// "21 Dec 2026".
pub fn short_date(app: &App, day: i64) -> String {
    let (y, m, d) = civil_from_days(day);
    alloc::format!("{d} {} {y}", name(app, "month", m))
}

/// When something takes place, in words.
pub fn when_text(app: &App, all_day: bool, start: i64, end: i64) -> String {
    let first = start.div_euclid(DAY);
    let last = if all_day { (end - 1).max(start).div_euclid(DAY) } else { end.div_euclid(DAY) };
    match (all_day, first == last) {
        (true, true) => day_text(app, first),
        (true, false) => alloc::format!("{} – {}", day_text(app, first), day_text(app, last)),
        (false, true) => {
            alloc::format!("{}, {} – {}", day_text(app, first), time_text(start), time_text(end))
        }
        (false, false) => alloc::format!(
            "{}, {} – {}, {}",
            day_text(app, first),
            time_text(start),
            day_text(app, last),
            time_text(end)
        ),
    }
}

pub fn draw(c: &mut Canvas, f: &Fonts, app: &App) -> Layout {
    let mut p = Painter { c, f, app, out: Layout::default() };
    p.c.fill_rect(p.c.bounds(), color::canvas());
    p.main();
    p.side();
    p.top();
    if app.dialog.is_some() {
        dialogs::draw(&mut p);
    }
    p.out
}

/// Whether it is drawn as a bar over whole days.
fn long(s: &Shown) -> bool {
    s.all_day || s.end - s.start >= DAY
}

/// A bar over days `from..=to` (columns) in a lane.
struct Bar {
    shown: usize,
    from: i64,
    to: i64,
    lane: usize,
}

/// Puts what takes place in the `days` days from `first` in lanes, none
/// over another. With `timed`, also the events of a few hours.
fn lanes(shown: &[Shown], first: i64, days: i64, timed: bool) -> Vec<Bar> {
    let mut used: Vec<Vec<bool>> = alloc::vec![Vec::new(); days as usize];
    let mut out = Vec::new();
    for (i, s) in shown.iter().enumerate().filter(|(_, s)| timed || long(s)) {
        let from = s.start.div_euclid(DAY) - first;
        let to = if long(s) { (s.end - 1).max(s.start).div_euclid(DAY) - first } else { from };
        if to < 0 || from >= days {
            continue;
        }
        let (from, to) = (from.max(0), to.min(days - 1));
        let columns = from as usize..=to as usize;
        let free = |l: usize| used[columns.clone()].iter().all(|u| !u.get(l).unwrap_or(&false));
        let lane = (0..).find(|&l| free(l)).unwrap_or(0);
        for u in &mut used[columns] {
            u.resize(u.len().max(lane + 1), false);
            u[lane] = true;
        }
        out.push(Bar { shown: i, from, to, lane });
    }
    out
}

/// A part of an event within one day, side by side with what overlaps it.
struct Block {
    shown: usize,
    from: i64,
    to: i64,
    column: i32,
    columns: i32,
}

fn blocks(shown: &[Shown], day: i64) -> Vec<Block> {
    let (lo, hi) = (day * DAY, (day + 1) * DAY);
    let mut all: Vec<Block> = shown
        .iter()
        .enumerate()
        .filter(|(_, s)| !long(s) && s.start < hi && (s.end > lo || s.start >= lo))
        .map(|(i, s)| {
            let from = s.start.max(lo) - lo;
            // Short ones are drawn as half an hour, to be read.
            let to = (s.end.min(hi) - lo).max(from + 1800).min(DAY);
            Block { shown: i, from, to, column: 0, columns: 1 }
        })
        .collect();
    all.sort_by_key(|b| (b.from, -b.to));
    let mut start = 0;
    while start < all.len() {
        // A group: everything linked by overlaps.
        let mut ends: Vec<i64> = Vec::new();
        let mut until = all[start].to;
        let mut end = start;
        while end < all.len() && (end == start || all[end].from < until) {
            let b = &mut all[end];
            until = until.max(b.to);
            let column = ends.iter().position(|e| *e <= b.from).unwrap_or(ends.len());
            if column == ends.len() {
                ends.push(b.to);
            } else {
                ends[column] = b.to;
            }
            b.column = column as i32;
            end += 1;
        }
        all[start..end].iter_mut().for_each(|b| b.columns = ends.len() as i32);
        start = end;
    }
    all
}

impl Painter<'_, '_> {
    pub fn tr(&self, key: &'static str) -> &'static str {
        self.app.tr(key)
    }

    pub fn hit(&mut self, r: Rect, t: Target) {
        self.out.hits.push((r.intersect(&self.c.clip()), t));
    }

    pub fn state(&self, t: Target) -> State {
        let hover = self.app.hover == Some(t);
        match self.app.pressed {
            Some(p) if p == t && hover => State::Pressed,
            _ if hover => State::Hover,
            _ => State::Normal,
        }
    }

    pub fn hover(&self, t: Target) -> bool {
        self.state(t) != State::Normal
    }

    /// A button at `x`; returns its rectangle.
    pub fn button(&mut self, r: Rect, label: &str, kind: ButtonKind, t: Target) {
        ui::button(self.c, &self.f.medium14, r, label, kind, self.state(t));
        self.hit(r, t);
    }

    /// A round button with an icon.
    pub fn icon_button(&mut self, r: Rect, i: Icon, t: Target) {
        if self.hover(t) {
            self.c.fill_round_rect(r, r.h / 2, color::nav_hover());
        }
        let s = 16;
        let (x, y) = (r.x + (r.w - s) / 2, r.y + (r.h - s) / 2);
        icon::draw(self.c, i, x, y, s, color::foreground());
        self.hit(r, t);
    }

    pub fn text(&mut self, f: &Font, r: Rect, text: &str, c: Color) {
        let t = fit(f, text, r.w);
        f.draw_centered_v(self.c, r.x, r.y, r.h, &t, c);
    }

    pub fn centered(&mut self, f: &Font, r: Rect, text: &str, c: Color) {
        let x = r.x + (r.w - f.width(text)) / 2;
        f.draw_centered_v(self.c, x, r.y, r.h, text, c);
    }

    /// A text field of the dialog.
    pub fn field(&mut self, r: Rect, field: Field, hint: &str) {
        let app = self.app;
        let focused = app.focus == Some(field);
        let text = app.text(field);
        // Long texts show their end, where the caret is.
        let font = &self.f.regular14;
        let shown = if field == Field::Password {
            "•".repeat(text.chars().count().min(40))
        } else {
            String::from(text)
        };
        let mut tail = shown.as_str();
        while font.width(tail) > r.w - 24 {
            let Some(c) = tail.chars().next() else { break };
            tail = &tail[c.len_utf8()..];
        }
        ui::text_field(self.c, font, r, tail, hint, focused, app.caret);
        self.hit(r, Target::Field(field));
        self.out.fields.push(field);
    }

    // ---- top bar --------------------------------------------------------

    fn title(&self) -> String {
        let app = self.app;
        let (first, days) = app.span();
        let (y, m, d) = civil_from_days(if app.mode == Mode::Month { app.day } else { first });
        let month = |m: u32| name(app, "month.full", m);
        match app.mode {
            Mode::Month => alloc::format!("{} {y}", capital(&month(m))),
            Mode::Day => {
                let w = capital(&name(app, "day.full", weekday(first)));
                alloc::format!("{w} {d} {} {y}", month(m))
            }
            Mode::Week => {
                let (y2, m2, d2) = civil_from_days(first + days - 1);
                if y != y2 {
                    alloc::format!("{d} {} {y} – {d2} {} {y2}", month(m), month(m2))
                } else if m != m2 {
                    alloc::format!("{d} {} – {d2} {} {y}", month(m), month(m2))
                } else {
                    alloc::format!("{d} – {d2} {} {y}", month(m))
                }
            }
        }
    }

    fn top(&mut self) {
        let app = self.app;
        let f = self.f;
        let h = size::CONTROL_HEIGHT;
        let y = (TOP_H - h) / 2;
        self.c.fill_rect(Rect::new(0, 0, app.w, TOP_H), color::canvas());
        let new = self.tr("calendar.new");
        let w = ui::button_width(&f.medium14, new);
        self.button(Rect::new(16, y, SIDE_W - 32, h), new, ButtonKind::Primary, Target::New);
        let mut x = SIDE_W + 12;
        let today = self.tr("calendar.today");
        let tw = ui::button_width(&f.medium14, today).min(w.max(88));
        self.button(Rect::new(x, y, tw, h), today, ButtonKind::Secondary, Target::Today);
        x += tw + 8;
        self.icon_button(Rect::new(x, y, h, h), icons::CHEVRON_LEFT, Target::Prev);
        self.icon_button(Rect::new(x + h, y, h, h), icons::CHEVRON_RIGHT, Target::Next);
        x += 2 * h + 12;
        let modes = [Mode::Day, Mode::Week, Mode::Month];
        let seg = Rect::new(app.w - 16 - 264, y, 264, h);
        let title = self.title();
        self.text(&f.semibold18, Rect::new(x, 0, seg.x - x - 12, TOP_H), &title, color::foreground());
        let labels = ["calendar.day", "calendar.week", "calendar.month"].map(|k| self.tr(k));
        let at = modes.iter().position(|m| *m == app.mode).unwrap_or(0);
        let hover = modes.iter().position(|m| app.hover == Some(Target::Mode(*m)));
        ui::segmented(self.c, &f.medium14, seg, labels, at, hover);
        for (r, m) in ui::segments::<3>(seg).into_iter().zip(modes) {
            self.hit(r, Target::Mode(m));
        }
        self.c.fill_rect(Rect::new(0, TOP_H - 1, app.w, 1), color::separator());
    }

    // ---- side panel -----------------------------------------------------

    /// Six weeks of a month as small numbers, seven columns wide.
    /// `mark` says how to show a day: chosen, and with a dot.
    pub fn small_month(
        &mut self,
        r: Rect,
        month: (i64, u32),
        mark: impl Fn(i64) -> (bool, bool),
        targets: (Target, Target, fn(i64) -> Target),
    ) {
        let app = self.app;
        let f = self.f;
        let title = alloc::format!("{} {}", capital(&name(app, "month.full", month.1)), month.0);
        self.text(&f.medium14, Rect::new(r.x + 6, r.y, r.w - 66, 28), &title, color::foreground());
        self.icon_button(Rect::new(r.right() - 56, r.y, 28, 28), icons::CHEVRON_LEFT, targets.0);
        self.icon_button(Rect::new(r.right() - 28, r.y, 28, 28), icons::CHEVRON_RIGHT, targets.1);
        let (cw, ch) = (r.w / 7, 26);
        for i in 0..7 {
            let label = capital(&name(app, "day.min", (i as u32 + 1) % 7));
            let cell = Rect::new(r.x + i * cw, r.y + 32, cw, 20);
            self.centered(&f.regular14, cell, &label, color::muted());
        }
        let first = month_start(month);
        for i in 0..42i64 {
            let day = first + i;
            let (_, m, d) = civil_from_days(day);
            let (col, row) = ((i % 7) as i32, (i / 7) as i32);
            let cell = Rect::new(r.x + col * cw, r.y + 54 + row * ch, cw, ch);
            let (cx, cy) = (cell.x + cw / 2, cell.y + ch / 2);
            let t = (targets.2)(day);
            let (chosen, dot) = mark(day);
            let ink = if day == app.today() {
                self.c.fill_circle(cx, cy, 12, color::primary());
                color::on_primary()
            } else if chosen {
                self.c.fill_circle(cx, cy, 12, color::nav_active());
                color::nav_active_text()
            } else if m != month.1 {
                color::muted()
            } else {
                color::foreground()
            };
            if self.hover(t) && day != app.today() && !chosen {
                self.c.fill_circle(cx, cy, 12, color::nav_hover());
            }
            self.centered(&f.regular14, cell, &alloc::format!("{d}"), ink);
            if dot && day != app.today() {
                self.c.fill_circle(cx, cell.bottom() - 3, 1, color::primary());
            }
            self.hit(cell, t);
        }
    }

    fn side(&mut self) {
        let app = self.app;
        let f = self.f;
        let panel = Rect::new(0, TOP_H, SIDE_W, app.h - TOP_H);
        self.c.fill_rect(panel, color::canvas());
        self.c.fill_rect(Rect::new(SIDE_W - 1, TOP_H, 1, panel.h), color::separator());
        let view = Rect::new(0, TOP_H, SIDE_W - 1, panel.h - NOTE_H);
        let old = self.c.set_clip(view);
        let mut y = TOP_H + 12 - app.side_scroll;
        let mini = month_start(app.mini);
        self.small_month(
            Rect::new(14, y, SIDE_W - 28, 212),
            app.mini,
            |d| (d == app.day, app.mini_busy.get((d - mini) as usize) == Some(&true)),
            (Target::MiniPrev, Target::MiniNext, Target::MiniDay),
        );
        y += 226;

        let mut accounts: Vec<u32> = alloc::vec![0];
        accounts.extend(app.store.accounts.iter().map(|a| a.id));
        for id in accounts {
            let account = app.store.account(id);
            let mine = || app.store.calendars.iter().filter(move |c| c.account == id);
            if account.is_none() && mine().next().is_none() {
                continue;
            }
            let label = account.map_or(self.tr("calendar.here"), |a| &a.name);
            let head = Rect::new(20, y, SIDE_W - 40, 28);
            self.text(&f.medium14, head, label, color::muted());
            y += 28;
            if let Some(e) = account.and_then(|a| a.error) {
                // The way out is one click away.
                let again = e == Error::SignIn;
                let text = if again {
                    self.tr("calendar.sign_in_again")
                } else {
                    crate::error_text(app.lang, e)
                };
                let r = Rect::new(20, y, SIDE_W - 40, 0);
                let lines = f.regular14.line_count(text, r.w);
                let ink = if again { color::primary() } else { color::danger() };
                f.regular14.draw_wrapped(self.c, r.x, y + 13, r.w, 18, text, ink);
                if again {
                    self.hit(Rect::new(r.x, y, r.w, lines * 18), Target::Again(id));
                }
                y += lines * 18 + 6;
            }
            for c in mine() {
                let row = Rect::new(12, y, SIDE_W - 24, 30);
                let (t, menu) = (Target::Toggle(c.id), Target::CalendarMenu(c.id));
                let over = self.hover(t) || self.hover(menu);
                if over {
                    self.c.fill_round_rect(row, size::CONTROL_RADIUS, color::nav_hover());
                }
                self.hit(row, t);
                let tick = Rect::new(row.x + 8, row.y + 7, 16, 16);
                let col = Color::hex(c.color);
                self.c.fill_round_rect(tick, 4, col);
                if c.visible {
                    icon::draw(self.c, icons::CHECK, tick.x + 2, tick.y + 2, 12, ink(col));
                } else {
                    self.c.fill_round_rect(tick.inset(2), 3, color::canvas());
                }
                let text = Rect::new(tick.right() + 10, row.y, row.w - 34 - 34, row.h);
                let shade = if c.visible { color::foreground() } else { color::muted() };
                self.text(&f.regular14, text, &c.name, shade);
                let dots = Rect::new(row.right() - 30, row.y + 1, 28, 28);
                if over {
                    self.icon_button(dots, icons::ELLIPSIS, menu);
                } else if !c.writable() {
                    icon::draw(self.c, icons::LOCK, dots.x + 8, dots.y + 8, 12, color::muted());
                }
                y += 30;
            }
            y += 8;
        }
        for (i, key, t) in [
            (icons::PLUS, "calendar.add", Target::AddCalendar),
            (icons::DOWNLOAD, "calendar.import", Target::Import),
        ] {
            let row = Rect::new(12, y, SIDE_W - 24, 32);
            if self.hover(t) {
                self.c.fill_round_rect(row, size::CONTROL_RADIUS, color::nav_hover());
            }
            icon::draw(self.c, i, row.x + 8, row.y + 8, 16, color::primary());
            let text = self.tr(key);
            let r = Rect::new(row.x + 34, row.y, row.w - 40, row.h);
            self.text(&f.medium14, r, text, color::foreground());
            self.hit(row, t);
            y += 32;
        }
        self.out.max_side = (y + app.side_scroll + 8 - view.bottom()).max(0);
        self.c.set_clip(old);

        // The last thing done, or how fresh the online calendars are.
        let bar = Rect::new(0, app.h - NOTE_H, SIDE_W - 1, NOTE_H);
        self.c.fill_rect(Rect::new(0, bar.y, bar.w, 1), color::separator());
        let online = !app.store.accounts.is_empty();
        let text = if app.syncing > 0 {
            self.tr("calendar.updating")
        } else {
            app.note.as_str()
        };
        self.text(
            &f.regular14,
            Rect::new(20, bar.y, bar.w - if online { 60 } else { 32 }, bar.h),
            text,
            color::muted(),
        );
        if online {
            let r = Rect::new(bar.right() - 34, bar.y + 3, 28, 28);
            self.icon_button(r, icons::REFRESH_CW, Target::Refresh);
        }
    }

    // ---- views ----------------------------------------------------------

    fn main(&mut self) {
        match self.app.mode {
            Mode::Month => self.month(),
            _ => self.hours(),
        }
    }

    /// An event as a bar or a line of text, one lane high.
    fn chip(&mut self, i: usize, r: Rect, cut: (bool, bool)) {
        let app = self.app;
        let s = &app.shown[i];
        let col = Color::hex(s.color);
        let t = Target::Shown(i);
        let over = self.hover(t);
        let f = &self.f.regular14;
        if long(s) {
            // A bar that goes on beyond the week has a straight end there.
            let mut shape = r;
            if cut.0 {
                shape = Rect::new(shape.x - 8, shape.y, shape.w + 8, shape.h);
            }
            if cut.1 {
                shape.w += 8;
            }
            let old = self.c.set_clip(r.intersect(&self.c.clip()));
            let fill = if over { ink(col).over(col, 28) } else { col };
            self.c.fill_round_rect(shape, 5, fill);
            self.text(f, Rect::new(r.x + 8, r.y, r.w - 12, r.h), &s.title, ink(col));
            self.c.set_clip(old);
        } else {
            if over {
                self.c.fill_round_rect(r, 5, color::nav_hover());
            }
            self.c.fill_circle(r.x + 8, r.y + r.h / 2, 3, col);
            let time = time_text(s.start);
            f.draw_centered_v(self.c, r.x + 16, r.y, r.h, &time, color::muted());
            let x = r.x + 16 + f.width(&time) + 5;
            self.text(f, Rect::new(x, r.y, r.right() - x - 2, r.h), &s.title, color::foreground());
        }
        self.hit(r, t);
    }

    fn month(&mut self) {
        let app = self.app;
        let f = self.f;
        let area = Rect::new(SIDE_W, TOP_H, app.w - SIDE_W, app.h - TOP_H);
        let head = 28;
        let x = |col: i64| area.x + (area.w as i64 * col / 7) as i32;
        let y = |row: i64| area.y + head + ((area.h - head) as i64 * row / 6) as i32;
        for i in 0..7 {
            let label = capital(&name(app, "day", (i as u32 + 1) % 7));
            let r = Rect::new(x(i), area.y, x(i + 1) - x(i), head);
            self.centered(&f.medium14, r, &label, color::muted());
        }
        let first = app.span().0;
        let month = civil_from_days(app.day).1;
        for week in 0..6 {
            let start = first + week * 7;
            for col in 0..7 {
                let day = start + col;
                let cell = Rect::new(x(col), y(week), x(col + 1) - x(col), y(week + 1) - y(week));
                let (_, m, d) = civil_from_days(day);
                if self.hover(Target::DayCell(day)) {
                    self.c.fill_rect(cell, color::card_hover());
                }
                self.c.fill_rect(Rect::new(cell.x, cell.y, cell.w, 1), color::separator());
                if col > 0 {
                    self.c.fill_rect(Rect::new(cell.x, cell.y, 1, cell.h), color::separator());
                }
                self.hit(cell, Target::DayCell(day));
                let dot = Rect::new(cell.x + cell.w / 2 - 12, cell.y + 2, 24, 24);
                let t = Target::DayNumber(day);
                let text = if day == app.today() {
                    self.c.fill_round_rect(dot, 12, color::primary());
                    color::on_primary()
                } else {
                    if self.hover(t) {
                        self.c.fill_round_rect(dot, 12, color::nav_hover());
                    }
                    if m == month { color::foreground() } else { color::muted() }
                };
                self.centered(&f.medium14, dot, &alloc::format!("{d}"), text);
                self.hit(dot, t);
            }
            let top = y(week) + 28;
            let room = ((y(week + 1) - top - 2) / (CHIP_H + 2)).max(1) as usize;
            let bars = lanes(&app.shown, start, 7, true);
            // Days with more than fits end with "2 more".
            let full: Vec<bool> = (0..7)
                .map(|d| bars.iter().any(|b| b.from <= d && d <= b.to && b.lane >= room))
                .collect();
            let mut more = [0; 7];
            for b in &bars {
                let days = b.from as usize..=b.to as usize;
                if b.lane + 1 >= room && days.clone().any(|d| full[d]) {
                    days.for_each(|d| more[d] += 1);
                    continue;
                }
                let s = &app.shown[b.shown];
                let cut = (
                    s.start < (start + b.from) * DAY && b.from == 0,
                    s.end > (start + 7) * DAY && b.to == 6,
                );
                let (l, r) = (x(b.from) + 3, x(b.to + 1) - 2);
                let r = Rect::new(l, top + b.lane as i32 * (CHIP_H + 2), r - l, CHIP_H);
                self.chip(b.shown, r, cut);
            }
            for (d, n) in more.into_iter().enumerate().filter(|m| m.1 > 0) {
                let at = d as i64;
                let r = Rect::new(
                    x(at) + 3,
                    top + (room as i32 - 1) * (CHIP_H + 2),
                    x(at + 1) - x(at) - 5,
                    CHIP_H,
                );
                // Its own number again: a click opens the day.
                if self.hover(Target::DayNumber(start + at)) {
                    self.c.fill_round_rect(r, 5, color::nav_hover());
                }
                let mut buf = [0u8; 64];
                let n = alloc::format!("{n}");
                let text = foddi_locale::tr_fmt(app.lang, "calendar.more", &n, &mut buf);
                self.text(
                    &f.medium14,
                    Rect::new(r.x + 6, r.y, r.w - 8, r.h),
                    text,
                    color::muted(),
                );
                self.hit(r, Target::DayNumber(start + at));
            }
        }
    }

    /// The day and week views: whole days on top, the hours below.
    fn hours(&mut self) {
        let app = self.app;
        let f = self.f;
        let (first, days) = app.span();
        let area = Rect::new(SIDE_W + HOURS_W, TOP_H, app.w - SIDE_W - HOURS_W, app.h - TOP_H);
        let x = |col: i64| area.x + (area.w as i64 * col / days) as i32;
        // The names of the days.
        let head = if days > 1 { 56 } else { 0 };
        for d in (0..days).filter(|_| days > 1) {
            let day = first + d;
            let r = Rect::new(x(d), area.y + 4, x(d + 1) - x(d), 20);
            let today = day == app.today();
            let label = capital(&name(app, "day", weekday(day)));
            let shade = if today { color::primary() } else { color::muted() };
            self.centered(&f.medium14, r, &label, shade);
            let dot = Rect::new(r.x + r.w / 2 - 15, r.bottom(), 30, 30);
            let t = Target::DayNumber(day);
            let shade = if today {
                self.c.fill_round_rect(dot, 15, color::primary());
                color::on_primary()
            } else {
                if self.hover(t) {
                    self.c.fill_round_rect(dot, 15, color::nav_hover());
                }
                color::foreground()
            };
            let number = alloc::format!("{}", civil_from_days(day).2);
            self.centered(&f.medium20, dot, &number, shade);
            self.hit(dot, t);
        }
        // Whole days.
        let bars = lanes(&app.shown, first, days, false);
        let all = bars.iter().map(|b| b.lane + 1).max().unwrap_or(0);
        let rows = all.clamp(1, 4);
        let strip = Rect::new(area.x, area.y + head, area.w, rows as i32 * (CHIP_H + 2) + 8);
        let label = self.tr("calendar.all_day_short");
        self.centered(
            &f.regular14,
            Rect::new(SIDE_W, strip.y, HOURS_W, strip.h),
            label,
            color::muted(),
        );
        for d in 0..days {
            let r = Rect::new(x(d), strip.y, x(d + 1) - x(d), strip.h);
            if self.hover(Target::DayCell(first + d)) {
                self.c.fill_rect(r, color::card_hover());
            }
            self.hit(r, Target::DayCell(first + d));
        }
        for b in bars.iter().filter(|b| b.lane < rows) {
            let s = &app.shown[b.shown];
            let (l, r) = (x(b.from) + 2, x(b.to + 1) - 3);
            let r = Rect::new(l, strip.y + 4 + b.lane as i32 * (CHIP_H + 2), r - l, CHIP_H);
            self.chip(b.shown, r, (s.start < first * DAY, s.end > (first + days) * DAY));
        }
        // The hours.
        let top = strip.bottom();
        let grid = Rect::new(area.x, top, area.w, app.h - top);
        self.out.grid = grid;
        self.out.max_scroll = (24 * HOUR_H + 12 - grid.h).max(0);
        let line = Rect::new(SIDE_W, top - 1, app.w - SIDE_W, 1);
        self.c.fill_rect(line, color::border());
        let seen = Rect::new(SIDE_W, top, app.w - SIDE_W, grid.h);
        let old = self.c.set_clip(seen.intersect(&self.c.clip()));
        let y = |t: i64| top - app.scroll + (t * HOUR_H as i64 / 3600) as i32;
        for h in 0..=24 {
            let ly = y(h * 3600);
            self.c.fill_rect(Rect::new(area.x - 6, ly, area.w + 6, 1), color::separator());
            if h > 0 && h < 24 {
                let label = time_text(h * 3600);
                let w = f.regular14.width(&label);
                let r = Rect::new(area.x - 12 - w, ly - 9, w + 2, 18);
                self.text(&f.regular14, r, &label, color::muted());
            }
        }
        for d in 0..days {
            if days > 1 {
                self.c.fill_rect(Rect::new(x(d), top, 1, grid.h), color::separator());
            }
        }
        let bottom = y(DAY);
        self.hit(Rect::new(grid.x, y(0), grid.w, bottom - y(0)), Target::Grid);
        for d in 0..days {
            let (l, w) = (x(d) + 2, x(d + 1) - x(d) - 8);
            for b in blocks(&app.shown, first + d) {
                let cx = l + w * b.column / b.columns;
                let cw = l + w * (b.column + 1) / b.columns - cx - 2;
                let r = Rect::new(cx, y(b.from) + 1, cw, y(b.to) - y(b.from) - 2);
                self.block(b.shown, r);
            }
        }
        // Now.
        let col = app.today() - first;
        if (0..days).contains(&col) {
            let ny = y(app.wall().rem_euclid(DAY));
            self.c.fill_rect(Rect::new(x(col), ny, x(col + 1) - x(col), 2), color::danger());
            self.c.fill_circle(x(col), ny + 1, 4, color::danger());
        }
        self.c.set_clip(old);
    }

    /// An event among the hours.
    fn block(&mut self, i: usize, r: Rect) {
        let app = self.app;
        let f = self.f;
        let s = &app.shown[i];
        let t = Target::Shown(i);
        let col = Color::hex(s.color);
        let strong = if self.hover(t) { 120 } else { 84 };
        self.c.fill_round_rect(r, 6, color::canvas());
        self.c.fill_round_rect(r, 6, col.over(color::canvas(), strong));
        let old = self.c.set_clip(Rect::new(r.x, r.y, 4, r.h).intersect(&self.c.clip()));
        self.c.fill_round_rect(r, 6, col);
        self.c.set_clip(old);
        let old = self.c.set_clip(r.intersect(&self.c.clip()));
        let w = r.w - 14;
        if r.h >= 40 {
            let line = |k: i32| Rect::new(r.x + 10, r.y + 4 + k * 17, w, 17);
            self.text(&f.medium14, line(0), &s.title, color::foreground());
            let time = alloc::format!("{} – {}", time_text(s.start), time_text(s.end));
            self.text(&f.regular14, line(1), &time, color::muted());
            if r.h >= 58 && !s.place.is_empty() {
                self.text(&f.regular14, line(2), &s.place, color::muted());
            }
        } else {
            let text = alloc::format!("{}, {}", s.title, time_text(s.start));
            self.text(&f.medium14, Rect::new(r.x + 10, r.y, w, r.h), &text, color::foreground());
        }
        self.c.set_clip(old);
        self.hit(r, t);
    }
}
