//! The dialogs: an event, its form, adding and connecting calendars.

use alloc::string::String;
use alloc::vec::Vec;

use foddi_gfx::icon::{self, Icon};
use foddi_gfx::ui::{self, ButtonKind, color, size};
use foddi_gfx::{Color, Rect, icons};
use foddi_locale::tr_fmt;

use crate::store::Kind;
use crate::view::{self, Painter};
use crate::{COLORS, Connecting, Dialog, Field, Found, Picked, SERVICES, Service, Target};
use foddi_calendar::form::{ALARMS, Drop as List, Form, REPEATS, Repeat};

const PAD: i32 = 24;
const FIELD_H: i32 = size::FIELD_HEIGHT;
const BUTTON_H: i32 = size::CONTROL_HEIGHT;
const LINE: i32 = 19;

pub fn draw(p: &mut Painter) {
    let app = p.app;
    let Some(d) = &app.dialog else { return };
    // Only the dialog answers while it is open.
    p.out.hits.clear();
    p.out.hits.push((p.c.bounds(), Target::Outside));
    p.c.dim(p.c.bounds(), 150);
    match d {
        Dialog::Card(e) => card(p, e),
        Dialog::Which { delete, .. } => which(p, *delete),
        Dialog::Form(f) => form(p, f),
        Dialog::Add => add(p),
        Dialog::Connect(c) => connect(p, c),
        Dialog::Code { url, code, .. } => sign_in(p, url, code),
        Dialog::Import(files) => import(p, files),
        Dialog::Calendar { id, sure, .. } => calendar(p, *id, *sure),
    }
}

/// The panel in the middle of the window; returns the space inside.
fn panel(p: &mut Painter, w: i32, h: i32) -> Rect {
    let h = h.min(p.app.h - 24);
    let r = p.c.bounds().centered(w, h);
    p.c.drop_shadow(r, size::PANEL_RADIUS, 28, 10, color::shadow(), color::shadow_alpha());
    p.c.fill_round_rect(r, size::PANEL_RADIUS, color::control_border());
    p.c.fill_round_rect(r.inset(1), size::PANEL_RADIUS - 1, color::surface());
    p.hit(r, Target::Panel);
    r.inset(PAD)
}

fn title(p: &mut Painter, r: Rect, text: &str) {
    let f = p.f;
    p.text(&f.semibold18, Rect::new(r.x, r.y - 4, r.w - 36, 28), text, color::foreground());
    let x = Rect::new(r.right() - 26, r.y - 6, 32, 32);
    p.icon_button(x, icons::X, Target::Close);
}

/// Text over several lines, at `y`; returns where it ends.
fn paragraph(p: &mut Painter, x: i32, y: i32, w: i32, text: &str, c: Color) -> i32 {
    let f = p.f;
    let mut y = y;
    for line in text.split('\n') {
        f.regular14.draw_wrapped(p.c, x, y + 14, w, LINE, line, c);
        y += f.regular14.line_count(line, w) * LINE;
    }
    y
}

fn lines(p: &Painter, text: &str, w: i32) -> i32 {
    text.split('\n').map(|l| p.f.regular14.line_count(l, w) * LINE).sum()
}

fn problem_height(p: &Painter, w: i32) -> i32 {
    p.app.problem.map_or(0, |t| lines(p, t, w) + 10)
}

/// What is wrong, if anything; returns where it ends.
fn problem(p: &mut Painter, x: i32, y: i32, w: i32) -> i32 {
    match p.app.problem {
        Some(t) => paragraph(p, x, y, w, t, color::danger()) + 10,
        None => y,
    }
}

/// Buttons at the bottom, from the right; the first is the main one.
fn buttons(p: &mut Painter, r: Rect, all: &[(&str, Target)]) {
    let mut x = r.right();
    for (i, (label, t)) in all.iter().enumerate() {
        let w = ui::button_width(&p.f.medium14, label);
        x -= w;
        let kind = if i == 0 { ButtonKind::Primary } else { ButtonKind::Secondary };
        p.button(Rect::new(x, r.bottom() - BUTTON_H, w, BUTTON_H), label, kind, *t);
        x -= 8;
    }
}

