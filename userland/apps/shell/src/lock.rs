//! The lock and sign-in screens. The lock screen shows a large clock and
//! the date over the wallpaper; a click or a key brings up the sign-in
//! screen with the user's picture and name and, when there is a password
//! (ADR-0096), a field for it. Without one, signing in just opens the
//! desktop. "Forgot your password?" leads to a page that takes the recovery
//! code and a new password, and then shows the new code.
//!
//! They appear at boot once a profile is saved on the disk, from the Start
//! menu (the padlock) and after some minutes without input. While they are
//! up the display server shows nothing else on any screen and sends all
//! input here. A moving wallpaper keeps moving behind them (ADR-0068), at
//! the pace the desktop uses.

use core::fmt::Write;

use foddi_gfx::fonts::Fonts;
use foddi_gfx::icon;
use foddi_gfx::icons;
use foddi_gfx::theme::{self, Appearance, Mode};
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Color, Rect, aurora};
use foddi_locale::{Lang, Text, time, tr, tr_dyn, tr_fmt};
use libfoddi::display::{Display, Event, EventKind, LAYER_TOP, Surface, key};
use libfoddi::{ipc, println, syscall};

use crate::desktop::{WallClock, frame_wait};
use crate::input::{self, Code, Input};
use crate::setup::Name;
use crate::{TIMER_CARET, TIMER_CLOCK, TIMER_WALL};

const FIELD_W: i32 = 300;
const FIELD_H: i32 = 40;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Clock,
    SignIn,
    /// The recovery code and a new password.
    Recover,
    /// The new recovery code, to write down.
    NewCode,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    /// The main button.
    Go,
    Forgot,
    Back,
    Field(usize),
}

/// What the screen says under the button.
enum Note {
    None,
    Text(&'static str),
    /// Sign-in is paused until then (ms since the machine started).
    PausedUntil(u64),
}

pub struct Lock<'a> {
    fonts: &'a Fonts,
    surface: Surface,
    lang: Lang,
    name: Name,
    stage: Stage,
    /// There is a password to type.
    password: bool,
    /// Password; or recovery code, new password, the same again.
    fields: [Input; 3],
    focus: usize,
    note: Note,
    code: Option<Code>,
    hover: Option<Target>,
    pressed: Option<Target>,
    motion: WallClock,
    /// A remote session has the desktop: the wallpaper stays still, as
    /// the desktop's does, so no frames cross the network for it.
    away: bool,
}

/// The first letter of the name, upper case.
fn initial<'a>(name: &Name, buf: &'a mut [u8; 4]) -> &'a str {
    let c = name.as_str().chars().next().unwrap_or('?');
    c.to_uppercase().next().unwrap_or(c).encode_utf8(buf)
}

