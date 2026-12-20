//! Drawing the weather app and turning input into actions.

use alloc::format;
use alloc::string::String;
use foddi_gfx::font::Font;
use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, ButtonKind, State, color, size};
use foddi_gfx::{Canvas, Color, Rect, icon, icons};
use foddi_locale::{Lang, time, tr, tr_dyn};
use foddi_math as m;
use libfoddi::display::{Display, Event, EventKind, Surface, key};
use libfoddi::println;

use crate::api::{Place, Units, Wind};
use crate::map::{self, BaseMap, Layer, View};
use crate::net::FetchError;
use crate::{App, H, HEADER_H, Load, Page, Target, W, wmo};

// ---- layout -----------------------------------------------------------------

const PAD: i32 = 16;

fn search_rect() -> Rect {
    Rect::new(PAD, 14, 320, size::FIELD_HEIGHT)
}

fn star_rect() -> Rect {
    Rect::new(PAD + 328, 14, 34, 34)
}

fn pages_rect() -> Rect {
    Rect::new(W / 2 - 80, 14, 220, size::CONTROL_HEIGHT + 2)
}

fn units_rect() -> Rect {
    Rect::new(W - PAD - 150, 14, 150, size::CONTROL_HEIGHT + 2)
}

const ROW_H: i32 = 48;
const MAX_ROWS: usize = 8;

fn dropdown_rect(rows: usize) -> Rect {
    let s = search_rect();
    let n = rows.clamp(1, MAX_ROWS) as i32;
    Rect::new(s.x, s.bottom() + 6, 380, n * ROW_H + 12)
}

fn dropdown_row(i: usize) -> Rect {
    let d = dropdown_rect(1);
    Rect::new(d.x + 6, d.y + 6 + i as i32 * ROW_H, d.w - 12, ROW_H)
}

fn units_popup() -> Rect {
    Rect::new(W - PAD - 320, units_rect().bottom() + 6, 320, 150)
}

fn unit_temp_rect() -> Rect {
    let p = units_popup();
    Rect::new(p.x + 16, p.y + 36, p.w - 32, size::CONTROL_HEIGHT)
}

fn unit_wind_rect() -> Rect {
    let p = units_popup();
    Rect::new(p.x + 16, p.y + 104, p.w - 32, size::CONTROL_HEIGHT)
}

const HERO: Rect = Rect { x: PAD, y: HEADER_H + 12, w: 372, h: 220 };
const TILES_X: i32 = PAD + 372 + 12;
const TILE_W: i32 = (W - PAD - TILES_X - 24) / 3;
const TILE_H: i32 = (220 - 12) / 2;
const HOURLY: Rect = Rect { x: PAD, y: HEADER_H + 244, w: W - 2 * PAD, h: 190 };
const DAILY: Rect = Rect { x: PAD, y: HEADER_H + 446, w: W - 2 * PAD, h: 130 };
/// The hour-by-hour list under the 10-day row (the page scrolls to it).
const LIST_Y: i32 = DAILY.y + DAILY.h + 12;
const LIST_HEAD: i32 = 40;
const LIST_DAY: i32 = 34;
const LIST_ROW: i32 = 40;
/// The strip at the bottom with the data credit, over the scrolled page.
const FOOTER_H: i32 = 22;
const HOURS_SHOWN: usize = 24;
const HOURS_MAX: usize = 48;

fn tile(i: usize) -> Rect {
    let (col, row) = ((i % 3) as i32, (i / 3) as i32);
    Rect::new(TILES_X + col * (TILE_W + 12), HERO.y + row * (TILE_H + 12), TILE_W, TILE_H)
}

fn retry_rect(f: &Fonts, lang: Lang) -> Rect {
    let w = ui::button_width(&f.medium14, tr(lang, "weather.retry"));
    Rect::new((W - w) / 2, HEADER_H + 250, w, size::CONTROL_HEIGHT)
}

// The map's controls, in window coordinates.
fn map_rect() -> Rect {
    Rect::new(0, HEADER_H, W, H - HEADER_H)
}

fn chip_rects(f: &Fonts, lang: Lang) -> [Rect; 5] {
    let mut x = PAD;
    core::array::from_fn(|i| {
        let w = f.medium14.width(tr(lang, Layer::ALL[i].key())) + 32;
        let r = Rect::new(x, HEADER_H + 12, w, 32);
        x += w + 8;
        r
    })
}

fn zoom_in_rect() -> Rect {
    Rect::new(W - PAD - 36, HEADER_H + 12, 36, 36)
}

fn zoom_out_rect() -> Rect {
    Rect::new(W - PAD - 36, HEADER_H + 52, 36, 36)
}

fn timebar_rect() -> Rect {
    Rect::new(PAD, H - 60, W - 2 * PAD, 46)
}

fn play_rect() -> Rect {
    let t = timebar_rect();
    Rect::new(t.x + 8, t.y + 7, 32, 32)
}

/// The time line's track: (left, right, y).
fn track() -> (i32, i32, i32) {
    let t = timebar_rect();
    (t.x + 60, t.right() - 190, t.y + t.h / 2)
}

fn probe_rect(x: i32, y: i32) -> Rect {
    let (w, h) = (250, 176);
    let mut px = x + 14;
    let mut py = y - h / 2;
    if px + w > W - PAD {
        px = x - 14 - w;
    }
    py = py.clamp(HEADER_H + 56, timebar_rect().y - h - 50);
    Rect::new(px, py, w, h)
}

fn forecast_here_rect(f: &Fonts, lang: Lang, probe: Rect) -> Rect {
    let w = ui::button_width(&f.medium14, tr(lang, "weather.forecast_here"));
    Rect::new(
        probe.x + 12,
        probe.bottom() - 12 - size::CONTROL_HEIGHT,
        w.min(probe.w - 24),
        size::CONTROL_HEIGHT,
    )
}

