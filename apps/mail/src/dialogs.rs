//! Writing a message, and the dialogs over the window.

use alloc::string::String;
use alloc::vec::Vec;

use foddi_gfx::icon;
use foddi_gfx::ui::{self, ButtonKind, color, size};
use foddi_gfx::{Color, Rect, icons};
use foddi_mail::setup::Service;

use crate::view::{Painter, fit, size_text};
use crate::{App, Connecting, Dialog, Field, LINE, Target};

const PAD: i32 = 24;
const FIELD_H: i32 = size::FIELD_HEIGHT;
const BUTTON_H: i32 = size::CONTROL_HEIGHT;
const LABEL_W: i32 = 86;
const FILE_H: i32 = 34;

// ---- writing --------------------------------------------------------------

/// The panel of the message being written.
fn sheet(app: &App) -> Rect {
    let w = (app.w - 80).min(860);
    Rect::new((app.w - w) / 2, 20, w, app.h - 40)
}

/// The width of the lines in the text being written.
pub fn editor_width(app: &App) -> i32 {
    sheet(app).w - 2 * PAD - 24
}

pub fn writing(p: &mut Painter) {
    let app = p.app;
    let f = p.f;
    let Some(w) = &app.writing else { return };
    p.out.hits.clear();
    p.out.fields.clear();
    p.hit(p.c.bounds(), Target::Panel);
    p.c.dim(p.c.bounds(), 150);
    let outer = sheet(app);
    background(p, outer);
    let r = outer.inset(PAD);
    // Title, attach, close.
    let title = p.tr("mail.new_message");
    p.text(&f.semibold18, Rect::new(r.x, r.y - 6, 300, 28), title, color::foreground());
    let x = Rect::new(r.right() - 28, r.y - 8, 32, 32);
    p.icon_button(x, icons::X, color::foreground(), Target::CloseWriting);
    let mut y = r.y + 32;
    let label = |p: &mut Painter, y: i32, key: &'static str| {
        let t = p.tr(key);
        p.text(&f.regular14, Rect::new(r.x, y, LABEL_W - 8, FIELD_H), t, color::muted());
    };
    let (fx, fw) = (r.x + LABEL_W, r.w - LABEL_W);
    if app.store.accounts.len() > 1 {
        label(p, y, "mail.from");
        let from = app.store.account(w.account).map_or("", |a| &a.email);
        let b = Rect::new(fx, y, f.regular14.width(from).min(fw - 44) + 44, FIELD_H);
        let edge = if p.hover(Target::From) { color::muted() } else { color::control_border() };
        p.c.fill_round_rect(b, size::CONTROL_RADIUS, edge);
        p.c.fill_round_rect(b.inset(1), size::CONTROL_RADIUS - 1, color::surface());
        let t = Rect::new(b.x + 12, b.y, b.w - 40, b.h);
        p.text(&f.regular14, t, from, color::foreground());
        let cy = b.y + (b.h - 14) / 2;
        icon::draw(p.c, icons::ARROW_UP_DOWN, b.right() - 24, cy, 14, color::muted());
        p.hit(b, Target::From);
        y += FIELD_H + 8;
    }
    label(p, y, "mail.to");
    p.field(Rect::new(fx, y, fw, FIELD_H), Field::To, "anna@example.com, …");
    y += FIELD_H + 8;
    label(p, y, "mail.cc");
    let half = (fw - LABEL_W) / 2;
    p.field(Rect::new(fx, y, half, FIELD_H), Field::Cc, "");
    let bx = fx + half + 14;
    let t = p.tr("mail.bcc");
    p.text(&f.regular14, Rect::new(bx, y, LABEL_W - 16, FIELD_H), t, color::muted());
    let bx = bx + LABEL_W - 14;
    p.field(Rect::new(bx, y, r.right() - bx, FIELD_H), Field::Bcc, "");
    y += FIELD_H + 8;
    label(p, y, "mail.subject");
    p.field(Rect::new(fx, y, fw, FIELD_H), Field::Subject, "");
    y += FIELD_H + 12;
    // From the bottom: the buttons, what is wrong, the files.
    let mut foot = r.bottom() - BUTTON_H;
    let send = p.tr(if w.busy { "mail.sending" } else { "mail.send" });
    let bw = ui::button_width(&f.medium14, send);
    let b = Rect::new(r.right() - bw, foot, bw, BUTTON_H);
    p.button(b, send, ButtonKind::Primary, Target::Send);
    let attach = p.tr("mail.attach");
    let aw = ui::button_width(&f.medium14, attach);
    p.button(Rect::new(r.x, foot, aw, BUTTON_H), attach, ButtonKind::Secondary, Target::Attach);
    if let Some(t) = &app.problem {
        let x = r.x + aw + 14;
        p.text(&f.regular14, Rect::new(x, foot, b.x - 14 - x, BUTTON_H), t, color::danger());
    }
    foot -= 12;
    if !w.attachments.is_empty() {
        let (mut x, mut line) = (r.x, foot - 32);
        for (i, a) in w.attachments.iter().enumerate() {
            let text =
                alloc::format!("{}  {}", fit(&f.regular14, &a.name, 220), size_text(a.data.len()));
            let cw = f.regular14.width(&text) + 62;
            if x + cw > r.right() && x > r.x {
                (x, line) = (r.x, line - 38);
            }
            let c = Rect::new(x, line, cw, 32);
            p.c.fill_round_rect(c, 16, color::brand_soft());
            icon::draw(p.c, icons::PAPERCLIP, c.x + 10, c.y + 9, 14, color::primary());
            p.text(&f.regular14, Rect::new(c.x + 30, c.y, cw - 60, 32), &text, color::foreground());
            let b = Rect::new(c.right() - 30, c.y + 2, 28, 28);
            p.icon_button(b, icons::X, color::muted(), Target::Detach(i));
            x += cw + 8;
        }
        foot = line - 10;
    }
    // The text.
    let area = Rect::new(r.x, y, r.w, foot - y);
    let focused = app.focus == Some(Field::Body) && app.dialog.is_none();
    ui::text_field(p.c, &f.regular14, area, "", "", focused, false);
    let old = p.c.set_clip(area.inset(3));
    let base = f.regular14.baseline();
    let caret = w.body.line(&w.lines);
    for (i, l) in w.lines.iter().enumerate() {
        let y = area.y + 8 + i as i32 * LINE - w.scroll;
        if y + LINE <= area.y || y >= area.bottom() {
            continue;
        }
        let text = w.body.text.get(l.clone()).unwrap_or("");
        let c = if text.starts_with('>') { color::muted() } else { color::foreground() };
        f.regular14.draw(p.c, area.x + 12, y + 3 + base, text, c);
        if i == caret && focused && app.caret {
            let before = w.body.text.get(l.start..w.body.at).unwrap_or("");
            let x = area.x + 12 + f.regular14.width(before);
            p.c.fill_rect(Rect::new(x, y + 2, 1, 16), color::foreground());
        }
    }
    p.c.set_clip(old);
    p.hit(area, Target::Field(Field::Body));
    p.out.fields.push(Field::Body);
    p.out.editor = area;
    p.out.max_editor = (w.lines.len() as i32 * LINE + 16 - area.h).max(0);
}

