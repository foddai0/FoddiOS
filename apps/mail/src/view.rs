//! Draws the window: the accounts and their folders, the list of messages
//! and the message shown. Whatever can be clicked is noted down while it is
//! drawn (`Layout::hits`), the last one on top.

use alloc::string::String;

use foddi_gfx::fonts::Fonts;
use foddi_gfx::icon::{self, Icon};
use foddi_gfx::ui::{self, ButtonKind, State, color, size};
use foddi_gfx::{Canvas, Color, Font, Rect, icons};
use foddi_locale::time::civil_from_days;
use foddi_locale::tr_dyn;
use foddi_mail::{Address, Role};

use crate::{App, Field, Item, LINE, Layout, Open, Place, Target, dialogs, error_text};

const DAY: i64 = 86_400;
const SIDE_W: i32 = 232;
const LIST_W: i32 = 336;
const TOP_H: i32 = 60;
pub const ROW_H: i32 = 66;
const NOTE_H: i32 = 34;
const FOLDER_H: i32 = 32;
const PAD: i32 = 24;

pub struct Painter<'a, 'b> {
    pub c: &'a mut Canvas<'b>,
    pub f: &'a Fonts,
    pub app: &'a App,
    pub out: Layout,
}

/// `text`, cut with "…" to fit in `w`.
pub fn fit(f: &Font, text: &str, w: i32) -> String {
    // A subject can be very long: more than this is never seen.
    let end = text.char_indices().nth(400).map_or(text.len(), |x| x.0);
    let mut s = String::from(&text[..end]);
    if f.width(&s) <= w {
        return s;
    }
    while s.pop().is_some() {
        let short = alloc::format!("{}…", s.trim_end());
        if f.width(&short) <= w {
            return short;
        }
    }
    s
}

/// "21 Dec 2026, 10:00", of a time on the clock of the screen.
pub fn when(app: &App, t: i64) -> String {
    let (y, m, d) = civil_from_days(t.div_euclid(DAY));
    let month = String::from(tr_dyn(app.lang, &alloc::format!("month.{m}")));
    alloc::format!("{d} {month} {y}, {}", clock(t))
}

fn clock(t: i64) -> String {
    let m = t.rem_euclid(DAY) / 60;
    alloc::format!("{:02}:{:02}", m / 60, m % 60)
}

/// The time of today's messages, the day of the others.
fn short_when(app: &App, t: i64) -> String {
    let (t, now) = (app.wall(t), app.wall(app.now));
    if t.div_euclid(DAY) == now.div_euclid(DAY) {
        return clock(t);
    }
    let (y, m, d) = civil_from_days(t.div_euclid(DAY));
    if y == civil_from_days(now.div_euclid(DAY)).0 {
        let key = alloc::format!("month.{m}");
        alloc::format!("{d} {}", tr_dyn(app.lang, &key))
    } else {
        alloc::format!("{d:02}/{m:02}/{y}")
    }
}

/// The width of the text of the message shown.
pub fn body_width(app: &App) -> i32 {
    (app.w - SIDE_W - LIST_W - 2 * PAD).min(760)
}

pub fn draw(c: &mut Canvas, f: &Fonts, app: &App) -> Layout {
    let mut p = Painter { c, f, app, out: Layout::default() };
    p.c.fill_rect(p.c.bounds(), color::canvas());
    p.side();
    p.list();
    p.reader();
    if app.writing.is_some() {
        dialogs::writing(&mut p);
    }
    if app.dialog.is_some() {
        dialogs::draw(&mut p);
    }
    p.out
}

