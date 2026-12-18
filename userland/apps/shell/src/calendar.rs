//! The calendar flyout: a click on the taskbar clock opens it above the
//! clock. It shows the time and today's full date, the month with today
//! marked (weeks start on Monday), arrows to page through the months,
//! and a button that opens Settings on the Date & time page.

use core::fmt::Write;

use foddi_gfx::fonts::Fonts;
use foddi_gfx::icon;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Rect, icons};
use foddi_locale::{Lang, Text, time, tr, tr_dyn};
use libfoddi::display::{Display, FLAG_ALPHA, FLAG_POPUP, LAYER_TOP, Surface};
use libfoddi::syscall;

/// Shadow margin around the panel inside its surface.
const MARGIN: i32 = 16;
pub const PANEL_W: i32 = 336;
const PANEL_H: i32 = 476;
const PAD: i32 = 20;
/// The month header row and the day grid.
const MONTH_Y: i32 = 104;
const GRID_Y: i32 = MONTH_Y + 72;
const CELL_W: i32 = (PANEL_W - 2 * PAD) / 7;
const CELL_H: i32 = 36;
const NAV_BUTTON: i32 = 32;

/// What a click on the flyout hit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    Previous,
    Next,
    /// Back to the current month (the month title).
    Today,
    Settings,
}

pub struct Calendar {
    pub surface: Surface,
    pub open: bool,
    /// The month shown.
    year: i64,
    month: u32,
    hover: Option<Part>,
    pressed: Option<Part>,
}

/// Surface size.
pub const fn size() -> (i32, i32) {
    (PANEL_W + 2 * MARGIN, PANEL_H + 2 * MARGIN)
}

impl Calendar {
    pub fn new(d: &mut Display, x: i32, y: i32) -> Result<Calendar, i64> {
        let (w, h) = size();
        let surface = d.create(w, h, x, y, LAYER_TOP | FLAG_POPUP | FLAG_ALPHA, "")?;
        Ok(Calendar { surface, open: false, year: 1970, month: 1, hover: None, pressed: None })
    }

    fn today() -> time::DateTime {
        time::local(syscall::time_zone(), syscall::time_now_ms())
    }

    /// Opens on the current month, or closes.
    pub fn set_open(&mut self, d: &Display, f: &Fonts, lang: Lang, open: bool) {
        if open == self.open {
            return;
        }
        self.open = open;
        if open {
            let t = Self::today();
            (self.year, self.month) = (t.year, t.month);
            self.hover = None;
            self.pressed = None;
            self.draw(d, f, lang);
        }
        let _ = d.show(&self.surface, open);
    }

    fn prev_rect() -> Rect {
        let x = MARGIN + PANEL_W - PAD - 2 * NAV_BUTTON - 4;
        Rect::new(x, MARGIN + MONTH_Y, NAV_BUTTON, NAV_BUTTON)
    }

    fn next_rect() -> Rect {
        let x = MARGIN + PANEL_W - PAD - NAV_BUTTON;
        Rect::new(x, MARGIN + MONTH_Y, NAV_BUTTON, NAV_BUTTON)
    }

    fn title_rect() -> Rect {
        Rect::new(MARGIN + PAD - 6, MARGIN + MONTH_Y, 190, NAV_BUTTON)
    }

    fn settings_rect(f: &Fonts, lang: Lang) -> Rect {
        let label = tr(lang, "calendar.settings");
        let w = ui::button_width(&f.medium14, label) + 26;
        Rect::new(MARGIN + PAD, MARGIN + PANEL_H - PAD - 34, w, 34)
    }

    pub fn part_at(&self, f: &Fonts, lang: Lang, x: i32, y: i32) -> Option<Part> {
        if Self::prev_rect().contains(x, y) {
            Some(Part::Previous)
        } else if Self::next_rect().contains(x, y) {
            Some(Part::Next)
        } else if Self::title_rect().contains(x, y) {
            Some(Part::Today)
        } else if Self::settings_rect(f, lang).contains(x, y) {
            Some(Part::Settings)
        } else {
            None
        }
    }

    fn state(&self, p: Part) -> State {
        match (self.hover == Some(p), self.pressed == Some(p)) {
            (true, true) => State::Pressed,
            (true, false) => State::Hover,
            _ => State::Normal,
        }
    }

    /// The pointer moved: redraws when the part under it changed.
    pub fn hover(&mut self, d: &Display, f: &Fonts, lang: Lang, part: Option<Part>) {
        if part != self.hover {
            self.hover = part;
            self.draw(d, f, lang);
        }
    }

    pub fn press(&mut self, d: &Display, f: &Fonts, lang: Lang, part: Option<Part>) {
        self.pressed = part;
        self.draw(d, f, lang);
    }

    /// The button went up over `part`; returns the part clicked, after
    /// handling the month arrows itself.
    pub fn release(
        &mut self,
        d: &Display,
        f: &Fonts,
        lang: Lang,
        part: Option<Part>,
    ) -> Option<Part> {
        let pressed = self.pressed.take();
        let clicked = pressed.filter(|p| Some(*p) == part);
        match clicked {
            Some(Part::Previous) => {
                (self.year, self.month) =
                    if self.month == 1 { (self.year - 1, 12) } else { (self.year, self.month - 1) };
            }
            Some(Part::Next) => {
                (self.year, self.month) =
                    if self.month == 12 { (self.year + 1, 1) } else { (self.year, self.month + 1) };
            }
            Some(Part::Today) => {
                let t = Self::today();
                (self.year, self.month) = (t.year, t.month);
            }
            _ => {}
        }
        self.draw(d, f, lang);
        clicked
    }

    /// The month shown, for the log.
    pub fn month(&self) -> (i64, u32) {
        (self.year, self.month)
    }