/// A button in the danger colour, in the bottom left corner.
fn danger_button(p: &mut Painter, r: Rect, label: &str, t: Target) {
    let w = p.f.medium14.width(label) + 28;
    let b = Rect::new(r.x - 14, r.bottom() - BUTTON_H, w, BUTTON_H);
    if p.hover(t) {
        p.c.fill_round_rect(b, BUTTON_H / 2, color::nav_hover());
    }
    let f = p.f;
    p.centered(&f.medium14, b, label, color::danger());
    p.hit(b, t);
}

fn card(p: &mut Painter, e: &Picked) {
    let app = p.app;
    let f = p.f;
    let w = 440;
    let inner = w - 2 * PAD;
    let text_w = inner - 28;
    let calendar = app.store.calendar(e.calendar);
    let writable = calendar.is_some_and(|c| c.writable()) && !e.event.cancelled;
    let when = view::when_text(app, e.event.all_day, e.start, e.end);
    let mut rows: Vec<(Icon, String)> = alloc::vec![(icons::CLOCK, when)];
    if e.series() {
        rows.push((
            icons::REFRESH_CW,
            String::from(repeat_text(p, foddi_calendar::form::repeat_of(&e.event))),
        ));
    }
    if !e.event.location.is_empty() {
        rows.push((icons::MAP_PIN, e.event.location.clone()));
    }
    if let Some(m) = e.event.alarm {
        rows.push((icons::BELL, alarm_text(p, Some(m))));
    }
    if let Some(c) = calendar {
        rows.push((icons::CALENDAR, c.name.clone()));
    }
    if e.event.has_guests() {
        rows.push((icons::USERS, String::from(p.tr("calendar.guests"))));
    }
    let notes: String = e.event.notes.trim().chars().take(900).collect();
    if !notes.is_empty() {
        rows.push((icons::FILE_TEXT, notes));
    }
    if let Some(c) = calendar.filter(|c| !c.writable()) {
        let key = if c.account == 0 { "calendar.damaged" } else { "calendar.read_only" };
        rows.push((icons::LOCK, String::from(p.tr(key))));
    }
    let name = if e.event.title.is_empty() { p.tr("calendar.untitled") } else { &e.event.title };
    let name_lines = f.semibold18.line_count(name, inner - 60).min(3);
    let body: i32 = rows.iter().map(|(_, t)| lines(p, t, text_w) + 10).sum();
    let foot = if writable { BUTTON_H + 14 } else { 0 };
    let h = 2 * PAD + name_lines * 24 + 12 + body + problem_height(p, inner) + foot;
    let r = panel(p, w, h);
    let col = Color::hex(calendar.map_or(COLORS[0], |c| c.color));
    p.c.fill_round_rect(Rect::new(r.x, r.y + 2, 16, 16), 5, col);
    let x = Rect::new(r.right() - 26, r.y - 6, 32, 32);
    p.icon_button(x, icons::X, Target::Close);
    let mut n = 0;
    let mut heads: Vec<String> = Vec::new();
    f.semibold18.wrap(name, inner - 60, |l| {
        if n < 3 {
            heads.push(view::fit(&f.semibold18, l, inner - 60));
        }
        n += 1;
    });
    for (i, l) in heads.iter().enumerate() {
        let line = Rect::new(r.x + 28, r.y - 2 + i as i32 * 24, inner - 60, 24);
        p.text(&f.semibold18, line, l, color::foreground());
    }
    let mut y = r.y + name_lines * 24 + 12;
    let old = p.c.set_clip(Rect::new(r.x, r.y, r.w, r.h - foot));
    for (i, t) in &rows {
        icon::draw(p.c, *i, r.x, y + 1, 16, color::muted());
        y = paragraph(p, r.x + 28, y, text_w, t, color::foreground()) + 10;
    }
    problem(p, r.x, y, inner);
    p.c.set_clip(old);
    if writable {
        let edit = p.tr("calendar.edit");
        buttons(p, r, &[(edit, Target::Edit)]);
        let label = if app.saving { p.tr("calendar.saving") } else { p.tr("calendar.delete") };
        danger_button(p, r, label, Target::Delete);
    }
}