pub fn target_at(app: &App, f: &Fonts, x: i32, y: i32) -> Option<Target> {
    if app.units_open {
        let p = units_popup();
        if p.contains(x, y) {
            if let Some(i) =
                ui::segments::<2>(unit_temp_rect()).iter().position(|r| r.contains(x, y))
            {
                return Some(Target::UnitTemp(i));
            }
            if let Some(i) =
                ui::segments::<4>(unit_wind_rect()).iter().position(|r| r.contains(x, y))
            {
                return Some(Target::UnitWind(i));
            }
            return None;
        }
    }
    if app.dropdown {
        let n = app.dropdown_rows().len().min(MAX_ROWS);
        if let Some(i) = (0..n).find(|&i| dropdown_row(i).contains(x, y)) {
            return Some(Target::Result(i));
        }
        if dropdown_rect(n).contains(x, y) {
            return None;
        }
    }
    if search_rect().contains(x, y) {
        return Some(Target::Search);
    }
    if app.place.is_some() && star_rect().contains(x, y) {
        return Some(Target::Star);
    }
    if let Some(i) = ui::segments::<2>(pages_rect()).iter().position(|r| r.contains(x, y)) {
        return Some(Target::Page(i));
    }
    if units_rect().contains(x, y) {
        return Some(Target::Units);
    }
    match app.page {
        Page::Forecast => {
            if app.place.is_some()
                && app.forecast.is_none()
                && retry_rect(f, app.lang).contains(x, y)
            {
                return Some(Target::Retry);
            }
            None
        }
        Page::Map => {
            if let Some((px, py)) = app.probe {
                let r = probe_rect(px, py + HEADER_H);
                if forecast_here_rect(f, app.lang, r).contains(x, y) {
                    return Some(Target::ForecastHere);
                }
                if r.contains(x, y) {
                    return None;
                }
            }
            if let Some(i) = chip_rects(f, app.lang).iter().position(|r| r.contains(x, y)) {
                return Some(Target::Layer(i));
            }
            if zoom_in_rect().contains(x, y) {
                return Some(Target::ZoomIn);
            }
            if zoom_out_rect().contains(x, y) {
                return Some(Target::ZoomOut);
            }
            if app.grid.is_some() {
                if play_rect().contains(x, y) {
                    return Some(Target::Play);
                }
                let (x0, x1, ty) = track();
                let n = app.hours();
                if n > 1 && x >= x0 - 8 && x <= x1 + 8 && (y - ty).abs() <= 14 {
                    let h = ((x - x0).clamp(0, x1 - x0) as i64 * (n as i64 - 1)
                        + (x1 - x0) as i64 / 2)
                        / (x1 - x0) as i64;
                    return Some(Target::Hour(h as usize));
                }
                if timebar_rect().contains(x, y) {
                    return None;
                }
            }
            if app.place.is_none() && app.map_load == Load::Idle && app.grid.is_none() {
                return None;
            }
            map_rect().contains(x, y).then_some(Target::Map)
        }
    }
}

// ---- text -------------------------------------------------------------------

fn temp(v: f64) -> String {
    if v.is_nan() {
        return String::from("–");
    }
    let r = m::round(v) as i64;
    // No "-0".
    format!("{}°", if r == 0 { 0 } else { r })
}

fn int(v: f64) -> String {
    if v.is_nan() { String::from("–") } else { format!("{}", m::round(v) as i64) }
}

fn one_decimal(v: f64, lang: Lang) -> String {
    if v.is_nan() {
        return String::from("–");
    }
    let r = m::round(v * 10.0) as i64;
    let s = format!(
        "{}{}.{}",
        if r < 0 { "-" } else { "" },
        r.unsigned_abs() / 10,
        r.unsigned_abs() % 10
    );
    if lang == Lang::Italian { s.replace('.', ",") } else { s }
}

fn precipitation(v: f64, units: Units, lang: Lang) -> String {
    if units.fahrenheit {
        let r = m::round(v * 100.0) as i64;
        let s = format!("{}.{:02} in", r / 100, r.unsigned_abs() % 100);
        return if lang == Lang::Italian { s.replace('.', ",") } else { s };
    }
    format!("{} mm", one_decimal(v, lang))
}

fn speed(v: f64, units: Units) -> String {
    format!("{} {}", int(v), units.wind.symbol())
}

/// The compass point the wind comes from.
fn compass(lang: Lang, dir: f64) -> &'static str {
    if dir.is_nan() {
        return "";
    }
    const KEYS: [&str; 8] = [
        "weather.dir.n",
        "weather.dir.ne",
        "weather.dir.e",
        "weather.dir.se",
        "weather.dir.s",
        "weather.dir.sw",
        "weather.dir.w",
        "weather.dir.nw",
    ];
    let i = (m::round(dir / 45.0) as i64).rem_euclid(8) as usize;
    tr(lang, KEYS[i])
}

fn local(t: i64, offset: i64) -> time::DateTime {
    time::utc(t + offset)
}

fn hhmm(t: i64, offset: i64) -> String {
    let d = local(t, offset);
    format!("{:02}:{:02}", d.hour, d.minute)
}

fn weekday_key(t: i64, offset: i64) -> &'static str {
    const KEYS: [&str; 7] = ["day.0", "day.1", "day.2", "day.3", "day.4", "day.5", "day.6"];
    KEYS[time::weekday((t + offset).div_euclid(86_400)) as usize]
}

fn uv_level(lang: Lang, uv: f64) -> &'static str {
    let key = match uv {
        v if v.is_nan() => return "",
        v if v < 3.0 => "weather.uv.low",
        v if v < 6.0 => "weather.uv.moderate",
        v if v < 8.0 => "weather.uv.high",
        v if v < 11.0 => "weather.uv.very_high",
        _ => "weather.uv.extreme",
    };
    tr(lang, key)
}

fn error_text(lang: Lang, e: FetchError) -> &'static str {
    tr(
        lang,
        match e {
            FetchError::NoNetwork => "weather.error.offline",
            FetchError::NotFound | FetchError::Connect(_) => "weather.error.unreachable",
            FetchError::Tls | FetchError::Protocol(_) => "weather.error.service",
        },
    )
}

// ---- shapes -----------------------------------------------------------------

/// Fills a triangle (pixel coordinates).
fn triangle(c: &mut Canvas, p: [(i32, i32); 3], col: Color) {
    let mut p = p;
    p.sort_by_key(|q| q.1);
    let [(x0, y0), (x1, y1), (x2, y2)] = p;
    let edge = |xa: i32, ya: i32, xb: i32, yb: i32, y: i32| -> i32 {
        if yb == ya { xa } else { xa + (xb - xa) * (y - ya) / (yb - ya) }
    };
    for y in y0..=y2 {
        let a = edge(x0, y0, x2, y2, y);
        let b = if y < y1 { edge(x0, y0, x1, y1, y) } else { edge(x1, y1, x2, y2, y) };
        let (l, r) = if a < b { (a, b) } else { (b, a) };
        c.fill_rect(Rect::new(l, y, r - l + 1, 1), col);
    }
}

/// An arrow centred on (cx, cy) pointing where a wind from `dir` degrees
/// blows to.
fn wind_arrow(c: &mut Canvas, cx: i32, cy: i32, r: i32, dir: f64, col: Color) {
    if dir.is_nan() {
        return;
    }
    // Blowing towards dir + 180; screen y grows downwards.
    let a = m::to_radians(dir + 180.0);
    let (s, co) = (m::sin(a), m::cos(a));
    let pt = |fx: f64, fy: f64| {
        // (fx, fy): across and along the arrow, in units of r.
        let x = cx as f64 + (fx * co + fy * s) * r as f64;
        let y = cy as f64 - (-fx * s + fy * co) * r as f64;
        (x as i32, y as i32)
    };
    triangle(c, [pt(0.0, 1.0), pt(-0.62, -0.8), pt(0.0, -0.4)], col);
    triangle(c, [pt(0.0, 1.0), pt(0.62, -0.8), pt(0.0, -0.4)], col);
}

fn centered(c: &mut Canvas, f: &Font, cx: i32, y: i32, text: &str, col: Color) {
    f.draw(c, cx - f.width(text) / 2, y, text, col);
}

// ---- drawing ----------------------------------------------------------------

pub fn draw(c: &mut Canvas, f: &Fonts, app: &App) {
    c.fill_rect(Rect::new(0, 0, W, H), color::canvas());
    match app.page {
        Page::Forecast => draw_scrolled(c, f, app),
        Page::Map => draw_map(c, f, app),
    }
    draw_header(c, f, app);
}

