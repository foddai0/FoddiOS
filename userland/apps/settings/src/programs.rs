//! AI agents > Other AI programs (ADR-0101): the switch of the MCP server,
//! the programs the user allowed and what each may do.
//!
//! Before a program is allowed the page says what it can receive. Its
//! access key is shown once, in the view after that, and wiped when the
//! view closes; `claude-d` keeps only a hash of it.

use crate::{CONTENT_W, CONTENT_X, Page as Shown, Settings, Target};
use core::fmt::Write;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Rect};
use foddi_locale::{Text, tr};
use foddi_mcp::clients::{
    APPS, Allow, CHANGE, Config, Folders, MAX, NAME_MAX, READ, SYSTEM, WHOLE_DISK,
};
use libfoddi::display::{Display, key};
use libfoddi::net::MCP_PORT;
use libfoddi::println;
use libfoddi::syscall::EEXIST;

const SWITCH: Rect = Rect::new(CONTENT_X, 76, CONTENT_W, 92);
const LIST: Rect = Rect::new(CONTENT_X, 180, CONTENT_W, 44 + MAX as i32 * ROW_H + 6);
const ROW_H: i32 = 38;
const ADD: Rect = Rect::new(CONTENT_X, LIST.y + LIST.h + 12, 220, 34);

const NAME: Rect = Rect::new(CONTENT_X, 92, 300, 34);
/// Opens the choice of the folders, beside the name.
const FOLDERS: Rect = Rect::new(NAME.x + NAME.w + 16, NAME.y, CONTENT_W - NAME.w - 16, 34);
const MAY: Rect = Rect::new(CONTENT_X, 134, CONTENT_W, 4 * MAY_H + 8);
const MAY_H: i32 = 32;
const NOTICE: Rect = Rect::new(CONTENT_X, MAY.y + MAY.h + 8, CONTENT_W, 296);
const SAVE: Rect = Rect::new(CONTENT_X + CONTENT_W - 220, 582, 220, 34);
const CANCEL: Rect = Rect::new(SAVE.x - 12 - 100, 582, 100, 34);

// The choice of the folders.
const WHOLE: Rect = Rect::new(CONTENT_X, 76, CONTENT_W, 44);
const UP: Rect = Rect::new(CONTENT_X + CONTENT_W - 100, 128, 100, 30);
const DIRS: Rect = Rect::new(CONTENT_X, 166, CONTENT_W, DIR_ROWS as i32 * DIR_H + 8);
const DIR_H: i32 = 36;
const DIR_ROWS: usize = 8;
const BACK: Rect = Rect::new(CONTENT_X, DIRS.y + DIRS.h + 10, 120, 30);
const NEXT: Rect = Rect::new(CONTENT_X + 132, BACK.y, 120, 30);
/// The part of a row that chooses the folder; the rest opens it.
const TICK_W: i32 = 20 + ui::TOGGLE_W + 14;

const TOKEN: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 284);
const COPY: Rect = Rect::new(CONTENT_X + 20, 270, 110, 32);

/// The permissions in the list of programs, in the order of `PERMISSIONS`.
const SHORT: [&str; 4] = [
    "settings.programs.short.system",
    "settings.programs.short.read",
    "settings.programs.short.change",
    "settings.programs.short.apps",
];

/// What a program may do: its bit, its label, and what it gives away.
const PERMISSIONS: [(Allow, &str, &str); 4] = [
    (SYSTEM, "settings.programs.system", "settings.programs.notice.system"),
    (READ, "settings.programs.read", "settings.programs.notice.read"),
    (CHANGE, "settings.programs.change", "settings.programs.notice.change"),
    (APPS, "settings.programs.apps", "settings.programs.notice.apps"),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Switch,
    /// Removes the program in this row.
    Remove(usize),
    Add,
    /// Gives or takes a permission (index).
    May(usize),
    Save,
    Cancel,
    Copy,
    /// Opens and closes the choice of the folders.
    Folders,
    FoldersDone,
    Whole,
    /// Chooses the folder in this row, or drops it.
    Tick(usize),
    /// Opens the folder in this row.
    Enter(usize),
    Up,
    Pages(bool),
}