fn which(p: &mut Painter, delete: bool) {
    let key = if delete { "calendar.which.delete" } else { "calendar.which.edit" };
    let extra = problem_height(p, 380 - 2 * PAD);
    let r = panel(p, 380, 2 * PAD + 34 + 2 * 42 + extra);
    let t = p.tr(key);
    title(p, r, t);
    let mut y = r.y + 38;
    for (key, t) in
        [("calendar.which.this", Target::OnlyThis), ("calendar.which.all", Target::Series)]
    {
        let label = p.tr(key);
        p.button(Rect::new(r.x, y, r.w, BUTTON_H + 2), label, ButtonKind::Secondary, t);
        y += 42;
    }
    problem(p, r.x, y, r.w);
}

fn repeat_text(p: &Painter, r: Repeat) -> &'static str {
    p.tr(match r {
        Repeat::Never => "calendar.repeat.never",
        Repeat::Daily => "calendar.repeat.daily",
        Repeat::Weekly => "calendar.repeat.weekly",
        Repeat::Monthly => "calendar.repeat.monthly",
        Repeat::Yearly => "calendar.repeat.yearly",
        Repeat::Other => "calendar.repeat.other",
    })
}

fn alarm_text(p: &Painter, m: Option<i32>) -> String {
    let (key, n) = match m {
        None => return String::from(p.tr("calendar.alarm.none")),
        Some(0) => return String::from(p.tr("calendar.alarm.start")),
        Some(60) => return String::from(p.tr("calendar.alarm.hour")),
        Some(1440) => return String::from(p.tr("calendar.alarm.day")),
        Some(m) if m > 0 && m % 1440 == 0 => ("calendar.alarm.days", m / 1440),
        Some(m) if m > 0 && m % 60 == 0 => ("calendar.alarm.hours", m / 60),
        Some(m) => ("calendar.alarm.minutes", m),
    };
    let mut buf = [0u8; 96];
    String::from(tr_fmt(p.app.lang, key, &alloc::format!("{n}"), &mut buf))
}

/// A field that opens a list.
fn chooser(p: &mut Painter, r: Rect, text: &str, dot: Option<u32>, l: List) {
    let t = Target::Open(l);
    let edge = if p.hover(t) { color::muted() } else { color::control_border() };
    p.c.fill_round_rect(r, size::CONTROL_RADIUS, edge);
    p.c.fill_round_rect(r.inset(1), size::CONTROL_RADIUS - 1, color::surface());
    let mut x = r.x + 10;
    if let Some(c) = dot {
        p.c.fill_round_rect(Rect::new(x, r.y + (r.h - 12) / 2, 12, 12), 4, Color::hex(c));
        x += 20;
    }
    let f = p.f;
    p.text(&f.regular14, Rect::new(x, r.y, r.right() - 28 - x, r.h), text, color::foreground());
    icon::draw(p.c, icons::CHEVRON_DOWN, r.right() - 22, r.y + (r.h - 14) / 2, 14, color::muted());
    p.hit(r, t);
}

fn label(p: &mut Painter, x: i32, y: i32, w: i32, key: &'static str) {
    let t = p.tr(key);
    let f = p.f;
    p.text(&f.regular14, Rect::new(x, y, w, 18), t, color::muted());
}