/// The part of the forecast page under the header, and a scroll bar when
/// the page is taller than the window.
fn draw_scrolled(c: &mut Canvas, f: &Fonts, app: &App) {
    let h = page_height(app);
    if app.page_image.len() < (W * h) as usize {
        return;
    }
    let scroll = app.page_scroll.clamp(0, h - H);
    for y in HEADER_H..H {
        let row = ((y + scroll) * W) as usize;
        c.put_row(0, y, &app.page_image[row..row + W as usize]);
    }
    if h > H {
        // The data credit stays in view while the page scrolls.
        c.fill_rect(Rect::new(0, H - FOOTER_H, W, FOOTER_H), color::canvas());
        c.fill_rect(Rect::new(0, H - FOOTER_H, W, 1), color::separator());
        draw_attribution(c, f, app);
        let view = H - HEADER_H - FOOTER_H;
        let len = (view * view / (h - HEADER_H)).max(30);
        let top = HEADER_H + (view - len) * scroll / (h - H);
        c.fill_round_rect(Rect::new(W - 7, top + 2, 4, len - 4), 2, color::control_border());
    }
}

fn draw_header(c: &mut Canvas, f: &Fonts, app: &App) {
    let lang = app.lang;
    c.fill_rect(Rect::new(0, 0, W, HEADER_H), color::canvas());
    c.fill_rect(Rect::new(0, HEADER_H - 1, W, 1), color::separator());
    let s = search_rect();
    ui::text_field(
        c,
        &f.regular14,
        s,
        &app.query,
        tr(lang, "weather.search"),
        app.focused,
        app.caret,
    );
    if !app.focused && app.query.is_empty() {
        icon::draw(c, icons::SEARCH, s.right() - 28, s.y + 8, 18, color::muted());
    }
    if app.place.is_some() {
        let r = star_rect();
        if app.hover == Some(Target::Star) {
            c.fill_round_rect(r, size::CONTROL_RADIUS, color::nav_hover());
        }
        let saved = app.is_saved();
        let col = if saved { Color::hex(0xf59e0b) } else { color::muted() };
        icon::draw_weight(c, icons::STAR, r.x + 7, r.y + 7, 20, col, if saved { 3 } else { 2 });
    }
    let pages = [tr(lang, "weather.page.forecast"), tr(lang, "weather.page.map")];
    let hover = match app.hover {
        Some(Target::Page(i)) => Some(i),
        _ => None,
    };
    ui::segmented(c, &f.medium14, pages_rect(), pages, app.page as usize, hover);
    let u = units_rect();
    let state = if app.hover == Some(Target::Units) { State::Hover } else { State::Normal };
    let label = format!("{} · {}", app.units.temp_symbol(), app.units.wind.symbol());
    ui::button(c, &f.medium14, u, &label, ButtonKind::Secondary, state);

    if app.dropdown {
        draw_dropdown(c, f, app);
    }
    if app.units_open {
        let p = units_popup();
        ui::menu_background(c, p);
        f.medium14.draw(
            c,
            p.x + 16,
            p.y + 26,
            tr(lang, "weather.units.temperature"),
            color::muted(),
        );
        let t = if app.units.fahrenheit { 1 } else { 0 };
        let hover_t = match app.hover {
            Some(Target::UnitTemp(i)) => Some(i),
            _ => None,
        };
        ui::segmented(c, &f.medium14, unit_temp_rect(), ["°C", "°F"], t, hover_t);
        f.medium14.draw(c, p.x + 16, p.y + 94, tr(lang, "weather.units.wind"), color::muted());
        let w = Wind::ALL.iter().position(|w| *w == app.units.wind).unwrap_or(0);
        let hover_w = match app.hover {
            Some(Target::UnitWind(i)) => Some(i),
            _ => None,
        };
        let labels = Wind::ALL.map(|w| w.symbol());
        ui::segmented(c, &f.medium14, unit_wind_rect(), labels, w, hover_w);
    }
}

fn draw_dropdown(c: &mut Canvas, f: &Fonts, app: &App) {
    let lang = app.lang;
    let rows = app.dropdown_rows();
    let n = rows.len().min(MAX_ROWS);
    let d = dropdown_rect(n);
    ui::menu_background(c, d);
    if n == 0 {
        let key = if app.query.is_empty() {
            "weather.no_saved"
        } else if app.searched {
            "weather.no_results"
        } else {
            "weather.press_enter"
        };
        f.regular14.draw_centered_v(c, d.x + 16, d.y + 6, ROW_H, tr(lang, key), color::muted());
        return;
    }
    for (i, p) in rows.iter().take(n).enumerate() {
        let r = dropdown_row(i);
        if app.hover == Some(Target::Result(i)) {
            c.fill_round_rect(r, size::CONTROL_RADIUS, color::nav_hover());
        }
        let glyph = if app.query.is_empty() { icons::STAR } else { icons::MAP_PIN };
        icon::draw(c, glyph, r.x + 10, r.y + 15, 18, color::muted());
        f.medium14.draw(c, r.x + 40, r.y + 21, &p.name, color::foreground());
        f.regular14.draw(c, r.x + 40, r.y + 39, &p.detail, color::muted());
    }
    if !app.query.is_empty() {
        // Search results are GeoNames data (CC BY 4.0), credited with them.
        let a = tr(lang, "weather.attribution.places");
        let ar = Rect::new(d.x, d.bottom() + 4, d.w.max(f.regular14.width(a) + 24), 24);
        ui::menu_background(c, ar);
        f.regular14.draw_centered_v(c, ar.x + 12, ar.y, ar.h, a, color::muted());
    }
}

fn draw_message(c: &mut Canvas, f: &Fonts, glyph: icon::Icon, title: &str, body: &str) {
    let cx = W / 2;
    icon::draw(c, glyph, cx - 32, HEADER_H + 90, 64, color::muted());
    centered(c, &f.medium20, cx, HEADER_H + 190, title, color::foreground());
    let mut y = HEADER_H + 218;
    f.regular14.wrap(body, 560, |line| {
        centered(c, &f.regular14, cx, y, line, color::muted());
        y += 20;
    });
}

fn draw_attribution(c: &mut Canvas, f: &Fonts, app: &App) {
    let lang = app.lang;
    let y = H - 10;
    f.regular14.draw(c, PAD, y, tr(lang, "weather.attribution"), color::muted());
    if app.updated > 0
        && let Some(fc) = &app.forecast
    {
        let text = format!("{} {}", tr(lang, "weather.updated"), hhmm(app.updated, fc.utc_offset));
        let w = f.regular14.width(&text);
        f.regular14.draw(c, W - PAD - w, y, &text, color::muted());
    }
}