/// The folder being looked at while choosing.
struct Browse {
    at: Text<256>,
    names: [Text<128>; DIR_ROWS],
    rows: usize,
    first: usize,
    more: bool,
}

impl Browse {
    fn path(&self, row: usize) -> Text<256> {
        let mut p = Text::new();
        let sep = if self.at.as_str().is_empty() { "" } else { "/" };
        let _ = write!(p, "{}{sep}{}", self.at.as_str(), self.names[row].as_str());
        p
    }

    /// Reads the folders of `at` that are on this page.
    fn load(&mut self) {
        (self.rows, self.more) = (0, false);
        let Ok(mut m) = crate::disk() else { return };
        let Ok(dir) = m.open(self.at.as_str()) else { return };
        let (mut i, mut seen) = (0, 0);
        while let Ok(Some(e)) = m.read_dir(&dir, i) {
            i += 1;
            let name = e.name();
            let system = self.at.as_str().is_empty() && name.eq_ignore_ascii_case("FoddiOS");
            // A name longer than a row's text cannot be chosen.
            if !e.is_dir || system || matches!(name, "." | "..") || name.len() > 128 {
                continue;
            }
            seen += 1;
            if seen <= self.first {
                continue;
            }
            if self.rows == DIR_ROWS {
                self.more = true;
                break;
            }
            let mut text = Text::new();
            let _ = text.write_str(name);
            self.names[self.rows] = text;
            self.rows += 1;
        }
        m.close(dir);
    }

    fn go(&mut self, to: &str) {
        let mut at = Text::new();
        let _ = at.write_str(to);
        self.at = at;
        self.first = 0;
        self.load();
    }
}

struct Form {
    name: Text<NAME_MAX>,
    allow: Allow,
    folders: Folders,
    browse: Option<Browse>,
}

impl Form {
    fn files(&self) -> bool {
        self.allow & (READ | CHANGE) != 0
    }

    /// Everything needed was said.
    fn ready(&self) -> bool {
        let named = !self.name.as_str().is_empty() && self.allow != 0;
        named && !(self.files() && self.folders.is_empty())
    }
}

pub struct Page {
    /// `None` until claude-d answered.
    config: Option<Config>,
    form: Option<Form>,
    /// The key of the program just allowed.
    token: Option<Text<96>>,
    copied: bool,
    note: Option<&'static str>,
}

impl Page {
    pub const fn new() -> Page {
        Page { config: None, form: None, token: None, copied: false, note: None }
    }
}

fn remove_rect(row: usize) -> Rect {
    Rect::new(LIST.right() - 20 - 100, LIST.y + 44 + row as i32 * ROW_H + 3, 100, 30)
}

fn dir_row(i: usize) -> Rect {
    Rect::new(DIRS.x, DIRS.y + 4 + i as i32 * DIR_H, DIRS.w, DIR_H)
}

fn may_row(i: usize) -> Rect {
    Rect::new(MAY.x, MAY.y + 4 + i as i32 * MAY_H, MAY.w, MAY_H)
}