fn form(p: &mut Painter, form: &Form) {
    let app = p.app;
    let f = p.f;
    let w = 520;
    let inner = w - 2 * PAD;
    let guests = form.editing.as_ref().is_some_and(|e| e.old.has_guests());
    let guests = guests.then(|| p.tr("calendar.form.guests"));
    let guests_h = guests.map_or(0, |t| lines(p, t, inner) + 8);
    let kind = app
        .store
        .calendar(form.calendar)
        .and_then(|c| app.store.account(c.account))
        .map(|a| a.kind);
    // Microsoft hands out a series day by day: how it repeats cannot be
    // changed from one of its days.
    let single = form.editing.as_ref().is_some_and(|e| e.only.is_some())
        || (form.editing.is_some() && kind == Some(Kind::Microsoft));
    let h = 2 * PAD
        + 36
        + 44
        + 34
        + 60
        + 60
        + 60
        + 100
        + guests_h
        + problem_height(p, inner)
        + BUTTON_H;
    let r = panel(p, w, h);
    let t = p.tr(if form.editing.is_some() { "calendar.form.edit" } else { "calendar.form.new" });
    title(p, r, t);
    let mut y = r.y + 36;
    let half = (r.w - 12) / 2;
    let hint = p.tr("calendar.form.title");
    p.field(Rect::new(r.x, y, r.w, FIELD_H), Field::Title, hint);
    y += 46;
    // Whole day.
    ui::toggle(p.c, r.x, y, form.all_day, p.state(Target::AllDay));
    let t = p.tr("calendar.form.all_day");
    p.text(&f.regular14, Rect::new(r.x + 50, y, 200, 20), t, color::foreground());
    p.hit(Rect::new(r.x, y - 4, 250, 28), Target::AllDay);
    y += 32;
    // From, to.
    let mut places = Vec::new();
    for (x, key, day, list, field) in [
        (r.x, "calendar.form.from", form.start_day, List::StartDay, Field::StartTime),
        (r.x + half + 12, "calendar.form.to", form.end_day, List::EndDay, Field::EndTime),
    ] {
        label(p, x, y, half, key);
        let day_w = if form.all_day { half } else { half - 74 };
        let place = Rect::new(x, y + 20, day_w, FIELD_H);
        let text = view::short_date(app, day);
        chooser(p, place, &text, None, list);
        places.push((list, place));
        if !form.all_day {
            p.field(Rect::new(x + half - 66, y + 20, 66, FIELD_H), field, "9:00");
        }
    }
    y += 62;
    // Repeat, reminder.
    label(p, r.x, y, half, "calendar.form.repeat");
    let place = Rect::new(r.x, y + 20, half, FIELD_H);
    let text = repeat_text(p, form.repeat);
    if single {
        let t = p.tr("calendar.form.only_this");
        p.text(&f.regular14, place, t, color::foreground());
    } else {
        chooser(p, place, text, None, List::Repeat);
        places.push((List::Repeat, place));
    }
    label(p, r.x + half + 12, y, half, "calendar.form.alarm");
    let place = Rect::new(r.x + half + 12, y + 20, half, FIELD_H);
    let text = alarm_text(p, form.alarm);
    chooser(p, place, &text, None, List::Alarm);
    places.push((List::Alarm, place));
    y += 62;
    // Place, calendar.
    label(p, r.x, y, half, "calendar.form.location");
    p.field(Rect::new(r.x, y + 20, half, FIELD_H), Field::Location, "");
    label(p, r.x + half + 12, y, half, "calendar.form.calendar");
    let place = Rect::new(r.x + half + 12, y + 20, half, FIELD_H);
    if let Some(c) = app.store.calendar(form.calendar) {
        if form.editing.is_some() {
            p.text(&f.regular14, place, &c.name, color::foreground());
        } else {
            chooser(p, place, &c.name, Some(c.color), List::Calendar);
            places.push((List::Calendar, place));
        }
    }
    y += 62;
    // Notes, over a few lines.
    let hint = p.tr("calendar.form.notes");
    notes(p, Rect::new(r.x, y, r.w, 86), &form.notes, hint);
    y += 98;
    if let Some(t) = guests {
        y = paragraph(p, r.x, y - 4, inner, t, color::warning()) + 8;
    }
    problem(p, r.x, y, inner);
    let save = p.tr(if app.saving { "calendar.saving" } else { "calendar.save" });
    let cancel = p.tr("calendar.cancel");
    buttons(p, r, &[(save, Target::Save), (cancel, Target::Close)]);
    if let Some(l) = form.open
        && let Some((_, place)) = places.iter().find(|x| x.0 == l)
    {
        list(p, form, l, *place);
    }
}

