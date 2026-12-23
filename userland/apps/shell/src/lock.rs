//! The lock and sign-in screens. The lock screen shows a large clock and
//! the date over the wallpaper; a click or a key brings up the sign-in
//! screen with the user's picture, name and a Sign in button. There are no
//! passwords yet (one local user): signing in just opens the desktop.
//! They appear at boot once a profile is saved on the disk, and from the
//! F menu ("Lock"). A moving wallpaper keeps moving behind them
//! (ADR-0068), at the pace the desktop uses.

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
use crate::setup::Name;
use crate::{TIMER_CLOCK, TIMER_WALL};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Clock,
    SignIn,
}

pub struct Lock<'a> {
    fonts: &'a Fonts,
    surface: Surface,
    lang: Lang,
    name: Name,
    stage: Stage,
    hover: bool,
    pressed: bool,
    /// The account whose remote session ended and left the desktop
    /// locked (a line on the clock screen says so).
    left_by: Option<Account>,
    /// The other screens, covered while the desktop is locked.
    curtains: [Option<Surface>; MAX_CURTAINS],
}

/// The name of an account that signed in from another computer.
pub type Account = libfoddi::remote::Name;

/// Most screens covered beside the primary one.
const MAX_CURTAINS: usize = 7;

/// What the lock screen made of an event.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Taken {
    /// Not an event of the lock screen.
    No,
    Yes,
    /// The user signed in: the desktop is open again.
    SignedIn,
}

/// The first letter of the name, upper case.
fn initial<'a>(name: &Name, buf: &'a mut [u8; 4]) -> &'a str {
    let c = name.as_str().chars().next().unwrap_or('?');
    c.to_uppercase().next().unwrap_or(c).encode_utf8(buf)
}