// ---- dialogs --------------------------------------------------------------

pub fn draw(p: &mut Painter) {
    let app = p.app;
    let Some(d) = &app.dialog else { return };
    // Only the dialog answers while it is open.
    p.out.hits.clear();
    p.out.fields.clear();
    p.hit(p.c.bounds(), Target::Outside);
    p.c.dim(p.c.bounds(), 150);
    let close = (p.tr("mail.cancel"), Target::Close);
    match d {
        Dialog::Connect(c) => connect(p, c),
        Dialog::Code { url, code, .. } => sign_in(p, url, code),
        Dialog::Account { id, sure } => {
            let Some(a) = app.store.account(*id) else { return };
            if *sure {
                let yes = (p.tr("mail.account.remove"), Target::Confirm);
                question(p, &a.email, "mail.account.sure", &[yes, close]);
            } else {
                let done = (p.tr("mail.close"), Target::Close);
                let again = (p.tr("mail.sign_in_again"), Target::Again(*id));
                let remove = (p.tr("mail.account.remove"), Target::Remove);
                question(p, &a.email, "mail.account.about", &[done, again, remove]);
            }
        }
        Dialog::Keep => {
            let keep = (p.tr("mail.keep"), Target::Confirm);
            let discard = (p.tr("mail.discard"), Target::Discard);
            let t = p.tr("mail.keep.title");
            question(p, t, "mail.keep.about", &[keep, discard, close]);
        }
        Dialog::DeleteForever => {
            let yes = (p.tr("mail.delete"), Target::Confirm);
            let t = p.tr("mail.delete.title");
            question(p, t, "mail.delete.about", &[yes, close]);
        }
        Dialog::Notices => {
            let yes = (p.tr("mail.notices.yes"), Target::Confirm);
            let no = (p.tr("mail.notices.no"), Target::Close);
            let t = p.tr("mail.notices.title");
            question(p, t, "mail.notices.about", &[yes, no]);
        }
        Dialog::AskClaude { busy } => {
            let key = if *busy { "mail.event.reading" } else { "mail.event.ask" };
            let ask = (p.tr(key), Target::Confirm);
            let t = p.tr("mail.to_event");
            question(p, t, "mail.event.about", &[ask, close]);
        }
        Dialog::Files { dir, entries, scroll } => files(p, dir, entries, *scroll),
    }
}

