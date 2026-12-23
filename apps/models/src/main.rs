//! Local models: download language models and chat with them on this
//! computer (ADR-0055). The app is a client of `llmd`, which keeps the
//! models in `FoddiOS/models`, downloads them, checks them and runs them;
//! the app shows the catalog (`catalog.rs`) and the chat.
//!
//! Capabilities: 0 = display server endpoint (SEND, client badge), 1 =
//! llmd endpoint (SEND). Start arguments: the language in argument 0.

#![no_std]
#![no_main]

extern crate alloc;

mod catalog;
mod text;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use core::sync::atomic::{AtomicI32, Ordering};

use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, ButtonKind, State, color, size};
use foddi_gfx::{Canvas, Color, Rect};
use foddi_locale::{Lang, tr};
use libfoddi::display::{
    Display, Event, EventKind, FLAG_DECORATED, FLAG_RESIZABLE, LAYER_NORMAL, PLACE_AUTO, Surface,
    key,
};
use libfoddi::ipc::{self, Handle};
use libfoddi::llm::{self, LocalModels};
use libfoddi::println;
use libfoddi::syscall::{self, ENODEV, ENOENT, ENOMEM};

use catalog::{CATALOG, Entry};
use text::Line;

libfoddi::entry!(main);
libfoddi::heap!();

const DISPLAY: Handle = 0;
const LLMD: Handle = 1;
/// Where the buffer shared with llmd is mapped.
const SHARED_BUF: u64 = 0x1000_0000;

const W: i32 = 720;
const H: i32 = 640;
static WIDTH: AtomicI32 = AtomicI32::new(W);
static HEIGHT: AtomicI32 = AtomicI32::new(H);

fn win_w() -> i32 {
    WIDTH.load(Ordering::Relaxed)
}

fn win_h() -> i32 {
    HEIGHT.load(Ordering::Relaxed)
}

const PAD: i32 = 28;
const TOP_H: i32 = 56;
const BOTTOM_H: i32 = 76;
/// The strip above the Models tab's footer: the API for other programs.
const API_H: i32 = 60;
const ROW_H: i32 = 76;
const TIMER_CARET: u64 = 1 << 1;
/// Wakes the loop for the next slice of a download or an answer.
const TIMER_WORK: u64 = 1 << 2;
const BLINK_MS: u64 = 530;
const INPUT_MAX: usize = 4000;
/// Answers: a little creative, and short enough for a small model.
const TEMPERATURE_MILLI: u64 = 700;
const MAX_TOKENS: u64 = 1024;

/// The app's accent, the tile colour of its manifest.
const ACCENT: Color = Color::hex(0x8b5cf6);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Tab(usize),
    /// The main button of a row of the Models tab.
    Main(usize),
    /// The Delete button of an installed model's row.
    Delete(usize),
    Field,
    Send,
    NewChat,
    /// The switch of the API for other programs.
    Api,
}

/// A model the Models tab lists: a catalog entry, installed or not, or a
/// file someone put in `FoddiOS/models` by hand.
struct Row {
    file: String,
    entry: Option<&'static Entry>,
    installed: bool,
    /// The note under the row after a failed download or load.
    note: Option<&'static str>,
}

struct Download {
    row: usize,
    received: u64,
    size: u64,
}

/// A chat message.
struct Message {
    from_user: bool,
    failed: bool,
    text: String,
}

/// What the chat is doing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Busy {
    Idle,
    Reading,
    Writing,
}

struct App<'f> {
    f: &'f Fonts,
    lang: Lang,
    llm: LocalModels,
    win: Option<Surface>,
    tab: usize,
    hover: Option<Target>,
    pressed: Option<Target>,
    caret: bool,
    rows: Vec<Row>,
    /// The row chosen with the arrow keys (Enter presses its main button).
    selected: Option<usize>,
    /// The loaded model's file name.
    loaded: String,
    /// The API for other programs is on.
    api: bool,
    loading: Option<usize>,
    download: Option<Download>,
    input: String,
    chat: Vec<Message>,
    busy: Busy,
    scroll: i32,
    /// Tokens and tokens per second of the last answer.
    speed: Option<(u64, u64)>,
}

/// `template` with its `{}` replaced by `args` in order.
fn fill(template: &str, args: &[&str]) -> String {
    let mut out = String::new();
    let mut parts = template.split("{}");
    out.push_str(parts.next().unwrap_or(""));
    for (i, part) in parts.enumerate() {
        out.push_str(args.get(i).copied().unwrap_or(""));
        out.push_str(part);
    }
    out
}

