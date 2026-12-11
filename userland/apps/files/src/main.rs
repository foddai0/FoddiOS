//! Files: a file explorer laid out like desktop explorers. A toolbar with
//! back, forward, up and the address (a breadcrumb), a command bar (new
//! folder, new text file, rename, delete), a navigation pane with the
//! disks and the disk's top folders, a details list (name, date modified,
//! type, size) and a status bar. Text files open in a viewer window.
//!
//! Windows programs (.exe) run in a console window: Files asks the shell.
//!
//! Capabilities: 0 = display server endpoint, 1 = vfs endpoint, 2 = the
//! shell's endpoint (apps badge).
//! Start arguments: as for the welcome app (language in argument 0).
//!
//! Mouse: click selects, double click opens, the wheel scrolls. Keys:
//! arrows, Enter opens, Backspace goes up, F2 renames, Delete deletes.

#![no_std]
#![no_main]

mod fsutil;
mod viewer;

use core::fmt::Write;

use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Color, Rect};
use foddi_locale::{Lang, Text, tr};
use fsutil::{Entry, MAX_ENTRIES, Path};
use libfoddi::display::{
    Display, Event, EventKind, FLAG_DECORATED, LAYER_NORMAL, PLACE_AUTO, Surface, key,
};
use libfoddi::fs::{Mount, NAME_MAX};
use libfoddi::ipc::Handle;
use libfoddi::println;
use libfoddi::syscall::{self, EROFS};
use viewer::Viewer;

libfoddi::entry!(main);

const VFS: Handle = 1;
const DISK_BUF: u64 = 0x1000_0000;
const BOOT_BUF: u64 = 0x1100_0000;
const SHELL: Handle = 2;
/// Pages that carry program paths to the shell, one per launch.
const RUN_PAGES: u64 = 0x3000_0000;
const MAX_RUNS: u64 = 4096;

const W: i32 = 980;
const H: i32 = 600;
const TOOLBAR_H: i32 = 52;
const CMD_Y: i32 = TOOLBAR_H;
const CMD_H: i32 = 44;
const BODY_Y: i32 = CMD_Y + CMD_H + 1;
const SIDEBAR_W: i32 = 210;
const LIST_X: i32 = SIDEBAR_W + 1;
const HEADER_H: i32 = 32;
const LIST_Y: i32 = BODY_Y + HEADER_H;
const ROW_H: i32 = 28;
const STATUS_H: i32 = 30;
const LIST_BOTTOM: i32 = H - STATUS_H;
const ROWS: usize = ((LIST_BOTTOM - LIST_Y) / ROW_H) as usize;
const SIDE_ROW_H: i32 = 32;
/// Top folders of the disk shown in the navigation pane.
const MAX_TOP: usize = 8;
/// Columns: date modified, type and the right edge of size.
const COL_DATE: i32 = 540;
const COL_TYPE: i32 = 700;
const COL_SIZE_END: i32 = W - 24;
const DOUBLE_CLICK_MS: u32 = 500;
const DIALOG: Rect = Rect::new((W - 440) / 2, (H - 184) / 2, 440, 184);

static mut ENTRIES: [Entry; MAX_ENTRIES] = [Entry::EMPTY; MAX_ENTRIES];

fn entries() -> &'static mut [Entry; MAX_ENTRIES] {
    // SAFETY: the program is single-threaded and only the one `Explorer`
    // uses the array.
    unsafe { &mut *core::ptr::addr_of_mut!(ENTRIES) }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Place {
    Disk,
    System,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Command {
    NewFolder,
    NewFile,
    Rename,
    Delete,
}

const COMMANDS: [(Command, &str, &str); 4] = [
    (Command::NewFolder, "+", "files.cmd.new_folder"),
    (Command::NewFile, "+", "files.cmd.new_file"),
    (Command::Rename, "R", "files.cmd.rename"),
    (Command::Delete, "\u{d7}", "files.cmd.delete"),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Back,
    Forward,
    Up,
    /// Breadcrumb segment: 0 is the place, n the n-th folder.
    Crumb(usize),
    Cmd(Command),
    /// Navigation pane row: 0 the disk, then its top folders, then System.
    Side(usize),
    Row(usize),
    /// The empty part of the list.
    List,
    DialogOk,
    DialogCancel,
}

/// A place in the history.
#[derive(Clone, Copy)]
struct Location {
    place: Place,
    path: Path,
}

/// A small stack of locations (oldest dropped when full).
struct History {
    items: [Option<Location>; 8],
    n: usize,
}

impl History {
    const fn new() -> History {
        History { items: [None; 8], n: 0 }
    }

    fn push(&mut self, l: Location) {
        if self.n == self.items.len() {
            self.items.rotate_left(1);
            self.n -= 1;
        }
        self.items[self.n] = Some(l);
        self.n += 1;
    }

    fn pop(&mut self) -> Option<Location> {
        if self.n == 0 {
            return None;
        }
        self.n -= 1;
        self.items[self.n].take()
    }

    fn clear(&mut self) {
        self.n = 0;
    }
}

/// A name being edited in place (rename, or naming a new item).
struct Edit {
    /// The entry's current name.
    original: Entry,
    buf: [u8; NAME_MAX],
    len: usize,
    /// Byte position of the caret.
    caret: usize,
    /// Selected text: `buf[..selected]` (the name without its extension
    /// when editing starts, like desktop explorers do). 0 for none.
    selected: usize,
}

impl Edit {
    fn new(e: &Entry) -> Edit {
        let mut edit =
            Edit { original: *e, buf: [0; NAME_MAX], len: e.name_len, caret: 0, selected: 0 };
        edit.buf[..e.name_len].copy_from_slice(&e.name[..e.name_len]);
        let ext = e.extension().len();
        edit.selected = if ext > 0 { e.name_len - ext - 1 } else { e.name_len };
        edit.caret = edit.selected;
        edit
    }

    fn text(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }

    /// Removes `buf[from..to]`.
    fn cut(&mut self, from: usize, to: usize) {
        self.buf.copy_within(to..self.len, from);
        self.len -= to - from;
        self.caret = from;
    }

    fn drop_selection(&mut self) -> bool {
        let had = self.selected > 0;
        if had {
            self.cut(0, self.selected);
            self.selected = 0;
        }
        had
    }

    fn insert(&mut self, ch: char) {
        self.drop_selection();
        let mut tmp = [0u8; 4];
        let s = ch.encode_utf8(&mut tmp).as_bytes();
        if self.len + s.len() > self.buf.len() {
            return;
        }
        self.buf.copy_within(self.caret..self.len, self.caret + s.len());
        self.buf[self.caret..self.caret + s.len()].copy_from_slice(s);
        self.len += s.len();
        self.caret += s.len();
    }

    /// The character boundary before / after the caret.
    fn prev(&self) -> usize {
        self.text()[..self.caret].char_indices().last().map_or(0, |(i, _)| i)
    }

    fn next(&self) -> usize {
        self.text()[self.caret..].chars().next().map_or(self.caret, |c| self.caret + c.len_utf8())
    }

    fn key(&mut self, code: u32) {
        match code {
            key::BACKSPACE => {
                if !self.drop_selection() && self.caret > 0 {
                    self.cut(self.prev(), self.caret);
                }
            }
            key::DELETE => {
                if !self.drop_selection() && self.caret < self.len {
                    let next = self.next();
                    self.cut(self.caret, next);
                }
            }
            key::LEFT => {
                self.selected = 0;
                self.caret = self.prev();
            }
            key::RIGHT => {
                self.selected = 0;
                self.caret = self.next();
            }
            key::HOME => {
                self.selected = 0;
                self.caret = 0;
            }
            key::END => {
                self.selected = 0;
                self.caret = self.len;
            }
            _ => {
                if let Some(ch) = char::from_u32(code).filter(|c| !c.is_control() && code < 0xe000)
                {
                    self.insert(ch);
                }
            }
        }
    }
}

struct Explorer<'a> {
    f: &'a Fonts,
    lang: Lang,
    disk: Option<Mount>,
    boot: Option<Mount>,
    here: Location,
    count: usize,
    top_dirs: [Entry; MAX_TOP],
    top_count: usize,
    selected: Option<usize>,
    scroll: usize,
    hover: Option<Target>,
    pressed: Option<Target>,
    back: History,
    forward: History,
    edit: Option<Edit>,
    /// Entry waiting for the delete confirmation.
    confirm: Option<usize>,
    status: Text<160>,
    /// Row and time of the last click, for double clicks.
    last_click: Option<(usize, u32)>,
    viewer: Viewer,
    /// Windows programs started so far (each used one page of RUN_PAGES).
    runs: u64,
}

