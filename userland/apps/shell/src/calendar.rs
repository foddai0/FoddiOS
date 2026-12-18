//! The calendar flyout: a click on the taskbar clock opens it above the
//! clock. Its header shows today's date (a click comes back to today);
//! below it a month, a year or a decade, paged with the up and down
//! arrows or the mouse wheel. A click on the title zooms out (month,
//! then year, then decade) and a click on a month or a year zooms back
//! in. In the month, weeks start on Monday, today is filled with the
//! accent colour, the day clicked last is ringed and days of the months
//! around are dimmed. A button at the bottom opens Settings on the Date
//! & time page.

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
const PANEL_H: i32 = 456;
const PAD: i32 = 20;
/// The date header, the navigation row and the area below it.
const HEADER_H: i32 = 56;
const NAV_Y: i32 = 68;
const NAV_BUTTON: i32 = 32;
const WEEKDAYS_Y: i32 = 108;
const DAYS_Y: i32 = 136;
const CELL_W: i32 = (PANEL_W - 2 * PAD) / 7;
const CELL_H: i32 = 40;
/// The month and year views: 4 x 4 tiles over the same area.
const TILES_Y: i32 = 112;
const TILE_W: i32 = (PANEL_W - 2 * PAD) / 4;
const TILE_H: i32 = 64;

/// What the area under the navigation row shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Month,
    Year,
    Decade,
}

/// What a click on the flyout hit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    /// The date header: back to today.
    Today,
    /// The title of the view: zoom out.
    Title,
    Previous,
    Next,
    /// A day (0..42), a month or a year (0..16) of the view.
    Cell(u8),
    Settings,
}

pub struct Calendar {
    pub surface: Surface,
    pub open: bool,
    s: Look,
}

/// What the flyout shows (kept apart from the surface, so drawing can
/// read it while the surface's pixels are borrowed).
#[derive(Clone, Copy)]
struct Look {
    view: View,
    /// The month shown (the year and decade views use the year).
    year: i64,
    month: u32,
    /// The day clicked last (days since 1970).
    selected: Option<i64>,
    hover: Option<Part>,
    pressed: Option<Part>,
}

/// Surface size.
pub const fn size() -> (i32, i32) {
    (PANEL_W + 2 * MARGIN, PANEL_H + 2 * MARGIN)
}

/// The first day of the month grid: the Monday on or before the 1st.
fn grid_start(year: i64, month: u32) -> i64 {
    let first = time::days_from_civil(year, month, 1);
    first - (time::weekday(first) as i64 + 6) % 7
}

/// The first year of the decade view.
fn decade(year: i64) -> i64 {
    year - year.rem_euclid(10)
}

impl Calendar {
    pub fn new(d: &mut Display, x: i32, y: i32) -> Result<Calendar, i64> {
        let (w, h) = size();
        let surface = d.create(w, h, x, y, LAYER_TOP | FLAG_POPUP | FLAG_ALPHA, "")?;
        Ok(Calendar {
            surface,
            open: false,
            s: Look {
                view: View::Month,
                year: 1970,
                month: 1,
                selected: None,
                hover: None,
                pressed: None,
            },
        })
    }

    fn today() -> time::DateTime {
        time::local(syscall::time_zone(), syscall::time_now_ms())
    }

    fn go_today(&mut self) {
        let t = Self::today();
        (self.s.year, self.s.month) = (t.year, t.month);
        self.s.view = View::Month;
        self.s.selected = None;
    }

    /// Opens on the current month, or closes.
    pub fn set_open(&mut self, d: &Display, f: &Fonts, lang: Lang, open: bool) {
        if open == self.open {
            return;
        }
        self.open = open;
        if open {
            self.go_today();
            self.s.hover = None;
            self.s.pressed = None;
            self.draw(d, f, lang);
        }
        let _ = d.show(&self.surface, open);
    }

    fn header_rect() -> Rect {
        Rect::new(MARGIN + 6, MARGIN + 6, PANEL_W - 12, HEADER_H - 12)
    }

    fn title_rect() -> Rect {
        Rect::new(MARGIN + PAD - 6, MARGIN + NAV_Y, 200, NAV_BUTTON)
    }