    pub fn draw(&mut self, d: &Display, f: &Fonts, lang: Lang) {
        let now = Self::today();
        let (w, h) = (self.surface.width, self.surface.height);
        let states = [
            self.state(Part::Previous),
            self.state(Part::Next),
            self.state(Part::Today),
            self.state(Part::Settings),
        ];
        let (year, month) = (self.year, self.month);
        let settings = Self::settings_rect(f, lang);
        let mut c = Canvas::new_argb(self.surface.pixels(), w, h, w as usize);
        c.clear();
        let panel = Rect::new(MARGIN, MARGIN, PANEL_W, PANEL_H);
        c.drop_shadow(panel, 12, 14, 4, color::shadow(), color::shadow_alpha() * 14 / 15);
        let (glass, round) = ui::glass_panel(&mut c, panel, 12);
        let (x0, y0) = (MARGIN + PAD, MARGIN);

        // The time, large, and today's full date.
        let mut clock = Text::<8>::new();
        let _ = write!(clock, "{:02}:{:02}", now.hour, now.minute);
        f.medium44.draw(
            &mut c,
            x0,
            y0 + 20 + f.medium44.ascent,
            clock.as_str(),
            color::foreground(),
        );
        let today = time::days_from_civil(now.year, now.month, now.day);
        let mut key = Text::<16>::new();
        let _ = write!(key, "day.full.{}", time::weekday(today));
        let mut mkey = Text::<16>::new();
        let _ = write!(mkey, "month.full.{}", now.month);
        let mut date = Text::<48>::new();
        let _ = write!(
            date,
            "{} {} {} {}",
            tr_dyn(lang, key.as_str()),
            now.day,
            tr_dyn(lang, mkey.as_str()),
            now.year
        );
        f.regular14.draw(&mut c, x0, y0 + 88, date.as_str(), color::muted());
        c.fill_rect(Rect::new(MARGIN + 12, y0 + MONTH_Y - 10, PANEL_W - 24, 1), color::separator());

        // Month title (a click goes back to today's month) and arrows.
        let t = Self::title_rect();
        if matches!(states[2], State::Hover | State::Pressed) {
            c.fill_round_rect(t, 6, color::nav_hover());
        }
        let mut mkey = Text::<16>::new();
        let _ = write!(mkey, "month.full.{month}");
        let mut title = Text::<32>::new();
        let _ = write!(title, "{} {}", tr_dyn(lang, mkey.as_str()), year);
        f.semibold16.draw_centered_v(
            &mut c,
            t.x + 6,
            t.y,
            t.h,
            title.as_str(),
            color::foreground(),
        );
        for (r, glyph, state) in [
            (Self::prev_rect(), icons::CHEVRON_LEFT, states[0]),
            (Self::next_rect(), icons::CHEVRON_RIGHT, states[1]),
        ] {
            if matches!(state, State::Hover | State::Pressed) {
                c.fill_round_rect(r, 6, color::nav_hover());
            }
            icon::draw(
                &mut c,
                glyph,
                r.x + (r.w - 18) / 2,
                r.y + (r.h - 18) / 2,
                18,
                color::foreground(),
            );
        }

        // Weekday initials, Monday first.
        let wy = y0 + MONTH_Y + 44;
        for k in 0..7u32 {
            let mut key = Text::<16>::new();
            let _ = write!(key, "day.min.{}", (k + 1) % 7);
            let label = tr_dyn(lang, key.as_str());
            let lw = f.medium14.width(label);
            let cx = x0 + k as i32 * CELL_W + (CELL_W - lw) / 2;
            f.medium14.draw_centered_v(&mut c, cx, wy, 24, label, color::muted());
        }

        // The days: the grid starts on the Monday on or before the 1st.
        let first = time::days_from_civil(year, month, 1);
        let lead = (time::weekday(first) as i64 + 6) % 7;
        let start = first - lead;
        for cell in 0..42i64 {
            let day = start + cell;
            let (dy, dm, dd) = time::civil_from_days(day);
            let (row, col) = ((cell / 7) as i32, (cell % 7) as i32);
            let cx = x0 + col * CELL_W + CELL_W / 2;
            let cy = y0 + GRID_Y + row * CELL_H + CELL_H / 2;
            let mut num = Text::<4>::new();
            let _ = write!(num, "{dd}");
            let nw = f.regular14.width(num.as_str());
            let in_month = dy == year && dm == month;
            let col_text = if day == today {
                c.fill_circle(cx, cy, 15, color::primary());
                color::on_primary()
            } else if in_month {
                color::foreground()
            } else {
                color::muted()
            };
            let font = if day == today { &f.medium14 } else { &f.regular14 };
            font.draw_centered_v(&mut c, cx - nw / 2, cy - 12, 24, num.as_str(), col_text);
        }

        // Date & time settings.
        c.fill_rect(Rect::new(MARGIN + 12, settings.y - 14, PANEL_W - 24, 1), color::separator());
        let label = tr(lang, "calendar.settings");
        ui::button(&mut c, &f.medium14, settings, "", ButtonKind::Secondary, states[3]);
        let lw = 16 + 8 + f.medium14.width(label);
        let lx = settings.x + (settings.w - lw) / 2;
        icon::draw(
            &mut c,
            icons::CLOCK,
            lx,
            settings.y + (settings.h - 16) / 2,
            16,
            color::foreground(),
        );
        f.medium14.draw_centered_v(
            &mut c,
            lx + 24,
            settings.y,
            settings.h,
            label,
            color::foreground(),
        );
        let _ = d.set_glass(&self.surface, (glass.x, glass.y, glass.w, glass.h), round);
        let _ = d.present_all(&self.surface);
    }
}
