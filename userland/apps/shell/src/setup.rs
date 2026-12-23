//! The first-boot setup (M28, ADR-0096): full-screen steps with one main
//! action each, over the moving wallpaper. Language, keyboard and name come
//! first; then, with a disk to keep it on, an optional password and its
//! recovery code; last, whether to connect Claude now. Nothing needs the
//! network or an account. The panel rises into place when the screen
//! opens, and a greeting with the user's name closes it (ADR-0075). With
//! animations off both are skipped.

use foddi_gfx::anim::{self, Ease, Timeline};
use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, ButtonKind, State, color, size};
use foddi_gfx::{Canvas, Color, Rect};
use foddi_keymap::Layout as Keyboard;
use foddi_locale::{Lang, tr, tr_fmt};
use libfoddi::display::{Display, Event, EventKind, LAYER_TOP, Surface, key};
use libfoddi::fs::Mount;
use libfoddi::ipc;
use libfoddi::println;
use libfoddi::syscall;

use crate::desktop::frame_wait;
use crate::input::{self, Code, Input};
use crate::profile;
use crate::{TIMER_CARET, TIMER_WALL};

const BLINK_MS: u64 = 530;
const PANEL_W: i32 = 480;
const PAD: i32 = 40;
const TEXT_W: i32 = PANEL_W - 2 * PAD;
const LINE_16: i32 = 24;
/// How far below its place the panel starts, and the greeting's words.
const RISE: i32 = 28;
/// How long the greeting stays once it has arrived.
const GREETING_HOLD_MS: u64 = 900;

/// The name the user typed, at most 24 bytes (it travels to apps in their
/// start arguments).
#[derive(Clone, Copy)]
pub struct Name {
    pub bytes: [u8; 24],
    pub len: usize,
}

impl Name {
    /// `text`, cut at a character boundary within 24 bytes.
    pub fn new(text: &str) -> Name {
        let mut name = Name { bytes: [0; 24], len: text.len().min(24) };
        while !text.is_char_boundary(name.len) {
            name.len -= 1;
        }
        name.bytes[..name.len].copy_from_slice(&text.as_bytes()[..name.len]);
        name
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

/// What the user chose.
pub struct Choices {
    pub lang: Lang,
    pub name: Name,
    /// Open the Claude app on the new desktop, to connect it.
    pub connect_claude: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Welcome,
    Password,
    /// The recovery code, once.
    Code,
    Claude,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Lang(usize),
    Keyboard(usize),
    Field(usize),
    /// The main action.
    Next,
    Skip,
}

/// Where the parts of the current page are; the ones it does not have are
/// empty.
#[derive(Default)]
struct Layout {
    panel: Rect,
    logo: Rect,
    title_y: i32,
    text_y: i32,
    /// The baselines of the labels: language, keyboard, name.
    labels: [i32; 3],
    langs: Rect,
    keyboards: Rect,
    /// The name; or the password and the password again.
    fields: [Rect; 2],
    code: Rect,
    note: Rect,
    next: Rect,
    skip: Rect,
}

struct Setup<'a> {
    fonts: &'a Fonts,
    surface: Surface,
    page: Page,
    lang: Lang,
    keyboard: Keyboard,
    /// The user picked the keyboard: it no longer follows the language.
    keyboard_picked: bool,
    name: Input,
    passwords: [Input; 2],
    code: Option<Code>,
    /// The field with the caret.
    focus: usize,
    /// Why the password was not taken, as a catalog key.
    note: Option<&'static str>,
    connect_claude: bool,
    caret: bool,
    hover: Option<Target>,
    pressed: Option<Target>,
    /// The panel's way into place, and the moment the wallpaper shows.
    rise: Timeline,
    wall_t: u64,
    /// "shell: ready" is said once the panel stands still.
    ready: bool,
    /// A remote session has the desktop: the wallpaper stays still.
    away: bool,
}

impl Setup<'_> {
    /// How far the panel still is below its place.
    fn offset(&self) -> i32 {
        anim::lerp(RISE, 0, self.rise.at(self.wall_t))
    }

    /// The title, the text, the main button and the other one.
    fn words(&self) -> (&'static str, &'static str, &'static str, Option<&'static str>) {
        match self.page {
            Page::Welcome => {
                ("setup.welcome.title", "setup.welcome.subtitle", "setup.continue", None)
            }
            Page::Password => (
                "setup.password.title",
                "setup.password.text",
                "auth.recover.go",
                Some("setup.skip"),
            ),
            Page::Code => ("auth.code.title", "auth.code.text", "auth.code.done", None),
            Page::Claude => (
                "setup.claude.title",
                "setup.claude.text",
                "setup.claude.connect",
                Some("setup.later"),
            ),
        }
    }