fn notes(p: &mut Painter, r: Rect, text: &str, hint: &str) {
    let app = p.app;
    let f = &p.f.regular14;
    let focused = app.focus == Some(Field::Notes);
    // The frame of a field, without its text.
    ui::text_field(p.c, f, r, "", "", focused, false);
    let old = p.c.set_clip(r.inset(3).intersect(&p.c.clip()));
    let w = r.w - 24;
    let mut all: Vec<&str> = Vec::new();
    for l in text.split('\n') {
        let n = all.len();
        f.wrap(l, w, |x| all.push(x));
        if all.len() == n {
            all.push("");
        }
    }
    let room = ((r.h - 10) / LINE) as usize;
    let skip = all.len().saturating_sub(room);
    let mut end = (r.x + 10, r.y + 6);
    for (i, l) in all.iter().skip(skip).enumerate() {
        let y = r.y + 6 + i as i32 * LINE;
        end = (f.draw(p.c, r.x + 10, y + 14, l, color::foreground()), y);
    }
    // The space just typed is not drawn at the end of a line.
    if text.ends_with(' ') {
        end.0 += 4;
    }
    if text.is_empty() {
        f.draw(p.c, r.x + 10, r.y + 20, hint, color::muted());
    }
    if focused && app.caret {
        p.c.fill_rect(Rect::new(end.0 + 1, end.1 + 1, 1, 16), color::foreground());
    }
    p.c.set_clip(old);
    p.hit(r, Target::Field(Field::Notes));
    p.out.fields.push(Field::Notes);
}

/// The open list of a chooser, over everything else.
fn list(p: &mut Painter, form: &Form, l: List, at: Rect) {
    let app = p.app;
    if matches!(l, List::StartDay | List::EndDay) {
        let r = Rect::new(at.x, at.bottom() + 4, 236, 232);
        popup(p, r);
        let chosen = if l == List::StartDay { form.start_day } else { form.end_day };
        p.small_month(
            r.inset(10),
            form.month,
            |d| (d == chosen, false),
            (Target::PickPrev, Target::PickNext, Target::PickDay),
        );
        return;
    }
    let rows: Vec<(String, Option<u32>, bool)> = match l {
        List::Repeat => REPEATS
            .iter()
            .map(|r| (String::from(repeat_text(p, *r)), None, *r == form.repeat))
            .collect(),
        List::Alarm => ALARMS.iter().map(|a| (alarm_text(p, *a), None, *a == form.alarm)).collect(),
        _ => {
            let good = app.store.calendars.iter().filter(|c| c.writable());
            good.map(|c| {
                let account = app.store.account(c.account);
                let name = match account {
                    Some(a) => alloc::format!("{} ({})", c.name, a.name),
                    None => c.name.clone(),
                };
                (name, Some(c.color), c.id == form.calendar)
            })
            .collect()
        }
    };
    let row_h = if rows.len() > 12 { 24 } else { 30 };
    let h = rows.len() as i32 * row_h + 8;
    // Above the field when there is no room below.
    let below = at.bottom() + 4;
    let y = if below + h > app.h - 8 { (at.y - 4 - h).max(8) } else { below };
    let r = Rect::new(at.x, y, at.w, h);
    popup(p, r);
    let f = p.f;
    for (i, (text, dot, chosen)) in rows.iter().enumerate() {
        let row = Rect::new(r.x + 4, r.y + 4 + i as i32 * row_h, r.w - 8, row_h);
        let t = Target::Pick(i);
        if p.hover(t) {
            p.c.fill_round_rect(row, size::CONTROL_RADIUS, color::nav_hover());
        }
        let mut x = row.x + 10;
        if let Some(c) = dot {
            let r = Rect::new(x, row.y + (row_h - 12) / 2, 12, 12);
            p.c.fill_round_rect(r, 4, Color::hex(*c));
            x += 20;
        }
        let w = row.right() - 26 - x;
        p.text(&f.regular14, Rect::new(x, row.y, w, row_h), text, color::foreground());
        if *chosen {
            let y = row.y + (row_h - 14) / 2;
            icon::draw(p.c, icons::CHECK, row.right() - 22, y, 14, color::primary());
        }
        p.hit(row, t);
    }
}