/// A size in bytes as people read it (`491 MB`, `1.1 GB`).
fn human(bytes: u64) -> String {
    let mut s = String::new();
    let mb = bytes / 1_000_000;
    if mb >= 1000 {
        let _ = write!(s, "{}.{} GB", mb / 1000, (mb % 1000) / 100);
    } else {
        let _ = write!(s, "{mb} MB");
    }
    s
}

fn row_rect(i: usize) -> Rect {
    Rect::new(PAD - 8, TOP_H + 64 + i as i32 * (ROW_H + 8), win_w() - 2 * PAD + 16, ROW_H)
}

/// Where the rows of the Models tab must end.
fn rows_end() -> i32 {
    win_h() - BOTTOM_H - API_H
}

/// The switch of the API for other programs.
fn api_rect() -> Rect {
    let y = rows_end() + (API_H - ui::TOGGLE_H) / 2;
    Rect::new(win_w() - PAD + 8 - 16 - ui::TOGGLE_W, y, ui::TOGGLE_W, ui::TOGGLE_H)
}

fn tabs_rect() -> Rect {
    Rect::new(win_w() - PAD + 8 - 200, (TOP_H - 32) / 2, 200, 32)
}

fn field_rect() -> Rect {
    Rect::new(PAD - 8, win_h() - BOTTOM_H + 21, win_w() - 2 * PAD + 16 - 100, size::FIELD_HEIGHT)
}

fn send_rect() -> Rect {
    Rect::new(win_w() - PAD + 8 - 88, win_h() - BOTTOM_H + 22, 88, size::CONTROL_HEIGHT)
}

fn list_rect() -> Rect {
    Rect::new(0, TOP_H, win_w(), win_h() - TOP_H - BOTTOM_H)
}

const TEXT_X: i32 = PAD;

fn text_w() -> i32 {
    win_w() - 2 * PAD
}

impl<'f> App<'f> {
    // ---- the model list -------------------------------------------------

    /// Reads the models on the disk again and rebuilds the rows.
    fn refresh(&mut self) {
        self.api = self.llm.api(None).unwrap_or(false);
        let mut files: Vec<String> = Vec::new();
        if let Ok((_, list)) = self.llm.models() {
            for line in list.lines() {
                if let Some(name) = line.split('\t').next().filter(|n| !n.is_empty()) {
                    files.push(String::from(name));
                }
            }
        }
        if let Ok(name) = self.llm.status() {
            self.loaded = String::from(name);
        }
        let old = core::mem::take(&mut self.rows);
        let note_of = |file: &str| old.iter().find(|r| r.file == file).and_then(|r| r.note);
        for e in CATALOG {
            let installed = files.iter().any(|f| f == e.file);
            self.rows.push(Row {
                file: String::from(e.file),
                entry: Some(e),
                installed,
                note: note_of(e.file),
            });
        }
        for f in files.iter().filter(|f| catalog::find(f).is_none()) {
            self.rows.push(Row { file: f.clone(), entry: None, installed: true, note: note_of(f) });
        }
    }

    fn name_of(&self, i: usize) -> &str {
        let r = &self.rows[i];
        r.entry.map_or(r.file.as_str(), |e| e.name)
    }

    fn loaded_name(&self) -> &str {
        let file = self.loaded.as_str();
        catalog::find(file).map_or(file, |e| e.name)
    }

    fn start_download(&mut self, i: usize) {
        let Some(e) = self.rows[i].entry else { return };
        if self.download.is_some() {
            return;
        }
        self.rows[i].note = None;
        match self.llm.download(e.url, e.sha256, e.size, e.file) {
            Ok(()) => {
                println!("models: downloading {}", e.file);
                self.download = Some(Download { row: i, received: 0, size: e.size });
            }
            Err(err) => {
                println!("models: cannot start the download of {}: error {err}", e.file);
                self.rows[i].note = Some(if err == ENODEV {
                    tr(self.lang, "models.no_disk")
                } else {
                    tr(self.lang, "models.failed")
                });
            }
        }
    }

    /// One slice of the running download.
    fn download_step(&mut self) {
        let Some(dl) = self.download.as_mut() else { return };
        let row = dl.row;
        let (received, size, outcome, err) = match self.llm.download_next() {
            Ok(r) => r,
            Err(e) => (0, 0, llm::DOWNLOAD_FAILED, e as u64 as i64),
        };
        if outcome == llm::DOWNLOAD_RUNNING {
            dl.received = received;
            dl.size = size;
            return;
        }
        self.download = None;
        let note = match outcome {
            llm::DOWNLOAD_DONE => None,
            llm::DOWNLOAD_REFUSED => Some(tr(self.lang, "models.refused")),
            _ => Some(tr(self.lang, "models.failed")),
        };
        println!(
            "models: download of {} ended: outcome {outcome}, error {err}",
            self.rows[row].file
        );
        self.refresh();
        if let Some(r) = self.rows.get_mut(row) {
            r.note = note;
        }
    }