    fn prev_rect() -> Rect {
        let x = MARGIN + PANEL_W - PAD - 2 * NAV_BUTTON - 4;
        Rect::new(x, MARGIN + NAV_Y, NAV_BUTTON, NAV_BUTTON)
    }

    fn next_rect() -> Rect {
        let x = MARGIN + PANEL_W - PAD - NAV_BUTTON;
        Rect::new(x, MARGIN + NAV_Y, NAV_BUTTON, NAV_BUTTON)
    }

    fn settings_rect(f: &Fonts, lang: Lang) -> Rect {
        let label = tr(lang, "calendar.settings");
        let w = ui::button_width(&f.medium14, label) + 26;
        Rect::new(MARGIN + PAD, MARGIN + PANEL_H - PAD - 34, w, 34)
    }

    pub fn part_at(&self, f: &Fonts, lang: Lang, x: i32, y: i32) -> Option<Part> {
        if Self::header_rect().contains(x, y) {
            return Some(Part::Today);
        }
        if Self::prev_rect().contains(x, y) {
            return Some(Part::Previous);
        }
        if Self::next_rect().contains(x, y) {
            return Some(Part::Next);
        }
        if Self::title_rect().contains(x, y) {
            return Some(Part::Title);
        }
        if Self::settings_rect(f, lang).contains(x, y) {
            return Some(Part::Settings);
        }
        (0..self.s.cells())
            .find(|&i| self.s.cell_rect(i).contains(x, y))
            .map(|i| Part::Cell(i as u8))
    }

    /// The pointer moved: redraws when the part under it changed.
    pub fn hover(&mut self, d: &Display, f: &Fonts, lang: Lang, part: Option<Part>) {
        if part != self.s.hover {
            self.s.hover = part;
            self.draw(d, f, lang);
        }
    }

    pub fn press(&mut self, d: &Display, f: &Fonts, lang: Lang, part: Option<Part>) {
        self.s.pressed = part;
        self.draw(d, f, lang);
    }

    /// One page back (`-1`) or forward (`1`) in the current view.
    fn page(&mut self, step: i64) {
        match self.s.view {
            View::Month => {
                let m = self.s.year * 12 + self.s.month as i64 - 1 + step;
                (self.s.year, self.s.month) = (m.div_euclid(12), (m.rem_euclid(12) + 1) as u32);
            }
            View::Year => self.s.year += step,
            View::Decade => self.s.year += 10 * step,
        }
        self.s.year = self.s.year.clamp(1601, 9999);
    }

    /// The mouse wheel turned over the flyout: pages like the arrows
    /// (towards the user is forward).
    pub fn scroll(&mut self, d: &Display, f: &Fonts, lang: Lang, steps: i32) {
        if steps != 0 {
            self.page(steps.signum() as i64);
            self.draw(d, f, lang);
        }
    }

    fn click_cell(&mut self, i: i64) {
        match self.s.view {
            View::Month => {
                let day = grid_start(self.s.year, self.s.month) + i;
                let (y, m, _) = time::civil_from_days(day);
                (self.s.year, self.s.month) = (y, m);
                self.s.selected = Some(day);
            }
            View::Year => {
                // Tiles: the 12 months of the year, then 4 of the next.
                let m = self.s.year * 12 + i;
                (self.s.year, self.s.month) = (m.div_euclid(12), (m.rem_euclid(12) + 1) as u32);
                self.s.view = View::Month;
            }
            View::Decade => {
                self.s.year = decade(self.s.year) + i;
                self.s.view = View::Year;
            }
        }
    }

    /// The button went up over `part`; returns the part clicked, after
    /// handling the navigation itself.
    pub fn release(
        &mut self,
        d: &Display,
        f: &Fonts,
        lang: Lang,
        part: Option<Part>,
    ) -> Option<Part> {
        let pressed = self.s.pressed.take();
        let clicked = pressed.filter(|p| Some(*p) == part);
        match clicked {
            Some(Part::Previous) => self.page(-1),
            Some(Part::Next) => self.page(1),
            Some(Part::Today) => self.go_today(),
            Some(Part::Title) => {
                self.s.view = match self.s.view {
                    View::Month => View::Year,
                    View::Year | View::Decade => View::Decade,
                }
            }
            Some(Part::Cell(i)) => self.click_cell(i as i64),
            _ => {}
        }
        self.draw(d, f, lang);
        clicked
    }

