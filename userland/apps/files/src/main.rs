//! Files: a file explorer laid out like desktop explorers. A toolbar with
//! back, forward, up and the address (a breadcrumb), a command bar (new
//! folder, new text file, rename, delete, cut, copy, paste), a navigation
//! pane with the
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
//! arrows, Enter opens, Backspace goes up, F2 renames, Delete deletes,
//! Ctrl+X / Ctrl+C / Ctrl+V cut, copy and paste files and folders (also
//! between the disk, USB drives and other volumes).

#![no_std]
#![no_main]

mod fsutil;
mod viewer;

use core::fmt::Write;

use foddi_gfx::fonts::Fonts;
use foddi_gfx::icon::{self, Icon};
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Color, Rect, icons};
use foddi_locale::{Lang, Text, tr, tr_fmt};
use fsutil::{Entry, MAX_ENTRIES, Path};
use libfoddi::display::{
    Display, Event, EventKind, FLAG_DECORATED, FLAG_RESIZABLE, LAYER_NORMAL, PLACE_AUTO, Surface,
    key,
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
const USB_BUF: u64 = 0x1200_0000;
/// Buffers of the volumes of other disks, 16 MiB apart.
const VOL_BUF: u64 = 0x1300_0000;
const SHELL: Handle = 2;
/// Pages that carry program paths to the shell, one per launch.
const RUN_PAGES: u64 = 0x3000_0000;
/// A path to open, when the shell starts Files for a document or a folder
/// (`SHELL_OPEN_PATH`): a memory object, its length in start argument 0
/// from bit 32.
const OPEN_PATH: Handle = 3;
const OPEN_BUF: u64 = 0x2f00_0000;
const MAX_RUNS: u64 = 4096;

/// Window size at start; the maximize button changes it.
const W: i32 = 980;
const H: i32 = 600;
/// Smallest size the window is drawn at.
const MIN_W: i32 = 760;
const MIN_H: i32 = 360;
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
const SIDE_ROW_H: i32 = 32;
/// Top folders of the disk shown in the navigation pane.
const MAX_TOP: usize = 8;
const DOUBLE_CLICK_MS: u32 = 500;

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
    /// The USB disk (a stick or an external disk), when one is plugged in.
    Usb,
    /// A volume of another disk (`/volN`, ADR-0024): index into
    /// `Explorer::vols`.
    Vol(u8),
}

/// What the system log may say of an item of `place`: the names on other
/// disks stay out of it.
fn logged(place: Place, name: &str) -> &str {
    if matches!(place, Place::Usb | Place::Vol(_)) { "..." } else { name }
}

/// Volumes of other disks shown at most.
const MAX_VOLS: usize = 4;