fn draw_forecast(c: &mut Canvas, f: &Fonts, app: &App) {
    let lang = app.lang;
    let Some(place) = &app.place else {
        draw_message(
            c,
            f,
            icons::CLOUD_SUN,
            tr(lang, "weather.welcome"),
            tr(lang, "weather.privacy"),
        );
        draw_attribution(c, f, app);
        return;
    };
    let Some(fc) = &app.forecast else {
        match app.load {
            Load::Failed(e) => {
                draw_message(
                    c,
                    f,
                    icons::CLOUD,
                    tr(lang, "weather.error.title"),
                    error_text(lang, e),
                );
                let r = retry_rect(f, lang);
                let state =
                    if app.hover == Some(Target::Retry) { State::Hover } else { State::Normal };
                ui::button(
                    c,
                    &f.medium14,
                    r,
                    tr(lang, "weather.retry"),
                    ButtonKind::Primary,
                    state,
                );
            }
            Load::Idle => {
                draw_message(c, f, icons::CLOUD_SUN, &place.name, tr(lang, "weather.loading"))
            }
        }
        draw_attribution(c, f, app);
        return;
    };
    let units = app.units;
    let cur = &fc.current;
    let today = fc.days.first();

    // The hero: place, temperature now, conditions.
    ui::panel(c, HERO);
    f.medium20.draw(c, HERO.x + 20, HERO.y + 34, &place.name, color::foreground());
    f.regular14.draw(c, HERO.x + 20, HERO.y + 54, &place.detail, color::muted());
    let big = temp(cur.temp);
    let digits = big.trim_end_matches('°');
    let (neg, digits) = match digits.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, digits),
    };
    let mut x = HERO.x + 20;
    let base_y = HERO.y + 152;
    if neg {
        c.fill_rect(Rect::new(x, base_y - 44, 30, 9), color::foreground());
        x += 38;
    }
    x = f.clock112.draw(c, x, base_y, digits, color::foreground());
    f.medium44.draw(c, x + 2, base_y - 44, "°", color::foreground());
    let glyph = wmo::icon(cur.code, cur.day);
    icon::draw(c, glyph, HERO.right() - 100, HERO.y + 70, 76, wmo::tint(cur.code, cur.day));
    f.medium16.draw(
        c,
        HERO.x + 20,
        HERO.y + 182,
        tr(lang, wmo::description(cur.code)),
        color::foreground(),
    );
    let mut line = format!("{} {}", tr(lang, "weather.feels"), temp(cur.feels));
    if let Some(d) = today {
        let (hi, lo) = (tr(lang, "weather.max"), tr(lang, "weather.min"));
        line.push_str(&format!("  ·  {hi} {}  ·  {lo} {}", temp(d.max), temp(d.min)));
    }
    f.regular14.draw(c, HERO.x + 20, HERO.y + 204, &line, color::muted());

    // Detail tiles.
    let tile_head = |c: &mut Canvas, i: usize, glyph: icon::Icon, title: &str| {
        let r = tile(i);
        ui::panel(c, r);
        icon::draw(c, glyph, r.x + 14, r.y + 14, 16, color::nav_active_text());
        f.medium14.draw(c, r.x + 38, r.y + 27, title, color::muted());
        r
    };
    let r = tile_head(c, 0, icons::WIND, tr(lang, "weather.wind"));
    f.medium28.draw(c, r.x + 14, r.y + 68, &speed(cur.wind, units), color::foreground());
    wind_arrow(c, r.right() - 26, r.y + 56, 13, cur.wind_dir, color::primary());
    let gusts = format!(
        "{} {} · {}",
        tr(lang, "weather.gusts"),
        speed(cur.gusts, units),
        compass(lang, cur.wind_dir)
    );
    f.regular14.draw(c, r.x + 14, r.y + 92, &gusts, color::muted());

    let r = tile_head(c, 1, icons::DROPLETS, tr(lang, "weather.humidity"));
    f.medium28.draw(c, r.x + 14, r.y + 68, &format!("{}%", int(cur.humidity)), color::foreground());
    let clouds = format!("{} {}%", tr(lang, "weather.clouds"), int(cur.clouds));
    f.regular14.draw(c, r.x + 14, r.y + 92, &clouds, color::muted());

    let r = tile_head(c, 2, icons::GAUGE, tr(lang, "weather.pressure"));
    f.medium28.draw(
        c,
        r.x + 14,
        r.y + 68,
        &format!("{} hPa", int(cur.pressure)),
        color::foreground(),
    );

    let r = tile_head(c, 3, icons::UMBRELLA, tr(lang, "weather.precipitation"));
    f.medium28.draw(
        c,
        r.x + 14,
        r.y + 68,
        &precipitation(cur.precipitation, units, lang),
        color::foreground(),
    );
    if let Some(d) = today {
        let s = format!(
            "{} {} · {}%",
            tr(lang, "weather.today"),
            precipitation(d.precipitation, units, lang),
            int(d.rain_chance)
        );
        f.regular14.draw(c, r.x + 14, r.y + 92, &s, color::muted());
    }

    let r = tile_head(c, 4, icons::SUN, tr(lang, "weather.uv"));
    if let Some(d) = today {
        f.medium28.draw(c, r.x + 14, r.y + 68, &int(d.uv), color::foreground());
        f.regular14.draw(c, r.x + 14, r.y + 92, uv_level(lang, d.uv), color::muted());
    }

    let r = tile_head(c, 5, icons::SUNRISE, tr(lang, "weather.sun"));
    if let Some(d) = today {
        f.medium28.draw(
            c,
            r.x + 14,
            r.y + 68,
            &hhmm(d.sunrise, fc.utc_offset),
            color::foreground(),
        );
        let s = format!("{} {}", tr(lang, "weather.sunset"), hhmm(d.sunset, fc.utc_offset));
        f.regular14.draw(c, r.x + 14, r.y + 92, &s, color::muted());
    }

    draw_hourly(c, f, app, fc);
    draw_daily(c, f, app, fc);
    draw_hour_list(c, f, app, fc);
}

/// The height of the forecast page: the window, or more with a forecast
/// (the hour-by-hour list).
pub fn page_height(app: &App) -> i32 {
    match &app.forecast {
        Some(fc) if app.place.is_some() => list_bottom(fc) + 12 + FOOTER_H,
        _ => H,
    }
}

/// Where the hour-by-hour list ends.
fn list_bottom(fc: &crate::api::Forecast) -> i32 {
    let mut y = LIST_Y + LIST_HEAD;
    let mut day = None;
    for h in upcoming(fc) {
        let d = (h.time + fc.utc_offset).div_euclid(86_400);
        if day != Some(d) {
            day = Some(d);
            y += LIST_DAY;
        }
        y += LIST_ROW;
    }
    y + 8
}

/// The forecast page into its own image (the window shows part of it).
pub fn draw_page(c: &mut Canvas, f: &Fonts, app: &App) {
    c.fill_rect(Rect::new(0, 0, W, page_height(app)), color::canvas());
    draw_forecast(c, f, app);
}