    fn layout(&self) -> Layout {
        let f = self.fonts;
        let (w, h) = (self.surface.width, self.surface.height);
        let (_, text, next, skip) = self.words();
        let mut l = Layout::default();
        let mut y = PAD;
        l.logo = Rect::new(PAD, y, 48, 48);
        y += 48 + 24 + f.medium28.ascent;
        l.title_y = y;
        y += f.medium28.descent + 8 + f.regular16.ascent;
        l.text_y = y;
        y += (f.regular16.line_count(tr(self.lang, text), TEXT_W) - 1) * LINE_16;
        y += f.regular16.descent + 28;
        match self.page {
            Page::Welcome => {
                for i in 0..3 {
                    y += f.medium14.ascent;
                    l.labels[i] = y;
                    y += f.medium14.descent + 8;
                    let r = Rect::new(PAD, y, 240, size::CONTROL_HEIGHT + 4);
                    match i {
                        0 => l.langs = r,
                        1 => l.keyboards = r,
                        _ => l.fields[0] = Rect::new(PAD, y, TEXT_W, size::FIELD_HEIGHT),
                    }
                    y += r.h + if i < 2 { 20 } else { 28 };
                }
            }
            Page::Password => {
                for r in &mut l.fields {
                    *r = Rect::new(PAD, y, TEXT_W, size::FIELD_HEIGHT);
                    y += r.h + 12;
                }
                l.note = Rect::new(PAD, y, TEXT_W, 24);
                y += 24 + 16;
            }
            Page::Code => {
                l.code = Rect::new(PAD, y, TEXT_W, 56);
                y += 56 + 32;
            }
            Page::Claude => {}
        }
        let width = |key| ui::button_width(&f.medium14, tr(self.lang, key));
        let bw = width(next);
        l.next = Rect::new(PANEL_W - PAD - bw, y, bw, size::CONTROL_HEIGHT);
        if let Some(skip) = skip {
            let sw = width(skip);
            l.skip = Rect::new(l.next.x - 12 - sw, y, sw, size::CONTROL_HEIGHT);
        }
        y += size::CONTROL_HEIGHT + PAD;
        l.panel = Rect::new((w - PANEL_W) / 2, (h - y) / 2 - 12 + self.offset(), PANEL_W, y);
        let (dx, dy) = (l.panel.x, l.panel.y);
        l.title_y += dy;
        l.text_y += dy;
        for y in &mut l.labels {
            *y += dy;
        }
        let [a, b] = &mut l.fields;
        for r in [
            &mut l.logo,
            &mut l.langs,
            &mut l.keyboards,
            a,
            b,
            &mut l.code,
            &mut l.note,
            &mut l.next,
            &mut l.skip,
        ] {
            r.x += dx;
            r.y += dy;
        }
        l
    }

    fn target_at(&self, x: i32, y: i32) -> Option<Target> {
        let l = self.layout();
        let segment = |r: Rect| ui::segments::<2>(r).iter().position(|r| r.contains(x, y));
        if let Some(i) = segment(l.langs) {
            Some(Target::Lang(i))
        } else if let Some(i) = segment(l.keyboards) {
            Some(Target::Keyboard(i))
        } else if let Some(i) = l.fields.iter().position(|r| r.contains(x, y)) {
            Some(Target::Field(i))
        } else if l.next.contains(x, y) {
            Some(Target::Next)
        } else if l.skip.contains(x, y) {
            Some(Target::Skip)
        } else {
            None
        }
    }

    fn target_rect(&self, t: Target) -> Rect {
        let l = self.layout();
        match t {
            Target::Lang(_) => l.langs,
            Target::Keyboard(_) => l.keyboards,
            // Room for the focus halo.
            Target::Field(i) => l.fields[i].inset(-4),
            Target::Next => l.next,
            Target::Skip => l.skip,
        }
    }

    /// The main action can be done.
    fn enabled(&self) -> bool {
        match self.page {
            Page::Welcome => !self.name.as_str().trim().is_empty(),
            Page::Password => !self.passwords[0].is_empty(),
            Page::Code | Page::Claude => true,
        }
    }