fn folder_icon(r: Role) -> Icon {
    match r {
        Role::Inbox => icons::INBOX,
        Role::Flagged => icons::STAR,
        Role::Drafts => icons::PENCIL,
        Role::Sent => icons::SEND,
        Role::Archive => icons::ARCHIVE,
        Role::Junk => icons::SHIELD,
        Role::Trash => icons::TRASH_2,
        Role::Other => icons::FOLDER,
    }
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

    pub fn button(&mut self, r: Rect, label: &str, kind: ButtonKind, t: Target) {
        ui::button(self.c, &self.f.medium14, r, label, kind, self.state(t));
        self.hit(r, t);
    }

    /// A round button with an icon.
    pub fn icon_button(&mut self, r: Rect, i: Icon, c: Color, t: Target) {
        if self.hover(t) {
            self.c.fill_round_rect(r, r.h / 2, color::nav_hover());
        }
        let s = 16;
        icon::draw(self.c, i, r.x + (r.w - s) / 2, r.y + (r.h - s) / 2, s, c);
        self.hit(r, t);
    }

    pub fn text(&mut self, f: &Font, r: Rect, text: &str, c: Color) -> i32 {
        let t = fit(f, text, r.w);
        f.draw_centered_v(self.c, r.x, r.y, r.h, &t, c)
    }

    pub fn centered(&mut self, f: &Font, r: Rect, text: &str, c: Color) {
        let t = fit(f, text, r.w);
        let x = r.x + (r.w - f.width(&t)) / 2;
        f.draw_centered_v(self.c, x, r.y, r.h, &t, c);
    }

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
        let all = focused && app.selected == Some(field) && !tail.is_empty();
        ui::text_field(self.c, font, r, tail, hint, focused, app.caret && !all);
        if all {
            let sel = Rect::new(r.x + 9, r.y + 7, font.width(tail) + 2, r.h - 14);
            self.c.fill_rect(sel, color::brand_soft());
            font.draw_centered_v(self.c, r.x + 10, r.y, r.h, tail, color::foreground());
        }
        self.hit(r, Target::Field(field));
        self.out.fields.push(field);
    }

    // ---- accounts and folders -------------------------------------------

    /// A line of the side panel; `count` is of messages not read.
    fn place(&mut self, y: i32, i: Icon, name: &str, count: usize, on: bool, t: Target) {
        let f = self.f;
        let r = Rect::new(10, y, SIDE_W - 20, FOLDER_H - 2);
        if on || self.hover(t) {
            let c = if on { color::brand_soft() } else { color::nav_hover() };
            self.c.fill_round_rect(r, r.h / 2, c);
        }
        let ink = if on { color::primary() } else { color::muted() };
        icon::draw(self.c, i, r.x + 12, r.y + 7, 16, ink);
        let mut w = r.w - 52;
        if count > 0 {
            let n = alloc::format!("{count}");
            let nw = f.medium14.width(&n);
            w -= nw + 8;
            let x = r.right() - 14 - nw;
            f.medium14.draw_centered_v(self.c, x, r.y, r.h, &n, color::primary());
        }
        let font = if on { &f.medium14 } else { &f.regular14 };
        self.text(font, Rect::new(r.x + 38, r.y, w, r.h), name, color::foreground());
        self.hit(r, t);
    }

    fn folder_name(&self, role: Role, own: &str) -> String {
        String::from(match role {
            Role::Inbox => self.tr("mail.inbox"),
            Role::Flagged => self.tr("mail.flagged"),
            Role::Drafts => self.tr("mail.drafts"),
            Role::Sent => self.tr("mail.sent_folder"),
            Role::Archive => self.tr("mail.archive"),
            Role::Junk => self.tr("mail.junk"),
            Role::Trash => self.tr("mail.trash"),
            Role::Other => own,
        })
    }

    fn side(&mut self) {
        let app = self.app;
        let f = self.f;
        let h = size::CONTROL_HEIGHT;
        let write = self.tr("mail.write");
        let r = Rect::new(16, (TOP_H - h) / 2, SIDE_W - 32, h);
        self.button(r, write, ButtonKind::Primary, Target::Write);

        let area = Rect::new(0, TOP_H, SIDE_W, app.h - TOP_H - NOTE_H);
        self.out.side = area;
        let old = self.c.set_clip(area);
        let mut y = TOP_H + 4 - app.side_scroll;
        if app.store.accounts.len() > 1 {
            let n = app.unread.iter().map(|u| u.1).sum();
            let on = app.place == Place::AllInboxes;
            let name = self.tr("mail.all_inboxes");
            self.place(y, icons::MAIL, name, n, on, Target::AllInboxes);
            y += FOLDER_H + 6;
        }
        for a in &app.store.accounts {
            let head = Rect::new(20, y, SIDE_W - 60, 28);
            self.text(&f.medium14, head, &a.email, color::muted());
            let menu = Rect::new(SIDE_W - 40, y, 28, 28);
            self.icon_button(menu, icons::ELLIPSIS, color::muted(), Target::AccountMenu(a.id));
            y += 30;
            if let Some((_, e)) = app.errors.iter().find(|e| e.0 == a.id) {
                let again = *e == foddi_mail::Error::SignIn;
                let t =
                    if again { self.tr("mail.sign_in_again") } else { error_text(app.lang, *e) };
                let r = Rect::new(20, y, SIDE_W - 36, 24);
                let c = if again { color::primary() } else { color::warning() };
                self.text(&f.regular14, r, t, c);
                if again {
                    self.hit(r, Target::Again(a.id));
                }
                y += 28;
            }
            for (i, folder) in app.folders_of(a.id).iter().enumerate() {
                let on =
                    matches!(&app.place, Place::Folder(id, p) if *id == a.id && *p == folder.id);
                let unread = app.unread.iter().find(|u| u.0 == a.id && folder.role == Role::Inbox);
                let name = self.folder_name(folder.role, &folder.name);
                let n = unread.map_or(0, |u| u.1);
                self.place(y, folder_icon(folder.role), &name, n, on, Target::Folder(a.id, i));
                y += FOLDER_H;
            }
            y += 10;
        }
        let add = self.tr("mail.add_account");
        self.place(y, icons::PLUS, add, 0, false, Target::AddAccount);
        y += FOLDER_H;
        if !app.store.accounts.is_empty() {
            let on = app.store.notices.on == Some(true);
            let t = self.tr(if on { "mail.notices.on" } else { "mail.notices.off" });
            self.place(y, icons::BELL, t, 0, false, Target::Notices);
            y += FOLDER_H;
        }
        y += 8;
        self.c.set_clip(old);
        self.out.max_side = (y + app.side_scroll - area.bottom()).max(0);

        let r = Rect::new(20, app.h - NOTE_H, SIDE_W - 30, NOTE_H);
        let note = if app.loading > 0 { self.tr("mail.updating") } else { &app.note };
        self.text(&f.regular14, r, note, color::muted());
    }

    // ---- the list -------------------------------------------------------

    fn list(&mut self) {
        let app = self.app;
        let f = self.f;
        let x = SIDE_W;
        let h = size::CONTROL_HEIGHT;
        let panel = Rect::new(x, 0, LIST_W, app.h);
        self.c.fill_rect(panel, color::surface());
        let y = (TOP_H - h) / 2;
        if !app.store.accounts.is_empty() {
            let hint = self.tr("mail.search");
            self.field(Rect::new(x + 14, y, LIST_W - 28 - 40, h), Field::Search, hint);
            let r = Rect::new(x + LIST_W - 14 - h, y, h, h);
            if app.searched.is_some() || app.focus == Some(Field::Search) {
                self.icon_button(r, icons::X, color::foreground(), Target::ClearSearch);
            } else {
                self.icon_button(r, icons::REFRESH_CW, color::foreground(), Target::Refresh);
            }
        }
        let area = Rect::new(x, TOP_H, LIST_W, app.h - TOP_H);
        self.out.list = area;
        let old = self.c.set_clip(area);
        let shown = app.shown();
        for (i, item) in app.list.iter().enumerate() {
            let r = Rect::new(x, TOP_H + i as i32 * ROW_H - app.list_scroll, LIST_W, ROW_H);
            if r.bottom() > area.y && r.y < area.bottom() {
                self.row(r, i, item, shown == Some(i));
            }
        }
        let mut end = app.list.len() as i32 * ROW_H;
        let foot = Rect::new(x, TOP_H + end - app.list_scroll, LIST_W, 48);
        if app.more() {
            let t = self.tr("mail.more");
            self.centered(&f.medium14, foot, t, color::primary());
            self.hit(foot, Target::More);
            end += 48;
        } else if app.list.is_empty() && !app.folders.is_empty() {
            let key = match (app.loading > 0, app.searched.is_some()) {
                (true, _) => "mail.updating",
                (_, true) => "mail.nothing_found",
                _ => "mail.empty",
            };
            let t = self.tr(key);
            self.centered(&f.regular14, foot, t, color::muted());
        }
        self.c.set_clip(old);
        self.out.max_list = (end - area.h).max(0);
        self.c.fill_rect(Rect::new(x, 0, 1, app.h), color::separator());
        self.c.fill_rect(Rect::new(x + LIST_W - 1, 0, 1, app.h), color::separator());
    }

    fn row(&mut self, r: Rect, i: usize, item: &Item, on: bool) {
        let app = self.app;
        let f = self.f;
        let m = &item.m;
        let t = Target::Row(i);
        let inside = Rect::new(r.x + 8, r.y + 2, r.w - 16, r.h - 4);
        if on || self.hover(t) {
            let c = if on { color::brand_soft() } else { color::nav_hover() };
            self.c.fill_round_rect(inside, 10, c);
        }
        if !m.seen {
            self.c.fill_round_rect(Rect::new(r.x + 14, r.y + 19, 8, 8), 4, color::primary());
        }
        let x = r.x + 28;
        let right = r.right() - 20;
        let date = short_when(app, m.date);
        let dw = f.regular14.width(&date);
        f.regular14.draw_centered_v(self.c, right - dw, r.y + 10, 24, &date, color::muted());
        // In Sent and Drafts the others are the receivers.
        let mine = matches!(app.role(item), Role::Sent | Role::Drafts);
        let who = match m.to.first() {
            Some(a) if mine => alloc::format!("{} {}", self.tr("mail.to"), a.show()),
            _ => String::from(m.from.show()),
        };
        let font = if m.seen { &f.regular14 } else { &f.medium14 };
        let line = Rect::new(x, r.y + 10, right - dw - 12 - x, 24);
        self.text(font, line, &who, color::foreground());
        let mut w = right - x;
        for (yes, i, c) in [
            (m.attachments, icons::PAPERCLIP, color::muted()),
            (m.flagged, icons::STAR, color::warning()),
        ] {
            if yes {
                w -= 20;
                icon::draw(self.c, i, x + w + 6, r.y + 37, 14, c);
            }
        }
        let subject = if m.subject.is_empty() { self.tr("mail.no_subject") } else { &m.subject };
        let c = if m.seen { color::muted() } else { color::foreground() };
        self.text(font, Rect::new(x, r.y + 32, w, 24), subject, c);
        self.hit(inside, t);
    }

    // ---- the message ----------------------------------------------------

    fn reader(&mut self) {
        let app = self.app;
        let f = self.f;
        let x = SIDE_W + LIST_W;
        let area = Rect::new(x, 0, app.w - x, app.h);
        if app.store.accounts.is_empty() {
            return self.welcome(area);
        }
        let Some(o) = &app.open else {
            icon::draw(
                self.c,
                icons::MAIL,
                x + area.w / 2 - 20,
                app.h / 2 - 50,
                40,
                color::muted(),
            );
            let r = Rect::new(x, app.h / 2 + 4, area.w, 24);
            let t = self.tr("mail.pick");
            self.centered(&f.regular14, r, t, color::muted());
            return;
        };
        self.tools(Rect::new(x, 0, area.w, TOP_H), o);
        let area = Rect::new(x, TOP_H, area.w, app.h - TOP_H);
        self.out.body = area;
        let old = self.c.set_clip(area);
        let left = x + PAD;
        let w = body_width(app);
        let top = TOP_H + 8 - app.body_scroll;
        let mut y = top;
        let s = &o.item.m;
        let subject = if s.subject.is_empty() { self.tr("mail.no_subject") } else { &s.subject };
        f.semibold18.draw_wrapped(self.c, left, y + 18, w, 26, subject, color::foreground());
        y += f.semibold18.line_count(subject, w) * 26 + 12;
        // Who wrote it: a disc with the first letter, the name, the address.
        let disc = Rect::new(left, y, 40, 40);
        self.c.fill_round_rect(disc, 20, color::brand_soft());
        let first = s.from.show().chars().find(|c| c.is_alphanumeric()).unwrap_or('@');
        let letter: String = first.to_uppercase().collect();
        self.centered(&f.medium16, disc, &letter, color::primary());
        let date = when(app, app.wall(s.date));
        let dw = f.regular14.width(&date);
        f.regular14.draw_centered_v(self.c, left + w - dw, y, 20, &date, color::muted());
        let nx = left + 52;
        let end = self.text(
            &f.medium14,
            Rect::new(nx, y, (w - 52 - dw - 12) / 2, 20),
            s.from.show(),
            color::foreground(),
        );
        // The address is always seen: a name can say anything.
        if !s.from.name.is_empty() {
            let r = Rect::new(end + 8, y, left + w - dw - 12 - end - 8, 20);
            self.text(&f.regular14, r, &s.from.email, color::muted());
        }
        let Some(m) = &o.message else {
            let t = self.tr("mail.opening");
            self.text(&f.regular14, Rect::new(left, y + 70, w, 24), t, color::muted());
            self.c.set_clip(old);
            return;
        };
        let names = |all: &[Address]| {
            let all: alloc::vec::Vec<&str> = all.iter().take(20).map(|a| a.show()).collect();
            all.join(", ")
        };
        let mut to = alloc::format!("{} {}", self.tr("mail.to"), names(&m.to));
        if !m.cc.is_empty() {
            to.push_str(&alloc::format!("  {} {}", self.tr("mail.cc"), names(&m.cc)));
        }
        self.text(&f.regular14, Rect::new(nx, y + 20, w - 52, 20), &to, color::muted());
        y += 56;
        if !m.calendars.is_empty() {
            y = self.strip(left, y, w, "mail.invitation", "mail.add_event", Target::Invitation);
        }
        // What was sent along, two in a row.
        for (i, a) in m.attachments.iter().enumerate() {
            let half = (w - 10) / 2;
            let r = Rect::new(left + (i as i32 % 2) * (half + 10), y, half, 44);
            let t = Target::Attachment(i);
            self.c.fill_round_rect(r, 10, color::control_border());
            let c = if self.hover(t) { color::nav_hover() } else { color::surface() };
            self.c.fill_round_rect(r.inset(1), 9, c);
            icon::draw(self.c, icons::PAPERCLIP, r.x + 12, r.y + 14, 16, color::primary());
            let name = if a.name.is_empty() { self.tr("mail.attachment") } else { &a.name };
            let size = size_text(a.data.len());
            let sw = f.regular14.width(&size);
            let x = r.right() - 38 - sw;
            f.regular14.draw_centered_v(self.c, x, r.y, r.h, &size, color::muted());
            let nr = Rect::new(r.x + 38, r.y, x - 8 - r.x - 38, r.h);
            self.text(&f.medium14, nr, name, color::foreground());
            icon::draw(self.c, icons::DOWNLOAD, r.right() - 28, r.y + 14, 16, color::muted());
            self.hit(r, t);
            if i % 2 == 1 || i + 1 == m.attachments.len() {
                y += 52;
            }
        }
        if m.from_html {
            let t = self.tr("mail.text_only");
            self.text(&f.regular14, Rect::new(left, y, w, 22), t, color::muted());
            y += 30;
        }
        let base = f.regular14.baseline();
        for l in &o.lines {
            if y + LINE > area.y && y < area.bottom() {
                let text = m.text.get(l.clone()).unwrap_or("");
                // Quoted text steps back.
                let c = if text.starts_with('>') { color::muted() } else { color::foreground() };
                f.regular14.draw(self.c, left, y + (LINE - 14) / 2 + base, text, c);
            }
            y += LINE;
        }
        self.c.set_clip(old);
        self.out.max_body = (y - top + 8 + PAD - area.h).max(0);
    }

    /// A line with a button above the text; returns where the next goes.
    fn strip(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        text: &'static str,
        label: &'static str,
        t: Target,
    ) -> i32 {
        let f = self.f;
        let r = Rect::new(x, y, w, 48);
        self.c.fill_round_rect(r, 10, color::brand_soft());
        icon::draw(self.c, icons::CALENDAR, r.x + 14, r.y + 16, 16, color::primary());
        let label = self.tr(label);
        let bw = ui::button_width(&f.medium14, label);
        let b = Rect::new(r.right() - bw - 6, r.y + 6, bw, 36);
        self.button(b, label, ButtonKind::Secondary, t);
        let text = self.tr(text);
        self.text(&f.regular14, Rect::new(x + 40, y, b.x - x - 52, 48), text, color::foreground());
        y + 58
    }

    fn tools(&mut self, r: Rect, o: &Open) {
        let f = self.f;
        let draft = self.app.role(&o.item) == Role::Drafts;
        let s = 34;
        let y = r.y + (r.h - s) / 2;
        let mut x = r.x + 14;
        let ink = color::foreground();
        let main: &[(Icon, Target)] = if draft {
            &[(icons::PENCIL, Target::EditDraft)]
        } else {
            &[
                (icons::REPLY, Target::Reply),
                (icons::REPLY_ALL, Target::ReplyAll),
                (icons::FORWARD, Target::Forward),
            ]
        };
        for (i, t) in main {
            self.icon_button(Rect::new(x, y, s, s), *i, ink, *t);
            x += s + 2;
        }
        x += 10;
        for (i, t) in [
            (icons::ARCHIVE, Target::Archive),
            (icons::TRASH_2, Target::Delete),
            (icons::STAR, Target::Flag),
            (icons::MAIL_OPEN, Target::Unread),
            (icons::COPY, Target::CopyText),
        ] {
            let c = if t == Target::Flag && o.item.m.flagged { color::warning() } else { ink };
            self.icon_button(Rect::new(x, y, s, s), i, c, t);
            x += s + 2;
        }
        let label = self.tr("mail.to_event");
        let w = ui::button_width(&f.medium14, label) + 22;
        let b = Rect::new(r.right() - 16 - w, y - 1, w, 36);
        if b.x > x && self.app.may_ask_claude() {
            let t = Target::ToEvent;
            ui::button(self.c, &f.medium14, b, "", ButtonKind::Secondary, self.state(t));
            icon::draw(self.c, icons::SPARKLES, b.x + 14, b.y + 10, 16, color::primary());
            let l = Rect::new(b.x + 38, b.y, b.w - 44, b.h);
            self.text(&f.medium14, l, label, color::foreground());
            self.hit(b, t);
        }
    }

    /// Before the first account.
    fn welcome(&mut self, area: Rect) {
        let f = self.f;
        let y = area.h / 2 - 110;
        let tile = Rect::new(area.x + area.w / 2 - 32, y, 64, 64);
        ui::app_tile(self.c, tile, 16, Color::hex(0x0d9488));
        icon::draw(self.c, icons::MAIL, tile.x + 16, tile.y + 16, 32, color::on_tile());
        let t = self.tr("mail.welcome");
        let r = Rect::new(area.x + 20, y + 84, area.w - 40, 28);
        self.centered(&f.semibold18, r, t, color::foreground());
        let t = self.tr("mail.welcome.about");
        let w = 380;
        let x = area.x + (area.w - w) / 2;
        f.regular14.draw_wrapped(self.c, x, y + 136, w, LINE, t, color::muted());
        let y = y + 124 + f.regular14.line_count(t, w) * LINE + 18;
        let label = self.tr("mail.add_account");
        let bw = ui::button_width(&f.medium14, label);
        let r = Rect::new(area.x + (area.w - bw) / 2, y, bw, size::CONTROL_HEIGHT);
        self.button(r, label, ButtonKind::Primary, Target::AddAccount);
    }
}

pub fn size_text(n: usize) -> String {
    match n {
        0..1024 => alloc::format!("{n} B"),
        1024..1_048_576 => alloc::format!("{} KB", n / 1024),
        _ => alloc::format!("{}.{} MB", n >> 20, ((n & 0xf_ffff) * 10) >> 20),
    }
}