    fn stop_download(&mut self) {
        if self.download.take().is_some() {
            let _ = self.llm.download_cancel();
            println!("models: download stopped");
        }
    }

    fn use_model(&mut self, d: &Display, i: usize) {
        if self.busy != Busy::Idle {
            return;
        }
        self.loading = Some(i);
        self.rows[i].note = None;
        self.present(d);
        let file = self.rows[i].file.clone();
        let r = self.llm.load(&file);
        self.loading = None;
        match r {
            Ok(info) => {
                println!(
                    "models: loaded {file} ({} million parameters, {} ms)",
                    info.params_m, info.load_ms
                );
                self.loaded = file;
                self.chat.clear();
                self.speed = None;
                self.tab = 1;
            }
            Err(e) => {
                println!("models: cannot load {file}: error {e}");
                self.rows[i].note = Some(match e {
                    ENOMEM => tr(self.lang, "models.no_memory"),
                    _ => tr(self.lang, "models.load_failed"),
                });
                if let Ok(name) = self.llm.status() {
                    self.loaded = String::from(name);
                }
            }
        }
    }

    fn delete(&mut self, i: usize) {
        let file = self.rows[i].file.clone();
        if self.download.as_ref().is_some_and(|dl| dl.row == i) {
            self.stop_download();
        }
        match self.llm.delete(&file) {
            Ok(()) | Err(ENOENT) => println!("models: deleted {file}"),
            Err(e) => println!("models: cannot delete {file}: error {e}"),
        }
        if self.loaded == file {
            self.loaded.clear();
            self.chat.clear();
        }
        self.refresh();
    }

    // ---- the chat -------------------------------------------------------

    fn send(&mut self) {
        let question = String::from(self.input.trim());
        if question.is_empty() || self.busy != Busy::Idle || self.loaded.is_empty() {
            return;
        }
        // Another program (the assistant, a diagnosis) may have loaded its
        // own model since the last question; this does nothing otherwise.
        let file = self.loaded.clone();
        if let Err(e) = self.llm.load(&file) {
            println!("models: cannot load {file} again: error {e}");
            self.fail(tr(self.lang, "models.load_failed"));
            return;
        }
        self.input.clear();
        self.chat.push(Message { from_user: true, failed: false, text: question });
        // Earlier turns that still fit the buffer, newest kept.
        let mut first = 0;
        let mut total: usize =
            self.chat.iter().filter(|m| !m.failed).map(|m| m.text.len() + 5).sum();
        while total > llm::BUF_SIZE && first + 1 < self.chat.len() {
            if !self.chat[first].failed {
                total -= self.chat[first].text.len() + 5;
            }
            first += 1;
        }
        let mut at = 0;
        for m in self.chat[first..].iter().filter(|m| !m.failed && !m.text.is_empty()) {
            let role = if m.from_user { llm::ROLE_USER } else { llm::ROLE_ASSISTANT };
            match llm::put_record(self.llm.buffer(), at, role, &m.text) {
                Some(end) => at = end,
                None => break,
            }
        }
        self.chat.push(Message { from_user: false, failed: false, text: String::new() });
        self.scroll = 0;
        self.speed = None;
        let mut seed = [0u8; 8];
        syscall::random(&mut seed);
        let seed = u64::from_le_bytes(seed);
        match self.llm.chat(at, TEMPERATURE_MILLI, MAX_TOKENS, seed) {
            Ok((tokens, cached)) => {
                println!("models: asked ({tokens} prompt tokens, {cached} cached)");
                self.busy = Busy::Reading;
            }
            Err(e) => {
                println!("models: cannot ask: error {e}");
                self.fail(tr(self.lang, "models.chat.failed"));
            }
        }
    }

    fn fail(&mut self, note: &str) {
        if let Some(m) = self.chat.last_mut().filter(|m| !m.from_user && m.text.is_empty()) {
            m.text.push_str(note);
            m.failed = true;
            return;
        }
        self.chat.push(Message { from_user: false, failed: true, text: String::from(note) });
    }

