//! The assistant's panel (ADR-0095): the same chat as the window, drawn on
//! a sheet of frosted glass that grows out of the taskbar. The shell starts
//! it from the quick panel with the rectangle to grow from; it opens at the
//! size of a chat beside the bar, and a button (or Ctrl+Up) makes it fill
//! almost the whole screen. A click outside or Escape puts it away without
//! ending the conversation, and the shell brings it back with a `Summon`.
//!
//! The surface always has the panel's largest size; the panel is a
//! rectangle inside it that moves, so nothing is allocated while it grows.
//! Pixels outside the panel are transparent: a click there hides the panel
//! and goes to what is below.

use foddi_gfx::anim::{self, Ease, Timeline};
use foddi_gfx::fonts::Fonts;
use foddi_gfx::theme::{self, BarEdge};
use foddi_gfx::ui::{self, State, color};
use foddi_gfx::{Canvas, Rect, icon, icons};
use foddi_locale::tr;
use libfoddi::display::{
    Display, Event, EventKind, FLAG_ALPHA, FLAG_FOCUS, FLAG_POPUP, LAYER_TOP, Surface, key, unpack,
};
use libfoddi::println;
use libfoddi::{ipc, syscall};

use crate::{App, Busy, HEIGHT, Screen, Target, WIDTH, chat_layout, draw_chat, draw_connect, text};
use core::sync::atomic::Ordering;

/// Start argument 0: this is the panel; arguments 1 and 2 are the place
/// and the size it grows from, argument 3 the character typed.
pub const START_BIT: u64 = 1 << 40;
/// The next frame while the panel moves.
pub const TIMER_GROW: u64 = 1 << 2;

/// Shadow margin around the panel inside its surface.
const MARGIN: i32 = 16;
const RADIUS: i32 = 16;
/// The chat beside the bar.
const CHAT_W: i32 = 430;
const CHAT_H: i32 = 590;
/// The largest panel, and what it leaves free around itself.
const FULL_W: i32 = 1600;
const FULL_H: i32 = 1100;
const EDGE: i32 = 24;
/// The Connect screen needs this much.
const CONNECT_W: i32 = 640;
const CONNECT_H: i32 = 590;
/// A summon that comes this soon after the panel was dismissed is the
/// click that dismissed it.
const JUST_MS: u64 = 300;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Size {
    Chat,
    Full,
}

pub struct Panel {
    /// The surface's place on the desktop.
    at: Rect,
    /// The main screen.
    screen: Rect,
    size: Size,
    /// The rectangle it grows from, on the desktop.
    origin: Rect,
    /// The move under way, on the desktop.
    from: Rect,
    to: Rect,
    grow: Timeline,
    hidden: bool,
    dismissed_ms: u64,
    pub typed: u32,
}

fn main_screen(d: &mut Display) -> Option<Rect> {
    let all = d.outputs();
    let o = all.iter().flatten().find(|o| o.primary).or(all[0].as_ref())?;
    Some(Rect::new(o.x, o.y, o.width, o.height))
}

/// The surface: the largest panel on `screen` and its shadow, against the
/// sides the panel is anchored to.
fn surface_rect(screen: Rect) -> Rect {
    let r = full_rect(screen);
    Rect::new(r.x - MARGIN, r.y - MARGIN, r.w + 2 * MARGIN, r.h + 2 * MARGIN)
}

/// The room the panel may use: the screen without the taskbar.
fn room(screen: Rect) -> Rect {
    let (top, bottom, left, right) = theme::get().taskbar.insets();
    let side = |bar: i32| if bar > 0 { bar + 10 } else { EDGE };
    let (top, bottom, left, right) = (side(top), side(bottom), side(left), side(right));
    Rect::new(
        screen.x + left,
        screen.y + top,
        (screen.w - left - right).max(1),
        (screen.h - top - bottom).max(1),
    )
}

fn full_rect(screen: Rect) -> Rect {
    let r = room(screen);
    let (w, h) = (r.w.min(FULL_W), r.h.min(FULL_H));
    let y = if theme::get().taskbar.edge == BarEdge::Top { r.y } else { r.bottom() - h };
    Rect::new(r.x + (r.w - w) / 2, y, w, h)
}