/// Hour by hour, simpler than the strip: the hour, the sky, the
/// temperature, rain and wind on one line, with a heading for each day.
fn draw_hour_list(c: &mut Canvas, f: &Fonts, app: &App, fc: &crate::api::Forecast) {
    let lang = app.lang;
    let units = app.units;
    let bottom = list_bottom(fc);
    let p = Rect::new(PAD, LIST_Y, W - 2 * PAD, bottom - LIST_Y);
    ui::panel(c, p);
    f.medium14.draw(c, p.x + 16, p.y + 26, tr(lang, "weather.hour_by_hour"), color::muted());
    let rain = Color::hex(0x38bdf8);
    let today = (crate::now() + fc.utc_offset).div_euclid(86_400);
    let mut y = p.y + LIST_HEAD;
    let mut day = None;
    for h in upcoming(fc) {
        let d = (h.time + fc.utc_offset).div_euclid(86_400);
        if day != Some(d) {
            day = Some(d);
            let name = match d - today {
                0 => String::from(tr(lang, "weather.today")),
                1 => String::from(tr(lang, "weather.tomorrow")),
                _ => String::from(tr_dyn(lang, weekday_key(h.time, fc.utc_offset))),
            };
            let date = local(h.time, fc.utc_offset);
            let s = format!("{name} {}", date.day);
            c.fill_rect(Rect::new(p.x + 8, y + 2, p.w - 16, LIST_DAY - 4), color::nav_fill());
            f.medium14.draw_centered_v(c, p.x + 16, y + 2, LIST_DAY - 4, &s, color::foreground());
            y += LIST_DAY;
        }
        let mid = y + LIST_ROW / 2;
        let text_y = mid + 5;
        f.medium14.draw(c, p.x + 16, text_y, &hhmm(h.time, fc.utc_offset), color::foreground());
        icon::draw(c, wmo::icon(h.code, h.day), p.x + 84, mid - 11, 22, wmo::tint(h.code, h.day));
        f.regular14.draw(c, p.x + 120, text_y, tr(lang, wmo::description(h.code)), color::muted());
        let t = temp(h.temp);
        f.medium16.draw(c, p.x + 440 - f.medium16.width(&t), text_y + 1, &t, color::foreground());
        // Rain: the chance, and the amount when there is some.
        let wet = !h.rain_chance.is_nan() && h.rain_chance >= 30.0;
        let col = if wet { rain } else { color::muted() };
        icon::draw(c, icons::UMBRELLA, p.x + 490, mid - 8, 16, col);
        let mut s = format!("{}%", int(h.rain_chance));
        if h.precipitation > 0.0 {
            s.push_str(&format!(" · {}", precipitation(h.precipitation, units, lang)));
        }
        f.regular14.draw(c, p.x + 514, text_y, &s, col);
        // Wind: an arrow along the wind, the speed and where it comes from.
        wind_arrow(c, p.x + 700, mid, 8, h.wind_dir, color::primary());
        let s = format!("{} {}", speed(h.wind, units), compass(lang, h.wind_dir));
        f.regular14.draw(c, p.x + 716, text_y, &s, color::muted());
        y += LIST_ROW;
        c.fill_rect(Rect::new(p.x + 16, y - 1, p.w - 32, 1), color::separator());
    }
}

/// The hours from now on.
fn upcoming(fc: &crate::api::Forecast) -> &[crate::api::Hour] {
    let t = crate::now();
    let start = fc.hours.iter().position(|h| h.time + 3600 > t).unwrap_or(0);
    let end = (start + HOURS_MAX).min(fc.hours.len());
    &fc.hours[start..end]
}

fn draw_hourly(c: &mut Canvas, f: &Fonts, app: &App, fc: &crate::api::Forecast) {
    let lang = app.lang;
    let p = HOURLY;
    ui::panel(c, p);
    f.medium14.draw(c, p.x + 16, p.y + 24, tr(lang, "weather.next_hours"), color::muted());
    let hours = upcoming(fc);
    let scroll = app.hour_scroll.min(hours.len().saturating_sub(HOURS_SHOWN));
    let shown = &hours[scroll..(scroll + HOURS_SHOWN).min(hours.len())];
    if shown.is_empty() {
        return;
    }
    let cw = (p.w - 32) / HOURS_SHOWN as i32;
    let x_of = |i: usize| p.x + 16 + i as i32 * cw + cw / 2;
    // The temperature curve between the icons and the rain bars.
    let (lo, hi) = shown
        .iter()
        .filter(|h| !h.temp.is_nan())
        .fold((f64::MAX, f64::MIN), |(lo, hi), h| (lo.min(h.temp), hi.max(h.temp)));
    let (top, bottom) = (p.y + 92, p.y + 126);
    let y_of = |t: f64| {
        if hi - lo < 0.5 {
            (top + bottom) / 2
        } else {
            bottom - ((t - lo) / (hi - lo) * (bottom - top) as f64) as i32
        }
    };
    for (i, h) in shown.iter().enumerate() {
        let x = x_of(i);
        let label = if i == 0 && scroll == 0 {
            String::from(tr(lang, "weather.now"))
        } else {
            format!("{:02}", local(h.time, fc.utc_offset).hour)
        };
        centered(c, &f.regular14, x, p.y + 50, &label, color::muted());
        icon::draw(c, wmo::icon(h.code, h.day), x - 10, p.y + 58, 20, wmo::tint(h.code, h.day));
        if i + 1 < shown.len() && !h.temp.is_nan() && !shown[i + 1].temp.is_nan() {
            let (x0, y0) = (x as i64, y_of(h.temp) as i64);
            let (x1, y1) = (x_of(i + 1) as i64, y_of(shown[i + 1].temp) as i64);
            for dy in 0..2 {
                map::line(
                    c,
                    x0 << 16,
                    (y0 + dy) << 16,
                    x1 << 16,
                    (y1 + dy) << 16,
                    color::primary(),
                    255,
                );
            }
        }
        if !h.temp.is_nan() {
            let y = y_of(h.temp);
            c.fill_circle(x, y, 3, color::primary());
            if i % 2 == 0 {
                centered(c, &f.medium14, x, y - 8, &temp(h.temp), color::foreground());
            }
        }
        // Rain: a bar for the amount, the chance below it.
        let mm = if app.units.fahrenheit { h.precipitation * 25.4 } else { h.precipitation };
        if mm > 0.0 {
            let bh = ((mm / 4.0).min(1.0) * 30.0) as i32 + 2;
            c.fill_round_rect(Rect::new(x - 7, p.y + 164 - bh, 14, bh), 3, Color::hex(0x38bdf8));
        }
        if i % 2 == 0 && !h.rain_chance.is_nan() {
            let s = format!("{}%", int(h.rain_chance));
            let col = if h.rain_chance >= 50.0 { Color::hex(0x38bdf8) } else { color::muted() };
            centered(c, &f.regular14, x, p.y + 182, &s, col);
        }
    }
    c.fill_rect(Rect::new(p.x + 16, p.y + 165, p.w - 32, 1), color::separator());
}