fn popup(p: &mut Painter, r: Rect) {
    p.c.drop_shadow(r, size::MENU_RADIUS, 16, 6, color::shadow(), color::shadow_alpha());
    ui::menu_background(p.c, r);
    // Between the rows nothing happens; what is below is covered.
    p.hit(
        r,
        Target::Open(p.app.dialog.as_ref().map_or(List::Repeat, |d| match d {
            Dialog::Form(f) => f.open.unwrap_or(List::Repeat),
            _ => List::Repeat,
        })),
    );
}

fn service_name(p: &Painter, s: Service) -> &'static str {
    p.tr(match s {
        Service::Google => "calendar.service.google",
        Service::Microsoft => "calendar.service.microsoft",
        Service::ICloud => "calendar.service.icloud",
        Service::CalDav => "calendar.service.caldav",
        Service::Link => "calendar.service.link",
    })
}

fn add(p: &mut Painter) {
    let row_h = 58;
    let f = p.f;
    let r = panel(p, 480, 2 * PAD + 38 + SERVICES.len() as i32 * row_h);
    let t = p.tr("calendar.add.title");
    title(p, r, t);
    for (i, s) in SERVICES.into_iter().enumerate() {
        let row = Rect::new(r.x - 8, r.y + 38 + i as i32 * row_h, r.w + 16, row_h - 6);
        // Without the app's registration only published calendars work.
        let t = match s {
            Service::Microsoft if p.app.microsoft() => Target::SignIn,
            s => Target::Service(s),
        };
        if p.hover(t) {
            p.c.fill_round_rect(row, 8, color::nav_hover());
        }
        let (glyph, tint, key) = match s {
            Service::Microsoft => (icons::USERS, COLORS[1], "calendar.service.microsoft.about"),
            Service::Google => (icons::GLOBE, COLORS[5], "calendar.service.google.about"),
            Service::ICloud => (icons::CLOUD, COLORS[9], "calendar.service.icloud.about"),
            Service::CalDav => (icons::SERVER, COLORS[2], "calendar.service.caldav.about"),
            Service::Link => (icons::DOWNLOAD, COLORS[8], "calendar.service.link.about"),
        };
        let tile = Rect::new(row.x + 8, row.y + 8, 36, 36);
        ui::app_tile(p.c, tile, 10, Color::hex(tint));
        icon::draw(p.c, glyph, tile.x + 9, tile.y + 9, 18, color::on_tile());
        let x = tile.right() + 14;
        let w = row.right() - 28 - x;
        let name = service_name(p, s);
        p.text(&f.medium14, Rect::new(x, row.y + 6, w, 20), name, color::foreground());
        let about = p.tr(key);
        p.text(&f.regular14, Rect::new(x, row.y + 26, w, 20), about, color::muted());
        ui::chevron(p.c, row.right() - 18, row.y + 21, color::muted());
        p.hit(row, t);
    }
}