fn background(p: &mut Painter, r: Rect) {
    p.c.drop_shadow(r, size::PANEL_RADIUS, 28, 10, color::shadow(), color::shadow_alpha());
    p.c.fill_round_rect(r, size::PANEL_RADIUS, color::control_border());
    p.c.fill_round_rect(r.inset(1), size::PANEL_RADIUS - 1, color::surface());
}

/// The panel in the middle of the window with its title; returns the space
/// inside, below the title.
fn panel(p: &mut Painter, w: i32, h: i32, title: &str) -> Rect {
    let h = (h + 2 * PAD + 36).min(p.app.h - 24);
    let outer = p.c.bounds().centered(w, h);
    background(p, outer);
    p.hit(outer, Target::Panel);
    let r = outer.inset(PAD);
    let f = p.f;
    p.text(&f.semibold18, Rect::new(r.x, r.y - 4, r.w - 36, 28), title, color::foreground());
    let x = Rect::new(r.right() - 26, r.y - 6, 32, 32);
    p.icon_button(x, icons::X, color::foreground(), Target::Close);
    Rect::new(r.x, r.y + 36, r.w, r.h - 36)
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

fn height(p: &Painter, text: &str, w: i32) -> i32 {
    text.split('\n').map(|l| p.f.regular14.line_count(l, w) * LINE).sum()
}

fn problem_height(p: &Painter, w: i32) -> i32 {
    p.app.problem.as_ref().map_or(0, |t| height(p, t, w) + 10)
}

fn problem(p: &mut Painter, x: i32, y: i32, w: i32) {
    if let Some(t) = &p.app.problem {
        paragraph(p, x, y, w, t, color::danger());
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

fn question(p: &mut Painter, title: &str, about: &'static str, all: &[(&str, Target)]) {
    let w = 480;
    let inner = w - 2 * PAD;
    let about = p.tr(about);
    let h = height(p, about, inner) + 16 + problem_height(p, inner) + BUTTON_H;
    let r = panel(p, w, h, title);
    let y = paragraph(p, r.x, r.y, inner, about, color::foreground()) + 10;
    problem(p, r.x, y, inner);
    buttons(p, r, all);
}

fn connect(p: &mut Painter, c: &Connecting) {
    let app = p.app;
    let f = p.f;
    let w = 520;
    let inner = w - 2 * PAD;
    let title = p.tr("mail.connect.title");
    let mut link = "";
    let how = match (c.second, c.service) {
        (false, _) => "mail.connect.first",
        (true, Service::Microsoft) => "mail.connect.microsoft",
        (true, Service::AppPassword(url)) => {
            link = url.trim_start_matches("https://");
            "mail.connect.app_password"
        }
        (true, Service::Password) => "mail.connect.servers",
    };
    let mut how = String::from(p.tr(how));
    if !link.is_empty() {
        how.push('\n');
        how.push_str(link);
    }
    let fields: &[(Field, &'static str, bool)] = match (c.second, c.service) {
        (false, _) => &[
            (Field::Name, "mail.connect.name", false),
            (Field::Email, "mail.connect.address", false),
        ],
        (true, Service::Microsoft) => &[],
        (true, Service::AppPassword(_)) => &[(Field::Password, "mail.connect.password_app", false)],
        (true, Service::Password) => &[
            (Field::User, "mail.connect.user", true),
            (Field::Password, "mail.connect.password", true),
            (Field::Imap, "mail.connect.imap", true),
            (Field::Smtp, "mail.connect.smtp", true),
        ],
    };
    let kept = if fields.is_empty() || !c.second {
        ""
    } else if p.app.secrets.lasting() {
        p.tr("mail.connect.kept")
    } else {
        p.tr("mail.connect.not_kept")
    };
    // Fields marked so stand two in a row.
    let rows = fields.iter().filter(|x| !x.2).count() + fields.iter().filter(|x| x.2).count() / 2;
    let h = height(p, &how, inner)
        + 14
        + rows as i32 * 64
        + if kept.is_empty() { 0 } else { height(p, kept, inner) + 12 }
        + problem_height(p, inner)
        + BUTTON_H
        + 6;
    let r = panel(p, w, h, title);
    let mut y = paragraph(p, r.x, r.y, inner, &how, color::foreground()) + 14;
    let half = (inner - 12) / 2;
    let mut second = false;
    for (field, key, pair) in fields {
        let x = if second { r.x + half + 12 } else { r.x };
        let fw = if *pair { half } else { inner };
        let t = p.tr(key);
        p.text(&f.regular14, Rect::new(x, y, fw, 18), t, color::muted());
        p.field(Rect::new(x, y + 20, fw, FIELD_H), *field, "");
        second = *pair && !second;
        if !second {
            y += 64;
        }
    }
    if !kept.is_empty() {
        y = paragraph(p, r.x, y, inner, kept, color::muted()) + 12;
    }
    problem(p, r.x, y, inner);
    let cancel = (p.tr("mail.cancel"), Target::Close);
    let go = |key| (p.tr(key), Target::Confirm);
    match (c.second, c.service) {
        (false, _) => buttons(p, r, &[go("mail.connect.next"), cancel]),
        (true, Service::Microsoft) => buttons(p, r, &[go("mail.close")]),
        _ if c.busy => buttons(p, r, &[go("mail.connect.busy"), cancel]),
        (_, Service::Password) if app.microsoft() && c.again.is_none() => {
            let ms = (p.tr("mail.connect.is_microsoft"), Target::Microsoft);
            buttons(p, r, &[go("mail.connect.button"), cancel, ms]);
        }
        _ => buttons(p, r, &[go("mail.connect.button"), cancel]),
    }
}

/// Signing in to Microsoft on another device, with a code.
fn sign_in(p: &mut Painter, url: &str, code: &str) {
    let app = p.app;
    let f = p.f;
    let w = 480;
    let inner = w - 2 * PAD;
    let how = p.tr("mail.code.how");
    let kept = p.tr(if app.secrets.lasting() { "mail.code.kept" } else { "mail.code.not_kept" });
    let company = alloc::format!(
        "{}\n{kept}\n{}\n{}",
        p.tr("mail.code.company"),
        p.tr("mail.code.privacy"),
        p.tr("mail.code.terms")
    );
    let company = company.as_str();
    let h = height(p, how, inner)
        + 12
        + 172
        + 12
        + height(p, company, inner)
        + 12
        + problem_height(p, inner)
        + BUTTON_H;
    let r = panel(p, w, h, "Microsoft");
    let mut y = paragraph(p, r.x, r.y, inner, how, color::foreground()) + 12;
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
        let open = p.tr("mail.code.open");
        let shown = url.trim_start_matches("https://");
        p.text(&f.regular14, Rect::new(x, y + 10, w, 20), open, color::muted());
        p.text(&f.medium16, Rect::new(x, y + 32, w, 24), shown, color::foreground());
        let enter = p.tr("mail.code.enter");
        p.text(&f.regular14, Rect::new(x, y + 74, w, 20), enter, color::muted());
        p.text(&f.medium28, Rect::new(x, y + 96, w, 36), code, color::foreground());
    } else if app.problem.is_none() {
        let t = p.tr("mail.code.asking");
        p.text(&f.regular14, Rect::new(r.x, y + 70, inner, 20), t, color::muted());
    }
    y += 172 + 12;
    y = paragraph(p, r.x, y, inner, company, color::muted()) + 12;
    problem(p, r.x, y, inner);
    let cancel = p.tr("mail.cancel");
    buttons(p, r, &[(cancel, Target::Close)]);
}

fn files(p: &mut Painter, dir: &str, entries: &[(String, bool)], scroll: i32) {
    let f = p.f;
    let title = p.tr("mail.attach.title");
    let r = panel(p, 520, 420, title);
    let mut top = r.y;
    if !dir.is_empty() {
        let up = Rect::new(r.x - 6, top - 4, 32, 32);
        p.icon_button(up, icons::ARROW_LEFT, color::foreground(), Target::Up);
    }
    let here = if dir.is_empty() { p.tr("mail.attach.disk") } else { dir };
    let x = if dir.is_empty() { r.x } else { r.x + 34 };
    p.text(&f.medium14, Rect::new(x, top - 4, r.right() - x, 32), here, color::muted());
    top += 36;
    let extra = problem_height(p, r.w);
    let area = Rect::new(r.x - 8, top, r.w + 16, r.bottom() - top - extra);
    let old = p.c.set_clip(area);
    let mut names: Vec<(usize, &(String, bool))> = entries.iter().enumerate().collect();
    names.retain(|(i, _)| {
        let y = *i as i32 * FILE_H - scroll;
        y > -FILE_H && y < area.h
    });
    for (i, (name, is_dir)) in names {
        let row = Rect::new(area.x, area.y + i as i32 * FILE_H - scroll, area.w, FILE_H);
        let t = Target::Entry(i);
        if p.hover(t) {
            p.c.fill_round_rect(row, 8, color::nav_hover());
        }
        let glyph = if *is_dir { icons::FOLDER } else { icons::FILE };
        icon::draw(p.c, glyph, row.x + 10, row.y + 9, 16, color::primary());
        let r = Rect::new(row.x + 38, row.y, row.w - 50, row.h);
        p.text(&f.regular14, r, name, color::foreground());
        p.hit(row, t);
    }
    if entries.is_empty() {
        let t = p.tr("mail.attach.none");
        p.text(&f.regular14, Rect::new(r.x, top, r.w, FILE_H), t, color::muted());
    }
    p.c.set_clip(old);
    p.out.max_files = (entries.len() as i32 * FILE_H - area.h).max(0);
    problem(p, r.x, r.bottom() - extra + 10, r.w);
}