fn draw_daily(c: &mut Canvas, f: &Fonts, app: &App, fc: &crate::api::Forecast) {
    let lang = app.lang;
    let p = DAILY;
    ui::panel(c, p);
    let n = fc.days.len().min(crate::api::DAYS);
    if n == 0 {
        return;
    }
    let cw = (p.w - 16) / n as i32;
    let (lo, hi) = fc.days[..n].iter().fold((f64::MAX, f64::MIN), |(lo, hi), d| {
        (
            if d.min.is_nan() { lo } else { lo.min(d.min) },
            if d.max.is_nan() { hi } else { hi.max(d.max) },
        )
    });
    for (i, d) in fc.days[..n].iter().enumerate() {
        let x = p.x + 8 + i as i32 * cw;
        let cx = x + cw / 2;
        let name = if i == 0 {
            tr(lang, "weather.today")
        } else {
            tr_dyn(lang, weekday_key(d.time, 43_200))
        };
        centered(c, &f.medium14, cx, p.y + 24, name, color::foreground());
        icon::draw(c, wmo::icon(d.code, true), cx - 12, p.y + 34, 24, wmo::tint(d.code, true));
        // The day's range on a bar shared by all days.
        let bar = Rect::new(x + 14, p.y + 70, cw - 28, 4);
        c.fill_round_rect(bar, 2, color::nav_fill());
        if hi > lo && !d.min.is_nan() && !d.max.is_nan() {
            let a = bar.x + ((d.min - lo) / (hi - lo) * bar.w as f64) as i32;
            let b = bar.x + ((d.max - lo) / (hi - lo) * bar.w as f64) as i32;
            c.fill_round_rect(Rect::new(a, bar.y, (b - a).max(4), 4), 2, color::primary());
        }
        centered(c, &f.medium16, cx, p.y + 96, &temp(d.max), color::foreground());
        centered(c, &f.regular14, cx, p.y + 114, &temp(d.min), color::muted());
        if d.rain_chance >= 20.0 {
            // The chance of rain beside the icon.
            let s = format!("{}%", int(d.rain_chance));
            f.regular14.draw(c, cx + 16, p.y + 52, &s, Color::hex(0x38bdf8));
        }
    }
}

pub fn draw_cities(c: &mut Canvas, fonts: &Font, base: &BaseMap, v: &View) {
    // More places as the map zooms in; the most important first.
    let max_rank = match v.scale {
        s if s < 8.0 => 1,
        s if s < 16.0 => 3,
        s if s < 40.0 => 4,
        s if s < 80.0 => 6,
        s if s < 140.0 => 8,
        _ => 10,
    };
    let mut taken: alloc::vec::Vec<Rect> = alloc::vec::Vec::new();
    for rank in 0..=max_rank {
        for city in base.cities.iter().filter(|c| c.rank == rank) {
            let (x, y) = v.to_screen(city.lon as f64 / 100.0, city.lat as f64 / 100.0);
            if x < 0 || y < 0 || x >= v.w || y >= v.h {
                continue;
            }
            let w = fonts.width(city.name);
            let r = Rect::new(x - 3, y - 14, w + 12, 18);
            if taken.iter().any(|t| t.intersect(&r).w > 0 && t.intersect(&r).h > 0) {
                continue;
            }
            taken.push(r);
            c.fill_circle(x, y, 2, Color::hex(0xffffff));
            fonts.draw(c, x + 6, y + 5, city.name, Color::hex(0x000000));
            fonts.draw(c, x + 5, y + 4, city.name, Color::hex(0xf1f5f9));
        }
    }
}

fn draw_map(c: &mut Canvas, f: &Fonts, app: &App) {
    let lang = app.lang;
    let mr = map_rect();
    // The map image, shifted while it is being dragged.
    let (dx, dy) = match app.drag {
        Some((_, _, start)) if app.dragged => {
            let (ox, oy) = start.to_screen(app.view.lon, app.view.lat);
            (start.w / 2 - ox, start.h / 2 - oy)
        }
        _ => (0, 0),
    };
    let (w, h) = (app.view.w, app.view.h);
    c.fill_rect(mr, Color::hex(0x0c1a2b));
    for y in 0..h {
        let sy = y - dy;
        if sy < 0 || sy >= h {
            continue;
        }
        let row = &app.map_image[(sy * w) as usize..((sy + 1) * w) as usize];
        let (from, to) = (0.max(-dx), w.min(w - dx));
        if to > from {
            c.put_row(from + dx, mr.y + y, &row[from as usize..to as usize]);
        }
    }
    if !app.dragged && app.layer == Layer::Wind {
        let old = c.set_clip(mr);
        app.particles.draw(c, mr.y);
        c.set_clip(old);
    }
    // The place shown on the Forecast page.
    if let Some(p) = &app.place {
        let (x, y) = app.view.to_screen(p.lon, p.lat);
        let (x, y) = (x + dx, y + dy + mr.y);
        if mr.contains(x, y) {
            c.fill_circle(x, y - 14, 9, color::primary());
            triangle(c, [(x - 7, y - 10), (x + 7, y - 10), (x, y)], color::primary());
            c.fill_circle(x, y - 14, 4, Color::hex(0xffffff));
        }
    }

    // Layer chips.
    for (i, r) in chip_rects(f, lang).into_iter().enumerate() {
        let on = app.layer == Layer::ALL[i];
        let fill = if on {
            color::primary()
        } else if app.hover == Some(Target::Layer(i)) {
            color::control_hover()
        } else {
            color::surface()
        };
        c.fill_round_rect(r, r.h / 2, fill);
        let text = if on { color::on_primary() } else { color::foreground() };
        let label = tr(lang, Layer::ALL[i].key());
        f.medium14.draw_centered_v(c, r.x + 16, r.y, r.h, label, text);
    }
    // Zoom buttons.
    for (r, t, glyph) in [
        (zoom_in_rect(), Target::ZoomIn, icons::PLUS),
        (zoom_out_rect(), Target::ZoomOut, icons::MINUS),
    ] {
        let fill = if app.hover == Some(t) { color::control_hover() } else { color::surface() };
        c.fill_round_rect(r, size::CONTROL_RADIUS, fill);
        icon::draw(c, glyph, r.x + 8, r.y + 8, 20, color::foreground());
    }
    // State of the data.
    let status = match app.map_load {
        Load::Failed(e) => Some(error_text(lang, e)),
        Load::Idle if app.grid.is_none() && app.place.is_none() => {
            Some(tr(lang, "weather.map.hint"))
        }
        Load::Idle => None,
    };
    if let Some(s) = status {
        let w = f.medium14.width(s) + 32;
        let r = Rect::new((W - w) / 2, HEADER_H + 60, w, 34);
        c.fill_round_rect(r, 17, color::surface());
        f.medium14.draw_centered_v(c, r.x + 16, r.y, r.h, s, color::foreground());
    }
    if let Some(g) = &app.grid {
        draw_legend(c, f, app);
        draw_timebar(c, f, app, g);
    }
    let a = tr(lang, "weather.attribution.map");
    let aw = f.regular14.width(a);
    let ar = Rect::new(W - PAD - aw - 16, timebar_rect().y - 30, aw + 16, 22);
    c.fill_round_rect_alpha(ar, 6, Color::hex(0x000000), 140);
    f.regular14.draw_centered_v(c, ar.x + 8, ar.y, ar.h, a, Color::hex(0xe2e8f0));
    if let Some((px, py)) = app.probe {
        draw_probe(c, f, app, px, py);
    }
}