impl<'a> Lock<'a> {
    /// Locks the desktop from inside the running shell: the lock screen
    /// on the primary screen, a curtain on every other one. The desktop
    /// goes on behind it; [`Lock::handle`] gets the events.
    pub fn open(
        d: &mut Display,
        fonts: &'a Fonts,
        lang: Lang,
        name: Name,
        left_by: Option<Account>,
    ) -> Option<Lock<'a>> {
        let p = crate::setup::primary(d);
        let surface = d.create(p.w, p.h, p.x, p.y, LAYER_TOP, "").ok()?;
        let mut s = Lock {
            fonts,
            surface,
            lang,
            name,
            stage: Stage::Clock,
            hover: false,
            pressed: false,
            left_by,
            curtains: Default::default(),
        };
        s.draw(d);
        let _ = d.show(&s.surface, true);
        s.cover(d);
        Some(s)
    }

    /// Covers the screens beside the primary one.
    fn cover(&mut self, d: &mut Display) {
        for old in self.curtains.iter_mut().filter_map(Option::take) {
            let _ = d.destroy(old);
        }
        let outputs = d.outputs();
        let others = outputs.iter().flatten().filter(|o| !o.primary);
        for (slot, o) in self.curtains.iter_mut().zip(others) {
            let Ok(mut c) = d.create(o.width, o.height, o.x, o.y, LAYER_TOP, "") else { continue };
            let (w, h) = (c.width, c.height);
            let mut canvas = Canvas::new(c.pixels(), w, h, w as usize);
            crate::desktop::paint_wallpaper(&mut canvas, w, h, syscall::uptime_ms());
            canvas.dim(Rect::new(0, 0, w, h), 216);
            let _ = d.present_all(&c);
            let _ = d.show(&c, true);
            *slot = Some(c);
        }
    }

    /// The screens changed: the lock screen follows the primary one.
    pub fn place(&mut self, d: &mut Display) {
        let p = crate::setup::primary(d);
        if (p.w, p.h) == self.size() {
            let _ = d.move_to(&self.surface, p.x, p.y);
        } else if let Ok(new) = d.create(p.w, p.h, p.x, p.y, LAYER_TOP, "") {
            let old = core::mem::replace(&mut self.surface, new);
            self.draw(d);
            let _ = d.show(&self.surface, true);
            let _ = d.destroy(old);
        }
        self.cover(d);
    }

    /// Whose remote session left the desktop locked.
    pub fn left_by(&self) -> Option<&Account> {
        self.left_by.as_ref()
    }

    /// An event of the running desktop while it is locked.
    pub fn handle(&mut self, d: &Display, e: &Event) -> Taken {
        // A curtain may have the keyboard (the screen shown last gets
        // it): its keys count, its clicks do not.
        let curtain = self.curtains.iter().flatten().any(|c| c.id == e.surface);
        if curtain && !e.is(EventKind::Key) {
            return Taken::Yes;
        }
        if !curtain && e.surface != self.surface.id {
            return Taken::No;
        }
        let (dirty, done) = self.input(e);
        if done {
            println!("shell: signed in as '{}'", self.name.as_str());
            return Taken::SignedIn;
        }
        if dirty {
            self.draw(d);
        }
        Taken::Yes
    }

    /// The minute changed.
    pub fn tick(&mut self, d: &Display) {
        self.draw(d);
    }

    /// Takes the lock screen and the curtains away.
    pub fn close(mut self, d: &Display) {
        for c in self.curtains.iter_mut().filter_map(Option::take) {
            let _ = d.destroy(c);
        }
        let _ = d.destroy(self.surface);
    }

    /// A key or the mouse on the lock screen. Returns whether to redraw
    /// and whether the user signed in.
    fn input(&mut self, e: &Event) -> (bool, bool) {
        let s = self;
        let (mut dirty, mut done) = (false, false);
        let signin = s.stage == Stage::SignIn;
        let b = s.button();
        if !signin && (e.is(EventKind::ButtonUp) || e.is(EventKind::Key)) {
            s.stage = Stage::SignIn;
            println!("shell: sign-in screen");
            dirty = true;
        } else if signin && e.is(EventKind::Key) && e.code == key::ENTER {
            done = true;
        } else if signin && e.is(EventKind::Key) && e.code == key::ESCAPE {
            s.stage = Stage::Clock;
            dirty = true;
        } else if signin && e.is(EventKind::MouseMove) {
            let over = b.contains(e.x, e.y);
            dirty |= over != s.hover;
            s.hover = over;
        } else if signin && e.is(EventKind::ButtonDown) && e.code == 0 {
            s.pressed = b.contains(e.x, e.y);
            dirty |= s.pressed;
        } else if signin && e.is(EventKind::ButtonUp) && e.code == 0 {
            if s.pressed && b.contains(e.x, e.y) {
                done = true;
            } else if e.y > b.bottom() + 12 && e.y < b.bottom() + 44 {
                // "Back to the clock".
                s.stage = Stage::Clock;
            }
            s.pressed = false;
            dirty = true;
        }
        (dirty, done)
    }

    fn size(&self) -> (i32, i32) {
        (self.surface.width, self.surface.height)
    }

    fn button(&self) -> Rect {
        let (w, h) = self.size();
        let label = tr(self.lang, "lock.sign_in");
        let bw = ui::button_width(&self.fonts.medium14, label) + 28;
        Rect::new((w - bw) / 2, h / 2 + 96, bw, 36)
    }

    /// The lock and sign-in screens are a dark scene in every mode (like a
    /// photo with white text on it): they draw with the dark tokens of the
    /// current theme.
    fn draw(&mut self, d: &Display) {
        let look = theme::get();
        theme::set(Appearance { mode: Mode::Dark, ..look });
        self.draw_dark(d);
        theme::set(look);
    }

    fn draw_dark(&mut self, d: &Display) {
        let f = self.fonts;
        let (w, h) = self.size();
        let lang = self.lang;
        let stage = self.stage;
        let name = self.name;
        let button = self.button();
        let state = match (self.hover, self.pressed) {
            (true, true) => State::Pressed,
            (true, false) => State::Hover,
            _ => State::Normal,
        };
        let mut c = Canvas::new(self.surface.pixels(), w, h, w as usize);
        crate::desktop::paint_wallpaper(&mut c, w, h, syscall::uptime_ms());
        let now = time::local(syscall::time_zone(), syscall::time_now_ms());
        match stage {
            Stage::Clock => {
                c.dim(Rect::new(0, 0, w, h), 216);
                let mut clock = Text::<8>::new();
                let _ = write!(clock, "{:02}:{:02}", now.hour, now.minute);
                let cw = f.clock112.width(clock.as_str());
                let top = h * 22 / 100;
                f.clock112.draw(
                    &mut c,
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
                f.medium28.draw(&mut c, (w - dw) / 2, dy, date.as_str(), Color::hex(0xf2f1f4));
                // Bottom: a lock and the hint.
                let hint = tr(lang, "lock.hint");
                let hw = f.regular14.width(hint);
                icon::draw(&mut c, icons::LOCK, (w - 20) / 2, h - 92, 20, Color::hex(0xf2f1f4));
                f.regular14.draw(&mut c, (w - hw) / 2, h - 52, hint, Color::hex(0xd8d6dc));
                if let Some(who) = &self.left_by {
                    let mut buf = [0u8; 160];
                    let line = tr_fmt(lang, "lock.left_by", who.as_str(), &mut buf);
                    let lw = f.regular14.width(line);
                    f.regular14.draw(&mut c, (w - lw) / 2, h - 124, line, Color::hex(0xf2f1f4));
                }
            }
            Stage::SignIn => {
                c.dim(Rect::new(0, 0, w, h), 110);
                // Picture, name, Sign in.
                let (cx, cy) = (w / 2, h / 2 - 60);
                c.fill_circle(cx, cy, 62, Color::hex(0xffffff));
                c.fill_circle(cx, cy, 60, color::primary());
                let mut buf = [0u8; 4];
                let ini = initial(&name, &mut buf);
                let iw = f.medium44.width(ini);
                f.medium44.draw_centered_v(
                    &mut c,
                    cx - iw / 2,
                    cy - 60,
                    120,
                    ini,
                    color::on_primary(),
                );
                let nw = f.medium28.width(name.as_str());
                f.medium28.draw(&mut c, cx - nw / 2, cy + 104, name.as_str(), Color::hex(0xffffff));
                let label = tr(lang, "lock.sign_in");
                ui::button(&mut c, &f.medium14, button, label, ButtonKind::Primary, state);
                icon::draw(
                    &mut c,
                    icons::ARROW_RIGHT,
                    button.right() - 30,
                    button.y + 9,
                    18,
                    color::on_primary(),
                );
                let back = tr(lang, "lock.other");
                let bw = f.regular14.width(back);
                f.regular14.draw(
                    &mut c,
                    cx - bw / 2,
                    button.bottom() + 32,
                    back,
                    Color::hex(0xb8b6bd),
                );
                // The users, bottom left (one for now), and the clock.
                let u = Rect::new(24, h - 72, 220, 48);
                c.fill_round_rect_alpha(u, 10, Color::hex(0xffffff), 28);
                c.fill_circle(u.x + 24, u.y + 24, 16, color::primary());
                let mut buf = [0u8; 4];
                let ini = initial(&name, &mut buf);
                let iw = f.medium14.width(ini);
                f.medium14.draw_centered_v(
                    &mut c,
                    u.x + 24 - iw / 2,
                    u.y,
                    u.h,
                    ini,
                    color::on_primary(),
                );
                f.medium14.draw_centered_v(
                    &mut c,
                    u.x + 50,
                    u.y,
                    u.h,
                    name.as_str(),
                    Color::hex(0xffffff),
                );
                let mut clock = Text::<8>::new();
                let _ = write!(clock, "{:02}:{:02}", now.hour, now.minute);
                let cw = f.medium16.width(clock.as_str());
                icon::draw(&mut c, icons::CLOCK, w - 48 - cw, h - 57, 18, Color::hex(0xf2f1f4));
                f.medium16.draw_centered_v(
                    &mut c,
                    w - 24 - cw,
                    h - 72,
                    48,
                    clock.as_str(),
                    Color::hex(0xffffff),
                );
            }
        }
        let _ = d.present_all(&self.surface);
    }
}