/// "12 KB" in the style of desktop explorers (rounded up).
fn format_size(size: u64, out: &mut Text<24>) {
    let kb = size.div_ceil(1024);
    let _ = if kb < 100_000 {
        write!(out, "{kb} KB")
    } else {
        write!(out, "{} MB", size.div_ceil(1024 * 1024))
    };
}

/// A FAT date and time as "dd/mm/yyyy hh:mm" (Italian) or
/// "mm/dd/yyyy hh:mm" (English).
fn format_date(lang: Lang, v: u32, out: &mut Text<24>) {
    if v == 0 {
        let _ = out.write_str("\u{2014}");
        return;
    }
    let (date, time) = (v >> 16, v & 0xffff);
    let (y, m, d) = (1980 + (date >> 9), (date >> 5) & 15, date & 31);
    let (hh, mm) = (time >> 11, (time >> 5) & 63);
    let _ = match lang {
        Lang::Italian => write!(out, "{d:02}/{m:02}/{y} {hh:02}:{mm:02}"),
        _ => write!(out, "{m:02}/{d:02}/{y} {hh:02}:{mm:02}"),
    };
}

impl Explorer<'_> {
    fn mount(&mut self, place: Place) -> Option<&mut Mount> {
        match place {
            Place::Disk => self.disk.as_mut(),
            Place::System => self.boot.as_mut(),
        }
    }

    fn here_mount(&mut self) -> Option<&mut Mount> {
        self.mount(self.here.place)
    }

    fn writable(&self) -> bool {
        self.here.place == Place::Disk
    }

    fn place_name(&self, place: Place) -> &'static str {
        match place {
            Place::Disk => tr(self.lang, "files.place.disk"),
            Place::System => tr(self.lang, "files.place.system"),
        }
    }

    fn set_status(&mut self, key: &'static str, err: i64) {
        self.status = Text::new();
        let _ = self.status.write_str(tr(self.lang, key));
        if err != 0 {
            let reason = match err {
                EROFS => tr(self.lang, "files.err.readonly"),
                syscall::EEXIST => tr(self.lang, "files.err.exists"),
                syscall::EINVAL => tr(self.lang, "files.err.name"),
                syscall::ENOSPC => tr(self.lang, "files.err.full"),
                _ => "",
            };
            let _ = if reason.is_empty() {
                write!(self.status, " ({} {err})", tr(self.lang, "files.err.code"))
            } else {
                write!(self.status, ": {reason}")
            };
        }
    }

    // ---- navigation -----------------------------------------------------

    /// Lists the current folder again.
    fn reload(&mut self) -> Result<(), i64> {
        let here = self.here;
        let m = self.here_mount().ok_or(syscall::ENOENT)?;
        self.count = fsutil::list(m, &here.path, entries())?;
        if self.selected.is_some_and(|s| s >= self.count) {
            self.selected = None;
        }
        self.scroll = self.scroll.min(self.count.saturating_sub(ROWS));
        if here.place == Place::Disk && here.path.is_root() {
            self.refresh_sidebar();
        }
        Ok(())
    }

    /// Reads the disk's top folders for the navigation pane.
    fn refresh_sidebar(&mut self) {
        self.top_count = 0;
        if self.here.place == Place::Disk && self.here.path.is_root() {
            for e in entries()[..self.count].iter().filter(|e| e.is_dir).take(MAX_TOP) {
                self.top_dirs[self.top_count] = *e;
                self.top_count += 1;
            }
            return;
        }
        let mut list = [Entry::EMPTY; MAX_TOP * 2];
        let Some(m) = self.disk.as_mut() else { return };
        if let Ok(n) = fsutil::list(m, &Path::root(), &mut list) {
            for e in list[..n].iter().filter(|e| e.is_dir).take(MAX_TOP) {
                self.top_dirs[self.top_count] = *e;
                self.top_count += 1;
            }
        }
    }

    fn go(&mut self, to: Location, record: bool) {
        let from = self.here;
        self.here = to;
        self.selected = None;
        self.scroll = 0;
        match self.reload() {
            Ok(()) => {
                if record {
                    self.back.push(from);
                    self.forward.clear();
                }
                self.status = Text::new();
                println!("files: open {:?}:/{} ({} items)", to.place, to.path.as_str(), self.count);
            }
            Err(e) => {
                self.here = from;
                let _ = self.reload();
                self.set_status("files.err.open", e);
            }
        }
    }

    fn go_back(&mut self) {
        if let Some(l) = self.back.pop() {
            self.forward.push(self.here);
            self.go(l, false);
        }
    }

    fn go_forward(&mut self) {
        if let Some(l) = self.forward.pop() {
            self.back.push(self.here);
            self.go(l, false);
        }
    }

    fn go_up(&mut self) {
        if !self.here.path.is_root() {
            let up = Location { place: self.here.place, path: self.here.path.parent() };
            let came_from = self.here.path;
            self.go(up, true);
            // Select the folder we came out of.
            let name = came_from.name();
            self.selected = entries()[..self.count].iter().position(|e| e.name() == name);
            self.reveal();
        }
    }

    /// Opens entry `i`: enters a folder or shows a file in the viewer.
    fn open(&mut self, d: &mut Display, i: usize) {
        let e = entries()[i];
        let Ok(path) = self.here.path.join(e.name()) else { return };
        if e.is_dir {
            self.go(Location { place: self.here.place, path }, true);
            return;
        }
        if e.extension().eq_ignore_ascii_case("exe") {
            return self.run_windows(path.as_str(), e.name());
        }
        let f = self.f;
        let place = self.here.place;
        let Some(m) = (match place {
            Place::Disk => self.disk.as_mut(),
            Place::System => self.boot.as_mut(),
        }) else {
            return;
        };
        if let Err(err) = self.viewer.open(d, f, m, path.as_str(), e.name()) {
            self.set_status("files.err.view", err);
        }
    }

    /// Asks the shell to run the Windows program at `path` (in the
    /// current place) in a console window.
    fn run_windows(&mut self, path: &str, name: &str) {
        let mut full = Text::<300>::new();
        let mount = match self.here.place {
            Place::Disk => "disk",
            Place::System => "boot",
        };
        if write!(full, "/{mount}/{path}").is_err() || self.runs >= MAX_RUNS {
            return self.set_status("files.err.run", syscall::ENOMEM);
        }
        let page = RUN_PAGES + self.runs * 4096;
        self.runs += 1;
        match libfoddi::shell::run_windows(SHELL, full.as_str(), page) {
            Ok(()) => println!("files: running '{name}'"),
            Err(e) => {
                println!("files: cannot run '{name}': error {e}");
                self.set_status("files.err.run", e);
            }
        }
    }

    /// Keeps the selected row visible.
    fn reveal(&mut self) {
        if let Some(s) = self.selected {
            if s < self.scroll {
                self.scroll = s;
            } else if s >= self.scroll + ROWS {
                self.scroll = s + 1 - ROWS;
            }
        }
    }

    fn select_name(&mut self, name: &str) {
        self.selected = entries()[..self.count].iter().position(|e| e.name() == name);
        self.reveal();
    }

    // ---- commands -------------------------------------------------------

    fn new_item(&mut self, folder: bool) {
        if !self.writable() {
            self.set_status("files.err.create", EROFS);
            return;
        }
        self.commit_edit();
        let (base, ext) = if folder {
            (tr(self.lang, "files.new_folder"), "")
        } else {
            (tr(self.lang, "files.new_file"), ".txt")
        };
        let dir = self.here.path;
        let Some(m) = self.disk.as_mut() else { return };
        let mut name = [0u8; 96];
        let created = fsutil::unique_name(m, &dir, base, ext, &mut name)
            .and_then(|p| m.create(p.as_str(), folder).map(|f| (p, f)));
        match created {
            Ok((path, file)) => {
                m.close(file);
                let kind = if folder { "folder" } else { "file" };
                println!("files: created {kind} '{}'", path.name());
                let _ = self.reload();
                self.select_name(path.name());
                self.start_edit();
            }
            Err(e) => self.set_status("files.err.create", e),
        }
    }

    fn start_edit(&mut self) {
        let Some(i) = self.selected else { return };
        if !self.writable() {
            self.set_status("files.err.rename", EROFS);
            return;
        }
        self.edit = Some(Edit::new(&entries()[i]));
    }

    /// Applies the name being edited.
    fn commit_edit(&mut self) {
        let Some(edit) = self.edit.take() else { return };
        let new = edit.text().trim();
        let old = edit.original.name();
        if new.is_empty() || new == old {
            return;
        }
        let dir = self.here.path;
        let (Ok(from), Ok(to)) = (dir.join(old), dir.join(new)) else {
            self.set_status("files.err.rename", syscall::ENAMETOOLONG);
            return;
        };
        let Some(m) = self.disk.as_mut() else { return };
        match m.rename(from.as_str(), to.as_str()) {
            Ok(()) => {
                println!("files: renamed '{old}' to '{new}'");
                let _ = self.reload();
                self.select_name(to.name());
                self.status = Text::new();
            }
            Err(e) => self.set_status("files.err.rename", e),
        }
    }

    fn ask_delete(&mut self) {
        if !self.writable() {
            self.set_status("files.err.delete", EROFS);
            return;
        }
        self.confirm = self.selected;
    }

    fn delete(&mut self) {
        let Some(i) = self.confirm.take() else { return };
        let e = entries()[i];
        let Ok(path) = self.here.path.join(e.name()) else { return };
        let Some(m) = self.disk.as_mut() else { return };
        match fsutil::remove_tree(m, &path) {
            Ok(()) => {
                println!("files: deleted '{}'", e.name());
                let _ = self.reload();
                self.selected = None;
                if self.count > 0 {
                    self.selected = Some(i.min(self.count - 1));
                }
                self.status = Text::new();
            }
            Err(err) => {
                let _ = self.reload();
                self.set_status("files.err.delete", err);
            }
        }
    }

    fn command(&mut self, c: Command) {
        match c {
            Command::NewFolder => self.new_item(true),
            Command::NewFile => self.new_item(false),
            Command::Rename => self.start_edit(),
            Command::Delete => self.ask_delete(),
        }
    }

    fn command_enabled(&self, c: Command) -> bool {
        match c {
            Command::NewFolder | Command::NewFile => self.writable(),
            Command::Rename | Command::Delete => self.writable() && self.selected.is_some(),
        }
    }

    // ---- layout ---------------------------------------------------------

    fn nav_button(i: i32) -> Rect {
        Rect::new(12 + i * 38, 10, 32, 32)
    }

    fn address_rect() -> Rect {
        Rect::new(132, 10, W - 144, 32)
    }

    /// Breadcrumb segments: (rect, label) for the place and each folder.
    fn crumbs(&self, mut visit: impl FnMut(usize, Rect, &str)) {
        let bar = Self::address_rect();
        let font = &self.f.regular14;
        let mut x = bar.x + 12;
        let mut put = |i: usize, label: &str| {
            let w = font.width(label) + 12;
            visit(i, Rect::new(x - 6, bar.y + 4, w, bar.h - 8), label);
            x += w + 14;
        };
        put(0, self.place_name(self.here.place));
        for (i, part) in self.here.path.parts().enumerate() {
            put(i + 1, part);
        }
    }

    fn command_rects(&self) -> [Rect; COMMANDS.len()] {
        let mut x = 12;
        core::array::from_fn(|i| {
            let w = self.f.regular14.width(tr(self.lang, COMMANDS[i].2)) + 46;
            let r = Rect::new(x, CMD_Y + 6, w, CMD_H - 12);
            x += w + 6 + if i == 1 { 14 } else { 0 };
            r
        })
    }

    fn side_rect(i: usize) -> Rect {
        Rect::new(8, BODY_Y + 34 + i as i32 * SIDE_ROW_H, SIDEBAR_W - 16, SIDE_ROW_H - 2)
    }

    /// Number of navigation pane rows.
    fn side_rows(&self) -> usize {
        self.top_count + 2
    }

    fn row_rect(&self, i: usize) -> Option<Rect> {
        if i < self.scroll || i >= self.scroll + ROWS {
            return None;
        }
        let y = LIST_Y + (i - self.scroll) as i32 * ROW_H;
        Some(Rect::new(LIST_X + 8, y, W - LIST_X - 16, ROW_H))
    }

    fn dialog_buttons(&self) -> (Rect, Rect) {
        let f = &self.f.medium14;
        let ok_w = ui::button_width(f, tr(self.lang, "files.cmd.delete"));
        let cancel_w = ui::button_width(f, tr(self.lang, "files.cancel"));
        let y = DIALOG.bottom() - 52;
        let ok = Rect::new(DIALOG.right() - 20 - ok_w, y, ok_w, 32);
        (ok, Rect::new(ok.x - 10 - cancel_w, y, cancel_w, 32))
    }

    fn target_at(&self, x: i32, y: i32) -> Option<Target> {
        if self.confirm.is_some() {
            let (ok, cancel) = self.dialog_buttons();
            return if ok.contains(x, y) {
                Some(Target::DialogOk)
            } else if cancel.contains(x, y) {
                Some(Target::DialogCancel)
            } else {
                None
            };
        }
        for (i, t) in [Target::Back, Target::Forward, Target::Up].into_iter().enumerate() {
            if Self::nav_button(i as i32).contains(x, y) {
                return Some(t);
            }
        }
        let mut crumb = None;
        self.crumbs(|i, r, _| {
            if r.contains(x, y) {
                crumb = Some(Target::Crumb(i));
            }
        });
        if crumb.is_some() {
            return crumb;
        }
        if let Some(i) = self.command_rects().iter().position(|r| r.contains(x, y)) {
            return Some(Target::Cmd(COMMANDS[i].0));
        }
        if let Some(i) = (0..self.side_rows()).find(|&i| Self::side_rect(i).contains(x, y)) {
            return Some(Target::Side(i));
        }
        if x >= LIST_X && (LIST_Y..LIST_BOTTOM).contains(&y) {
            let i = self.scroll + ((y - LIST_Y) / ROW_H) as usize;
            return Some(if i < self.count { Target::Row(i) } else { Target::List });
        }
        None
    }

    fn state(&self, t: Target, enabled: bool) -> State {
        if !enabled {
            return State::Disabled;
        }
        match (self.hover == Some(t), self.pressed == Some(t)) {
            (true, true) => State::Pressed,
            (true, false) => State::Hover,
            _ => State::Normal,
        }
    }

    // ---- drawing --------------------------------------------------------

    fn draw(&self, c: &mut Canvas) {
        c.fill_rect(Rect::new(0, 0, W, H), color::CANVAS);
        self.draw_toolbar(c);
        self.draw_commands(c);
        c.fill_rect(Rect::new(0, BODY_Y - 1, W, 1), color::SEPARATOR);
        self.draw_sidebar(c);
        c.fill_rect(Rect::new(SIDEBAR_W, BODY_Y, 1, H - BODY_Y), color::SEPARATOR);
        self.draw_list(c);
        self.draw_status(c);
        if self.confirm.is_some() {
            self.draw_dialog(c);
        }
    }

    /// A flat icon button: fill on hover, glyph drawn by `glyph`.
    fn flat(c: &mut Canvas, r: Rect, state: State) {
        match state {
            State::Hover => c.fill_round_rect(r, 6, color::NAV_HOVER),
            State::Pressed => c.fill_round_rect(r, 6, color::CONTROL_PRESSED),
            _ => {}
        }
    }

    fn arrow(c: &mut Canvas, r: Rect, dir: i32, col: Color) {
        // dir: 0 left, 1 right, 2 up.
        let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
        match dir {
            0 | 1 => {
                let s = if dir == 0 { -1 } else { 1 };
                c.fill_rect(Rect::new(cx - 6, cy - 1, 12, 2), col);
                for i in 0..6 {
                    let x = cx + s * (6 - i) - if s > 0 { 1 } else { 0 };
                    c.fill_rect(Rect::new(x, cy - i - 1, 2, 1), col);
                    c.fill_rect(Rect::new(x, cy + i, 2, 1), col);
                }
            }
            _ => {
                c.fill_rect(Rect::new(cx - 1, cy - 6, 2, 13), col);
                for i in 0..6 {
                    c.fill_rect(Rect::new(cx - i - 1, cy - 6 + i, 1, 2), col);
                    c.fill_rect(Rect::new(cx + i, cy - 6 + i, 1, 2), col);
                }
            }
        }
    }

    fn draw_toolbar(&self, c: &mut Canvas) {
        let enabled = [self.back.n > 0, self.forward.n > 0, !self.here.path.is_root()];
        for (i, t) in [Target::Back, Target::Forward, Target::Up].into_iter().enumerate() {
            let r = Self::nav_button(i as i32);
            let state = self.state(t, enabled[i]);
            Self::flat(c, r, state);
            let col = if enabled[i] { color::FOREGROUND } else { color::TILE_DISABLED };
            Self::arrow(c, r, i as i32, col);
        }
        let bar = Self::address_rect();
        c.fill_round_rect(bar, 6, color::CONTROL_BORDER);
        c.fill_round_rect(bar.inset(1), 5, color::SURFACE);
        let old = c.set_clip(bar.inset(2));
        let last = self.here.path.depth();
        let font = &self.f.regular14;
        self.crumbs(|i, r, label| {
            if self.hover == Some(Target::Crumb(i)) {
                c.fill_round_rect(r, 4, color::NAV_HOVER);
            }
            let col = if i == last { color::FOREGROUND } else { color::MUTED };
            font.draw_centered_v(c, r.x + 6, r.y, r.h, label, col);
            if i < last {
                ui::chevron(c, r.right() + 4, r.y + (r.h - 11) / 2, color::MUTED);
            }
        });
        c.set_clip(old);
    }

    fn draw_commands(&self, c: &mut Canvas) {
        let rects = self.command_rects();
        for (i, (cmd, glyph, label)) in COMMANDS.iter().enumerate() {
            let r = rects[i];
            let enabled = self.command_enabled(*cmd);
            let state = self.state(Target::Cmd(*cmd), enabled);
            Self::flat(c, r, state);
            let tile = Rect::new(r.x + 8, r.y + (r.h - 20) / 2, 20, 20);
            let tint = match cmd {
                Command::NewFolder => Color::hex(0xf2b44c),
                Command::NewFile => Color::hex(0x8fb4ff),
                Command::Rename => Color::hex(0x9d9ba3),
                Command::Delete => color::DANGER,
            };
            let tint = if enabled { tint } else { color::TILE_DISABLED };
            c.fill_round_rect(tile, 5, tint);
            let gw = self.f.medium14.width(glyph);
            self.f.medium14.draw_centered_v(
                c,
                tile.x + (tile.w - gw) / 2,
                tile.y,
                tile.h,
                glyph,
                color::ON_PRIMARY,
            );
            let text = if enabled { color::FOREGROUND } else { color::MUTED };
            self.f.regular14.draw_centered_v(
                c,
                tile.right() + 8,
                r.y,
                r.h,
                tr(self.lang, label),
                text,
            );
            if i == 1 {
                c.fill_rect(Rect::new(r.right() + 9, r.y + 6, 1, r.h - 12), color::SEPARATOR);
            }
        }
    }

    /// A folder or file icon of 20 x 18 at (x, y).
    fn icon(c: &mut Canvas, x: i32, y: i32, e: &Entry) {
        if e.is_dir {
            c.fill_round_rect(Rect::new(x, y + 1, 9, 5), 2, Color::hex(0xd0912a));
            c.fill_round_rect(Rect::new(x, y + 3, 20, 14), 2, Color::hex(0xe5a33a));
            c.fill_round_rect(Rect::new(x, y + 6, 20, 11), 2, Color::hex(0xf5bd52));
            return;
        }
        let page = Rect::new(x + 3, y, 14, 18);
        c.fill_round_rect(page, 2, Color::hex(0xe9e7ee));
        c.fill_rect(Rect::new(page.right() - 5, page.y, 5, 5), Color::hex(0xb9b6c0));
        let ext = e.extension();
        if ext.eq_ignore_ascii_case("exe") {
            // A program: a small window.
            let win = Rect::new(page.x + 2, page.y + 6, 10, 9);
            c.fill_round_rect(win, 1, Color::hex(0x3b82f6));
            c.fill_rect(
                Rect::new(win.x + 1, win.y + 3, win.w - 2, win.h - 4),
                Color::hex(0x1c1b1f),
            );
        } else if ext.eq_ignore_ascii_case("txt") || ext.eq_ignore_ascii_case("md") {
            for k in 0..3 {
                c.fill_rect(Rect::new(page.x + 3, page.y + 7 + k * 3, 8, 1), Color::hex(0x8d8a96));
            }
        } else {
            c.fill_round_rect(Rect::new(page.x + 3, page.y + 9, 8, 6), 1, color::PRIMARY);
        }
    }

    fn drive_icon(c: &mut Canvas, x: i32, y: i32, system: bool) {
        let body = Rect::new(x, y + 4, 20, 11);
        c.fill_round_rect(body, 3, Color::hex(0x8d8a96));
        c.fill_round_rect(body.inset(1), 2, Color::hex(0x5f5c67));
        let led = if system { Color::hex(0x14b8a6) } else { color::SUCCESS };
        c.fill_rect(Rect::new(x + 14, y + 11, 3, 2), led);
    }

    fn draw_sidebar(&self, c: &mut Canvas) {
        let f = self.f;
        f.medium14.draw(c, 20, BODY_Y + 24, tr(self.lang, "files.side.this_pc"), color::MUTED);
        let current = match self.here.place {
            Place::System => Some(self.side_rows() - 1),
            Place::Disk if self.here.path.is_root() => Some(0),
            Place::Disk => {
                let first = self.here.path.parts().next().unwrap_or("");
                self.top_dirs[..self.top_count]
                    .iter()
                    .position(|e| e.name() == first)
                    .map(|i| i + 1)
            }
        };
        for i in 0..self.side_rows() {
            let r = Self::side_rect(i);
            if current == Some(i) {
                c.fill_round_rect(r, 6, color::NAV_ACTIVE);
                c.fill_round_rect(Rect::new(r.x, r.y + 8, 3, r.h - 16), 1, color::PRIMARY);
            } else if self.hover == Some(Target::Side(i)) {
                c.fill_round_rect(r, 6, color::NAV_HOVER);
            }
            let (label, indent) = if i == 0 {
                Self::drive_icon(c, r.x + 12, r.y + 6, false);
                (self.place_name(Place::Disk), 0)
            } else if i == self.side_rows() - 1 {
                Self::drive_icon(c, r.x + 12, r.y + 6, true);
                (self.place_name(Place::System), 0)
            } else {
                let e = &self.top_dirs[i - 1];
                Self::icon(c, r.x + 30, r.y + 6, e);
                (e.name(), 18)
            };
            let col = if current == Some(i) { color::NAV_ACTIVE_TEXT } else { color::FOREGROUND };
            let old = c.set_clip(r);
            f.regular14.draw_centered_v(c, r.x + 42 + indent, r.y, r.h, label, col);
            c.set_clip(old);
        }
    }

    fn type_name(&self, e: &Entry, out: &mut Text<24>) {
        if e.is_dir {
            let _ = out.write_str(tr(self.lang, "files.type.folder"));
            return;
        }
        let ext = e.extension();
        if ext.eq_ignore_ascii_case("exe") {
            let _ = out.write_str(tr(self.lang, "files.type.exe"));
            return;
        }
        let _ = out.write_str(tr(self.lang, "files.type.file"));
        if !ext.is_empty() && ext.len() <= 8 {
            let _ = out.write_str(" ");
            for ch in ext.chars() {
                let _ = out.write_char(ch.to_ascii_uppercase());
            }
        }
    }

    fn draw_list(&self, c: &mut Canvas) {
        let f = self.f;
        // Column headers.
        let hy = BODY_Y;
        let heads = [
            (LIST_X + 48, "files.col.name"),
            (COL_DATE, "files.col.modified"),
            (COL_TYPE, "files.col.type"),
        ];
        for (x, key) in heads {
            f.regular14.draw_centered_v(c, x, hy, HEADER_H, tr(self.lang, key), color::MUTED);
        }
        let size = tr(self.lang, "files.col.size");
        let sw = f.regular14.width(size);
        f.regular14.draw_centered_v(c, COL_SIZE_END - sw, hy, HEADER_H, size, color::MUTED);
        for x in [COL_DATE - 12, COL_TYPE - 12, COL_SIZE_END - 96] {
            c.fill_rect(Rect::new(x, hy + 8, 1, HEADER_H - 16), color::SEPARATOR);
        }
        c.fill_rect(Rect::new(LIST_X + 8, LIST_Y - 1, W - LIST_X - 16, 1), color::SEPARATOR);

        if self.count == 0 {
            let empty = tr(self.lang, "files.empty");
            let w = f.regular14.width(empty);
            let x = LIST_X + (W - LIST_X - w) / 2;
            f.regular14.draw(c, x, LIST_Y + 60, empty, color::MUTED);
        }
        let old = c.set_clip(Rect::new(LIST_X, LIST_Y, W - LIST_X, LIST_BOTTOM - LIST_Y));
        for i in self.scroll..self.count.min(self.scroll + ROWS) {
            let Some(r) = self.row_rect(i) else { continue };
            let e = &entries()[i];
            if self.selected == Some(i) {
                c.fill_round_rect(r, 5, color::NAV_ACTIVE);
            } else if self.hover == Some(Target::Row(i)) {
                c.fill_round_rect(r, 5, color::NAV_HOVER);
            }
            Self::icon(c, r.x + 12, r.y + 5, e);
            let name_box = Rect::new(r.x + 40, r.y, COL_DATE - 24 - (r.x + 40), r.h);
            match &self.edit {
                Some(edit) if self.selected == Some(i) => self.draw_edit(c, name_box, edit),
                _ => {
                    let clip = c.set_clip(name_box.intersect(&c.clip()));
                    f.regular14.draw_centered_v(
                        c,
                        name_box.x,
                        r.y,
                        r.h,
                        e.name(),
                        color::FOREGROUND,
                    );
                    c.set_clip(clip);
                }
            }
            let mut date = Text::<24>::new();
            format_date(self.lang, e.modified, &mut date);
            f.regular14.draw_centered_v(c, COL_DATE, r.y, r.h, date.as_str(), color::MUTED);
            let mut kind = Text::<24>::new();
            self.type_name(e, &mut kind);
            f.regular14.draw_centered_v(c, COL_TYPE, r.y, r.h, kind.as_str(), color::MUTED);
            if !e.is_dir {
                let mut size = Text::<24>::new();
                format_size(e.size, &mut size);
                let w = f.regular14.width(size.as_str());
                f.regular14.draw_centered_v(
                    c,
                    COL_SIZE_END - w,
                    r.y,
                    r.h,
                    size.as_str(),
                    color::MUTED,
                );
            }
        }
        c.set_clip(old);
        // Scroll bar.
        if self.count > ROWS {
            let track = Rect::new(W - 8, LIST_Y + 2, 4, LIST_BOTTOM - LIST_Y - 4);
            c.fill_round_rect(track, 2, color::SEPARATOR);
            let h = (track.h * ROWS as i32 / self.count as i32).max(20);
            let max = (self.count - ROWS) as i32;
            let y = track.y + (track.h - h) * self.scroll as i32 / max;
            c.fill_round_rect(Rect::new(track.x, y, 4, h), 2, color::MUTED);
        }
    }

    fn draw_edit(&self, c: &mut Canvas, r: Rect, edit: &Edit) {
        let field = Rect::new(r.x - 6, r.y + 2, r.w, r.h - 4);
        c.fill_round_rect(field, 4, color::PRIMARY);
        c.fill_round_rect(field.inset(1), 3, color::SURFACE);
        let old = c.set_clip(field.inset(2).intersect(&c.clip()));
        let font = &self.f.regular14;
        let text = edit.text();
        if edit.selected > 0 {
            let w = font.width(&text[..edit.selected]);
            c.fill_rect(Rect::new(r.x - 1, field.y + 4, w + 2, field.h - 8), Color::hex(0x8a4a22));
        }
        font.draw_centered_v(c, r.x, field.y, field.h, text, color::FOREGROUND);
        if edit.selected == 0 {
            let x = r.x + font.width(&text[..edit.caret]);
            c.fill_rect(Rect::new(x, field.y + 5, 1, field.h - 10), color::FOREGROUND);
        }
        c.set_clip(old);
    }

    fn draw_status(&self, c: &mut Canvas) {
        let y = LIST_BOTTOM;
        c.fill_rect(Rect::new(LIST_X, y, W - LIST_X, 1), color::SEPARATOR);
        let f = self.f;
        let mut text = Text::<160>::new();
        if !self.status.as_str().is_empty() {
            let _ = text.write_str(self.status.as_str());
        } else {
            let key = if self.count == 1 { "files.status.one" } else { "files.status.many" };
            let _ = write!(text, "{} {}", self.count, tr(self.lang, key));
            if let Some(i) = self.selected {
                let e = &entries()[i];
                let _ = write!(text, "    {}", tr(self.lang, "files.status.selected"));
                if !e.is_dir {
                    let mut size = Text::<24>::new();
                    format_size(e.size, &mut size);
                    let _ = write!(text, "  {}", size.as_str());
                }
            }
            if !self.writable() {
                let _ = write!(text, "    {}", tr(self.lang, "files.status.readonly"));
            }
        }
        let col = if self.status.as_str().is_empty() { color::MUTED } else { color::WARNING };
        f.regular14.draw_centered_v(c, LIST_X + 16, y, STATUS_H, text.as_str(), col);
    }

    fn draw_dialog(&self, c: &mut Canvas) {
        c.fill_rect_alpha(Rect::new(0, 0, W, H), Color::hex(0x000000), 120);
        c.drop_shadow(DIALOG, 12, 18, 6, Color::hex(0x000000), 160);
        ui::menu_background(c, DIALOG);
        let f = self.f;
        let Some(i) = self.confirm else { return };
        let e = &entries()[i];
        let mut title = Text::<128>::new();
        let _ = write!(title, "{} \u{ab}{}\u{bb}?", tr(self.lang, "files.confirm.title"), e.name());
        let old = c.set_clip(DIALOG.inset(16));
        f.semibold16.draw(c, DIALOG.x + 24, DIALOG.y + 40, title.as_str(), color::FOREGROUND);
        c.set_clip(old);
        let key = if e.is_dir { "files.confirm.folder" } else { "files.confirm.file" };
        f.regular14.draw_wrapped(
            c,
            DIALOG.x + 24,
            DIALOG.y + 70,
            DIALOG.w - 48,
            20,
            tr(self.lang, key),
            color::MUTED,
        );
        let (ok, cancel) = self.dialog_buttons();
        let ok_state = self.state(Target::DialogOk, true);
        let cancel_state = self.state(Target::DialogCancel, true);
        let delete = tr(self.lang, "files.cmd.delete");
        ui::button(c, &f.medium14, ok, delete, ButtonKind::Primary, ok_state);
        let cancel_label = tr(self.lang, "files.cancel");
        ui::button(c, &f.medium14, cancel, cancel_label, ButtonKind::Secondary, cancel_state);
    }

    // ---- input ----------------------------------------------------------

    fn activate(&mut self, d: &mut Display, t: Target) {
        match t {
            Target::Back => self.go_back(),
            Target::Forward => self.go_forward(),
            Target::Up => self.go_up(),
            Target::Crumb(i) => {
                let path = self.here.path.prefix(i);
                if path.depth() != self.here.path.depth() {
                    self.go(Location { place: self.here.place, path }, true);
                }
            }
            Target::Cmd(c) if self.command_enabled(c) => self.command(c),
            Target::Cmd(_) => {}
            Target::Side(i) => {
                let to = if i == 0 {
                    Location { place: Place::Disk, path: Path::root() }
                } else if i == self.side_rows() - 1 {
                    Location { place: Place::System, path: Path::root() }
                } else {
                    let Ok(path) = Path::root().join(self.top_dirs[i - 1].name()) else { return };
                    Location { place: Place::Disk, path }
                };
                self.go(to, true);
            }
            Target::DialogOk => self.delete(),
            Target::DialogCancel => self.confirm = None,
            Target::Row(_) | Target::List => {}
        }
        let _ = d;
    }

    fn key_edit(&mut self, code: u32) {
        match code {
            key::ENTER => self.commit_edit(),
            key::ESCAPE => self.edit = None,
            _ => {
                if let Some(edit) = self.edit.as_mut() {
                    edit.key(code);
                }
            }
        }
    }

    fn key(&mut self, d: &mut Display, code: u32) {
        if self.edit.is_some() {
            self.key_edit(code);
            return;
        }
        if self.confirm.is_some() {
            match code {
                key::ENTER => self.delete(),
                key::ESCAPE => self.confirm = None,
                _ => {}
            }
            return;
        }
        let last = self.count.checked_sub(1);
        let move_to = |s: Option<usize>, by: isize| -> Option<usize> {
            let last = last?;
            Some(match s {
                None => 0,
                Some(s) => (s as isize + by).clamp(0, last as isize) as usize,
            })
        };
        match code {
            key::DOWN => self.selected = move_to(self.selected, 1),
            key::UP => self.selected = move_to(self.selected, -1),
            key::PAGE_DOWN => self.selected = move_to(self.selected, ROWS as isize),
            key::PAGE_UP => self.selected = move_to(self.selected, -(ROWS as isize)),
            key::HOME => self.selected = last.map(|_| 0),
            key::END => self.selected = last,
            key::ENTER => {
                if let Some(i) = self.selected {
                    self.open(d, i);
                }
            }
            key::BACKSPACE => self.go_up(),
            key::DELETE => {
                if self.selected.is_some() {
                    self.ask_delete();
                }
            }
            key::F2 => self.start_edit(),
            _ => return,
        }
        self.reveal();
    }

    /// Returns true if the window needs redrawing.
    fn event(&mut self, d: &mut Display, e: Event) -> bool {
        if e.is(EventKind::Key) {
            self.key(d, e.code);
            return true;
        }
        if e.is(EventKind::Scroll) {
            let max = self.count.saturating_sub(ROWS) as isize;
            let to = (self.scroll as isize + 3 * e.code as i32 as isize).clamp(0, max) as usize;
            return core::mem::replace(&mut self.scroll, to) != to;
        }
        let target = if e.is(EventKind::Leave) { None } else { self.target_at(e.x, e.y) };
        if e.is(EventKind::MouseMove) || e.is(EventKind::Leave) {
            return core::mem::replace(&mut self.hover, target) != target;
        }
        if e.is(EventKind::ButtonDown) && e.code == 0 {
            println!("files: click at {},{} on {:?}", e.x, e.y, target);
            // Clicking away from a name being edited applies it.
            if self.edit.is_some()
                && !matches!(target, Some(Target::Row(i)) if Some(i) == self.selected)
            {
                self.commit_edit();
            }
            self.pressed = target;
            match target {
                Some(Target::Row(i)) => {
                    let now = e.time;
                    let double = self
                        .last_click
                        .is_some_and(|(j, t)| j == i && now.wrapping_sub(t) < DOUBLE_CLICK_MS);
                    self.selected = Some(i);
                    self.status = Text::new();
                    if double {
                        self.last_click = None;
                        if self.edit.is_none() {
                            self.open(d, i);
                        }
                    } else {
                        self.last_click = Some((i, now));
                    }
                }
                Some(Target::List) => {
                    self.selected = None;
                    self.last_click = None;
                }
                _ => {}
            }
            return true;
        }
        if e.is(EventKind::ButtonUp) && e.code == 0 {
            if let Some(t) = self.pressed.take().filter(|t| Some(*t) == target) {
                self.activate(d, t);
            }
            return true;
        }
        false
    }
}