fn draw_legend(c: &mut Canvas, f: &Fonts, app: &App) {
    let lang = app.lang;
    let ramp = app.layer.ramp();
    let r = Rect::new(PAD, timebar_rect().y - 52, 300, 44);
    c.fill_round_rect_alpha(r, 8, Color::hex(0x000000), 150);
    let bar = Rect::new(r.x + 12, r.y + 28, r.w - 24, 8);
    let (lo, hi) = (ramp[0].0, ramp[ramp.len() - 1].0);
    for x in 0..bar.w {
        let v = lo + ((hi - lo) as i64 * x as i64 / bar.w as i64) as i32;
        let (col, _) = map::ramp_color(ramp, v);
        c.fill_rect(Rect::new(bar.x + x, bar.y, 1, bar.h), col);
    }
    let units = app.units;
    let label = |v: i32| -> String {
        let x = v as f64 / 100.0;
        match app.layer {
            Layer::Temperature if units.fahrenheit => temp(x * 9.0 / 5.0 + 32.0),
            Layer::Temperature => temp(x),
            Layer::Wind => int(x * units.wind.per_kmh_milli() as f64 / 1000.0),
            Layer::Rain if units.fahrenheit => one_decimal(x / 25.4, lang),
            Layer::Rain => one_decimal(x, lang),
            Layer::Clouds => format!("{}%", int(x)),
            Layer::Pressure => int(x),
        }
    };
    let unit = match app.layer {
        Layer::Temperature => units.temp_symbol(),
        Layer::Wind => units.wind.symbol(),
        Layer::Rain if units.fahrenheit => "in/h",
        Layer::Rain => "mm/h",
        Layer::Clouds => "",
        Layer::Pressure => "hPa",
    };
    let white = Color::hex(0xe2e8f0);
    f.regular14.draw(c, bar.x, r.y + 20, &label(lo), white);
    let mid = format!("{}  {}", tr(lang, app.layer.key()), unit);
    centered(c, &f.medium14, r.x + r.w / 2, r.y + 20, &mid, white);
    let hi_s = label(hi);
    f.regular14.draw(c, bar.right() - f.regular14.width(&hi_s), r.y + 20, &hi_s, white);
}

fn draw_timebar(c: &mut Canvas, f: &Fonts, app: &App, g: &crate::api::Grid) {
    let lang = app.lang;
    let t = timebar_rect();
    c.fill_round_rect(t, 10, color::surface());
    let p = play_rect();
    let fill =
        if app.hover == Some(Target::Play) { color::primary_hover() } else { color::primary() };
    c.fill_round_rect(p, 16, fill);
    if app.playing {
        c.fill_rect(Rect::new(p.x + 11, p.y + 9, 4, 14), color::on_primary());
        c.fill_rect(Rect::new(p.x + 18, p.y + 9, 4, 14), color::on_primary());
    } else {
        triangle(
            c,
            [(p.x + 12, p.y + 8), (p.x + 12, p.y + 24), (p.x + 24, p.y + 16)],
            color::on_primary(),
        );
    }
    let (x0, x1, y) = track();
    c.fill_round_rect(Rect::new(x0, y - 2, x1 - x0, 4), 2, color::nav_fill());
    let n = g.times.len();
    if n < 2 {
        return;
    }
    let offset = app.forecast.as_ref().map_or(0, |f| f.utc_offset);
    let x_of = |h: usize| x0 + ((x1 - x0) as i64 * h as i64 / (n as i64 - 1)) as i32;
    // Day boundaries.
    for (h, &time) in g.times.iter().enumerate() {
        if local(time, offset).hour == 0 {
            let x = x_of(h);
            c.fill_rect(Rect::new(x, y - 8, 1, 16), color::control_border());
        }
    }
    let x = x_of(app.hour);
    c.fill_round_rect(Rect::new(x0, y - 2, x - x0, 4), 2, color::primary());
    c.fill_circle(x, y, 8, color::primary());
    c.fill_circle(x, y, 4, color::surface());
    if let Some(&time) = g.times.get(app.hour) {
        let label = format!("{} {}", tr_dyn(lang, weekday_key(time, offset)), hhmm(time, offset));
        f.medium16.draw_centered_v(c, x1 + 24, t.y, t.h, &label, color::foreground());
    }
}

fn draw_probe(c: &mut Canvas, f: &Fonts, app: &App, px: i32, py: i32) {
    let lang = app.lang;
    let Some(g) = &app.grid else { return };
    let Some(vals) = map::values_at(g, &app.view, app.hour, px, py) else { return };
    let (sx, sy) = (px, py + HEADER_H);
    c.fill_circle(sx, sy, 6, Color::hex(0xffffff));
    c.fill_circle(sx, sy, 4, color::primary());
    let r = probe_rect(sx, sy);
    ui::menu_background(c, r);
    let (lon, lat) = app.view.to_world(px, py);
    f.medium14.draw(c, r.x + 12, r.y + 22, &point_name(lat, lon), color::foreground());
    let units = app.units;
    let t = if units.fahrenheit { vals[1] * 9.0 / 5.0 + 32.0 } else { vals[1] };
    let wind = vals[0] * units.wind.per_kmh_milli() as f64 / 1000.0;
    let rain = if units.fahrenheit { vals[2] / 25.4 } else { vals[2] };
    let rows = [
        (icons::THERMOMETER, temp(t)),
        (icons::WIND, format!("{} · {}", speed(wind, units), compass(lang, vals[5]))),
        (icons::UMBRELLA, format!("{}/h", precipitation(rain, units, lang))),
        (icons::CLOUD, format!("{}% · {} hPa", int(vals[3]), int(vals[4]))),
    ];
    for (i, (glyph, text)) in rows.iter().enumerate() {
        let y = r.y + 34 + i as i32 * 22;
        icon::draw(c, *glyph, r.x + 12, y + 2, 14, color::muted());
        f.regular14.draw(c, r.x + 34, y + 14, text, color::foreground());
    }
    let b = forecast_here_rect(f, lang, r);
    let state = if app.hover == Some(Target::ForecastHere) { State::Hover } else { State::Normal };
    ui::button(c, &f.medium14, b, tr(lang, "weather.forecast_here"), ButtonKind::Secondary, state);
}

fn point_name(lat: f64, lon: f64) -> String {
    let ns = if lat >= 0.0 { "N" } else { "S" };
    let ew = if lon >= 0.0 { "E" } else { "W" };
    let q = |v: f64| {
        let r = m::round(m::abs(v) * 100.0) as i64;
        format!("{}.{:02}", r / 100, r % 100)
    };
    format!("{}° {}, {}° {}", q(lat), ns, q(lon), ew)
}

/// Draws the window as it is with a "Loading…" note, before a request.
pub fn draw_busy(win: &mut Surface, d: &Display, f: &Fonts, app: &App) {
    let mut c = Canvas::new(win.pixels(), W, H, W as usize);
    let s = tr(app.lang, "weather.loading");
    let w = f.medium14.width(s) + 40;
    let r = Rect::new((W - w) / 2, HEADER_H + 14, w, 34);
    c.fill_round_rect(r.inset(-1), 18, color::control_border());
    c.fill_round_rect(r, 17, color::surface());
    icon::draw(&mut c, icons::REFRESH_CW, r.x + 12, r.y + 9, 16, color::primary());
    f.medium14.draw_centered_v(&mut c, r.x + 34, r.y, r.h, s, color::foreground());
    let _ = d.present_all(win);
}

// ---- input ------------------------------------------------------------------

/// Work that needs the network: the window shows "Loading…" first.
pub enum Action {
    Search,
    Select(Place),
    Refresh,
    Grid,
    Units(Units),
}

pub enum Effect {
    None,
    Redraw,
    Busy(Action),
    Play,
}

pub fn run(app: &mut App, action: Action) {
    match action {
        Action::Search => app.search(),
        Action::Select(p) => app.select(p),
        Action::Refresh => {
            app.refresh();
            if app.page == Page::Map {
                app.ensure_grid();
            }
        }
        Action::Grid => app.ensure_grid(),
        Action::Units(u) => app.set_units(u),
    }
}