fn connect(p: &mut Painter, c: &Connecting) {
    let w = 500;
    let inner = w - 2 * PAD;
    let how = p.tr(match c.service {
        Service::Google => "calendar.connect.google",
        Service::Microsoft => "calendar.connect.microsoft",
        Service::ICloud => "calendar.connect.icloud",
        Service::CalDav => "calendar.connect.caldav",
        Service::Link => "calendar.connect.link",
    });
    // Numbered steps are separated by "/" in the catalog, one per line.
    let how = how.replace(" / ", "\n");
    let login = matches!(c.service, Service::ICloud | Service::CalDav);
    let mut kept = String::from(p.tr(if p.app.secrets.lasting() {
        "calendar.connect.kept"
    } else {
        "calendar.connect.not_kept"
    }));
    if !login {
        kept = alloc::format!("{}\n{kept}", p.tr("calendar.connect.link_warning"));
    }
    let kept = kept.as_str();
    let fields: &[(Field, &'static str, &'static str)] = match c.service {
        Service::ICloud => &[
            (Field::User, "calendar.connect.apple_id", ""),
            (Field::Password, "calendar.connect.app_password", ""),
        ],
        Service::CalDav => &[
            (Field::Address, "calendar.connect.server", "dav.example.com"),
            (Field::User, "calendar.connect.user", ""),
            (Field::Password, "calendar.connect.password", ""),
        ],
        _ => &[(Field::Address, "calendar.connect.address", "https://")],
    };
    let how_h = lines(p, &how, inner) + 12;
    let h = 2 * PAD
        + 36
        + how_h
        + fields.len() as i32 * 62
        + lines(p, kept, inner)
        + 14
        + problem_height(p, inner)
        + BUTTON_H;
    let r = panel(p, w, h);
    let t = service_name(p, c.service);
    title(p, r, t);
    let mut y = paragraph(p, r.x, r.y + 36, inner, &how, color::foreground()) + 12;
    for (field, key, hint) in fields {
        label(p, r.x, y, inner, key);
        p.field(Rect::new(r.x, y + 20, inner, FIELD_H), *field, hint);
        y += 62;
    }
    y = paragraph(p, r.x, y, inner, kept, color::muted()) + 14;
    problem(p, r.x, y, inner);
    let key = match (c.busy, login) {
        (true, _) => "calendar.connecting",
        (false, true) => "calendar.connect.button",
        (false, false) => "calendar.subscribe.button",
    };
    let (go, cancel) = (p.tr(key), p.tr("calendar.cancel"));
    buttons(p, r, &[(go, Target::Connect), (cancel, Target::Close)]);
}

/// Signing in to Microsoft on another device, with a code.
fn sign_in(p: &mut Painter, url: &str, code: &str) {
    let app = p.app;
    let f = p.f;
    let w = 480;
    let inner = w - 2 * PAD;
    let how = p.tr("calendar.code.how");
    let kept =
        p.tr(if app.secrets.lasting() { "calendar.code.kept" } else { "calendar.code.not_kept" });
    let company = alloc::format!(
        "{}\n{kept}\n{}\n{}",
        p.tr("calendar.code.company"),
        p.tr("calendar.code.privacy"),
        p.tr("calendar.code.terms")
    );
    let company = company.as_str();
    let h = 2 * PAD
        + 36
        + lines(p, how, inner)
        + 12
        + 172
        + 12
        + lines(p, company, inner)
        + 12
        + problem_height(p, inner)
        + BUTTON_H;
    let r = panel(p, w, h);
    let t = service_name(p, Service::Microsoft);
    title(p, r, t);
    let mut y = paragraph(p, r.x, r.y + 36, inner, how, color::foreground()) + 12;
    if let Some(Dialog::Code { qr: Some(qr), .. }) = &app.dialog {
        // Dark on white with a quiet zone, whatever the theme.
        let module = (152 / (qr.size as i32 + 8)).max(2);
        let side = module * (qr.size as i32 + 8);
        let b = Rect::new(r.x, y + (160 - side) / 2, side, side);
        p.c.fill_round_rect(b, 8, Color::hex(0xff_ffff));
        for my in 0..qr.size {
            for mx in 0..qr.size {
                if qr.get(mx, my) {
                    let x = b.x + module * (mx as i32 + 4);
                    let y = b.y + module * (my as i32 + 4);
                    p.c.fill_rect(Rect::new(x, y, module, module), Color::hex(0));
                }
            }
        }
        let x = b.right() + 20;
        let w = r.right() - x;
        let open = p.tr("calendar.code.open");
        let shown = url.trim_start_matches("https://");
        p.text(&f.regular14, Rect::new(x, y + 10, w, 20), open, color::muted());
        p.text(&f.medium16, Rect::new(x, y + 32, w, 24), shown, color::foreground());
        let enter = p.tr("calendar.code.enter");
        p.text(&f.regular14, Rect::new(x, y + 74, w, 20), enter, color::muted());
        p.text(&f.medium28, Rect::new(x, y + 96, w, 36), code, color::foreground());
    } else if app.problem.is_none() {
        let t = p.tr("calendar.code.asking");
        p.text(&f.regular14, Rect::new(r.x, y + 70, inner, 20), t, color::muted());
    }
    y += 172 + 12;
    y = paragraph(p, r.x, y, inner, company, color::muted()) + 12;
    problem(p, r.x, y, inner);
    let (cancel, link) = (p.tr("calendar.cancel"), p.tr("calendar.code.link"));
    buttons(p, r, &[(cancel, Target::Close), (link, Target::Service(Service::Microsoft))]);
}