impl Panel {
    pub fn new(d: &mut Display, args: [u64; 4]) -> Result<(Panel, Surface), i64> {
        let screen = main_screen(d).ok_or(syscall::EINVAL)?;
        let at = surface_rect(screen);
        let flags = LAYER_TOP | FLAG_POPUP | FLAG_ALPHA | FLAG_FOCUS;
        let s = d.create(at.w, at.h, at.x, at.y, flags, "")?;
        let ((x, y), (w, h)) = (unpack(args[1]), unpack(args[2]));
        let origin = Rect::new(x, y, w.max(1), h.max(1));
        let panel = Panel {
            at,
            screen,
            size: Size::Chat,
            origin,
            from: origin,
            to: origin,
            grow: Timeline::done(),
            hidden: true,
            dismissed_ms: 0,
            typed: args[3] as u32,
        };
        Ok((panel, s))
    }

    pub fn shown(&self) -> bool {
        !self.hidden
    }

    /// Where the panel is now, on the desktop.
    fn now(&self) -> Rect {
        anim::lerp_rect(self.from, self.to, self.grow.at(syscall::uptime_ms()))
    }

    /// Where the panel goes at its present size. Beside the bar it keeps
    /// the edges of the quick panel it grew from.
    fn goal(&self, connect: bool) -> Rect {
        let full = full_rect(self.screen);
        if self.size == Size::Full {
            return full;
        }
        let (w, h) = if connect { (CONNECT_W, CONNECT_H) } else { (CHAT_W, CHAT_H) };
        let (w, h) = (w.min(full.w), h.min(full.h));
        let o = self.origin;
        let x = match theme::get().taskbar.edge {
            BarEdge::Left => o.x,
            _ => o.right() - w,
        };
        let y = match theme::get().taskbar.edge {
            BarEdge::Top => o.y,
            _ => o.bottom() - h,
        };
        let x = x.clamp(full.x, full.right() - w);
        Rect::new(x, y.clamp(full.y, full.bottom() - h), w, h)
    }

    /// Starts moving to the panel's goal from where it is now.
    fn go(&mut self, d: &Display, ms: u64, connect: bool) {
        self.from = self.now();
        self.to = self.goal(connect);
        self.grow = Timeline::new(syscall::uptime_ms(), ms, Ease::Decelerate);
        println!(
            "claude: panel {:?} {}x{} at {},{}",
            self.size, self.to.w, self.to.h, self.to.x, self.to.y
        );
        self.arm(d);
    }

    fn arm(&self, d: &Display) {
        if !self.grow.finished(syscall::uptime_ms()) {
            let big = self.to.w.max(self.from.w) > self.screen.w / 2;
            let ms = if big { anim::FRAME_LARGE } else { anim::FRAME_SMALL };
            let _ = ipc::notify_after(d.notification, TIMER_GROW, ms);
        }
    }
}

/// The size and close buttons.
pub fn draw_buttons(c: &mut Canvas, app: &App) {
    let Some(p) = &app.panel else { return };
    let (grow, hide) = chat_layout::panel_buttons();
    let arrow = if p.size == Size::Full { icons::CHEVRON_DOWN } else { icons::CHEVRON_UP };
    for (r, glyph, t) in [(grow, arrow, Target::Grow), (hide, icons::X, Target::Hide)] {
        if app.state(t, true) != State::Normal {
            c.fill_round_rect_alpha(r, 8, color::foreground(), 24);
        }
        icon::draw(c, glyph, r.x + 7, r.y + 7, 18, color::foreground());
    }
}