impl<'a> Lock<'a> {
    /// Locks the screens.
    /// `motion` is the clock of the moving wallpaper, which goes on behind.
    pub fn new(
        d: &mut Display,
        fonts: &'a Fonts,
        lang: Lang,
        name: Name,
        motion: WallClock,
    ) -> Option<Lock<'a>> {
        let p = crate::setup::primary(d);
        let surface = d.create(p.w, p.h, p.x, p.y, LAYER_TOP, "").ok()?;
        let mut s = Lock {
            fonts,
            surface,
            lang,
            name,
            stage: Stage::Clock,
            password: input::status().has_password,
            fields: [const { Input::new() }; 3],
            focus: 0,
            note: Note::None,
            code: None,
            hover: None,
            pressed: None,
            motion,
            away: crate::setup::away(d),
        };
        s.draw(d);
        let _ = d.show(&s.surface, true);
        if let Err(e) = d.lock_screens(&s.surface) {
            println!("shell: cannot lock the screens: error {e}");
        }
        s.motion.arm(d, aurora::FRAME_MS);
        println!("shell: locked{}", if s.password { ", password needed" } else { "" });
        Some(s)
    }

    /// Shows the desktop again and gives the wallpaper's clock back.
    pub fn close(self, d: &Display) -> WallClock {
        println!("shell: signed in as '{}'", self.name.as_str());
        self.dismiss(d)
    }

    /// Takes the lock screen away when nobody signed in at it.
    pub fn dismiss(self, d: &Display) -> WallClock {
        if let Err(e) = d.unlock_screens() {
            println!("shell: cannot unlock the screens: error {e}");
        }
        let _ = d.destroy(self.surface);
        self.motion
    }

    /// The screens were rearranged: stay on the main one.
    pub fn outputs_changed(&mut self, d: &mut Display) {
        let was = core::mem::replace(&mut self.away, crate::setup::away(d));
        if was && !self.away {
            self.motion.arm(d, aurora::FRAME_MS);
        }
        let p = crate::setup::primary(d);
        if (p.w, p.h) == (self.surface.width, self.surface.height) {
            let _ = d.move_to(&self.surface, p.x, p.y);
            return;
        }
        let Ok(new) = d.create(p.w, p.h, p.x, p.y, LAYER_TOP, "") else { return };
        let old = core::mem::replace(&mut self.surface, new);
        self.draw(d);
        let _ = d.show(&self.surface, true);
        let _ = d.lock_screens(&self.surface);
        let _ = d.destroy(old);
    }

    fn size(&self) -> (i32, i32) {
        (self.surface.width, self.surface.height)
    }

    /// The label of the main button.
    fn label(&self) -> &'static str {
        tr(
            self.lang,
            match self.stage {
                Stage::Recover => "auth.recover.go",
                Stage::NewCode => "auth.code.done",
                _ => "lock.sign_in",
            },
        )
    }

    fn field(&self, i: usize) -> Rect {
        let (w, h) = self.size();
        let y = if self.stage == Stage::Recover { h / 2 - 90 + i as i32 * 52 } else { h / 2 + 72 };
        Rect::new((w - FIELD_W) / 2, y, FIELD_W, FIELD_H)
    }

    /// How many fields this page has.
    fn field_count(&self) -> usize {
        match self.stage {
            Stage::SignIn if self.password => 1,
            Stage::Recover => 3,
            _ => 0,
        }
    }

    fn button(&self) -> Rect {
        let (w, h) = self.size();
        let bw = ui::button_width(&self.fonts.medium14, self.label()) + 28;
        let y = match self.stage {
            Stage::Recover => h / 2 + 82,
            Stage::NewCode => h / 2 + 96,
            _ if self.password => h / 2 + 128,
            _ => h / 2 + 96,
        };
        Rect::new((w - bw) / 2, y, bw, 36)
    }

    /// The lines under the button that can be clicked: "Forgot your
    /// password?" and "Back".
    fn link(&self, t: Target) -> Option<Rect> {
        let row = match (self.stage, t) {
            (Stage::SignIn, Target::Forgot) if self.password => 1,
            (Stage::SignIn, Target::Back) if self.password => 2,
            (Stage::SignIn, Target::Back) => 0,
            (Stage::Recover, Target::Back) => 1,
            _ => return None,
        };
        let (w, _) = self.size();
        Some(Rect::new(w / 2 - 150, self.button().bottom() + 12 + row * 32, 300, 32))
    }

    fn target(&self, x: i32, y: i32) -> Option<Target> {
        if self.stage == Stage::Clock {
            return None;
        }
        if self.button().contains(x, y) {
            return Some(Target::Go);
        }
        if let Some(i) = (0..self.field_count()).find(|&i| self.field(i).contains(x, y)) {
            return Some(Target::Field(i));
        }
        [Target::Forgot, Target::Back]
            .into_iter()
            .find(|&t| self.link(t).is_some_and(|r| r.contains(x, y)))
    }

    /// The lock and sign-in screens are a dark scene in every mode (like a
    /// photo with white text on it): they draw with the dark tokens of the
    /// current theme.
    pub fn draw(&mut self, d: &Display) {
        let look = theme::get();
        theme::set(Appearance { mode: Mode::Dark, ..look });
        self.draw_dark(d);
        theme::set(look);
    }

    fn draw_dark(&mut self, d: &Display) {
        let (w, h) = self.size();
        // SAFETY: the surface's memory stays mapped while `self` lives; the
        // canvas is the only thing that writes to it here, and nothing below
        // touches `self.surface` but for its size.
        let pixels = unsafe {
            let p = self.surface.pixels();
            core::slice::from_raw_parts_mut(p.as_mut_ptr(), p.len())
        };
        let mut c = Canvas::new(pixels, w, h, w as usize);
        crate::desktop::paint_wallpaper(&mut c, w, h, syscall::uptime_ms());
        let now = time::local(syscall::time_zone(), syscall::time_now_ms());
        match self.stage {
            Stage::Clock => self.draw_clock(&mut c, now),
            _ => {
                c.dim(Rect::new(0, 0, w, h), 110);
                match self.stage {
                    Stage::Recover => self.draw_recover(&mut c),
                    Stage::NewCode => self.draw_code(&mut c),
                    _ => self.draw_sign_in(&mut c),
                }
                self.draw_controls(&mut c);
                self.draw_corners(&mut c, now);
            }
        }
        let _ = d.present_all(&self.surface);
    }

    fn draw_clock(&self, c: &mut Canvas, now: time::DateTime) {
        let f = self.fonts;
        let (w, h) = self.size();
        let lang = self.lang;
        c.dim(Rect::new(0, 0, w, h), 216);
        let mut clock = Text::<8>::new();
        let _ = write!(clock, "{:02}:{:02}", now.hour, now.minute);
        let cw = f.clock112.width(clock.as_str());
        let top = h * 22 / 100;
        f.clock112.draw(
            c,
            (w - cw) / 2,
            top + f.clock112.ascent,
            clock.as_str(),
            Color::hex(0xffffff),
        );
        let days = time::days_from_civil(now.year, now.month, now.day);
        let mut key = Text::<16>::new();
        let _ = write!(key, "dayname.{}", (days + 4).rem_euclid(7));
        let mut date = Text::<64>::new();
        let _ = date.write_str(tr_dyn(lang, key.as_str()));
        let _ = date.write_str(tr(lang, "lock.date.sep"));
        let mut key = Text::<16>::new();
        let _ = write!(key, "monthname.{}", now.month);
        let _ = write!(date, " {} {}", now.day, tr_dyn(lang, key.as_str()));
        let dw = f.medium28.width(date.as_str());
        let dy = top + f.clock112.ascent + f.clock112.descent + 36;
        f.medium28.draw(c, (w - dw) / 2, dy, date.as_str(), Color::hex(0xf2f1f4));
        // Bottom: a lock and the hint.
        let hint = tr(lang, "lock.hint");
        let hw = f.regular14.width(hint);
        icon::draw(c, icons::LOCK, (w - 20) / 2, h - 92, 20, Color::hex(0xf2f1f4));
        f.regular14.draw(c, (w - hw) / 2, h - 52, hint, Color::hex(0xd8d6dc));
    }

    fn draw_sign_in(&self, c: &mut Canvas) {
        let f = self.fonts;
        let (w, h) = self.size();
        // Picture and name.
        let (cx, cy) = (w / 2, h / 2 - 60);
        c.fill_circle(cx, cy, 62, Color::hex(0xffffff));
        c.fill_circle(cx, cy, 60, color::primary());
        let mut buf = [0u8; 4];
        let ini = initial(&self.name, &mut buf);
        let iw = f.medium44.width(ini);
        f.medium44.draw_centered_v(c, cx - iw / 2, cy - 60, 120, ini, color::on_primary());
        let name = self.name.as_str();
        let nw = f.medium28.width(name);
        f.medium28.draw(c, cx - nw / 2, cy + 104, name, Color::hex(0xffffff));
    }

    /// A title and an explanation above the middle of the screen.
    fn draw_heading(&self, c: &mut Canvas, title: &'static str, text: &'static str, top: i32) {
        let f = self.fonts;
        let (w, _) = self.size();
        let title = tr(self.lang, title);
        let tw = f.medium28.width(title);
        f.medium28.draw(c, (w - tw) / 2, top, title, Color::hex(0xffffff));
        let text = tr(self.lang, text);
        f.regular14.draw_wrapped(c, w / 2 - 220, top + 32, 440, 20, text, Color::hex(0xd8d6dc));
    }

    fn draw_recover(&self, c: &mut Canvas) {
        let (_, h) = self.size();
        self.draw_heading(c, "auth.recover.title", "auth.recover.text", h / 2 - 190);
    }

    fn draw_code(&self, c: &mut Canvas) {
        let f = self.fonts;
        let (w, h) = self.size();
        self.draw_heading(c, "auth.code.title", "auth.code.text", h / 2 - 150);
        let Some(code) = &self.code else { return };
        draw_code_box(c, f, Rect::new(w / 2 - 220, h / 2 + 10, 440, 56), code);
    }

    /// The fields, the main button, the message and the links.
    fn draw_controls(&self, c: &mut Canvas) {
        let f = self.fonts;
        let lang = self.lang;
        let (w, _) = self.size();
        let hints: [&'static str; 3] = match self.stage {
            Stage::Recover => ["auth.recover.code", "auth.new", "auth.again"],
            _ => ["auth.password", "", ""],
        };
        for (i, hint) in hints.into_iter().enumerate().take(self.field_count()) {
            // The code is typed from paper: let the user read it.
            let secret = !(self.stage == Stage::Recover && i == 0);
            let hint = tr(lang, hint);
            let focused = i == self.focus;
            let (font, r) = (&f.regular16, self.field(i));
            self.fields[i].draw(c, font, r, hint, secret, focused, focused);
        }
        let state = match (self.hover, self.pressed) {
            (Some(Target::Go), Some(Target::Go)) => State::Pressed,
            (Some(Target::Go), _) => State::Hover,
            _ => State::Normal,
        };
        let button = self.button();
        ui::button(c, &f.medium14, button, self.label(), ButtonKind::Primary, state);
        icon::draw(
            c,
            icons::ARROW_RIGHT,
            button.right() - 30,
            button.y + 9,
            18,
            color::on_primary(),
        );
        for (t, label) in [
            (Target::Forgot, "auth.forgot"),
            (Target::Back, if self.password { "auth.back" } else { "lock.other" }),
        ] {
            let Some(r) = self.link(t) else { continue };
            let label = tr(lang, label);
            let tw = f.regular14.width(label);
            let ink = if self.hover == Some(t) { 0xffffff } else { 0xb8b6bd };
            f.regular14.draw_centered_v(c, (w - tw) / 2, r.y, r.h, label, Color::hex(ink));
        }
        let mut buf = [0u8; 128];
        let note = match self.note {
            Note::None => return,
            Note::Text(key) => tr(lang, key),
            Note::PausedUntil(t) => {
                let mut s = Text::<8>::new();
                let left = t.saturating_sub(syscall::uptime_ms()).div_ceil(1000);
                let _ = write!(s, "{left}");
                tr_fmt(lang, "auth.wait", s.as_str(), &mut buf)
            }
        };
        let tw = f.medium14.width(note);
        let r = Rect::new((w - tw) / 2 - 14, button.bottom() + 12, tw + 28, 28);
        c.fill_round_rect_alpha(r, 14, Color::hex(0x000000), 120);
        f.medium14.draw_centered_v(c, r.x + 14, r.y, r.h, note, Color::hex(0xffffff));
    }

    /// The user, bottom left (one for now), and the clock, bottom right.
    fn draw_corners(&self, c: &mut Canvas, now: time::DateTime) {
        let f = self.fonts;
        let (w, h) = self.size();
        let u = Rect::new(24, h - 72, 220, 48);
        c.fill_round_rect_alpha(u, 10, Color::hex(0xffffff), 28);
        c.fill_circle(u.x + 24, u.y + 24, 16, color::primary());
        let mut buf = [0u8; 4];
        let ini = initial(&self.name, &mut buf);
        let iw = f.medium14.width(ini);
        let white = Color::hex(0xffffff);
        f.medium14.draw_centered_v(c, u.x + 24 - iw / 2, u.y, u.h, ini, color::on_primary());
        f.medium14.draw_centered_v(c, u.x + 50, u.y, u.h, self.name.as_str(), white);
        let mut clock = Text::<8>::new();
        let _ = write!(clock, "{:02}:{:02}", now.hour, now.minute);
        let cw = f.medium16.width(clock.as_str());
        icon::draw(c, icons::CLOCK, w - 48 - cw, h - 57, 18, Color::hex(0xf2f1f4));
        f.medium16.draw_centered_v(c, w - 24 - cw, h - 72, 48, clock.as_str(), white);
    }

    fn go_to(&mut self, stage: Stage) {
        self.stage = stage;
        self.focus = 0;
        self.note = Note::None;
        self.hover = None;
        self.pressed = None;
        for f in &mut self.fields {
            f.clear();
        }
        match stage {
            Stage::SignIn => println!("shell: sign-in screen"),
            Stage::Recover => println!("shell: password recovery"),
            Stage::NewCode => println!("shell: new recovery code shown"),
            Stage::Clock => {}
        }
    }

    /// Says that sign-in is paused, and asks for a tick to count down.
    fn paused(&mut self, d: &Display, ms: u64) {
        self.note = Note::PausedUntil(syscall::uptime_ms() + ms);
        let _ = ipc::notify_after(d.notification, TIMER_CARET, 1000);
    }

    /// The main button. True when the user is signed in.
    fn go(&mut self, d: &Display) -> bool {
        match self.stage {
            Stage::Clock => false,
            Stage::SignIn if !self.password => true,
            Stage::SignIn => {
                if self.fields[0].is_empty() {
                    return false;
                }
                self.note = Note::Text("auth.checking");
                self.draw(d);
                let result = input::sign_in(&self.fields[0]);
                self.fields[0].clear();
                match result {
                    Ok(()) => return true,
                    Err(Ok(0)) => self.note = Note::Text("auth.wrong"),
                    Err(Ok(pause)) => self.paused(d, pause),
                    Err(Err(e)) => {
                        println!("shell: cannot check the password: error {e}");
                        self.note = Note::Text("auth.failed");
                    }
                }
                false
            }
            Stage::Recover => {
                if let Some(problem) = input::password_problem(&self.fields[1], &self.fields[2]) {
                    self.note = Note::Text(problem);
                    return false;
                }
                self.note = Note::Text("auth.checking");
                self.draw(d);
                match input::recover(&self.fields[0], &self.fields[1]) {
                    Ok(code) => {
                        self.go_to(Stage::NewCode);
                        self.code = Some(code);
                    }
                    Err(e) => match input::status().wait_ms {
                        0 => self.note = Note::Text(input::error_key(e)),
                        ms => self.paused(d, ms),
                    },
                }
                false
            }
            // The right recovery code signs the user in.
            Stage::NewCode => true,
        }
    }

    fn activate(&mut self, d: &Display, t: Target) -> bool {
        match t {
            Target::Go => return self.go(d),
            Target::Forgot => self.go_to(Stage::Recover),
            Target::Back if self.stage == Stage::Recover => self.go_to(Stage::SignIn),
            Target::Back => self.go_to(Stage::Clock),
            Target::Field(i) => self.focus = i,
        }
        false
    }

    fn key(&mut self, d: &Display, code: u32) -> (bool, bool) {
        let fields = self.field_count();
        match code {
            key::ENTER if self.stage == Stage::Recover && self.focus + 1 < fields => {
                self.focus += 1;
            }
            key::ENTER => return (self.go(d), true),
            key::TAB if fields > 0 => self.focus = (self.focus + 1) % fields,
            key::ESCAPE => match self.stage {
                Stage::SignIn => self.go_to(Stage::Clock),
                Stage::Recover => self.go_to(Stage::SignIn),
                _ => return (false, false),
            },
            _ if fields > 0 => {
                if !self.fields[self.focus].key(code) {
                    return (false, false);
                }
                if !matches!(self.note, Note::PausedUntil(_)) {
                    self.note = Note::None;
                }
            }
            _ => return (false, false),
        }
        (false, true)
    }

    /// Handles an event of the lock's surface and redraws; true when the
    /// user has signed in (then call [`Lock::close`]).
    pub fn event(&mut self, d: &Display, e: &Event) -> bool {
        if e.surface != self.surface.id {
            return false;
        }
        let (mut done, mut dirty) = (false, false);
        if self.stage == Stage::Clock {
            if e.is(EventKind::ButtonUp) || e.is(EventKind::Key) {
                self.go_to(Stage::SignIn);
                dirty = true;
            }
        } else if e.is(EventKind::Key) {
            (done, dirty) = self.key(d, e.code);
        } else {
            let over = if e.is(EventKind::Leave) { None } else { self.target(e.x, e.y) };
            if e.is(EventKind::MouseMove) || e.is(EventKind::Leave) {
                dirty = over != self.hover;
                self.hover = over;
            } else if e.is(EventKind::ButtonDown) && e.code == 0 {
                self.hover = over;
                self.pressed = over;
                dirty = over.is_some();
            } else if e.is(EventKind::ButtonUp) && e.code == 0 {
                let pressed = self.pressed.take();
                if let Some(t) = pressed.filter(|_| pressed == over) {
                    done = self.activate(d, t);
                }
                dirty = true;
            }
        }
        if dirty && !done {
            self.draw(d);
        }
        done
    }

    /// The timers: the minute, the countdown of a pause and the moving
    /// wallpaper.
    pub fn tick(&mut self, d: &Display, bits: u64) {
        let mut dirty = bits & TIMER_CLOCK != 0;
        if bits & TIMER_CARET != 0
            && let Note::PausedUntil(t) = self.note
        {
            if syscall::uptime_ms() < t {
                let _ = ipc::notify_after(d.notification, TIMER_CARET, 1000);
            } else {
                self.note = Note::None;
            }
            dirty = true;
        }
        if bits & TIMER_WALL != 0 {
            // The next frame of a moving wallpaper, paced like the desktop's.
            self.motion.fired();
            if !self.away {
                let start = syscall::uptime_ms();
                self.draw(d);
                dirty = false;
                let took = syscall::uptime_ms().saturating_sub(start);
                self.motion.arm(d, frame_wait(took));
            }
        }
        if dirty {
            self.draw(d);
        }
    }
}