    /// One slice of the answer in progress.
    fn answer_step(&mut self) {
        let p = match self.llm.next() {
            Ok(p) => p,
            Err(e) => {
                println!("models: answer broken off: error {e}");
                self.busy = Busy::Idle;
                self.fail(tr(self.lang, "models.chat.failed"));
                return;
            }
        };
        let piece = core::str::from_utf8(&self.llm.buffer()[..p.text_len]).unwrap_or("");
        let piece = String::from(piece);
        if let Some(m) = self.chat.last_mut() {
            m.text.push_str(&piece);
        }
        if p.state == llm::STATE_WRITING || p.tokens > 0 {
            self.busy = Busy::Writing;
        }
        if p.finished() || p.state == llm::STATE_IDLE {
            self.busy = Busy::Idle;
            let tps = (p.tokens * 1000).checked_div(p.writing_ms).unwrap_or(0);
            self.speed = Some((p.tokens, tps));
            if p.state == llm::STATE_FULL {
                let note = tr(self.lang, "models.chat.full");
                if let Some(m) = self.chat.last_mut() {
                    m.text.push_str("\n\n");
                    m.text.push_str(note);
                }
            }
            let len = self.chat.last().map_or(0, |m| m.text.len());
            println!("models: answer done ({len} bytes, {} tokens, {tps} per second)", p.tokens);
        }
    }

    fn stop_answer(&mut self) {
        if self.busy != Busy::Idle {
            let _ = self.llm.stop();
            self.busy = Busy::Idle;
            println!("models: answer stopped");
        }
    }

    /// Work waits: a download or an answer is going on.
    fn working(&self) -> bool {
        self.download.is_some() || self.busy != Busy::Idle
    }

    // ---- input ----------------------------------------------------------

    fn target_at(&self, x: i32, y: i32) -> Option<Target> {
        let tabs = ui::segments::<2>(tabs_rect());
        for (i, r) in tabs.iter().enumerate() {
            if r.contains(x, y) {
                return Some(Target::Tab(i));
            }
        }
        if self.tab == 0 {
            for i in 0..self.rows.len() {
                let (main, delete) = self.row_buttons(i);
                if main.is_some_and(|r| r.contains(x, y)) {
                    return Some(Target::Main(i));
                }
                if delete.is_some_and(|r| r.contains(x, y)) {
                    return Some(Target::Delete(i));
                }
            }
            if api_rect().inset(-8).contains(x, y) {
                return Some(Target::Api);
            }
            return None;
        }
        if self.new_chat_rect().contains(x, y) {
            return Some(Target::NewChat);
        }
        if send_rect().contains(x, y) {
            return Some(Target::Send);
        }
        field_rect().contains(x, y).then_some(Target::Field)
    }

    fn new_chat_rect(&self) -> Rect {
        let w = ui::button_width(&self.f.medium14, tr(self.lang, "models.chat.new"));
        Rect::new(tabs_rect().x - 12 - w, (TOP_H - 28) / 2, w, 28)
    }