impl Settings<'_> {
    pub fn load_programs(&mut self) {
        self.close_program_form();
        self.programs.config = None;
        if self.claude.is_none() {
            self.claude = libfoddi::claude::Claude::connect(1, crate::CLAUDE_BUF).ok();
        }
        let Some(cl) = self.claude.as_mut() else { return };
        match cl.mcp_clients() {
            Ok(text) => {
                let config = Config::parse(text);
                println!(
                    "settings: other AI programs {}, {} allowed",
                    if config.on { "on" } else { "off" },
                    config.clients.iter().flatten().count()
                );
                self.programs.config = Some(config);
            }
            Err(e) => println!("settings: the other AI programs are not available (error {e})"),
        }
    }

    /// Closes the form or the view of the key, which is wiped.
    pub fn close_program_form(&mut self) {
        let p = &mut self.programs;
        p.form = None;
        if let Some(t) = p.token.as_mut() {
            t.wipe();
        }
        p.token = None;
        p.copied = false;
        p.note = None;
    }

    pub fn programs_target(&self, x: i32, y: i32) -> Option<Target> {
        let p = &self.programs;
        let hit = |r: Rect, a: Action| r.contains(x, y).then_some(Target::Program(a));
        if p.token.is_some() {
            return hit(COPY, Action::Copy).or(hit(SAVE, Action::Cancel));
        }
        if let Some(form) = &p.form {
            if let Some(b) = &form.browse {
                let row = || {
                    let i = (0..b.rows).find(|&i| dir_row(i).contains(x, y))?;
                    let tick = x < DIRS.x + TICK_W;
                    Some(Target::Program(if tick { Action::Tick(i) } else { Action::Enter(i) }))
                };
                return hit(SAVE, Action::FoldersDone)
                    .or(hit(WHOLE, Action::Whole))
                    .or(hit(UP, Action::Up).filter(|_| !b.at.as_str().is_empty()))
                    .or(hit(BACK, Action::Pages(false)).filter(|_| b.first > 0))
                    .or(hit(NEXT, Action::Pages(true)).filter(|_| b.more))
                    .or_else(row);
            }
            return hit(SAVE, Action::Save)
                .filter(|_| form.ready())
                .or(hit(FOLDERS, Action::Folders).filter(|_| form.files()))
                .or(hit(CANCEL, Action::Cancel))
                .or_else(|| (0..PERMISSIONS.len()).find_map(|i| hit(may_row(i), Action::May(i))));
        }
        let config = p.config.as_ref()?;
        let full = config.clients.iter().all(Option::is_some);
        hit(SWITCH, Action::Switch).or(hit(ADD, Action::Add).filter(|_| !full)).or_else(|| {
            let rows = config.clients.iter().flatten().count();
            (0..rows).find_map(|i| hit(remove_rect(i), Action::Remove(i)))
        })
    }

    /// A click while the folders are chosen.
    fn folders_click(&mut self, a: Action) {
        let p = &mut self.programs;
        let Some(form) = p.form.as_mut() else { return };
        p.note = None;
        if a == Action::Folders {
            let mut b = Browse {
                at: Text::new(),
                names: [const { Text::new() }; DIR_ROWS],
                rows: 0,
                first: 0,
                more: false,
            };
            b.load();
            println!("settings: choosing the folders of a program, {} here", b.rows);
            form.browse = Some(b);
            return;
        }
        let Some(b) = form.browse.as_mut() else { return };
        match a {
            Action::FoldersDone => {
                form.browse = None;
                println!("settings: {} folder(s) chosen", form.folders.iter().count());
            }
            Action::Whole => {
                let whole = form.folders.has(WHOLE_DISK);
                form.folders = Folders::new();
                if !whole {
                    form.folders.add(WHOLE_DISK);
                }
            }
            Action::Tick(row) => {
                let path = b.path(row);
                // One folder instead of the whole disk.
                form.folders.remove(WHOLE_DISK);
                let chosen = form.folders.has(path.as_str());
                if !chosen && form.folders.allow(path.as_str(), false) {
                    return;
                }
                if chosen {
                    form.folders.remove(path.as_str());
                } else {
                    // It takes the place of the folders inside it.
                    let mut new = Folders::new();
                    let mut one = new;
                    let mut fits = one.add(path.as_str());
                    for f in form.folders.iter().filter(|f| !one.allow(f, false)) {
                        fits &= new.add(f);
                    }
                    fits &= new.add(path.as_str());
                    if fits {
                        form.folders = new;
                    } else {
                        p.note = Some("settings.programs.folders.full");
                    }
                }
            }
            Action::Enter(row) => {
                let path = b.path(row);
                b.go(path.as_str());
            }
            Action::Up => {
                let mut up = Text::<256>::new();
                let _ = up.write_str(b.at.as_str().rsplit_once('/').map_or("", |(up, _)| up));
                b.go(up.as_str());
            }
            Action::Pages(next) => {
                b.first = if next { b.first + DIR_ROWS } else { b.first.saturating_sub(DIR_ROWS) };
                b.load();
            }
            _ => {}
        }
    }

    pub fn programs_click(&mut self, d: &Display, a: Action) {
        match a {
            Action::Folders
            | Action::FoldersDone
            | Action::Whole
            | Action::Tick(_)
            | Action::Enter(_)
            | Action::Up
            | Action::Pages(_) => self.folders_click(a),
            Action::Switch => {
                let on = self.programs.config.is_some_and(|c| c.on);
                if let Some(Err(e)) = self.claude.as_mut().map(|cl| cl.mcp_switch(!on)) {
                    println!("settings: the switch was not saved (error {e})");
                }
                self.load_programs();
            }
            Action::Remove(row) => {
                let id = self
                    .programs
                    .config
                    .and_then(|c| c.clients.iter().flatten().nth(row).map(|c| c.id));
                if let (Some(id), Some(cl)) = (id, self.claude.as_mut())
                    && let Err(e) = cl.mcp_remove(id)
                {
                    println!("settings: the program was not removed (error {e})");
                }
                self.load_programs();
            }
            Action::Add => {
                self.programs.form = Some(Form {
                    name: Text::new(),
                    allow: 0,
                    folders: Folders::new(),
                    browse: None,
                });
                println!("settings: form for another AI program");
            }
            Action::May(i) => {
                if let Some(form) = self.programs.form.as_mut() {
                    form.allow ^= PERMISSIONS[i].0;
                }
            }
            Action::Save => self.save_program(),
            Action::Cancel => self.load_programs(),
            Action::Copy => {
                if let Some(t) = &self.programs.token {
                    self.programs.copied = d.set_clipboard(t.as_str().as_bytes()).is_ok();
                    println!("settings: the key of the program was copied");
                }
            }
        }
    }

    fn save_program(&mut self) {
        let (Some(form), Some(cl)) = (&self.programs.form, self.claude.as_mut()) else { return };
        let mut token = Text::new();
        let result = cl.mcp_add(form.name.as_str(), form.allow, form.folders.as_str(), |t| {
            let _ = token.write_str(t);
        });
        match result {
            Ok(()) => {
                self.load_programs();
                self.programs.token = Some(token);
                println!("settings: another AI program allowed, its key is shown");
            }
            Err(e) => {
                println!("settings: the program was not allowed (error {e})");
                let taken = e == EEXIST;
                self.programs.note = Some(if taken {
                    "settings.programs.err.name"
                } else {
                    "settings.programs.err.save"
                });
            }
        }
    }

    pub fn programs_key(&mut self, k: u32) -> bool {
        if self.page != Shown::Programs {
            return false;
        }
        let Some(form) = self.programs.form.as_mut() else { return false };
        if form.browse.is_some() {
            return false;
        }
        if k == key::ENTER {
            if form.ready() {
                self.save_program();
            }
            return true;
        }
        if k == key::BACKSPACE {
            form.name.pop();
        } else if let Some(ch) = char::from_u32(k).filter(char::is_ascii_graphic) {
            // No spaces: the name is a word of a one-line format.
            let _ = form.name.write_char(ch);
        } else {
            return false;
        }
        self.programs.note = None;
        true
    }

    fn program_state(&self, a: Action) -> State {
        self.state(Target::Program(a))
    }

    pub fn draw_programs(&self, c: &mut Canvas) {
        let l = self.lang;
        let f = self.f;
        let p = &self.programs;
        self.crumb_title(c, tr(l, "settings.programs"));
        if let Some(token) = &p.token {
            return self.draw_program_token(c, token.as_str());
        }
        if let Some(form) = &p.form {
            if let Some(b) = &form.browse {
                return self.draw_program_folders(c, form, b);
            }
            return self.draw_program_form(c, form);
        }
        Self::card(c, SWITCH, State::Normal);
        let Some(config) = &p.config else {
            let text = tr(l, "settings.usage.unavailable");
            f.regular14.draw(c, SWITCH.x + 20, SWITCH.y + 50, text, color::muted());
            return;
        };
        self.toggle_row(
            c,
            SWITCH,
            "settings.programs.on",
            "settings.programs.on.desc",
            config.on,
            Target::Program(Action::Switch),
            true,
        );
        Self::card(c, LIST, State::Normal);
        let title = tr(l, "settings.programs.list");
        f.medium14.draw(c, LIST.x + 20, LIST.y + 28, title, color::foreground());
        if config.clients.iter().all(Option::is_none) {
            let text = tr(l, "settings.programs.none");
            f.regular14.draw(c, LIST.x + 20, LIST.y + 62, text, color::muted());
        }
        for (row, client) in config.clients.iter().flatten().enumerate() {
            let r = remove_rect(row);
            f.medium14.draw_centered_v(
                c,
                LIST.x + 20,
                r.y,
                r.h,
                client.name(),
                color::foreground(),
            );
            let mut may = Text::<240>::new();
            for ((bit, ..), short) in PERMISSIONS.iter().zip(SHORT) {
                if client.allow & bit != 0 {
                    let sep = if may.as_str().is_empty() { "" } else { ", " };
                    let _ = write!(may, "{sep}{}", tr(l, short));
                }
            }
            let room = Rect::new(LIST.x + 180, r.y - 4, r.x - 12 - LIST.x - 180, r.h + 8);
            let old = c.set_clip(room.intersect(&c.clip()));
            if client.folders.is_empty() {
                f.regular14.draw_centered_v(c, room.x, r.y, r.h, may.as_str(), color::muted());
            } else {
                // Its folders in a second line.
                let mut list = Text::<512>::new();
                let names = self.folder_list(&client.folders);
                let _ = match client.folders.iter().count() {
                    1 => list.write_str(names.as_str()),
                    n => write!(list, "{n}: {}", names.as_str()),
                };
                f.regular14.draw_centered_v(c, room.x, r.y - 3, 18, may.as_str(), color::muted());
                f.regular14.draw_centered_v(c, room.x, r.y + 15, 18, list.as_str(), color::muted());
            }
            c.set_clip(old);
            ui::button(
                c,
                &f.medium14,
                r,
                tr(l, "settings.programs.remove"),
                ButtonKind::Secondary,
                self.program_state(Action::Remove(row)),
            );
        }
        let full = config.clients.iter().all(Option::is_some);
        let state = if full { State::Disabled } else { self.program_state(Action::Add) };
        ui::button(c, &f.medium14, ADD, tr(l, "settings.programs.add"), ButtonKind::Primary, state);
        f.regular14.draw_wrapped(
            c,
            CONTENT_X + 4,
            ADD.bottom() + 24,
            CONTENT_W - 8,
            18,
            tr(l, "settings.programs.note"),
            color::muted(),
        );
    }

    fn draw_program_form(&self, c: &mut Canvas, form: &Form) {
        let l = self.lang;
        let f = self.f;
        let (label, tint) = match self.programs.note {
            Some(note) => (note, color::danger()),
            None => ("settings.programs.name", color::muted()),
        };
        f.regular14.draw(c, NAME.x, NAME.y - 10, tr(l, label), tint);
        ui::text_field(c, &f.regular14, NAME, form.name.as_str(), "", true, true);
        if form.files() {
            let mut label = Text::<96>::new();
            let count = form.folders.iter().count();
            let _ = match (count, form.folders.has(WHOLE_DISK)) {
                (0, _) => label.write_str(tr(l, "settings.programs.folders.choose")),
                (_, true) => label.write_str(tr(l, "settings.programs.folders.whole")),
                _ => write!(label, "{}: {count}", tr(l, "settings.programs.folders")),
            };
            let kind = if count == 0 { ButtonKind::Primary } else { ButtonKind::Secondary };
            let state = self.program_state(Action::Folders);
            ui::button(c, &f.medium14, FOLDERS, label.as_str(), kind, state);
        }
        Self::card(c, MAY, State::Normal);
        for (i, (bit, label, _)) in PERMISSIONS.iter().enumerate() {
            let r = may_row(i);
            f.regular14.draw_centered_v(c, r.x + 20, r.y, r.h, tr(l, label), color::foreground());
            let x = r.right() - 20 - ui::TOGGLE_W;
            let y = r.y + (r.h - ui::TOGGLE_H) / 2;
            ui::toggle(c, x, y, form.allow & bit != 0, self.program_state(Action::May(i)));
        }
        // What leaves with the permissions chosen now.
        Self::card(c, NOTICE, State::Normal);
        let title = tr(l, "settings.programs.notice");
        f.medium14.draw(c, NOTICE.x + 20, NOTICE.y + 26, title, color::foreground());
        let mut y = NOTICE.y + 48;
        let mut line = |c: &mut Canvas, text: &str, col| {
            y = f.regular14.draw_wrapped(c, NOTICE.x + 20, y, NOTICE.w - 40, 17, text, col) + 22;
        };
        if form.allow == 0 {
            line(c, tr(l, "settings.programs.notice.none"), color::danger());
        }
        for (bit, _, gives) in PERMISSIONS {
            if form.allow & bit != 0 {
                line(c, tr(l, gives), color::foreground());
            }
        }
        line(c, tr(l, "settings.programs.notice.where"), color::foreground());
        ui::button(
            c,
            &f.medium14,
            CANCEL,
            tr(l, "settings.storage.cancel"),
            ButtonKind::Secondary,
            self.program_state(Action::Cancel),
        );
        let state = if form.ready() { self.program_state(Action::Save) } else { State::Disabled };
        let save = tr(l, "settings.programs.save");
        ui::button(c, &f.medium14, SAVE, save, ButtonKind::Primary, state);
    }

    /// The folders in one line.
    fn folder_list(&self, folders: &Folders) -> Text<512> {
        let mut t = Text::new();
        for (i, f) in folders.iter().enumerate() {
            let f =
                if f == WHOLE_DISK { tr(self.lang, "settings.programs.folders.whole") } else { f };
            let _ = write!(t, "{}{f}", if i == 0 { "" } else { ", " });
        }
        t
    }

    fn draw_program_folders(&self, c: &mut Canvas, form: &Form, b: &Browse) {
        let l = self.lang;
        let f = self.f;
        Self::card(c, WHOLE, self.program_state(Action::Whole));
        let whole = form.folders.has(WHOLE_DISK);
        let toggle = |c: &mut Canvas, r: Rect, on, state| {
            ui::toggle(c, r.x + 20, r.y + (r.h - ui::TOGGLE_H) / 2, on, state);
        };
        toggle(c, WHOLE, whole, self.program_state(Action::Whole));
        let x = WHOLE.x + TICK_W;
        let text = tr(l, "settings.programs.folders.all");
        f.regular14.draw_centered_v(c, x, WHOLE.y, WHOLE.h, text, color::foreground());

        // Where we are.
        let mut at = Text::<320>::new();
        let _ = write!(at, "{}/{}", tr(l, "settings.programs.folders.disk"), b.at.as_str());
        let old = c.set_clip(Rect::new(CONTENT_X, UP.y, CONTENT_W - UP.w - 12, UP.h));
        f.medium14.draw_centered_v(c, CONTENT_X + 4, UP.y, UP.h, at.as_str(), color::foreground());
        c.set_clip(old);
        let button = |c: &mut Canvas, r: Rect, text: &str, on: bool, a: Action| {
            let state = if on { self.program_state(a) } else { State::Disabled };
            ui::button(c, &f.medium14, r, text, ButtonKind::Secondary, state);
        };
        let inside = !b.at.as_str().is_empty();
        button(c, UP, tr(l, "settings.programs.folders.up"), inside, Action::Up);

        Self::card(c, DIRS, State::Normal);
        if b.rows == 0 {
            let text = tr(l, "settings.programs.folders.none");
            f.regular14.draw(c, DIRS.x + 20, DIRS.y + 30, text, color::muted());
        }
        for i in 0..b.rows {
            let r = dir_row(i);
            let path = b.path(i);
            let on = form.folders.allow(path.as_str(), false);
            // Inside a chosen folder there is nothing to choose.
            let fixed = on && !whole && !form.folders.has(path.as_str());
            let state = self.program_state(Action::Tick(i));
            toggle(c, r, on, if fixed { State::Disabled } else { state });
            let old = c.set_clip(Rect::new(r.x + TICK_W, r.y, r.w - TICK_W - 44, r.h));
            let name = b.names[i].as_str();
            f.regular14.draw_centered_v(c, r.x + TICK_W, r.y, r.h, name, color::foreground());
            c.set_clip(old);
            let tint = match self.program_state(Action::Enter(i)) {
                State::Normal => color::muted(),
                _ => color::foreground(),
            };
            ui::chevron(c, r.right() - 28, r.y + r.h / 2 - 5, tint);
        }
        if b.first > 0 || b.more {
            button(
                c,
                BACK,
                tr(l, "settings.programs.folders.back"),
                b.first > 0,
                Action::Pages(false),
            );
            button(c, NEXT, tr(l, "settings.programs.folders.next"), b.more, Action::Pages(true));
        }

        // What was chosen, in other folders too.
        let mut text = Text::<700>::new();
        let list = self.folder_list(&form.folders);
        let _ = match self.programs.note {
            Some(note) => text.write_str(tr(l, note)),
            None if form.folders.is_empty() => {
                text.write_str(tr(l, "settings.programs.folders.hint"))
            }
            None => write!(text, "{}: {}", tr(l, "settings.programs.folders"), list.as_str()),
        };
        let tint = if self.programs.note.is_some() { color::danger() } else { color::muted() };
        let y = BACK.bottom() + 20;
        let old = c.set_clip(Rect::new(CONTENT_X, y - 16, CONTENT_W, SAVE.y - y + 12));
        f.regular14.draw_wrapped(c, CONTENT_X + 4, y, CONTENT_W - 8, 18, text.as_str(), tint);
        c.set_clip(old);
        ui::button(
            c,
            &f.medium14,
            SAVE,
            tr(l, "settings.programs.done"),
            ButtonKind::Primary,
            self.program_state(Action::FoldersDone),
        );
    }

    fn draw_program_token(&self, c: &mut Canvas, token: &str) {
        let l = self.lang;
        let f = self.f;
        Self::card(c, TOKEN, State::Normal);
        let x = TOKEN.x + 20;
        let title = tr(l, "settings.programs.token");
        f.medium14.draw(c, x, TOKEN.y + 28, title, color::foreground());
        f.regular14.draw_wrapped(
            c,
            x,
            TOKEN.y + 50,
            TOKEN.w - 40,
            18,
            tr(l, "settings.programs.token.desc"),
            color::muted(),
        );
        // The key in two lines, whole.
        let (a, b) = token.split_at(token.len() / 2);
        let y = COPY.y - 34;
        f.medium14.draw(c, x, y, a, color::foreground());
        f.medium14.draw(c, x, y + 20, b, color::foreground());
        ui::button(
            c,
            &f.medium14,
            COPY,
            tr(l, "settings.programs.copy"),
            ButtonKind::Secondary,
            self.program_state(Action::Copy),
        );
        if self.programs.copied {
            let text = tr(l, "settings.programs.copied");
            f.regular14.draw_centered_v(c, COPY.right() + 14, COPY.y, COPY.h, text, color::muted());
        }
        let mut address = Text::<96>::new();
        let label = tr(l, "settings.programs.address");
        let _ = write!(address, "{label}: http://127.0.0.1:{MCP_PORT}/mcp");
        f.regular14.draw(c, x, COPY.bottom() + 34, address.as_str(), color::foreground());
        ui::button(
            c,
            &f.medium14,
            SAVE,
            tr(l, "settings.programs.done"),
            ButtonKind::Primary,
            self.program_state(Action::Cancel),
        );
    }
}