    fn state(&self, t: Target) -> State {
        match (self.pressed, self.hover) {
            _ if t == Target::Next && !self.enabled() => State::Disabled,
            (Some(p), Some(h)) if p == t && h == t => State::Pressed,
            (_, Some(h)) if h == t => State::Hover,
            _ => State::Normal,
        }
    }

    fn redraw(&mut self, d: &Display, region: Rect) {
        let l = self.layout();
        let f = self.fonts;
        let lang = self.lang;
        let (w, h) = (self.surface.width, self.surface.height);
        // SAFETY: the surface's memory stays mapped while `self` lives; the
        // canvas is the only thing that writes to it here, and nothing below
        // touches `self.surface` but for its size.
        let pixels = unsafe {
            let p = self.surface.pixels();
            core::slice::from_raw_parts_mut(p.as_mut_ptr(), p.len())
        };
        let mut c = Canvas::new(pixels, w, h, w as usize);
        c.set_clip(region);
        if region == Rect::new(0, 0, w, h) {
            crate::desktop::paint_wallpaper(&mut c, w, h, self.wall_t);
            c.drop_shadow(
                l.panel,
                size::PANEL_RADIUS,
                24,
                8,
                color::shadow(),
                color::shadow_alpha(),
            );
        }
        c.fill_round_rect(l.panel, size::PANEL_RADIUS, color::control_border());
        c.fill_round_rect(l.panel.inset(1), size::PANEL_RADIUS - 1, color::canvas());
        ui::logo(&mut c, &f.medium28, l.logo);
        let x = l.panel.x + PAD;
        let (title, text, next, skip) = self.words();
        f.medium28.draw(&mut c, x, l.title_y, tr(lang, title), color::foreground());
        let text = tr(lang, text);
        f.regular16.draw_wrapped(&mut c, x, l.text_y, TEXT_W, LINE_16, text, color::muted());
        let caret = |i| self.focus == i && self.caret;
        match self.page {
            Page::Welcome => {
                let labels = ["setup.language", "setup.keyboard", "setup.name.label"];
                for (y, label) in l.labels.into_iter().zip(labels) {
                    f.medium14.draw(&mut c, x, y, tr(lang, label), color::foreground());
                }
                let names = [Lang::English.native_name(), Lang::Italian.native_name()];
                let over = match self.hover {
                    Some(Target::Lang(i)) => Some(i),
                    _ => None,
                };
                ui::segmented(&mut c, &f.medium14, l.langs, names, lang.index() as usize, over);
                let names = [tr(lang, "setup.keyboard.us"), tr(lang, "setup.keyboard.it")];
                let over = match self.hover {
                    Some(Target::Keyboard(i)) => Some(i),
                    _ => None,
                };
                let chosen = self.keyboard.index() as usize;
                ui::segmented(&mut c, &f.medium14, l.keyboards, names, chosen, over);
                let hint = tr(lang, "setup.name.placeholder");
                self.name.draw(&mut c, &f.regular16, l.fields[0], hint, false, true, caret(0));
            }
            Page::Password => {
                for (i, hint) in ["auth.password", "setup.password.again"].into_iter().enumerate() {
                    let (hint, focused) = (tr(lang, hint), self.focus == i);
                    let field = &self.passwords[i];
                    field.draw(&mut c, &f.regular16, l.fields[i], hint, true, focused, caret(i));
                }
                let note = tr(lang, self.note.unwrap_or("auth.short"));
                let ink = if self.note.is_some() { color::foreground() } else { color::muted() };
                f.regular14.draw_centered_v(&mut c, l.note.x, l.note.y, l.note.h, note, ink);
            }
            Page::Code => {
                if let Some(code) = &self.code {
                    crate::lock::draw_code_box(&mut c, f, l.code, code);
                }
            }
            Page::Claude => {}
        }
        let state = self.state(Target::Next);
        ui::button(&mut c, &f.medium14, l.next, tr(lang, next), ButtonKind::Primary, state);
        if let Some(skip) = skip {
            let state = self.state(Target::Skip);
            ui::button(&mut c, &f.medium14, l.skip, tr(lang, skip), ButtonKind::Secondary, state);
        }
        let mut buf = [0u8; 64];
        let footer = tr_fmt(lang, "footer.version", libfoddi::VERSION, &mut buf);
        let fw = f.regular14.width(footer);
        f.regular14.draw(&mut c, (w - fw) / 2, h - 28, footer, color::muted());
        let r = region.intersect(&c.bounds());
        let _ = d.present(&self.surface, r.x, r.y, r.w, r.h);
    }