fn click(app: &mut App, f: &Fonts, t: Target, x: i32, y: i32) -> Effect {
    let _ = f;
    match t {
        Target::Search => {
            app.focused = true;
            app.dropdown = true;
            app.units_open = false;
            Effect::Redraw
        }
        Target::Result(i) => {
            let rows = app.dropdown_rows();
            match rows.get(i).cloned() {
                Some(p) => Effect::Busy(Action::Select(p)),
                None => Effect::None,
            }
        }
        Target::Star => {
            app.toggle_star();
            Effect::Redraw
        }
        Target::Page(i) => {
            let page = if i == 0 { Page::Forecast } else { Page::Map };
            app.page = page;
            println!("weather: page {page:?}");
            if page == Page::Map && app.place.is_some() {
                return Effect::Busy(Action::Grid);
            }
            Effect::Redraw
        }
        Target::Units => {
            app.units_open = !app.units_open;
            app.dropdown = false;
            Effect::Redraw
        }
        Target::UnitTemp(i) => {
            Effect::Busy(Action::Units(Units { fahrenheit: i == 1, ..app.units }))
        }
        Target::UnitWind(i) => {
            Effect::Busy(Action::Units(Units { wind: Wind::ALL[i], ..app.units }))
        }
        Target::Retry => Effect::Busy(Action::Refresh),
        Target::Layer(i) => {
            app.set_layer(Layer::ALL[i]);
            Effect::Redraw
        }
        Target::ZoomIn | Target::ZoomOut => {
            let factor = if t == Target::ZoomIn { 2.0 } else { 0.5 };
            app.view.zoom_at(factor, app.view.w / 2, app.view.h / 2);
            app.probe = None;
            Effect::Busy(Action::Grid)
        }
        Target::Play => {
            app.playing = !app.playing;
            println!("weather: {}", if app.playing { "playing" } else { "paused" });
            if app.playing { Effect::Play } else { Effect::Redraw }
        }
        Target::Hour(h) => {
            app.set_hour(h);
            Effect::Redraw
        }
        Target::ForecastHere => {
            let Some((px, py)) = app.probe else { return Effect::None };
            let (lon, lat) = app.view.to_world(px, py);
            let p = Place {
                name: point_name(lat, lon),
                detail: String::from(tr(app.lang, "weather.point")),
                lat,
                lon,
            };
            app.page = Page::Forecast;
            Effect::Busy(Action::Select(p))
        }
        Target::Map => {
            let _ = (x, y);
            Effect::Redraw
        }
    }
}

pub fn handle(app: &mut App, f: &Fonts, e: &Event) -> Effect {
    let over = if e.is(EventKind::Leave) { None } else { target_at(app, f, e.x, e.y) };
    if e.is(EventKind::MouseMove) || e.is(EventKind::Leave) {
        if let Some((sx, sy, start)) = app.drag {
            let (dx, dy) = (e.x - sx, e.y - sy);
            if dx.abs() > 3 || dy.abs() > 3 {
                app.dragged = true;
            }
            if app.dragged {
                let mut v = start;
                v.pan(dx, dy);
                app.view = v;
                return Effect::Redraw;
            }
        }
        if over != app.hover {
            app.hover = over;
            return Effect::Redraw;
        }
        return Effect::None;
    }
    if e.is(EventKind::ButtonDown) && e.code == 0 {
        app.hover = over;
        app.pressed = over;
        // A click elsewhere closes the popups.
        if !matches!(over, Some(Target::Search | Target::Result(_))) {
            app.dropdown = false;
            app.focused = false;
        }
        if !matches!(over, Some(Target::Units | Target::UnitTemp(_) | Target::UnitWind(_))) {
            app.units_open = false;
        }
        match over {
            Some(Target::Map) => {
                app.drag = Some((e.x, e.y, app.view));
                app.dragged = false;
            }
            Some(Target::Hour(h)) => app.set_hour(h),
            _ => {}
        }
        return Effect::Redraw;
    }
    if e.is(EventKind::ButtonUp) && e.code == 0 {
        let pressed = app.pressed.take();
        if let Some((_, _, _)) = app.drag.take() {
            if app.dragged {
                app.dragged = false;
                app.probe = None;
                return Effect::Busy(Action::Grid);
            }
            if app.grid.is_some() {
                app.probe = Some((e.x, e.y - HEADER_H));
                println!("weather: point at {},{}", e.x, e.y - HEADER_H);
            }
            return Effect::Redraw;
        }
        if let Some(t) = pressed.filter(|p| Some(*p) == over) {
            return click(app, f, t, e.x, e.y);
        }
        return Effect::Redraw;
    }
    if e.is(EventKind::Scroll) {
        let steps = e.code as i32;
        if app.page == Page::Map && map_rect().contains(e.x, e.y) {
            let factor = if steps > 0 { 1.0 / 1.5 } else { 1.5 };
            app.view.zoom_at(factor, e.x, e.y - HEADER_H);
            app.probe = None;
            return Effect::Busy(Action::Grid);
        }
        if app.page == Page::Forecast && e.y >= HEADER_H {
            if HOURLY.contains(e.x, e.y + app.page_scroll) {
                let max = HOURS_MAX - HOURS_SHOWN;
                app.hour_scroll =
                    (app.hour_scroll as i32 + steps * 3).clamp(0, max as i32) as usize;
                return Effect::Redraw;
            }
            let max = page_height(app) - H;
            let to = (app.page_scroll + steps * 60).clamp(0, max.max(0));
            if to != app.page_scroll {
                app.page_scroll = to;
                println!("weather: page scrolled to {to}");
                return Effect::Redraw;
            }
        }
        return Effect::None;
    }
    if e.is(EventKind::Key) {
        return typed(app, e.code);
    }
    Effect::None
}

fn typed(app: &mut App, code: u32) -> Effect {
    if app.focused {
        match key::plain(code) {
            key::ENTER => {
                if app.query.trim().is_empty() {
                    return Effect::None;
                }
                return Effect::Busy(Action::Search);
            }
            key::ESCAPE => {
                app.focused = false;
                app.dropdown = false;
            }
            key::BACKSPACE => {
                app.query.pop();
                app.searched = false;
            }
            c if code & key::CTRL == 0 => {
                if let Some(ch) = char::from_u32(c)
                    && !ch.is_control()
                    && app.query.chars().count() < 40
                {
                    app.query.push(ch);
                    app.searched = false;
                }
            }
            _ => {}
        }
        app.dropdown = true;
        return Effect::Redraw;
    }
    if app.page == Page::Map {
        let step = 80;
        let (dx, dy) = match key::plain(code) {
            key::LEFT => (step, 0),
            key::RIGHT => (-step, 0),
            key::UP => (0, step),
            key::DOWN => (0, -step),
            c => {
                let factor = match char::from_u32(c) {
                    Some('+' | '=') => 2.0,
                    Some('-') => 0.5,
                    _ => return Effect::None,
                };
                app.view.zoom_at(factor, app.view.w / 2, app.view.h / 2);
                return Effect::Busy(Action::Grid);
            }
        };
        app.view.pan(dx, dy);
        app.probe = None;
        return Effect::Busy(Action::Grid);
    }
    Effect::None
}