/// The field at the bottom: the quick panel's, with the web search switch
/// and the send button inside.
pub fn draw_field(c: &mut Canvas, f: &Fonts, app: &App) {
    use chat_layout::{field, send, web};
    let r = field();
    c.fill_round_rect_alpha(r, 14, color::foreground(), 20);
    icon::draw(c, icons::SPARKLES, r.x + 15, r.y + (r.h - 18) / 2, 18, color::nav_active_text());
    let x = r.x + 45;
    let end = if app.is_claude() { web().x } else { send().x };
    let input = app.input.as_str();
    let caret = if input.is_empty() {
        let hint = if app.listening { "claude.panel.listening" } else { "claude.panel.hint" };
        let hint = tr(app.lang, hint);
        f.regular14.draw_centered_v(c, x + 3, r.y, r.h, hint, color::muted());
        x
    } else {
        let shown = text::tail_that_fits(&f.regular14, input, end - 12 - x);
        f.regular14.draw_centered_v(c, x, r.y, r.h, shown, color::foreground());
        x + f.regular14.width(shown) + 1
    };
    if app.caret {
        c.fill_rect(Rect::new(caret, r.y + 15, 1, r.h - 30), color::foreground());
    }
    // Only Claude can search the web: a globe, in the accent colour while
    // the search is on.
    if app.is_claude() {
        let w = web();
        let (alpha, ink) = if app.web_search {
            (90, color::foreground())
        } else {
            (
                if app.state(Target::WebSearch, true) == State::Normal { 0 } else { 24 },
                color::muted(),
            )
        };
        let fill = if app.web_search { color::primary() } else { color::foreground() };
        c.fill_round_rect_alpha(w, 10, fill, alpha);
        icon::draw(c, icons::GLOBE, w.x + 8, w.y + 8, 18, ink);
    }
    let ready = app.busy == Busy::Idle && !input.is_empty();
    let s = send();
    let (fill, ink) = match app.state(Target::Send, ready) {
        State::Disabled => (color::primary_disabled(), color::muted()),
        State::Hover => (color::primary_hover(), color::on_primary()),
        State::Pressed => (color::primary_pressed(), color::on_primary()),
        _ => (color::primary(), color::on_primary()),
    };
    c.fill_round_rect(s, 10, fill);
    icon::draw(c, icons::ARROW_UP, s.x + 8, s.y + 8, 18, ink);
}