    fn redraw_all(&mut self, d: &Display) {
        let r = Rect::new(0, 0, self.surface.width, self.surface.height);
        self.redraw(d, r);
    }

    fn redraw_target(&mut self, d: &Display, t: Option<Target>) {
        if let Some(t) = t {
            let r = self.target_rect(t).inset(-2);
            self.redraw(d, r);
        }
    }

    /// One more frame: the wallpaper as it is now, the panel where its
    /// rise has brought it. Returns the wait before the next frame, or
    /// `None` when nothing moves any more.
    fn frame(&mut self, d: &Display) -> Option<u64> {
        if self.away && self.ready {
            return None;
        }
        let start = syscall::uptime_ms();
        let rising = !self.rise.finished(self.wall_t);
        self.wall_t = start;
        self.redraw_all(d);
        let took = syscall::uptime_ms().saturating_sub(start);
        if !self.rise.finished(start) {
            return Some(anim::FRAME_LARGE);
        }
        if !self.ready {
            self.ready = true;
            if rising {
                println!("shell: setup panel in place");
            }
            println!("shell: ready");
        }
        // Away from this machine every frame of the wallpaper would cross
        // the network as a whole screen: it stays still there.
        (anim::enabled() && !self.away).then(|| frame_wait(took))
    }

    /// The closing greeting: the user's name rises into the middle of the
    /// wallpaper, stays a moment, and the desktop follows.
    fn greet(&mut self, d: &mut Display) {
        if !anim::enabled() {
            return;
        }
        let f = self.fonts;
        let mut buf = [0u8; 64];
        let text = tr_fmt(self.lang, "setup.greeting", self.name.as_str().trim(), &mut buf);
        let (w, h) = (self.surface.width, self.surface.height);
        let tw = f.medium44.width(text);
        let line = Timeline::new(syscall::uptime_ms(), anim::HERO, Ease::Decelerate);
        loop {
            let now = syscall::uptime_ms();
            let t = line.at(now);
            let mut c = Canvas::new(self.surface.pixels(), w, h, w as usize);
            crate::desktop::paint_wallpaper(&mut c, w, h, now);
            // As on the lock screen: a little darker, so white words read
            // in every theme. They come out of the sky's colour as they rise.
            c.dim(Rect::new(0, 0, w, h), 216);
            let sky = color::aurora_sky()[0];
            let alpha = (t * 255 / anim::ONE).clamp(0, 255) as u32;
            let ink = Color::hex(0xffffff).over(sky, alpha);
            let y = (h - f.medium44.ascent - f.medium44.descent) / 2 + anim::lerp(RISE, 0, t);
            f.medium44.draw(&mut c, (w - tw) / 2, y + f.medium44.ascent, text, ink);
            let _ = d.present(&self.surface, 0, 0, w, h);
            if line.finished(now) {
                break;
            }
            let took = syscall::uptime_ms().saturating_sub(now);
            let _ = ipc::notify_after(d.notification, TIMER_WALL, anim::FRAME_LARGE.max(took / 4));
            if d.wait().is_err() {
                return;
            }
            while d.next_event().is_some() {}
        }
        println!("shell: greeting shown");
        let end = syscall::uptime_ms() + GREETING_HOLD_MS;
        while syscall::uptime_ms() < end {
            let left = end - syscall::uptime_ms();
            let _ = ipc::notify_after(d.notification, TIMER_WALL, left.max(1));
            if d.wait().is_err() {
                return;
            }
            while d.next_event().is_some() {}
        }
    }

    fn go_to(&mut self, d: &Display, page: Page) {
        self.page = page;
        self.focus = 0;
        self.note = None;
        (self.hover, self.pressed) = (None, None);
        println!("shell: setup page {page:?}");
        self.redraw_all(d);
    }

    fn set_keyboard(&mut self, d: &Display, keyboard: Keyboard) {
        if keyboard == self.keyboard {
            return;
        }
        match d.set_keyboard_layout(keyboard) {
            Ok(()) => {
                self.keyboard = keyboard;
                println!("shell: keyboard layout {}", keyboard.code());
            }
            Err(e) => println!("shell: cannot set the keyboard layout: error {e}"),
        }
    }