fn arm_clock(d: &Display) {
    let now = syscall::time_now_ms();
    let _ = ipc::notify_after(d.notification, TIMER_CLOCK, 60_000 - now % 60_000 + 50);
}

/// Shows the lock screen on the primary screen until the user signs in.
pub fn run(d: &mut Display, fonts: &Fonts, lang: Lang, name: Name) -> Option<()> {
    let p = crate::setup::primary(d);
    let surface = d.create(p.w, p.h, p.x, p.y, LAYER_TOP, "").ok()?;
    let mut s = Lock {
        fonts,
        surface,
        lang,
        name,
        stage: Stage::Clock,
        hover: false,
        pressed: false,
        left_by: None,
        curtains: Default::default(),
    };
    s.draw(d);
    let _ = d.show(&s.surface, true);
    arm_clock(d);
    let mut motion = WallClock::new();
    motion.arm(d, aurora::FRAME_MS);
    let mut away = crate::setup::away(d);
    println!("shell: locked");
    loop {
        let bits = d.wait().ok()?;
        let mut done = false;
        let mut dirty = false;
        while let Some(e) = d.next_event() {
            if e.is(EventKind::OutputsChanged) {
                let was = core::mem::replace(&mut away, crate::setup::away(d));
                if was && !away {
                    motion.arm(d, aurora::FRAME_MS);
                }
                continue;
            }
            if e.surface != s.surface.id || done {
                continue;
            }
            let (changed, ended) = s.input(&e);
            dirty |= changed;
            done = ended;
        }
        if done {
            println!("shell: signed in as '{}'", s.name.as_str());
            let _ = d.destroy(s.surface);
            return Some(());
        }
        if bits & TIMER_CLOCK != 0 {
            arm_clock(d);
            dirty = true;
        }
        if bits & TIMER_WALL != 0 {
            // The next frame of a moving wallpaper, paced like the desktop's.
            // Like the desktop's, it stays still while a remote session
            // has the screen.
            motion.fired();
            if !away {
                let start = syscall::uptime_ms();
                s.draw(d);
                dirty = false;
                let took = syscall::uptime_ms().saturating_sub(start);
                motion.arm(d, frame_wait(took));
            }
        }
        if dirty {
            s.draw(d);
        }
    }
}