impl App<'_> {
    /// Draws the panel at `r` on the desktop.
    fn draw_panel(&mut self, r: Rect) {
        let (Some(p), Some(mut s)) = (&self.panel, self.win.take()) else { return };
        let r = Rect::new(r.x - p.at.x, r.y - p.at.y, r.w, r.h);
        WIDTH.store(r.w, Ordering::Relaxed);
        HEIGHT.store(r.h, Ordering::Relaxed);
        let stride = s.width as usize;
        let (sw, sh) = (s.width, s.height);
        {
            let mut c = Canvas::new_argb(s.pixels(), sw, sh, stride);
            c.clear();
            c.drop_shadow(r, RADIUS, 14, 4, color::shadow(), color::shadow_alpha() * 14 / 15);
            ui::glass_panel(&mut c, r, RADIUS);
        }
        // The chat draws in the panel's own coordinates.
        let start = r.y as usize * stride + r.x as usize;
        let mut c = Canvas::new_argb(&mut s.pixels()[start..], r.w, r.h, stride);
        c.set_clip(Rect::new(1, 1, r.w - 2, r.h - 2));
        match self.screen {
            Screen::Connect => {
                draw_connect(&mut c, self.f, self);
                draw_buttons(&mut c, self);
            }
            Screen::Chat => draw_chat(&mut c, self.f, self),
        }
        self.win = Some(s);
    }

    pub fn present_panel(&mut self, d: &Display) {
        // One moment for the pixels and the glass below them.
        let Some(p) = self.panel.as_ref().filter(|p| p.shown()) else { return };
        let (r, at) = (p.now(), p.at);
        self.draw_panel(r);
        let Some(s) = &self.win else { return };
        let glass = (r.x - at.x + 1, r.y - at.y + 1, r.w - 2, r.h - 2);
        let _ = d.set_glass(s, glass, RADIUS - 1);
        let _ = d.present_all(s);
    }

    /// Shows the panel, growing from its origin; `typed` goes in the field.
    pub fn panel_open(&mut self, d: &Display, typed: u32) {
        let connect = self.screen == Screen::Connect;
        let Some(p) = self.panel.as_mut() else { return };
        p.hidden = false;
        p.size = Size::Chat;
        (p.from, p.to) = (p.origin, p.origin);
        p.go(d, anim::MEDIUM, connect);
        let listen = typed == libfoddi::voice::SUMMON_LISTEN;
        if typed != 0 && !connect && !listen {
            self.input.key(typed);
        }
        self.caret = true;
        self.present(d);
        if let Some(s) = &self.win {
            let _ = d.show(s, true);
        }
        if listen {
            self.listen(d);
        }
    }

    pub fn panel_hide(&mut self, d: &Display) {
        let Some(p) = self.panel.as_mut() else { return };
        p.hidden = true;
        (self.hover, self.pressed) = (None, None);
        println!("claude: panel hidden");
        if let Some(s) = &self.win {
            let _ = d.show(s, false);
        }
    }

    /// One size up or, at the largest, back beside the bar.
    pub fn panel_step(&mut self, d: &Display, toggle: bool) {
        let connect = self.screen == Screen::Connect;
        let Some(p) = self.panel.as_mut() else { return };
        p.size = if p.size == Size::Full && toggle { Size::Chat } else { Size::Full };
        p.go(d, anim::LONG, connect);
        self.present(d);
    }

    pub fn panel_tick(&mut self, d: &Display) {
        if let Some(p) = self.panel.as_ref().filter(|p| p.shown()) {
            p.arm(d);
            self.present(d);
        }
    }

    /// Keys of the panel itself: Escape goes one step back, Ctrl+Up and
    /// Ctrl+Down change the size.
    pub fn panel_key(&mut self, d: &Display, k: u32) -> bool {
        let Some(full) = self.panel.as_ref().map(|p| p.size == Size::Full) else { return false };
        match k {
            key::ESCAPE if full => self.panel_step(d, true),
            key::ESCAPE => self.panel_hide(d),
            k if k == key::CTRL | key::UP && !full => self.panel_step(d, false),
            k if k == key::CTRL | key::DOWN && full => self.panel_step(d, true),
            _ => return false,
        }
        true
    }

    /// Events that only the panel gets. Moves pointer events from the
    /// surface to the panel's coordinates by handling them again.
    pub fn panel_event(&mut self, d: &mut Display, e: &Event) -> bool {
        let Some(p) = self.panel.as_mut() else { return false };
        if e.is(EventKind::Dismissed) {
            p.hidden = true;
            p.dismissed_ms = syscall::uptime_ms();
            (self.hover, self.pressed) = (None, None);
            println!("claude: panel hidden");
            return true;
        }
        if e.is(EventKind::Summon) {
            let just = syscall::uptime_ms() - p.dismissed_ms < JUST_MS && p.dismissed_ms != 0;
            if p.shown() && e.position == libfoddi::voice::SUMMON_LISTEN {
                self.listen(d);
            } else if p.shown() {
                self.panel_hide(d);
            } else if !just || e.position != 0 {
                let (w, h) = ((e.code >> 16) as i32, (e.code & 0xffff) as i32);
                p.origin = Rect::new(e.x, e.y, w.max(1), h.max(1));
                self.find_agent_when_idle();
                self.panel_open(d, e.position);
            }
            return true;
        }
        if e.is(EventKind::OutputsChanged) {
            self.panel_moved(d);
            return true;
        }
        false
    }

    /// The main screen or the taskbar changed: a surface of the right size
    /// in the right place, and the panel put away.
    pub fn panel_moved(&mut self, d: &mut Display) {
        let Some(p) = self.panel.as_mut() else { return };
        let Some(screen) = main_screen(d) else { return };
        let at = surface_rect(screen);
        if (p.screen, p.at) == (screen, at) {
            return;
        }
        let flags = LAYER_TOP | FLAG_POPUP | FLAG_ALPHA | FLAG_FOCUS;
        match d.create(at.w, at.h, at.x, at.y, flags, "") {
            Ok(new) => {
                (p.screen, p.at, p.hidden) = (screen, at, true);
                (p.from, p.to) = (p.goal(false), p.goal(false));
                if let Some(old) = self.win.replace(new) {
                    let _ = d.destroy(old);
                }
            }
            Err(e) => println!("claude: cannot move the panel: error {e}"),
        }
    }

    /// The pointer event `e` in the panel's coordinates.
    pub fn panel_local(&self, e: Event) -> Event {
        let Some(p) = &self.panel else { return e };
        let r = p.now();
        let mut local = e;
        (local.x, local.y) = (e.x + p.at.x - r.x, e.y + p.at.y - r.y);
        local
    }

    fn find_agent_when_idle(&mut self) {
        if self.busy == Busy::Idle {
            self.find_agent();
        }
    }
}