    /// The label of a row's main button.
    fn main_label(&self, i: usize) -> &'static str {
        let r = &self.rows[i];
        if self.download.as_ref().is_some_and(|dl| dl.row == i) {
            tr(self.lang, "models.stop")
        } else if r.installed && self.loaded == r.file {
            tr(self.lang, "models.in_use")
        } else if r.installed {
            tr(self.lang, "models.use")
        } else if r.note == Some(tr(self.lang, "models.failed")) {
            tr(self.lang, "models.resume")
        } else {
            tr(self.lang, "models.download")
        }
    }

    fn row_buttons(&self, i: usize) -> (Option<Rect>, Option<Rect>) {
        let r = row_rect(i);
        if r.bottom() > rows_end() {
            return (None, None);
        }
        let y = r.y + (r.h - size::CONTROL_HEIGHT) / 2;
        let mw = ui::button_width(&self.f.medium14, self.main_label(i)).max(96);
        let main = Rect::new(r.right() - 16 - mw, y, mw, size::CONTROL_HEIGHT);
        let delete = self.rows[i].installed.then(|| {
            let dw = ui::button_width(&self.f.medium14, tr(self.lang, "models.delete"));
            Rect::new(main.x - 8 - dw, y, dw, size::CONTROL_HEIGHT)
        });
        (Some(main), delete)
    }

    fn state(&self, t: Target, enabled: bool) -> State {
        if !enabled {
            State::Disabled
        } else if self.pressed == Some(t) && self.hover == Some(t) {
            State::Pressed
        } else if self.hover == Some(t) {
            State::Hover
        } else {
            State::Normal
        }
    }

    fn enabled(&self, t: Target) -> bool {
        match t {
            Target::Main(i) => {
                let r = &self.rows[i];
                let mine = self.download.as_ref().is_some_and(|dl| dl.row == i);
                if r.installed {
                    self.loaded != r.file && self.busy == Busy::Idle && self.loading.is_none()
                } else {
                    mine || self.download.is_none()
                }
            }
            Target::Delete(_) => self.busy == Busy::Idle,
            Target::Send => !self.loaded.is_empty(),
            Target::NewChat => !self.chat.is_empty(),
            _ => true,
        }
    }

    fn activate(&mut self, d: &Display, t: Target) {
        if !self.enabled(t) {
            return;
        }
        match t {
            Target::Tab(i) => {
                self.tab = i;
                if i == 0 {
                    self.refresh();
                }
            }
            Target::Main(i) => {
                if self.download.as_ref().is_some_and(|dl| dl.row == i) {
                    self.stop_download();
                } else if self.rows[i].installed {
                    self.use_model(d, i);
                } else {
                    self.start_download(i);
                }
            }
            Target::Delete(i) => self.delete(i),
            Target::Api => match self.llm.api(Some(!self.api)) {
                Ok(on) => {
                    self.api = on;
                    println!("models: API for other programs {}", if on { "on" } else { "off" });
                }
                Err(e) => println!("models: cannot change the API: error {e}"),
            },
            Target::Send => {
                if self.busy == Busy::Idle {
                    self.send();
                } else {
                    self.stop_answer();
                }
            }
            Target::NewChat => {
                self.stop_answer();
                self.chat.clear();
                self.speed = None;
                self.scroll = 0;
            }
            Target::Field => {}
        }
        self.present(d);
    }

    fn key(&mut self, d: &Display, k: u32) {
        if self.tab == 0 {
            let n = self.rows.len();
            match key::plain(k) {
                key::DOWN if n > 0 => {
                    self.selected = Some(self.selected.map_or(0, |i| (i + 1).min(n - 1)));
                }
                key::UP if n > 0 => {
                    self.selected = Some(self.selected.map_or(0, |i| i.saturating_sub(1)))
                }
                key::ENTER => {
                    if let Some(i) = self.selected.filter(|&i| i < n) {
                        return self.activate(d, Target::Main(i));
                    }
                }
                _ => return,
            }
            self.present(d);
            return;
        }
        match key::plain(k) {
            key::ENTER => {
                if self.busy == Busy::Idle {
                    self.send();
                }
            }
            key::ESCAPE => self.stop_answer(),
            key::BACKSPACE => {
                self.input.pop();
            }
            key::PAGE_UP => self.scroll += list_rect().h - 40,
            key::PAGE_DOWN => self.scroll = (self.scroll - (list_rect().h - 40)).max(0),
            _ => {
                let Some(ch) = char::from_u32(k).filter(|c| !c.is_control() && k < 0xe000) else {
                    return;
                };
                if self.input.len() + ch.len_utf8() > INPUT_MAX {
                    return;
                }
                self.input.push(ch);
            }
        }
        self.caret = true;
        self.present(d);
    }

    fn resize(&mut self, d: &mut Display, w: i32, h: i32) {
        let Some(mut win) = self.win.take() else { return };
        let resized = d.resize(&mut win, w, h);
        self.win = Some(win);
        if resized.is_err() {
            return;
        }
        WIDTH.store(w, Ordering::Relaxed);
        HEIGHT.store(h, Ordering::Relaxed);
        (self.hover, self.pressed) = (None, None);
        self.draw();
        if let Some(win) = self.win.as_mut() {
            let _ = d.resized(win);
        }
    }

    /// Handles an event; returns true when the window was closed.
    fn event(&mut self, d: &mut Display, e: Event) -> bool {
        if e.is(EventKind::Close) {
            self.stop_answer();
            println!("models: closed");
            return true;
        }
        if e.is(EventKind::Resize) {
            self.resize(d, e.x.max(W), e.y.max(420));
            return false;
        }
        if e.is(EventKind::AppearanceChanged) {
            foddi_gfx::theme::apply(e.code);
            self.present(d);
            return false;
        }
        if e.is(EventKind::Key) {
            self.key(d, e.code);
            return false;
        }
        if e.is(EventKind::Scroll) && self.tab == 1 {
            self.scroll = (self.scroll - e.code as i32 * 40).max(0);
            self.present(d);
            return false;
        }
        let target = if e.is(EventKind::Leave) { None } else { self.target_at(e.x, e.y) };
        if e.is(EventKind::MouseMove) || e.is(EventKind::Leave) {
            if target != self.hover {
                self.hover = target;
                self.present(d);
            }
        } else if e.is(EventKind::ButtonDown) && e.code == 0 {
            self.hover = target;
            self.pressed = target;
            self.present(d);
        } else if e.is(EventKind::ButtonUp) && e.code == 0 {
            let pressed = self.pressed.take();
            self.present(d);
            if let Some(t) = pressed.filter(|t| Some(*t) == target) {
                self.activate(d, t);
            }
        }
        false
    }

    // ---- drawing --------------------------------------------------------

    fn draw(&mut self) {
        let Some(mut win) = self.win.take() else { return };
        let mut c = Canvas::new(win.pixels(), win_w(), win_h(), win_w() as usize);
        c.fill_rect(Rect::new(0, 0, win_w(), win_h()), color::canvas());
        if self.tab == 0 {
            self.draw_library(&mut c);
        } else {
            self.draw_chat(&mut c);
        }
        self.draw_top(&mut c);
        self.win = Some(win);
    }

    fn present(&mut self, d: &Display) {
        self.draw();
        if let Some(win) = &self.win {
            let _ = d.present_all(win);
        }
    }

    fn draw_top(&self, c: &mut Canvas) {
        let f = self.f;
        c.fill_rect(Rect::new(0, 0, win_w(), TOP_H), color::canvas());
        c.fill_round_rect(Rect::new(PAD - 8, (TOP_H - 24) / 2, 24, 24), 6, ACCENT);
        let title = if self.tab == 1 && !self.loaded.is_empty() {
            self.loaded_name()
        } else {
            tr(self.lang, "models.title")
        };
        f.semibold16.draw_centered_v(c, PAD + 26, 0, TOP_H, title, color::foreground());
        let hover = match self.hover {
            Some(Target::Tab(i)) => Some(i),
            _ => None,
        };
        let labels = [tr(self.lang, "models.tab.library"), tr(self.lang, "models.tab.chat")];
        ui::segmented(c, &f.medium14, tabs_rect(), labels, self.tab, hover);
        if self.tab == 1 {
            let s = self.state(Target::NewChat, self.enabled(Target::NewChat));
            let label = tr(self.lang, "models.chat.new");
            ui::button(c, &f.medium14, self.new_chat_rect(), label, ButtonKind::Secondary, s);
        }
        c.fill_rect(Rect::new(0, TOP_H - 1, win_w(), 1), color::separator());
    }

    fn draw_library(&self, c: &mut Canvas) {
        let f = self.f;
        let lang = self.lang;
        f.regular14.draw_wrapped(
            c,
            PAD,
            TOP_H + 30,
            win_w() - 2 * PAD,
            19,
            tr(lang, "models.intro"),
            color::muted(),
        );
        for i in 0..self.rows.len() {
            let r = row_rect(i);
            if r.bottom() > rows_end() {
                break;
            }
            let row = &self.rows[i];
            if self.selected == Some(i) {
                c.fill_round_rect(r.inset(-2), size::PANEL_RADIUS + 2, color::primary());
            }
            ui::panel(c, r);
            let (main, delete) = self.row_buttons(i);
            let text_right = delete.or(main).map_or(r.right() - 16, |b| b.x - 16);
            f.semibold16.draw(c, r.x + 16, r.y + 28, self.name_of(i), color::foreground());
            let dl = self.download.as_ref().filter(|dl| dl.row == i);
            let mut line = String::new();
            let note_col;
            if let Some(dl) = dl {
                let pct = (dl.received * 100).checked_div(dl.size).unwrap_or(0);
                let (a, b) = (human(dl.received), human(dl.size));
                let _ =
                    write!(line, "{} ({pct}%)", fill(tr(lang, "models.downloading"), &[&a, &b]));
                let bar = Rect::new(r.x + 16, r.y + 56, text_right - r.x - 16, 6);
                c.fill_round_rect(bar, 3, color::nav_fill());
                let done = (bar.w as u64 * pct / 100) as i32;
                if done > 0 {
                    c.fill_round_rect(Rect::new(bar.x, bar.y, done.max(6), bar.h), 3, ACCENT);
                }
                note_col = color::muted();
                f.regular14.draw(c, r.x + 16, r.y + 48, &line, note_col);
            } else {
                if let Some(note) = row.note {
                    line.push_str(note);
                    note_col = color::danger();
                } else if self.loading == Some(i) {
                    line.push_str(tr(lang, "models.loading"));
                    note_col = color::muted();
                } else if let Some(e) = row.entry {
                    let _ = write!(
                        line,
                        "{} \u{b7} {}.{} B \u{b7} {} \u{b7} {} \u{b7} {}",
                        e.publisher,
                        e.params_tenths / 10,
                        e.params_tenths % 10,
                        human(e.size),
                        e.licence,
                        tr_about(lang, e.about)
                    );
                    note_col = color::muted();
                } else {
                    line.push_str(tr(lang, "models.other"));
                    note_col = color::muted();
                }
                let old = c.set_clip(Rect::new(r.x, r.y, text_right - r.x, r.h));
                f.regular14.draw(c, r.x + 16, r.y + 52, &line, note_col);
                c.set_clip(old);
            }
            if let Some(b) = main {
                let t = Target::Main(i);
                let kind = if dl.is_some() || row.installed {
                    ButtonKind::Secondary
                } else {
                    ButtonKind::Primary
                };
                let kind = if row.installed && self.loaded != row.file {
                    ButtonKind::Primary
                } else {
                    kind
                };
                ui::button(
                    c,
                    &f.medium14,
                    b,
                    self.main_label(i),
                    kind,
                    self.state(t, self.enabled(t)),
                );
            }
            if let Some(b) = delete {
                let t = Target::Delete(i);
                let label = tr(lang, "models.delete");
                ui::button(
                    c,
                    &f.medium14,
                    b,
                    label,
                    ButtonKind::Secondary,
                    self.state(t, self.enabled(t)),
                );
            }
        }
        // The API for other programs.
        let top = rows_end();
        c.fill_rect(Rect::new(0, top, win_w(), 1), color::separator());
        f.medium14.draw(c, PAD, top + 25, tr(lang, "models.api"), color::foreground());
        let old = c.set_clip(Rect::new(0, top, api_rect().x - 16, API_H));
        let line = fill(tr(lang, "models.api.hint"), &["127.0.0.1:11435"]);
        f.regular14.draw(c, PAD, top + 45, &line, color::muted());
        c.set_clip(old);
        let r = api_rect();
        ui::toggle(c, r.x, r.y, self.api, self.state(Target::Api, true));
        c.fill_rect(Rect::new(0, win_h() - BOTTOM_H, win_w(), 1), color::separator());
        f.regular14.draw_wrapped(
            c,
            PAD,
            win_h() - BOTTOM_H + 28,
            win_w() - 2 * PAD,
            19,
            tr(lang, "models.privacy"),
            color::muted(),
        );
    }

    fn draw_chat(&self, c: &mut Canvas) {
        let f = self.f;
        let lang = self.lang;
        let list = list_rect();
        let old = c.set_clip(list);
        if self.loaded.is_empty() || self.chat.is_empty() {
            let cy = list.y + list.h / 2 - 30;
            let (title, hint) = if self.loaded.is_empty() {
                (String::from(tr(lang, "models.chat.none")), "")
            } else {
                (
                    fill(tr(lang, "models.chat.empty"), &[self.loaded_name()]),
                    tr(lang, "models.chat.hint"),
                )
            };
            f.medium20.draw(
                c,
                (win_w() - f.medium20.width(&title)) / 2,
                cy,
                &title,
                color::foreground(),
            );
            f.regular14.draw(
                c,
                (win_w() - f.regular14.width(hint)) / 2,
                cy + 28,
                hint,
                color::muted(),
            );
        } else {
            let total = self.layout(None, 0);
            let start = list.bottom() - 16 - total + self.scroll.min((total - list.h + 32).max(0));
            self.layout(Some(c), start);
        }
        c.set_clip(old);

        c.fill_rect(Rect::new(0, win_h() - BOTTOM_H, win_w(), BOTTOM_H), color::canvas());
        c.fill_rect(Rect::new(0, win_h() - BOTTOM_H, win_w(), 1), color::separator());
        let shown = text::tail_that_fits(&f.regular14, &self.input, field_rect().w - 24);
        let placeholder = tr(lang, "models.chat.placeholder");
        ui::text_field(c, &f.regular14, field_rect(), shown, placeholder, true, self.caret);
        let (label, kind) = if self.busy == Busy::Idle {
            (tr(lang, "models.chat.send"), ButtonKind::Primary)
        } else {
            (tr(lang, "models.stop"), ButtonKind::Secondary)
        };
        let s = self.state(Target::Send, self.enabled(Target::Send));
        ui::button(c, &f.medium14, send_rect(), label, kind, s);
    }

    /// Lays out the conversation from `top`, drawing it when `c` is given.
    /// Returns its height.
    fn layout(&self, mut c: Option<&mut Canvas>, top: i32) -> i32 {
        let f = self.f;
        let lh = 21;
        let body = &f.regular14;
        let mut y = top;
        let count = self.chat.len();
        for (i, m) in self.chat.iter().enumerate() {
            let last = i + 1 == count;
            if m.from_user {
                let max = win_w() * 2 / 3 - 28;
                let mut widest = 0;
                let mut lines = 0;
                text::wrap(body, &m.text, max, |l: Line| {
                    widest = widest.max(text::width(body, l.text));
                    lines += 1;
                });
                let bw = widest + 28;
                let bh = lines * lh + 18;
                if let Some(c) = c.as_deref_mut() {
                    let r = Rect::new(win_w() - PAD - bw, y, bw, bh);
                    c.fill_round_rect(r, 14, color::nav_active());
                    let mut by = y + 9 + 15;
                    text::wrap(body, &m.text, max, |l: Line| {
                        text::draw(body, c, r.x + 14, by, l.text, color::foreground());
                        by += lh;
                    });
                }
                y += bh + 18;
                continue;
            }
            let mut ly = y + 15;
            let col = if m.failed { color::danger() } else { color::foreground() };
            text::wrap(body, &m.text, text_w(), |l: Line| {
                if let Some(c) = c.as_deref_mut() {
                    let font = if l.heading { &f.medium14 } else { body };
                    if l.bullet {
                        text::draw(body, c, TEXT_X + 4, ly, "\u{2022}", col);
                    }
                    text::draw(font, c, TEXT_X + l.indent, ly, l.text, col);
                }
                ly += if l.text.is_empty() { lh / 2 } else { lh };
            });
            if last {
                let note = match self.busy {
                    Busy::Reading => String::from(tr(self.lang, "models.chat.reading")),
                    Busy::Writing => String::new(),
                    Busy::Idle => self.speed.map_or(String::new(), |(n, tps)| {
                        let (a, b) = (alloc::format!("{n}"), alloc::format!("{tps}"));
                        fill(tr(self.lang, "models.chat.speed"), &[&a, &b])
                    }),
                };
                if self.busy == Busy::Writing {
                    if let Some(c) = c.as_deref_mut() {
                        c.fill_rect(Rect::new(TEXT_X, ly - 12, 8, 14), ACCENT);
                    }
                    ly += lh;
                } else if !note.is_empty() {
                    if let Some(c) = c.as_deref_mut() {
                        text::draw(body, c, TEXT_X, ly, &note, color::muted());
                    }
                    ly += lh;
                }
            }
            y = ly - 15 + 6 + 18;
        }
        y - top
    }
}