    /// The main action of the page. Returns true when the user is done.
    fn next(&mut self, d: &Display, disk: &mut Option<Mount>) -> bool {
        if !self.enabled() {
            return false;
        }
        match self.page {
            Page::Welcome => {
                let name = Name::new(self.name.as_str().trim());
                println!("shell: name '{}' language {}", name.as_str(), self.lang.code());
                // Saved before there can be a password, so that a machine
                // turned off half way starts from the lock screen.
                profile::save(disk, self.lang, &name);
                profile::save_layout(disk, self.keyboard);
                profile::make_folders(disk, &name);
                // Without a disk there is nothing to protect.
                let status = input::status();
                let ask = status.can_set && !status.has_password;
                self.go_to(d, if ask { Page::Password } else { Page::Claude });
            }
            Page::Password => {
                let [new, again] = &self.passwords;
                self.note = input::password_problem(new, again);
                if self.note.is_none() {
                    self.note = Some("auth.checking");
                    self.redraw_all(d);
                    match input::set_password(&self.passwords[0]) {
                        Ok(code) => {
                            self.passwords.iter_mut().for_each(Input::clear);
                            self.code = Some(code);
                            self.go_to(d, Page::Code);
                            return false;
                        }
                        Err(e) => {
                            println!("shell: password not set: error {e}");
                            self.note = Some(input::error_key(e));
                        }
                    }
                }
                self.redraw_all(d);
            }
            Page::Code => {
                self.code = None;
                self.go_to(d, Page::Claude);
            }
            Page::Claude => {
                self.connect_claude = true;
                return true;
            }
        }
        false
    }

    /// Goes on without the page's main action, where that is allowed.
    fn skip(&mut self, d: &Display) -> bool {
        match self.page {
            Page::Welcome | Page::Code => false,
            Page::Password => {
                self.passwords.iter_mut().for_each(Input::clear);
                println!("shell: no password chosen");
                self.go_to(d, Page::Claude);
                false
            }
            Page::Claude => true,
        }
    }

    /// Returns true when the user is done.
    fn activate(&mut self, d: &Display, disk: &mut Option<Mount>, t: Target) -> bool {
        match t {
            Target::Lang(i) => {
                let lang = Lang::ALL[i];
                if lang != self.lang {
                    self.lang = lang;
                    println!("shell: language {}", lang.code());
                    if !self.keyboard_picked {
                        self.set_keyboard(d, Keyboard::ALL[i]);
                    }
                    self.redraw_all(d);
                }
            }
            Target::Keyboard(i) => {
                self.keyboard_picked = true;
                self.set_keyboard(d, Keyboard::ALL[i]);
                self.redraw_target(d, Some(t));
            }
            Target::Field(i) => {
                self.focus = i;
                self.redraw_all(d);
            }
            Target::Next => return self.next(d, disk),
            Target::Skip => return self.skip(d),
        }
        false
    }

    fn key(&mut self, d: &Display, disk: &mut Option<Mount>, k: u32) -> bool {
        match k {
            key::ENTER if self.page == Page::Password && self.focus == 0 && self.enabled() => {
                self.focus = 1;
                self.redraw_all(d);
                return false;
            }
            key::ENTER => return self.next(d, disk),
            key::ESCAPE => return self.skip(d),
            key::TAB if self.page == Page::Password => {
                self.focus = 1 - self.focus;
                self.redraw_all(d);
                return false;
            }
            _ => {}
        }
        let before = self.enabled();
        let changed = match self.page {
            Page::Welcome => {
                let room = char::from_u32(k).is_none_or(|c| {
                    c.is_control() || self.name.as_str().len() + c.len_utf8() <= 24
                });
                room && self.name.key(k)
            }
            Page::Password => self.passwords[self.focus].key(k),
            Page::Code | Page::Claude => false,
        };
        if !changed {
            return false;
        }
        self.caret = true;
        if self.note.take().is_some() || before != self.enabled() {
            self.redraw_all(d);
        } else {
            self.redraw_target(d, Some(Target::Field(self.focus)));
        }
        false
    }