/// A volume of another disk: its mount, its name in vfs and its label.
struct Vol {
    mount: Mount,
    name: Text<8>,
    label: Text<24>,
    /// A Windows disk: it can only be read.
    read_only: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Command {
    NewFolder,
    NewFile,
    Rename,
    Delete,
    Cut,
    Copy,
    Paste,
}

const COMMANDS: [(Command, Icon, &str); 7] = [
    (Command::NewFolder, icons::FOLDER_PLUS, "files.cmd.new_folder"),
    (Command::NewFile, icons::FILE_PLUS, "files.cmd.new_file"),
    (Command::Rename, icons::PENCIL, "files.cmd.rename"),
    (Command::Delete, icons::TRASH_2, "files.cmd.delete"),
    (Command::Cut, icons::SCISSORS, "files.cmd.cut"),
    (Command::Copy, icons::COPY, "files.cmd.copy"),
    (Command::Paste, icons::CLIPBOARD_PASTE, "files.cmd.paste"),
];
/// Commands from this index on are icon buttons (their name shows in the
/// status bar on hover).
const FIRST_ICON_COMMAND: usize = 4;

/// A mount moved out of the explorer while it is the source of a copy.
enum Taken {
    Mount(Mount),
    Vol(Vol),
}

impl Taken {
    fn mount(&mut self) -> &mut Mount {
        match self {
            Taken::Mount(m) => m,
            Taken::Vol(v) => &mut v.mount,
        }
    }
}

/// A file or folder cut or copied, waiting to be pasted.
#[derive(Clone, Copy)]
struct Clip {
    place: Place,
    path: Path,
    /// Moved on paste (cut) rather than copied.
    cut: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Back,
    Forward,
    Up,
    /// Breadcrumb segment: 0 is the place, n the n-th folder.
    Crumb(usize),
    Cmd(Command),
    /// Navigation pane row: 0 the disk, then its top folders, then System,
    /// then the USB drive.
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
        match key::plain(code) {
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
    usb: Option<Mount>,
    vols: [Option<Vol>; MAX_VOLS],
    vol_count: usize,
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
    /// The status line reports a result, not an error.
    status_ok: bool,
    clip: Option<Clip>,
    /// Row and time of the last click, for double clicks.
    last_click: Option<(usize, u32)>,
    viewer: Viewer,
    /// Windows programs started so far (each used one page of RUN_PAGES).
    runs: u64,
    /// The letters typed to jump to a name (type-ahead), lower case, and
    /// when the last one came (milliseconds since boot).
    typed: Text<32>,
    typed_at: u32,
    /// Window size.
    w: i32,
    h: i32,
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
    fn list_bottom(&self) -> i32 {
        self.h - STATUS_H
    }

    /// Rows of the list that fit in the window.
    fn rows(&self) -> usize {
        ((self.list_bottom() - LIST_Y) / ROW_H).max(1) as usize
    }

    /// Columns: date modified, type and the right edge of size. They keep
    /// their widths; the name column takes the rest.
    fn col_date(&self) -> i32 {
        self.w - 440
    }

    fn col_type(&self) -> i32 {
        self.w - 280
    }

    fn col_size_end(&self) -> i32 {
        self.w - 24
    }

    /// The confirmation dialog, centred in the window.
    fn dialog(&self) -> Rect {
        Rect::new((self.w - 440) / 2, (self.h - 184) / 2, 440, 184)
    }

    /// The window is now `w` x `h`.
    fn resize(&mut self, w: i32, h: i32) {
        (self.w, self.h) = (w, h);
        self.scroll = self.scroll.min(self.count.saturating_sub(self.rows()));
        self.hover = None;
        self.pressed = None;
    }

    fn mount(&mut self, place: Place) -> Option<&mut Mount> {
        match place {
            Place::Disk => self.disk.as_mut(),
            Place::System => self.boot.as_mut(),
            Place::Usb => self.usb.as_mut(),
            Place::Vol(i) => self.vols.get_mut(i as usize)?.as_mut().map(|v| &mut v.mount),
        }
    }

    fn here_mount(&mut self) -> Option<&mut Mount> {
        self.mount(self.here.place)
    }

    fn writable(&self) -> bool {
        match self.here.place {
            Place::System => false,
            Place::Vol(i) => !matches!(self.vols.get(i as usize), Some(Some(v)) if v.read_only),
            _ => true,
        }
    }

    fn place_name(&self, place: Place) -> &str {
        match place {
            Place::Disk => tr(self.lang, "files.place.disk"),
            Place::System => tr(self.lang, "files.place.system"),
            Place::Usb => tr(self.lang, "files.place.usb"),
            Place::Vol(i) => match self.vols.get(i as usize).and_then(|v| v.as_ref()) {
                Some(v) if !v.label.as_str().is_empty() => v.label.as_str(),
                Some(v) => v.name.as_str(),
                None => "?",
            },
        }
    }

    fn set_status(&mut self, key: &'static str, err: i64) {
        self.status = Text::new();
        self.status_ok = false;
        let _ = self.status.write_str(tr(self.lang, key));
        if err != 0 {
            let reason = match err {
                EROFS => tr(self.lang, "files.err.readonly"),
                syscall::EEXIST => tr(self.lang, "files.err.exists"),
                syscall::EINVAL => tr(self.lang, "files.err.name"),
                syscall::ENOSPC => tr(self.lang, "files.err.full"),
                syscall::ENODEV => tr(self.lang, "files.err.no_disk"),
                syscall::EACCES => tr(self.lang, "files.err.protected"),
                syscall::ENOTSUP => tr(self.lang, "files.err.unsupported"),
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
        self.scroll = self.scroll.min(self.count.saturating_sub(self.rows()));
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
                let path = if to.path.is_root() { "" } else { logged(to.place, to.path.as_str()) };
                println!("files: open {:?}:/{path} ({} items)", to.place, self.count);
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
            Place::Usb => self.usb.as_mut(),
            Place::Vol(i) => {
                self.vols.get_mut(i as usize).and_then(|v| v.as_mut()).map(|v| &mut v.mount)
            }
        }) else {
            return;
        };
        if let Err(err) =
            self.viewer.open(d, f, m, path.as_str(), e.name(), logged(place, e.name()))
        {
            // Without its name: the system log keeps errors, and what is on
            // somebody's disk is their business.
            println!("files: file not shown ({err})");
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
            Place::Usb => "usb",
            Place::Vol(i) => self.vols[i as usize].as_ref().map_or("", |v| v.name.as_str()),
        };
        if write!(full, "/{mount}/{path}").is_err() || self.runs >= MAX_RUNS {
            return self.set_status("files.err.run", syscall::ENOMEM);
        }
        let page = RUN_PAGES + self.runs * 4096;
        self.runs += 1;
        match libfoddi::shell::run_windows(SHELL, full.as_str(), page) {
            Ok(()) => println!("files: running '{}'", logged(self.here.place, name)),
            Err(e) => {
                println!("files: cannot run '{}': error {e}", logged(self.here.place, name));
                self.set_status("files.err.run", e);
            }
        }
    }

    /// Opens a FoddiOS path the shell asked for (such as
    /// `/disk/Docs/note.txt`): a folder is shown, a file goes to the
    /// viewer. Returns true when a file is being viewed.
    fn open_given(&mut self, d: &mut Display, full: &str) -> bool {
        let rest = full.trim_start_matches('/');
        let (mount, inner) = rest.split_once('/').unwrap_or((rest, ""));
        let place = match mount {
            "disk" if self.disk.is_some() => Place::Disk,
            "boot" if self.boot.is_some() => Place::System,
            "usb" if self.usb.is_some() => Place::Usb,
            _ => match self.vols[..self.vol_count]
                .iter()
                .position(|v| v.as_ref().is_some_and(|v| v.name.as_str() == mount))
            {
                Some(i) => Place::Vol(i as u8),
                None => {
                    println!("files: cannot open a path in /{mount}: no such place");
                    return false;
                }
            },
        };
        let mut path = Path::root();
        for part in inner.split('/').filter(|p| !p.is_empty()) {
            match path.join(part) {
                Ok(p) => path = p,
                Err(_) => return false,
            }
        }
        let f = self.f;
        let Some(m) = (match place {
            Place::Disk => self.disk.as_mut(),
            Place::System => self.boot.as_mut(),
            Place::Usb => self.usb.as_mut(),
            Place::Vol(i) => {
                self.vols.get_mut(i as usize).and_then(|v| v.as_mut()).map(|v| &mut v.mount)
            }
        }) else {
            return false;
        };
        let is_dir = match m.open(path.as_str()) {
            Ok(file) => {
                let dir = file.is_dir;
                m.close(file);
                dir
            }
            Err(e) => {
                println!("files: cannot open '{}': error {e}", logged(place, full));
                return false;
            }
        };
        if is_dir || path.is_root() {
            println!("files: opened folder '{}'", logged(place, full));
            self.go(Location { place, path }, false);
            return false;
        }
        let name = path.name();
        match self.viewer.open(d, f, m, path.as_str(), name, logged(place, name)) {
            Ok(()) => true,
            Err(err) => {
                self.set_status("files.err.view", err);
                false
            }
        }
    }

    /// Keeps the selected row visible.
    fn reveal(&mut self) {
        if let Some(s) = self.selected {
            if s < self.scroll {
                self.scroll = s;
            } else if s >= self.scroll + self.rows() {
                self.scroll = s + 1 - self.rows();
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
        let Some(m) = self.here_mount() else { return };
        let mut name = [0u8; 96];
        let created = fsutil::unique_name(m, &dir, base, ext, &mut name)
            .and_then(|p| m.create(p.as_str(), folder).map(|f| (p, f)));
        match created {
            Ok((path, file)) => {
                m.close(file);
                let kind = if folder { "folder" } else { "file" };
                println!("files: created {kind} '{}'", logged(self.here.place, path.name()));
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
        let Some(m) = self.here_mount() else { return };
        match m.rename(from.as_str(), to.as_str()) {
            Ok(()) => {
                let at = self.here.place;
                println!("files: renamed '{}' to '{}'", logged(at, old), logged(at, new));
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
        let Some(m) = self.here_mount() else { return };
        match fsutil::remove_tree(m, &path) {
            Ok(()) => {
                println!("files: deleted '{}'", logged(self.here.place, e.name()));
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
            Command::Cut => self.clip(true),
            Command::Copy => self.clip(false),
            Command::Paste => self.paste(),
        }
    }

    fn command_enabled(&self, c: Command) -> bool {
        match c {
            Command::NewFolder | Command::NewFile => self.writable(),
            Command::Rename | Command::Delete | Command::Cut => {
                self.writable() && self.selected.is_some()
            }
            Command::Copy => self.selected.is_some(),
            Command::Paste => self.writable() && self.clip.is_some(),
        }
    }

    /// Cut (`cut`) or copy the selected entry: Paste moves or copies it.
    fn clip(&mut self, cut: bool) {
        let Some(i) = self.selected else { return };
        if cut && !self.writable() {
            return self.set_status("files.err.move", EROFS);
        }
        let e = entries()[i];
        let Ok(path) = self.here.path.join(e.name()) else { return };
        self.clip = Some(Clip { place: self.here.place, path, cut });
        let verb = if cut { "cut" } else { "copied" };
        println!("files: {verb} '{}'", logged(self.here.place, e.name()));
        self.status = Text::new();
        let key = if cut { "files.done.cut" } else { "files.done.copied" };
        let _ = write!(self.status, "{} '{}'", tr(self.lang, key), e.name());
        self.status_ok = true;
    }

    /// Pastes what was cut or copied into the current folder. A copy into
    /// the folder it came from gets a "name (2)" style name.
    fn paste(&mut self) {
        let Some(clip) = self.clip else { return };
        if !self.writable() {
            return self.set_status("files.err.paste", EROFS);
        }
        self.commit_edit();
        let dir = self.here.path;
        let same_mount = clip.place == self.here.place;
        let name = clip.path.name();
        if same_mount && fsutil::within(&dir, &clip.path) {
            // Into itself (or a folder inside it).
            return self.set_status("files.err.paste", syscall::EINVAL);
        }
        if clip.cut && same_mount && clip.path.parent().as_str() == dir.as_str() {
            // Moved to where it already is.
            self.clip = None;
            return;
        }
        let (base, ext) = match name.rfind('.') {
            Some(dot) if dot > 0 => (&name[..dot], &name[dot..]),
            _ => (name, ""),
        };
        let mut buf = [0u8; 96];
        let Some(m) = self.here_mount() else { return };
        let to = match fsutil::unique_name(m, &dir, base, ext, &mut buf) {
            Ok(p) => p,
            Err(e) => return self.set_status("files.err.paste", e),
        };
        let result = if clip.cut && same_mount {
            m.rename(clip.path.as_str(), to.as_str()).map(|()| 0)
        } else {
            self.transfer(&clip, &to)
        };
        match result {
            Ok(bytes) => {
                let verb = if clip.cut { "moved" } else { "pasted" };
                println!(
                    "files: {verb} '{}' as '{}' ({bytes} bytes)",
                    logged(clip.place, clip.path.as_str()),
                    logged(self.here.place, to.as_str())
                );
                if clip.cut {
                    self.clip = None;
                }
                let _ = self.reload();
                self.select_name(to.name());
                self.status = Text::new();
                self.status_ok = true;
                let key = if clip.cut { "files.done.moved" } else { "files.done.pasted" };
                let _ = write!(self.status, "{} '{}'", tr(self.lang, key), to.name());
            }
            Err(e) => {
                let _ = self.reload();
                self.set_status("files.err.paste", e);
            }
        }
    }

    /// Copies `clip` to `to` in the current place; a cut is removed from
    /// where it was once the copy is complete.
    fn transfer(&mut self, clip: &Clip, to: &Path) -> Result<u64, i64> {
        let here = self.here.place;
        if clip.place == here {
            let m = self.here_mount().ok_or(syscall::ENODEV)?;
            let r = fsutil::copy_tree(m, &clip.path, None, to);
            if r.is_err() {
                // Leave no half copy behind.
                let _ = fsutil::remove_tree(m, to);
            }
            return r;
        }
        // Between two mounts: take the source out for the copy.
        let mut src = self.take_mount(clip.place).ok_or(syscall::ENODEV)?;
        let r = match self.mount(here) {
            Some(dst) => {
                let r = fsutil::copy_tree(src.mount(), &clip.path, Some(&mut *dst), to);
                if r.is_err() {
                    let _ = fsutil::remove_tree(dst, to);
                }
                r
            }
            None => Err(syscall::ENODEV),
        };
        let r = match r {
            Ok(n) if clip.cut => fsutil::remove_tree(src.mount(), &clip.path).map(|()| n),
            r => r,
        };
        self.put_mount(clip.place, src);
        r
    }

    /// Moves the mount of `place` out of the explorer for a copy between
    /// two mounts (see `put_mount`).
    fn take_mount(&mut self, place: Place) -> Option<Taken> {
        Some(match place {
            Place::Disk => Taken::Mount(self.disk.take()?),
            Place::System => Taken::Mount(self.boot.take()?),
            Place::Usb => Taken::Mount(self.usb.take()?),
            Place::Vol(i) => Taken::Vol(self.vols.get_mut(i as usize)?.take()?),
        })
    }

    fn put_mount(&mut self, place: Place, t: Taken) {
        match (place, t) {
            (Place::Disk, Taken::Mount(m)) => self.disk = Some(m),
            (Place::System, Taken::Mount(m)) => self.boot = Some(m),
            (Place::Usb, Taken::Mount(m)) => self.usb = Some(m),
            (Place::Vol(i), Taken::Vol(v)) => self.vols[i as usize] = Some(v),
            _ => {}
        }
    }

    // ---- layout ---------------------------------------------------------

    fn nav_button(i: i32) -> Rect {
        Rect::new(12 + i * 38, 10, 32, 32)
    }

    fn address_rect(&self) -> Rect {
        Rect::new(132, 10, self.w - 144, 32)
    }

    /// Breadcrumb segments: (rect, label) for the place and each folder.
    fn crumbs(&self, mut visit: impl FnMut(usize, Rect, &str)) {
        let bar = self.address_rect();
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
            let w = if i >= FIRST_ICON_COMMAND {
                36
            } else {
                self.f.regular14.width(tr(self.lang, COMMANDS[i].2)) + 46
            };
            let r = Rect::new(x, CMD_Y + 6, w, CMD_H - 12);
            let gap = i == 1 || i + 1 == FIRST_ICON_COMMAND;
            x += w + 6 + if gap { 14 } else { 0 };
            r
        })
    }

    fn side_rect(i: usize) -> Rect {
        Rect::new(8, BODY_Y + 34 + i as i32 * SIDE_ROW_H, SIDEBAR_W - 16, SIDE_ROW_H - 2)
    }

    /// Number of navigation pane rows.
    fn side_rows(&self) -> usize {
        self.top_count + self.vol_count + 3
    }

    /// The sidebar row of volume `i`.
    fn vol_row(&self, i: usize) -> usize {
        1 + self.top_count + i
    }

    fn row_rect(&self, i: usize) -> Option<Rect> {
        if i < self.scroll || i >= self.scroll + self.rows() {
            return None;
        }
        let y = LIST_Y + (i - self.scroll) as i32 * ROW_H;
        Some(Rect::new(LIST_X + 8, y, self.w - LIST_X - 16, ROW_H))
    }

    fn dialog_buttons(&self) -> (Rect, Rect) {
        let f = &self.f.medium14;
        let ok_w = ui::button_width(f, tr(self.lang, "files.cmd.delete"));
        let cancel_w = ui::button_width(f, tr(self.lang, "files.cancel"));
        let y = self.dialog().bottom() - 52;
        let ok = Rect::new(self.dialog().right() - 20 - ok_w, y, ok_w, 32);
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
        if x >= LIST_X && (LIST_Y..self.list_bottom()).contains(&y) {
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
        c.fill_rect(Rect::new(0, 0, self.w, self.h), color::canvas());
        self.draw_toolbar(c);
        self.draw_commands(c);
        c.fill_rect(Rect::new(0, BODY_Y - 1, self.w, 1), color::separator());
        self.draw_sidebar(c);
        c.fill_rect(Rect::new(SIDEBAR_W, BODY_Y, 1, self.h - BODY_Y), color::separator());
        self.draw_list(c);
        self.draw_status(c);
        if self.confirm.is_some() {
            self.draw_dialog(c);
        }
    }

    /// A flat icon button: fill on hover, glyph drawn by `glyph`.
    fn flat(c: &mut Canvas, r: Rect, state: State) {
        match state {
            State::Hover => c.fill_round_rect(r, 6, color::nav_hover()),
            State::Pressed => c.fill_round_rect(r, 6, color::control_pressed()),
            _ => {}
        }
    }

    fn draw_toolbar(&self, c: &mut Canvas) {
        let enabled = [self.back.n > 0, self.forward.n > 0, !self.here.path.is_root()];
        for (i, t) in [Target::Back, Target::Forward, Target::Up].into_iter().enumerate() {
            let r = Self::nav_button(i as i32);
            let state = self.state(t, enabled[i]);
            Self::flat(c, r, state);
            let col = if enabled[i] { color::foreground() } else { color::tile_disabled() };
            let glyph = [icons::ARROW_LEFT, icons::ARROW_RIGHT, icons::ARROW_UP][i];
            icon::draw(c, glyph, r.x + 7, r.y + 7, 18, col);
        }
        let bar = self.address_rect();
        c.fill_round_rect(bar, 6, color::control_border());
        c.fill_round_rect(bar.inset(1), 5, color::surface());
        let old = c.set_clip(bar.inset(2));
        let last = self.here.path.depth();
        let font = &self.f.regular14;
        self.crumbs(|i, r, label| {
            if self.hover == Some(Target::Crumb(i)) {
                c.fill_round_rect(r, 4, color::nav_hover());
            }
            let col = if i == last { color::foreground() } else { color::muted() };
            font.draw_centered_v(c, r.x + 6, r.y, r.h, label, col);
            if i < last {
                ui::chevron(c, r.right() + 4, r.y + (r.h - 11) / 2, color::muted());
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
                Command::NewFolder => color::by_mode(0xf5bd52, 0xc98a12),
                Command::NewFile => color::by_mode(0x8fb4ff, 0x3f6fd8),
                Command::Rename => color::foreground(),
                Command::Delete => color::by_mode(0xff7b7f, 0xc9343a),
                Command::Cut | Command::Copy | Command::Paste => color::foreground(),
            };
            let tint = if enabled { tint } else { color::tile_disabled() };
            icon::draw(c, *glyph, tile.x + 1, tile.y + 1, 18, tint);
            if i >= FIRST_ICON_COMMAND {
                continue;
            }
            let text = if enabled { color::foreground() } else { color::muted() };
            self.f.regular14.draw_centered_v(
                c,
                tile.right() + 8,
                r.y,
                r.h,
                tr(self.lang, label),
                text,
            );
            if i == 1 || i + 1 == FIRST_ICON_COMMAND {
                c.fill_rect(Rect::new(r.right() + 9, r.y + 6, 1, r.h - 12), color::separator());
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
        // Files: a Lucide page whose kind and colour follow the extension.
        let ext = e.extension();
        let is = |list: &[&str]| list.iter().any(|x| ext.eq_ignore_ascii_case(x));
        let (glyph, tint) = if is(&["txt", "md", "log", "csv"]) {
            (icons::FILE_TEXT, color::by_mode(0xe9e7ee, 0x5d5b65))
        } else if is(&["png", "jpg", "jpeg", "gif", "bmp", "ppm", "svg"]) {
            (icons::FILE_IMAGE, color::by_mode(0x8fb4ff, 0x3f6fd8))
        } else if is(&["rs", "c", "h", "py", "js", "json", "html", "toml", "sh"]) {
            (icons::FILE_CODE, color::by_mode(0x6fd3b8, 0x168a6e))
        } else if is(&["zip", "tar", "gz", "7z", "iso"]) {
            (icons::FILE_ARCHIVE, color::by_mode(0xc9a0ff, 0x7c4fd0))
        } else if is(&["exe", "dll"]) {
            (icons::APP_WINDOW, color::nav_active_text())
        } else {
            (icons::FILE, color::by_mode(0xb9b6c0, 0x7a7882))
        };
        icon::draw(c, glyph, x + 1, y, 18, tint);
    }

    fn drive_icon(c: &mut Canvas, x: i32, y: i32, system: bool) {
        let glyph = if system { icons::DISC } else { icons::HARD_DRIVE };
        icon::draw(c, glyph, x + 1, y, 18, color::foreground());
    }

    fn draw_sidebar(&self, c: &mut Canvas) {
        let f = self.f;
        f.medium14.draw(c, 20, BODY_Y + 24, tr(self.lang, "files.side.this_pc"), color::muted());
        let current = match self.here.place {
            Place::System => Some(self.side_rows() - 2),
            Place::Usb => Some(self.side_rows() - 1),
            Place::Vol(v) => Some(self.vol_row(v as usize)),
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
                c.fill_round_rect(r, r.h / 2, color::nav_active());
            } else if self.hover == Some(Target::Side(i)) {
                c.fill_round_rect(r, r.h / 2, color::nav_hover());
            }
            let (label, indent) = if i == 0 {
                Self::drive_icon(c, r.x + 12, r.y + 6, false);
                (self.place_name(Place::Disk), 0)
            } else if i == self.side_rows() - 2 {
                Self::drive_icon(c, r.x + 12, r.y + 6, true);
                (self.place_name(Place::System), 0)
            } else if i == self.side_rows() - 1 {
                Self::drive_icon(c, r.x + 12, r.y + 6, false);
                (self.place_name(Place::Usb), 0)
            } else if i > self.top_count {
                Self::drive_icon(c, r.x + 12, r.y + 6, false);
                (self.place_name(Place::Vol((i - 1 - self.top_count) as u8)), 0)
            } else {
                let e = &self.top_dirs[i - 1];
                Self::icon(c, r.x + 30, r.y + 6, e);
                (e.name(), 18)
            };
            let col =
                if current == Some(i) { color::nav_active_text() } else { color::foreground() };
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
        if ext.is_empty() || ext.len() > 8 || !ext.is_ascii() {
            let _ = out.write_str(tr(self.lang, "files.type.file"));
            return;
        }
        // "TXT File" in English, "File TXT" in Italian.
        let mut upper = [0u8; 8];
        for (u, b) in upper.iter_mut().zip(ext.bytes()) {
            *u = b.to_ascii_uppercase();
        }
        let upper = core::str::from_utf8(&upper[..ext.len()]).unwrap_or("");
        let mut buf = [0u8; 24];
        let _ = out.write_str(tr_fmt(self.lang, "files.type.ext", upper, &mut buf));
    }

    fn draw_list(&self, c: &mut Canvas) {
        let f = self.f;
        // Column headers.
        let hy = BODY_Y;
        let heads = [
            (LIST_X + 48, "files.col.name"),
            (self.col_date(), "files.col.modified"),
            (self.col_type(), "files.col.type"),
        ];
        for (x, key) in heads {
            f.regular14.draw_centered_v(c, x, hy, HEADER_H, tr(self.lang, key), color::muted());
        }
        let size = tr(self.lang, "files.col.size");
        let sw = f.regular14.width(size);
        f.regular14.draw_centered_v(
            c,
            self.col_size_end() - sw,
            hy,
            HEADER_H,
            size,
            color::muted(),
        );
        for x in [self.col_date() - 12, self.col_type() - 12, self.col_size_end() - 96] {
            c.fill_rect(Rect::new(x, hy + 8, 1, HEADER_H - 16), color::separator());
        }
        c.fill_rect(Rect::new(LIST_X + 8, LIST_Y - 1, self.w - LIST_X - 16, 1), color::separator());

        if self.count == 0 {
            let empty = tr(self.lang, "files.empty");
            let w = f.regular14.width(empty);
            let x = LIST_X + (self.w - LIST_X - w) / 2;
            f.regular14.draw(c, x, LIST_Y + 60, empty, color::muted());
        }
        let old =
            c.set_clip(Rect::new(LIST_X, LIST_Y, self.w - LIST_X, self.list_bottom() - LIST_Y));
        for i in self.scroll..self.count.min(self.scroll + self.rows()) {
            let Some(r) = self.row_rect(i) else { continue };
            let e = &entries()[i];
            if self.selected == Some(i) {
                c.fill_round_rect(r, 5, color::nav_active());
            } else if self.hover == Some(Target::Row(i)) {
                c.fill_round_rect(r, 5, color::nav_hover());
            }
            Self::icon(c, r.x + 12, r.y + 5, e);
            let name_box = Rect::new(r.x + 40, r.y, self.col_date() - 24 - (r.x + 40), r.h);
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
                        color::foreground(),
                    );
                    c.set_clip(clip);
                }
            }
            let mut date = Text::<24>::new();
            format_date(self.lang, e.modified, &mut date);
            f.regular14.draw_centered_v(
                c,
                self.col_date(),
                r.y,
                r.h,
                date.as_str(),
                color::muted(),
            );
            let mut kind = Text::<24>::new();
            self.type_name(e, &mut kind);
            f.regular14.draw_centered_v(
                c,
                self.col_type(),
                r.y,
                r.h,
                kind.as_str(),
                color::muted(),
            );
            if !e.is_dir {
                let mut size = Text::<24>::new();
                format_size(e.size, &mut size);
                let w = f.regular14.width(size.as_str());
                f.regular14.draw_centered_v(
                    c,
                    self.col_size_end() - w,
                    r.y,
                    r.h,
                    size.as_str(),
                    color::muted(),
                );
            }
        }
        c.set_clip(old);
        // Scroll bar.
        if self.count > self.rows() {
            let track = Rect::new(self.w - 8, LIST_Y + 2, 4, self.list_bottom() - LIST_Y - 4);
            c.fill_round_rect(track, 2, color::separator());
            let h = (track.h * self.rows() as i32 / self.count as i32).max(20);
            let max = (self.count - self.rows()) as i32;
            let y = track.y + (track.h - h) * self.scroll as i32 / max;
            c.fill_round_rect(Rect::new(track.x, y, 4, h), 2, color::muted());
        }
    }

    fn draw_edit(&self, c: &mut Canvas, r: Rect, edit: &Edit) {
        let field = Rect::new(r.x - 6, r.y + 2, r.w, r.h - 4);
        c.fill_round_rect(field, 4, color::primary());
        c.fill_round_rect(field.inset(1), 3, color::surface());
        let old = c.set_clip(field.inset(2).intersect(&c.clip()));
        let font = &self.f.regular14;
        let text = edit.text();
        if edit.selected > 0 {
            let w = font.width(&text[..edit.selected]);
            c.fill_rect(Rect::new(r.x - 1, field.y + 4, w + 2, field.h - 8), color::selection());
        }
        font.draw_centered_v(c, r.x, field.y, field.h, text, color::foreground());
        if edit.selected == 0 {
            let x = r.x + font.width(&text[..edit.caret]);
            c.fill_rect(Rect::new(x, field.y + 5, 1, field.h - 10), color::foreground());
        }
        c.set_clip(old);
    }

    fn draw_status(&self, c: &mut Canvas) {
        let y = self.list_bottom();
        c.fill_rect(Rect::new(LIST_X, y, self.w - LIST_X, 1), color::separator());
        let f = self.f;
        let mut text = Text::<160>::new();
        let hint = match self.hover {
            Some(Target::Cmd(cmd)) => COMMANDS[FIRST_ICON_COMMAND..]
                .iter()
                .find(|(c, _, _)| *c == cmd)
                .map(|(_, _, label)| tr(self.lang, label)),
            _ => None,
        };
        if let Some(label) = hint {
            let _ = text.write_str(label);
        } else if !self.status.as_str().is_empty() {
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
        let col = if hint.is_some() || self.status.as_str().is_empty() || self.status_ok {
            color::muted()
        } else {
            color::warning()
        };
        f.regular14.draw_centered_v(c, LIST_X + 16, y, STATUS_H, text.as_str(), col);
    }

    fn draw_dialog(&self, c: &mut Canvas) {
        c.fill_rect_alpha(Rect::new(0, 0, self.w, self.h), Color::hex(0x000000), 120);
        c.drop_shadow(self.dialog(), 12, 18, 6, Color::hex(0x000000), 160);
        ui::menu_background(c, self.dialog());
        let f = self.f;
        let Some(i) = self.confirm else { return };
        let e = &entries()[i];
        let mut title = Text::<128>::new();
        let _ = write!(title, "{} \u{ab}{}\u{bb}?", tr(self.lang, "files.confirm.title"), e.name());
        let old = c.set_clip(self.dialog().inset(16));
        f.semibold16.draw(
            c,
            self.dialog().x + 24,
            self.dialog().y + 40,
            title.as_str(),
            color::foreground(),
        );
        c.set_clip(old);
        let key = if e.is_dir { "files.confirm.folder" } else { "files.confirm.file" };
        f.regular14.draw_wrapped(
            c,
            self.dialog().x + 24,
            self.dialog().y + 70,
            self.dialog().w - 48,
            20,
            tr(self.lang, key),
            color::muted(),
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
                } else if i == self.side_rows() - 2 {
                    Location { place: Place::System, path: Path::root() }
                } else if i == self.side_rows() - 1 {
                    Location { place: Place::Usb, path: Path::root() }
                } else if i > self.top_count {
                    Location {
                        place: Place::Vol((i - 1 - self.top_count) as u8),
                        path: Path::root(),
                    }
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

    fn key(&mut self, d: &mut Display, code: u32, time: u32) {
        if let Some(edit) = self.edit.as_mut() {
            if code == key::CTRL | 'v' as u32 {
                // Paste: the clipboard's text, without line breaks.
                let mut buf = [0u8; 256];
                if let Ok((len, _)) = d.clipboard(&mut buf) {
                    let n = len.min(buf.len());
                    let text = match core::str::from_utf8(&buf[..n]) {
                        Ok(t) => t,
                        Err(e) => core::str::from_utf8(&buf[..e.valid_up_to()]).unwrap_or(""),
                    };
                    for c in text.chars().filter(|c| !c.is_control()) {
                        edit.insert(c);
                    }
                }
                return;
            }
            if code == key::CTRL | 'c' as u32 {
                // Copy: the selected part of the name, or all of it.
                let text = edit.text();
                let part = if edit.selected > 0 { &text[..edit.selected] } else { text };
                let _ = d.set_clipboard(part.as_bytes());
                return;
            }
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
        match key::plain(code) {
            key::DOWN => self.selected = move_to(self.selected, 1),
            key::UP => self.selected = move_to(self.selected, -1),
            key::PAGE_DOWN => self.selected = move_to(self.selected, self.rows() as isize),
            key::PAGE_UP => self.selected = move_to(self.selected, -(self.rows() as isize)),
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
            _ if code == key::CTRL | 'x' as u32 => {
                if self.command_enabled(Command::Cut) {
                    self.clip(true);
                }
            }
            _ if code == key::CTRL | 'c' as u32 => {
                if self.command_enabled(Command::Copy) {
                    self.clip(false);
                }
            }
            _ if code == key::CTRL | 'v' as u32 => {
                if self.command_enabled(Command::Paste) {
                    self.paste();
                }
            }
            _ => match char::from_u32(code) {
                // Typing a name selects the first item that starts with
                // it, as in desktop explorers (key codes from U+E000 are
                // navigation keys).
                Some(c) if !c.is_control() && !('\u{e000}'..='\u{f8ff}').contains(&c) => {
                    self.type_ahead(c, time)
                }
                _ => return,
            },
        }
        self.reveal();
    }

    /// Adds a typed letter to the name being looked for (a pause of a
    /// second starts a new one) and selects the first item whose name
    /// starts with it. `now` is when the key was pressed (the event's
    /// time), not when it is handled: slow redraws between two letters
    /// must not split a name.
    fn type_ahead(&mut self, c: char, now: u32) {
        if now.wrapping_sub(self.typed_at) > 1000 {
            self.typed = Text::new();
        }
        self.typed_at = now;
        for l in c.to_lowercase() {
            let _ = self.typed.write_char(l);
        }
        let want = self.typed.as_str();
        let found = entries()[..self.count].iter().position(|e| {
            let mut name = e.name().chars().flat_map(char::to_lowercase);
            want.chars().all(|w| name.next() == Some(w))
        });
        if found.is_some() {
            self.selected = found;
        }
    }

    /// Returns true if the window needs redrawing.
    fn event(&mut self, d: &mut Display, e: Event) -> bool {
        if e.is(EventKind::Key) {
            self.key(d, e.code, e.time);
            return true;
        }
        if e.is(EventKind::Scroll) {
            let max = self.count.saturating_sub(self.rows()) as isize;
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
    foddi_gfx::theme::apply(d.appearance);
    let f = Fonts::load();
    let disk = Mount::connect(VFS, "disk", DISK_BUF);
    if let Err(e) = &disk {
        println!("files: no disk: error {e}");
    }
    let boot = Mount::connect(VFS, "boot", BOOT_BUF).ok();
    let usb = Mount::connect(VFS, "usb", USB_BUF).ok();
    // Volumes of other disks (storaged mounts them as /volN).
    let mut vols: [Option<Vol>; MAX_VOLS] = [const { None }; MAX_VOLS];
    let mut vol_count = 0;
    let _ = libfoddi::fs::list_mounts(VFS, |name| {
        if vol_count == MAX_VOLS || !name.starts_with("vol") {
            return;
        }
        let buf = VOL_BUF + vol_count as u64 * 0x100_0000;
        let Ok(mut mount) = Mount::connect(VFS, name, buf) else { return };
        let mut raw = [0u8; 16];
        let mut label = Text::new();
        let _ = label.write_str(mount.label(&mut raw).unwrap_or(""));
        let mut n = Text::new();
        let _ = n.write_str(name);
        let read_only = mount.read_only();
        let note = if read_only { " (read-only)" } else { "" };
        println!("files: volume /{name} '{}'{note}", label.as_str());
        vols[vol_count] = Some(Vol { mount, name: n, label, read_only });
        vol_count += 1;
    });
    let place = if disk.is_ok() { Place::Disk } else { Place::System };
    // Started for a path (by a program, not by the user): the windows open
    // centred, so they do not move the next windows of the cascade.
    let open_len = (args[0] >> 32) & 0xffff;
    let (wx, wy) = if open_len > 0 { viewer::centre(&d, W, H) } else { (PLACE_AUTO, PLACE_AUTO) };
    let Ok(mut win) = d.create(
        W,
        H,
        wx,
        wy,
        LAYER_NORMAL | FLAG_DECORATED | FLAG_RESIZABLE,
        tr(lang, "app.files"),
    ) else {
        return 1;
    };
    let mut x = Explorer {
        f: &f,
        lang,
        disk: disk.ok(),
        boot,
        usb,
        vols,
        vol_count,
        here: Location { place, path: Path::root() },
        count: 0,
        top_dirs: [Entry::EMPTY; MAX_TOP],
        top_count: 0,
        selected: None,
        typed: Text::new(),
        typed_at: 0,
        scroll: 0,
        hover: None,
        pressed: None,
        back: History::new(),
        forward: History::new(),
        edit: None,
        confirm: None,
        status: Text::new(),
        status_ok: false,
        clip: None,
        last_click: None,
        viewer: Viewer::new(lang),
        runs: 0,
        w: W,
        h: H,
    };
    if let Err(e) = x.reload() {
        x.set_status("files.err.open", e);
        // No disk after all (the disk service answers "no device"): show
        // the system image instead of an empty window.
        if e == syscall::ENODEV && x.here.place == Place::Disk && x.boot.is_some() {
            x.disk = None;
            x.here.place = Place::System;
            let _ = x.reload();
        }
    }
    let redraw = |x: &Explorer, win: &mut Surface, d: &Display| {
        let (w, h) = (win.width, win.height);
        let mut c = Canvas::new(win.pixels(), w, h, w as usize);
        x.draw(&mut c);
        let _ = d.present_all(win);
    };
    // Started for a path: a folder opens in the window; a file opens in
    // the viewer alone, and Files ends when the viewer is closed.
    let mut viewer_only = false;
    x.viewer.centred = open_len > 0;
    if open_len > 0 && libfoddi::ipc::mem_map(OPEN_PATH, OPEN_BUF).is_ok() {
        // SAFETY: the object is mapped there, at least `open_len` bytes
        // long (the shell rounds it up to whole pages).
        let bytes =
            unsafe { core::slice::from_raw_parts(OPEN_BUF as *const u8, open_len as usize) };
        let mut given = Text::<300>::new();
        let _ = given.write_str(core::str::from_utf8(bytes).unwrap_or(""));
        viewer_only = x.open_given(&mut d, given.as_str());
    }
    redraw(&x, &mut win, &d);
    if !viewer_only {
        let _ = d.show(&win, true);
    }
    println!("files: ready, {} items in {:?}:/", x.count, x.here.place);

    loop {
        if d.wait().is_err() {
            return 1;
        }
        let mut dirty = false;
        let mut viewer_dirty = false;
        while let Some(e) = d.next_event() {
            if e.is(EventKind::AppearanceChanged) {
                foddi_gfx::theme::apply(e.code);
                dirty = true;
                viewer_dirty = true;
                continue;
            }
            if x.viewer.id() == Some(e.surface) {
                if e.is(EventKind::Resize) {
                    x.viewer.resize(&mut d, &f, e.x.max(320), e.y.max(200));
                    continue;
                }
                viewer_dirty |= x.viewer.event(&d, e);
                if viewer_only && !x.viewer.visible {
                    println!("files: closed");
                    return 0;
                }
                continue;
            }
            if e.is(EventKind::Close) {
                println!("files: closed");
                return 0;
            }
            if e.is(EventKind::Resize) {
                // Maximized or restored: draw at the new size, then show it.
                let (w, h) = (e.x.max(MIN_W), e.y.max(MIN_H));
                match d.resize(&mut win, w, h) {
                    Ok(()) => {
                        x.resize(w, h);
                        let mut c = Canvas::new(win.pixels(), w, h, w as usize);
                        x.draw(&mut c);
                        let _ = d.resized(&mut win);
                        println!("files: resized to {w}x{h}");
                    }
                    Err(e) => println!("files: cannot resize to {w}x{h}: error {e}"),
                }
                continue;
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