    /// The view and the month shown, for the log.
    pub fn month(&self) -> (View, i64, u32) {
        (self.s.view, self.s.year, self.s.month)
    }

    pub fn draw(&mut self, d: &Display, f: &Fonts, lang: Lang) {
        let s = self.s;
        let now = Self::today();
        let today = time::days_from_civil(now.year, now.month, now.day);
        let (w, h) = (self.surface.width, self.surface.height);
        let settings = Self::settings_rect(f, lang);
        let mut c = Canvas::new_argb(self.surface.pixels(), w, h, w as usize);
        c.clear();
        let panel = Rect::new(MARGIN, MARGIN, PANEL_W, PANEL_H);
        c.drop_shadow(panel, 12, 14, 4, color::shadow(), color::shadow_alpha() * 14 / 15);
        let (glass, round) = ui::glass_panel(&mut c, panel, 12);
        let x0 = MARGIN + PAD;

        // Header: today's date.
        let header = Self::header_rect();
        s.highlight(&mut c, Part::Today, header);
        let mut key = Text::<16>::new();
        let _ = write!(key, "day.full.{}", time::weekday(today));
        let mut mkey = Text::<16>::new();
        let _ = write!(mkey, "month.full.{}", now.month);
        let mut date = Text::<48>::new();
        let _ = write!(
            date,
            "{} {} {}",
            tr_dyn(lang, key.as_str()),
            now.day,
            tr_dyn(lang, mkey.as_str())
        );
        f.semibold16.draw_centered_v(
            &mut c,
            x0,
            header.y,
            header.h,
            date.as_str(),
            color::foreground(),
        );
        c.fill_rect(Rect::new(MARGIN + 1, MARGIN + HEADER_H, PANEL_W - 2, 1), color::separator());

        // Navigation: the title zooms out, the arrows page.
        let t = Self::title_rect();
        s.highlight(&mut c, Part::Title, t);
        let mut title = Text::<40>::new();
        match s.view {
            View::Month => {
                let mut mkey = Text::<16>::new();
                let _ = write!(mkey, "month.full.{}", s.month);
                let _ = write!(title, "{} {}", tr_dyn(lang, mkey.as_str()), s.year);
            }
            View::Year => {
                let _ = write!(title, "{}", s.year);
            }
            View::Decade => {
                let d0 = decade(s.year);
                let _ = write!(title, "{} - {}", d0, d0 + 9);
            }
        }
        let tint = if s.view == View::Decade { color::muted() } else { color::foreground() };
        f.semibold16.draw_centered_v(&mut c, t.x + 6, t.y, t.h, title.as_str(), tint);
        for (r, glyph, part) in [
            (Self::prev_rect(), icons::CHEVRON_UP, Part::Previous),
            (Self::next_rect(), icons::CHEVRON_DOWN, Part::Next),
        ] {
            s.highlight(&mut c, part, r);
            icon::draw(
                &mut c,
                glyph,
                r.x + (r.w - 18) / 2,
                r.y + (r.h - 18) / 2,
                18,
                color::foreground(),
            );
        }

        match s.view {
            View::Month => s.draw_month(&mut c, f, lang, today),
            View::Year => s.draw_tiles(&mut c, f, lang, now.year, now.month),
            View::Decade => s.draw_tiles(&mut c, f, lang, now.year, now.month),
        }

        // Date & time settings.
        c.fill_rect(Rect::new(MARGIN + 1, settings.y - 14, PANEL_W - 2, 1), color::separator());
        let label = tr(lang, "calendar.settings");
        ui::button(
            &mut c,
            &f.medium14,
            settings,
            "",
            ButtonKind::Secondary,
            s.state(Part::Settings),
        );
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

impl Look {
    /// Cell `i` of the current view.
    fn cell_rect(&self, i: i32) -> Rect {
        match self.view {
            View::Month => Rect::new(
                MARGIN + PAD + (i % 7) * CELL_W,
                MARGIN + DAYS_Y + (i / 7) * CELL_H,
                CELL_W,
                CELL_H,
            ),
            View::Year | View::Decade => Rect::new(
                MARGIN + PAD + (i % 4) * TILE_W,
                MARGIN + TILES_Y + (i / 4) * TILE_H,
                TILE_W,
                TILE_H,
            ),
        }
    }

    fn cells(&self) -> i32 {
        if self.view == View::Month { 42 } else { 16 }
    }

    fn state(&self, p: Part) -> State {
        match (self.hover == Some(p), self.pressed == Some(p)) {
            (true, true) => State::Pressed,
            (true, false) => State::Hover,
            _ => State::Normal,
        }
    }

    /// A hover or pressed background for `part` in `r`.
    fn highlight(&self, c: &mut Canvas, part: Part, r: Rect) {
        if matches!(self.state(part), State::Hover | State::Pressed) {
            c.fill_round_rect(r, 6, color::nav_hover());
        }
    }

    fn draw_month(&self, c: &mut Canvas, f: &Fonts, lang: Lang, today: i64) {
        let x0 = MARGIN + PAD;
        // Weekday initials, Monday first.
        for k in 0..7u32 {
            let mut key = Text::<16>::new();
            let _ = write!(key, "day.min.{}", (k + 1) % 7);
            let label = tr_dyn(lang, key.as_str());
            let lw = f.medium14.width(label);
            let cx = x0 + k as i32 * CELL_W + (CELL_W - lw) / 2;
            f.medium14.draw_centered_v(c, cx, MARGIN + WEEKDAYS_Y, 24, label, color::muted());
        }
        let start = grid_start(self.year, self.month);
        for i in 0..42 {
            let day = start + i as i64;
            let (dy, dm, dd) = time::civil_from_days(day);
            let r = self.cell_rect(i);
            let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
            let in_month = dy == self.year && dm == self.month;
            let hovered = matches!(self.state(Part::Cell(i as u8)), State::Hover | State::Pressed);
            if day == today {
                c.fill_circle(cx, cy, 17, color::primary());
            } else if hovered {
                c.fill_circle(cx, cy, 17, color::nav_hover());
            }
            if self.selected == Some(day) && day != today {
                c.stroke_round_rect(Rect::new(cx - 17, cy - 17, 34, 34), 17, 2, color::primary());
            }
            let tint = if day == today {
                color::on_primary()
            } else if in_month {
                color::foreground()
            } else {
                color::muted()
            };
            let mut num = Text::<4>::new();
            let _ = write!(num, "{dd}");
            let font = if day == today { &f.medium14 } else { &f.regular14 };
            let nw = font.width(num.as_str());
            font.draw_centered_v(c, cx - nw / 2, cy - 12, 24, num.as_str(), tint);
        }
    }

    /// The year view (12 months and 4 of the next year) or the decade
    /// view (10 years and the 6 after them).
    fn draw_tiles(&self, c: &mut Canvas, f: &Fonts, lang: Lang, year_now: i64, month_now: u32) {
        for i in 0..16 {
            let r = self.cell_rect(i);
            let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
            let mut label = Text::<16>::new();
            let (current, inside) = match self.view {
                View::Year => {
                    let m = self.year * 12 + i as i64;
                    let (y, mo) = (m.div_euclid(12), (m.rem_euclid(12) + 1) as u32);
                    let mut key = Text::<16>::new();
                    let _ = write!(key, "month.{mo}");
                    let _ = write!(label, "{}", tr_dyn(lang, key.as_str()));
                    (y == year_now && mo == month_now, y == self.year)
                }
                _ => {
                    let y = decade(self.year) + i as i64;
                    let _ = write!(label, "{y}");
                    (y == year_now, i < 10)
                }
            };
            let hovered = matches!(self.state(Part::Cell(i as u8)), State::Hover | State::Pressed);
            if current {
                c.fill_circle(cx, cy, 26, color::primary());
            } else if hovered {
                c.fill_circle(cx, cy, 26, color::nav_hover());
            }
            let tint = if current {
                color::on_primary()
            } else if inside {
                color::foreground()
            } else {
                color::muted()
            };
            let lw = f.regular14.width(label.as_str());
            f.regular14.draw_centered_v(c, cx - lw / 2, cy - 12, 24, label.as_str(), tint);
        }
    }
}