    /// Returns true when the user is done.
    fn event(&mut self, d: &Display, disk: &mut Option<Mount>, e: Event) -> bool {
        if e.is(EventKind::Key) {
            return self.key(d, disk, e.code);
        }
        let target = if e.is(EventKind::Leave) { None } else { self.target_at(e.x, e.y) };
        if e.is(EventKind::MouseMove) || e.is(EventKind::Leave) {
            if target != self.hover {
                let old = core::mem::replace(&mut self.hover, target);
                self.redraw_target(d, old);
                self.redraw_target(d, target);
            }
        } else if e.is(EventKind::ButtonDown) && e.code == 0 {
            println!("shell: click at {},{}", e.x, e.y);
            self.hover = target;
            self.pressed = target;
            self.redraw_target(d, target);
        } else if e.is(EventKind::ButtonUp) && e.code == 0 {
            let pressed = self.pressed.take();
            self.redraw_target(d, pressed);
            if let Some(t) = pressed.filter(|t| Some(*t) == target) {
                return self.activate(d, disk, t);
            }
        }
        false
    }
}

/// The primary screen's rectangle.
pub fn primary(d: &mut Display) -> Rect {
    let outputs = d.outputs();
    let p = outputs.iter().flatten().find(|o| o.primary).copied().unwrap_or(outputs[0].unwrap());
    Rect::new(p.x, p.y, p.width, p.height)
}

/// True while the desktop is shown somewhere else than on this machine's
/// own screens (a remote session has it).
pub fn away(d: &mut Display) -> bool {
    d.outputs().iter().flatten().any(|o| o.away)
}

impl Setup<'_> {
    /// Keeps the welcome screen on the primary screen.
    fn follow_primary(&mut self, d: &mut Display) {
        let p = primary(d);
        if (p.w, p.h) == (self.surface.width, self.surface.height) {
            let _ = d.move_to(&self.surface, p.x, p.y);
            return;
        }
        let Ok(new) = d.create(p.w, p.h, p.x, p.y, LAYER_TOP, "") else { return };
        let old = core::mem::replace(&mut self.surface, new);
        self.redraw_all(d);
        let _ = d.show(&self.surface, true);
        let _ = d.destroy(old);
    }
}

/// Shows the setup until the user has gone through it, and saves what they
/// choose on `disk`.
pub fn run(
    d: &mut Display,
    fonts: &Fonts,
    keyboard: Keyboard,
    disk: &mut Option<Mount>,
) -> Option<Choices> {
    let p = primary(d);
    let surface = d.create(p.w, p.h, p.x, p.y, LAYER_TOP, "").ok()?;
    let mut s = Setup {
        fonts,
        surface,
        page: Page::Welcome,
        lang: Lang::English,
        keyboard,
        keyboard_picked: false,
        name: Input::new(),
        passwords: [const { Input::new() }; 2],
        code: None,
        focus: 0,
        note: None,
        connect_claude: false,
        caret: true,
        hover: None,
        pressed: None,
        rise: Timeline::done(),
        wall_t: syscall::uptime_ms(),
        ready: false,
        away: away(d),
    };
    s.rise = Timeline::new(s.wall_t, anim::LONG, Ease::Decelerate);
    s.redraw_all(d);
    let _ = d.show(&s.surface, true);
    let _ = ipc::notify_after(d.notification, TIMER_CARET, BLINK_MS);
    let _ = ipc::notify_after(d.notification, TIMER_WALL, anim::FRAME_LARGE);
    loop {
        let bits = d.wait().ok()?;
        let mut done = false;
        while let Some(e) = d.next_event() {
            if e.is(EventKind::OutputsChanged) {
                s.follow_primary(d);
                let was = core::mem::replace(&mut s.away, away(d));
                if was && !s.away {
                    let _ = ipc::notify_after(d.notification, TIMER_WALL, anim::FRAME_LARGE);
                }
            } else if e.surface == s.surface.id && !done {
                done = s.event(d, disk, e);
            }
        }
        if done {
            s.greet(d);
            let choices = Choices {
                lang: s.lang,
                name: Name::new(s.name.as_str().trim()),
                connect_claude: s.connect_claude,
            };
            let _ = d.destroy(s.surface);
            return Some(choices);
        }
        if bits & TIMER_WALL != 0
            && let Some(ms) = s.frame(d)
        {
            let _ = ipc::notify_after(d.notification, TIMER_WALL, ms);
        }
        if bits & TIMER_CARET != 0 {
            s.caret = !s.caret;
            if matches!(s.page, Page::Welcome | Page::Password) {
                s.redraw_target(d, Some(Target::Field(s.focus)));
            }
            let _ = ipc::notify_after(d.notification, TIMER_CARET, BLINK_MS);
        }
    }
}
