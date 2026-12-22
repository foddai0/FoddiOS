//! The first-boot welcome screen: a full-screen step with the language
//! choice and the user's name, over the moving wallpaper. The panel rises
//! into place when the screen opens, and a greeting with the user's name
//! closes it (ADR-0075). With animations off both are skipped.

use foddi_gfx::anim::{self, Ease, Timeline};
use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, ButtonKind, State, color, size};
use foddi_gfx::{Canvas, Color, Rect};
use foddi_locale::{Lang, tr, tr_fmt};
use libfoddi::display::{Display, Event, EventKind, LAYER_TOP, Surface, key};
use libfoddi::ipc;
use libfoddi::println;
use libfoddi::syscall;

use crate::desktop::frame_wait;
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
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Lang(usize),
    Field,
    Continue,
}

struct Layout {
    panel: Rect,
    logo: Rect,
    title_y: i32,
    subtitle_y: i32,
    lang_label_y: i32,
    langs: Rect,
    name_label_y: i32,
    field: Rect,
    button: Rect,
    footer_y: i32,
}

struct Setup<'a> {
    fonts: &'a Fonts,
    surface: Surface,
    lang: Lang,
    name: Name,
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

    fn layout(&self) -> Layout {
        let f = self.fonts;
        let (w, h) = (self.surface.width, self.surface.height);
        let mut y = PAD;
        let logo = Rect::new(PAD, y, 48, 48);
        y += 48 + 24 + f.medium28.ascent;
        let title_y = y;
        y += f.medium28.descent + 8 + f.regular16.ascent;
        let subtitle_y = y;
        let subtitle = tr(self.lang, "setup.welcome.subtitle");
        y += (f.regular16.line_count(subtitle, TEXT_W) - 1) * LINE_16;
        y += f.regular16.descent + 28 + f.medium14.ascent;
        let lang_label_y = y;
        y += f.medium14.descent + 8;
        let langs = Rect::new(PAD, y, 240, size::CONTROL_HEIGHT + 4);
        y += langs.h + 24 + f.medium14.ascent;
        let name_label_y = y;
        y += f.medium14.descent + 8;
        let field = Rect::new(PAD, y, TEXT_W, size::FIELD_HEIGHT);
        y += field.h + 32;
        let bw = ui::button_width(&f.medium14, tr(self.lang, "setup.continue"));
        let button = Rect::new(PANEL_W - PAD - bw, y, bw, size::CONTROL_HEIGHT);
        y += button.h + PAD;
        let panel = Rect::new((w - PANEL_W) / 2, (h - y) / 2 - 12 + self.offset(), PANEL_W, y);
        let (dx, dy) = (panel.x, panel.y);
        let shift = |r: Rect| Rect::new(r.x + dx, r.y + dy, r.w, r.h);
        Layout {
            panel,
            logo: shift(logo),
            title_y: title_y + dy,
            subtitle_y: subtitle_y + dy,
            lang_label_y: lang_label_y + dy,
            langs: shift(langs),
            name_label_y: name_label_y + dy,
            field: shift(field),
            button: shift(button),
            footer_y: h - 28,
        }
    }

    fn target_at(&self, x: i32, y: i32) -> Option<Target> {
        let l = self.layout();
        if let Some(i) = ui::segments::<2>(l.langs).iter().position(|r| r.contains(x, y)) {
            Some(Target::Lang(i))
        } else if l.field.contains(x, y) {
            Some(Target::Field)
        } else if l.button.contains(x, y) {
            Some(Target::Continue)
        } else {
            None
        }
    }

    fn target_rect(&self, t: Target) -> Rect {
        let l = self.layout();
        match t {
            Target::Lang(_) => l.langs,
            // Room for the focus halo.
            Target::Field => l.field.inset(-4),
            Target::Continue => l.button,
        }
    }

    fn redraw(&mut self, d: &Display, region: Rect) {
        let l = self.layout();
        let f = self.fonts;
        let lang = self.lang;
        let enabled = self.name.len > 0;
        let state = match (enabled, self.pressed, self.hover) {
            (false, _, _) => State::Disabled,
            (_, Some(Target::Continue), Some(Target::Continue)) => State::Pressed,
            (_, _, Some(Target::Continue)) => State::Hover,
            _ => State::Normal,
        };
        let lang_hover = match self.hover {
            Some(Target::Lang(i)) => Some(i),
            _ => None,
        };
        let name = self.name;
        let caret = self.caret;
        let (w, h) = (self.surface.width, self.surface.height);
        let mut c = Canvas::new(self.surface.pixels(), w, h, w as usize);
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
        f.medium28.draw(&mut c, x, l.title_y, tr(lang, "setup.welcome.title"), color::foreground());
        let subtitle = tr(lang, "setup.welcome.subtitle");
        f.regular16.draw_wrapped(
            &mut c,
            x,
            l.subtitle_y,
            TEXT_W,
            LINE_16,
            subtitle,
            color::muted(),
        );
        f.medium14.draw(&mut c, x, l.lang_label_y, tr(lang, "setup.language"), color::foreground());
        let labels = [Lang::English.native_name(), Lang::Italian.native_name()];
        ui::segmented(&mut c, &f.medium14, l.langs, labels, lang.index() as usize, lang_hover);
        f.medium14.draw(
            &mut c,
            x,
            l.name_label_y,
            tr(lang, "setup.name.label"),
            color::foreground(),
        );
        let placeholder = tr(lang, "setup.name.placeholder");
        ui::text_field(&mut c, &f.regular16, l.field, name.as_str(), placeholder, true, caret);
        let label = tr(lang, "setup.continue");
        ui::button(&mut c, &f.medium14, l.button, label, ButtonKind::Primary, state);
        let mut buf = [0u8; 64];
        let footer = tr_fmt(lang, "footer.version", libfoddi::VERSION, &mut buf);
        let fw = f.regular14.width(footer);
        f.regular14.draw(&mut c, (w - fw) / 2, l.footer_y, footer, color::muted());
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
        let text = tr_fmt(self.lang, "setup.greeting", self.name.as_str(), &mut buf);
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

    /// Returns true when the user is done.
    fn activate(&mut self, d: &Display, t: Target) -> bool {
        match t {
            Target::Lang(i) => {
                let lang = Lang::ALL[i];
                if lang != self.lang {
                    self.lang = lang;
                    println!("shell: language {}", lang.code());
                    self.redraw_all(d);
                }
                false
            }
            Target::Field => false,
            Target::Continue => self.name.len > 0,
        }
    }

    fn key(&mut self, d: &Display, k: u32) -> bool {
        let old = self.name.len;
        match k {
            key::ENTER => return self.name.len > 0,
            key::BACKSPACE => {
                let n = &mut self.name;
                if n.len > 0 {
                    n.len -= 1;
                    while n.len > 0 && n.bytes[n.len] & 0xc0 == 0x80 {
                        n.len -= 1;
                    }
                }
            }
            k => {
                let Some(ch) = char::from_u32(k).filter(|c| !c.is_control() && k < 0xe000) else {
                    return false;
                };
                let mut buf = [0u8; 4];
                let enc = ch.encode_utf8(&mut buf).as_bytes();
                let n = &mut self.name;
                if n.len + enc.len() <= n.bytes.len() {
                    n.bytes[n.len..n.len + enc.len()].copy_from_slice(enc);
                    n.len += enc.len();
                }
            }
        }
        self.caret = true;
        self.redraw_target(d, Some(Target::Field));
        if (old == 0) != (self.name.len == 0) {
            self.redraw_target(d, Some(Target::Continue));
        }
        false
    }

    /// Returns true when the user is done.
    fn event(&mut self, d: &Display, e: Event) -> bool {
        if e.is(EventKind::Key) {
            return self.key(d, e.code);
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
                return self.activate(d, t);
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

/// Shows the welcome screen until the user continues. Returns the chosen
/// language and name.
pub fn run(d: &mut Display, fonts: &Fonts) -> Option<(Lang, Name)> {
    let p = primary(d);
    let surface = d.create(p.w, p.h, p.x, p.y, LAYER_TOP, "").ok()?;
    let mut s = Setup {
        fonts,
        surface,
        lang: Lang::English,
        name: Name { bytes: [0; 24], len: 0 },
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
                done = s.event(d, e);
            }
        }
        if done {
            println!("shell: name '{}' language {}", s.name.as_str(), s.lang.code());
            s.greet(d);
            let (lang, name) = (s.lang, s.name);
            let _ = d.destroy(s.surface);
            return Some((lang, name));
        }
        if bits & TIMER_WALL != 0
            && let Some(ms) = s.frame(d)
        {
            let _ = ipc::notify_after(d.notification, TIMER_WALL, ms);
        }
        if bits & TIMER_CARET != 0 {
            s.caret = !s.caret;
            s.redraw_target(d, Some(Target::Field));
            let _ = ipc::notify_after(d.notification, TIMER_CARET, BLINK_MS);
        }
    }
}