fn import(p: &mut Painter, files: &[Found]) {
    let app = p.app;
    let f = p.f;
    let w = 520;
    let inner = w - 2 * PAD;
    let about =
        p.tr(if files.is_empty() { "calendar.import.none" } else { "calendar.import.pick" });
    let shown = files.len().min(10);
    let h =
        2 * PAD + 36 + lines(p, about, inner) + 10 + shown as i32 * 36 + problem_height(p, inner);
    let r = panel(p, w, h);
    let t = p.tr("calendar.import.title");
    title(p, r, t);
    let mut y = paragraph(p, r.x, r.y + 36, inner, about, color::muted()) + 10;
    for (i, file) in files.iter().take(shown).enumerate() {
        let row = Rect::new(r.x - 8, y, r.w + 16, 34);
        let t = Target::File(i);
        if p.hover(t) {
            p.c.fill_round_rect(row, 6, color::nav_hover());
        }
        icon::draw(p.c, icons::CALENDAR, row.x + 8, row.y + 9, 16, color::primary());
        let (dir, name) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
        let name = view::fit(&f.medium14, name, inner - 180);
        let x = row.x + 34;
        let end = f.medium14.draw_centered_v(p.c, x, row.y, row.h, &name, color::foreground());
        let disk = if file.usb { app.tr("calendar.import.usb") } else { "" };
        let from = alloc::format!("{disk} {dir}");
        let w = row.right() - 12 - end - 12;
        p.text(&f.regular14, Rect::new(end + 12, row.y, w, row.h), from.trim(), color::muted());
        p.hit(row, t);
        y += 36;
    }
    problem(p, r.x, y + 4, inner);
}

fn calendar(p: &mut Painter, id: u32, sure: bool) {
    let app = p.app;
    let f = p.f;
    let Some(c) = app.store.calendar(id) else { return };
    let account = app.store.account(c.account);
    let w = 440;
    let inner = w - 2 * PAD;
    let ask = match (sure, account.is_some()) {
        (false, _) => None,
        (true, false) => Some(p.tr("calendar.remove.sure_here")),
        (true, true) => Some(p.tr("calendar.remove.sure_account")),
    };
    let ask_h = ask.map_or(0, |t| lines(p, t, inner) + 12);
    let h = 2 * PAD + 36 + 46 + 44 + 44 + ask_h + BUTTON_H;
    let r = panel(p, w, h);
    let t = p.tr("calendar.options");
    title(p, r, t);
    let mut y = r.y + 36;
    p.field(Rect::new(r.x, y, inner, FIELD_H), Field::Name, "");
    y += 50;
    for (i, col) in COLORS.into_iter().enumerate() {
        let at = Rect::new(r.x + i as i32 * 39, y, 28, 28);
        if c.color == col {
            p.c.fill_round_rect(at.inset(-3), 17, color::foreground());
            p.c.fill_round_rect(at.inset(-1), 15, color::surface());
        }
        p.c.fill_round_rect(at, 14, Color::hex(col));
        p.hit(at, Target::Color(i));
    }
    y += 42;
    let export = p.tr("calendar.export");
    let bw = ui::button_width(&f.medium14, export);
    p.button(Rect::new(r.x, y, bw, BUTTON_H), export, ButtonKind::Secondary, Target::Export);
    y += 44;
    if let Some(t) = ask {
        paragraph(p, r.x, y, inner, t, color::foreground());
    }
    let save = p.tr("calendar.save");
    let cancel = p.tr("calendar.cancel");
    buttons(p, r, &[(save, Target::Save), (cancel, Target::Close)]);
    let key = match (sure, account.is_some()) {
        (true, _) => "calendar.remove.yes",
        (false, true) => "calendar.disconnect",
        (false, false) => "calendar.delete",
    };
    let t = if sure { Target::ConfirmRemove } else { Target::Remove };
    let key = p.tr(key);
    danger_button(p, r, key, t);
}