/// The recovery code in a box, large enough to copy it by hand.
pub fn draw_code_box(c: &mut Canvas, f: &Fonts, r: Rect, code: &Code) {
    c.fill_round_rect(r, 12, color::surface());
    let text = code.text.as_str();
    let w = f.medium16.width(text);
    f.medium16.draw_centered_v(c, r.x + (r.w - w) / 2, r.y, r.h, text, color::foreground());
}

fn arm_clock(d: &Display) {
    let now = syscall::time_now_ms();
    let _ = ipc::notify_after(d.notification, TIMER_CLOCK, 60_000 - now % 60_000 + 50);
}

/// Shows the lock screen on the primary screen until the user signs in (at
/// boot, before there is a desktop).
pub fn run(d: &mut Display, fonts: &Fonts, lang: Lang, name: Name) -> Option<()> {
    let mut s = Lock::new(d, fonts, lang, name, WallClock::new())?;
    arm_clock(d);
    loop {
        let bits = d.wait().ok()?;
        let mut done = false;
        while let Some(e) = d.next_event() {
            if e.is(EventKind::OutputsChanged) {
                s.outputs_changed(d);
            } else if !done {
                done = s.event(d, &e);
            }
        }
        if done {
            s.close(d);
            return Some(());
        }
        if bits & TIMER_CLOCK != 0 {
            arm_clock(d);
        }
        s.tick(d, bits);
    }
}