fn main() -> i32 {
    let args = libfoddi::start_args();
    let lang = Lang::from_index(args[0] & 0xff);
    let Ok(mut d) = Display::connect(0) else { return 1 };
    let f = Fonts::load();
    let disk = Mount::connect(VFS, "disk", DISK_BUF);
    if let Err(e) = &disk {
        println!("files: no disk: error {e}");
    }
    let boot = Mount::connect(VFS, "boot", BOOT_BUF).ok();
    let place = if disk.is_ok() { Place::Disk } else { Place::System };
    let Ok(mut win) = d.create(
        W,
        H,
        PLACE_AUTO,
        PLACE_AUTO,
        LAYER_NORMAL | FLAG_DECORATED,
        tr(lang, "app.files"),
    ) else {
        return 1;
    };
    let mut x = Explorer {
        f: &f,
        lang,
        disk: disk.ok(),
        boot,
        here: Location { place, path: Path::root() },
        count: 0,
        top_dirs: [Entry::EMPTY; MAX_TOP],
        top_count: 0,
        selected: None,
        scroll: 0,
        hover: None,
        pressed: None,
        back: History::new(),
        forward: History::new(),
        edit: None,
        confirm: None,
        status: Text::new(),
        last_click: None,
        viewer: Viewer::new(lang),
        runs: 0,
    };
    if let Err(e) = x.reload() {
        x.set_status("files.err.open", e);
    }
    let redraw = |x: &Explorer, win: &mut Surface, d: &Display| {
        let mut c = Canvas::new(win.pixels(), W, H, W as usize);
        x.draw(&mut c);
        let _ = d.present_all(win);
    };
    redraw(&x, &mut win, &d);
    let _ = d.show(&win, true);
    println!("files: ready, {} items in {:?}:/", x.count, x.here.place);

    loop {
        if d.wait().is_err() {
            return 1;
        }
        let mut dirty = false;
        let mut viewer_dirty = false;
        while let Some(e) = d.next_event() {
            if x.viewer.id() == Some(e.surface) {
                viewer_dirty |= x.viewer.event(&d, e);
                continue;
            }
            if e.is(EventKind::Close) {
                println!("files: closed");
                return 0;
            }
            dirty |= x.event(&mut d, e);
        }
        if dirty {
            redraw(&x, &mut win, &d);
        }
        if viewer_dirty {
            x.viewer.redraw(&d, &f);
        }
    }
}