/// [`tr`] for the catalog's description keys.
fn tr_about(lang: Lang, key: &'static str) -> &'static str {
    tr(lang, key)
}

fn main() -> i32 {
    let lang = Lang::from_index(libfoddi::start_args()[0] & 0xff);
    let Ok(mut d) = Display::connect(DISPLAY) else { return 1 };
    foddi_gfx::theme::apply(d.appearance);
    let llm = match LocalModels::connect(LLMD, SHARED_BUF) {
        Ok(m) => m,
        Err(e) => {
            println!("models: cannot reach llmd: error {e}");
            return 1;
        }
    };
    let f = Fonts::load();
    let Ok(win) = d.create(
        W,
        H,
        PLACE_AUTO,
        PLACE_AUTO,
        LAYER_NORMAL | FLAG_DECORATED | FLAG_RESIZABLE,
        tr(lang, "app.models"),
    ) else {
        return 1;
    };
    let mut app = App {
        f: &f,
        lang,
        llm,
        win: Some(win),
        tab: 0,
        hover: None,
        pressed: None,
        caret: true,
        rows: Vec::new(),
        selected: None,
        loaded: String::new(),
        api: false,
        loading: None,
        download: None,
        input: String::new(),
        chat: Vec::new(),
        busy: Busy::Idle,
        scroll: 0,
        speed: None,
    };
    app.refresh();
    let installed = app.rows.iter().filter(|r| r.installed).count();
    app.present(&d);
    if let Some(win) = &app.win {
        let _ = d.show(win, true);
    }
    let _ = ipc::notify_after(d.notification, TIMER_CARET, BLINK_MS);
    println!("models: ready, {} in the catalog, {installed} on the disk", CATALOG.len());

    loop {
        if app.working() {
            // Come back right away for the next slice.
            let _ = ipc::notify_after(d.notification, TIMER_WORK, 1);
        }
        let Ok(bits) = d.wait() else { return 1 };
        while let Some(e) = d.next_event() {
            if app.event(&mut d, e) {
                app.stop_download();
                return 0;
            }
        }
        if app.download.is_some() {
            app.download_step();
        }
        if app.busy != Busy::Idle {
            app.answer_step();
        }
        if bits & TIMER_CARET != 0 {
            app.caret = !app.caret;
            let _ = ipc::notify_after(d.notification, TIMER_CARET, BLINK_MS);
        }
        app.present(&d);
    }
}
