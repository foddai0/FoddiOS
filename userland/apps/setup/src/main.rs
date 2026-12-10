//! First-boot setup.
//!
//! Capabilities: 0 = display server endpoint (SEND, application badge).
//!
//! M11 shows the welcome screen: language choice, the user's name and a
//! Continue button, drawn with the Maestrale widgets. M12 adds the rest of
//! the flow (try or install, disk choice, animations).

#![no_std]
#![no_main]

use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, ButtonKind, State, color, size};
use foddi_gfx::{Canvas, Rect};
use foddi_locale::{Lang, tr, tr_fmt};
use libfoddi::display::{Display, Event, EventKind, key};
use libfoddi::ipc;
use libfoddi::println;

libfoddi::entry!(main);

const DISPLAY: ipc::Handle = 0;
/// Notification bit of the caret blink timer.
const BLINK: u64 = 2;
const BLINK_MS: u64 = 530;

const PANEL_W: i32 = 560;
const PAD: i32 = 48;
/// Width of text inside the panel.
const TEXT_W: i32 = PANEL_W - 2 * PAD;
/// Line spacing of 16 px body text.
const LINE_16: i32 = 24;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Screen {
    Welcome,
    Hello,
}

/// Things the pointer can be over.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Lang(usize),
    Field,
    Continue,
    Back,
}

/// Positions of everything on the current screen.
struct Layout {
    panel: Rect,
    logo: Rect,
    title_y: i32,
    subtitle_y: i32,
    lang_label_y: i32,
    chips: [Rect; 2],
    name_label_y: i32,
    field: Rect,
    button: Rect,
    footer_y: i32,
}

struct App {
    display: Display,
    fonts: Fonts,
    width: i32,
    height: i32,
    screen: Screen,
    lang: Lang,
    name: [u8; 64],
    name_len: usize,
    focused: bool,
    caret: bool,
    hover: Option<Target>,
    pressed: Option<Target>,
}

impl App {
    fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("")
    }

    fn layout(&self) -> Layout {
        let f = &self.fonts;
        let mut y = PAD;
        let logo = Rect::new(0, y, 56, 56);
        y += 56 + 28 + f.medium28.ascent;
        let title_y = y;
        y += f.medium28.descent + 10 + f.regular16.ascent;
        let subtitle_y = y;
        let subtitle = match self.screen {
            Screen::Welcome => tr(self.lang, "setup.welcome.subtitle"),
            Screen::Hello => tr(self.lang, "setup.hello.subtitle"),
        };
        y += (f.regular16.line_count(subtitle, TEXT_W) - 1) * LINE_16;
        let (lang_label_y, chips, name_label_y, field);
        if self.screen == Screen::Welcome {
            y += f.regular16.descent + 36 + f.medium14.ascent;
            lang_label_y = y;
            y += f.medium14.descent + 12;
            let mut x = PAD;
            let mut c = [Rect::default(); 2];
            for (i, l) in Lang::ALL.iter().enumerate() {
                let w = ui::button_width(&f.medium16, l.native_name());
                c[i] = Rect::new(x, y, w, size::BUTTON_HEIGHT);
                x += w + 10;
            }
            chips = c;
            y += size::BUTTON_HEIGHT + 28 + f.medium14.ascent;
            name_label_y = y;
            y += f.medium14.descent + 12;
            field = Rect::new(PAD, y, PANEL_W - 2 * PAD, size::FIELD_HEIGHT);
            y += size::FIELD_HEIGHT;
        } else {
            (lang_label_y, chips, name_label_y, field) =
                (0, [Rect::default(); 2], 0, Rect::default());
            y += f.regular16.descent;
        }
        y += 36;
        let label = self.button_label();
        let bw = ui::button_width(&f.semibold16, label);
        let button = Rect::new(PANEL_W - PAD - bw, y, bw, size::BUTTON_HEIGHT);
        y += size::BUTTON_HEIGHT + PAD;
        // Centre the panel, then move every child into screen coordinates.
        let panel = Rect::new((self.width - PANEL_W) / 2, (self.height - y) / 2 - 16, PANEL_W, y);
        let (dx, dy) = (panel.x, panel.y);
        let shift = |r: Rect| Rect::new(r.x + dx, r.y + dy, r.w, r.h);
        Layout {
            panel,
            logo: shift(Rect::new(PAD, logo.y, logo.w, logo.h)),
            title_y: title_y + dy,
            subtitle_y: subtitle_y + dy,
            lang_label_y: lang_label_y + dy,
            chips: [shift(chips[0]), shift(chips[1])],
            name_label_y: name_label_y + dy,
            field: shift(field),
            button: shift(button),
            footer_y: self.height - 28,
        }
    }

    fn button_label(&self) -> &'static str {
        match self.screen {
            Screen::Welcome => tr(self.lang, "setup.continue"),
            Screen::Hello => tr(self.lang, "setup.back"),
        }
    }

    fn target_at(&self, x: i32, y: i32) -> Option<Target> {
        let l = self.layout();
        match self.screen {
            Screen::Welcome => {
                if let Some(i) = l.chips.iter().position(|r| r.contains(x, y)) {
                    Some(Target::Lang(i))
                } else if l.field.contains(x, y) {
                    Some(Target::Field)
                } else if l.button.contains(x, y) {
                    Some(Target::Continue)
                } else {
                    None
                }
            }
            Screen::Hello => l.button.contains(x, y).then_some(Target::Back),
        }
    }

    fn target_rect(&self, t: Target) -> Rect {
        let l = self.layout();
        match t {
            Target::Lang(i) => l.chips[i],
            Target::Field => l.field,
            Target::Continue | Target::Back => l.button,
        }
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

    /// Redraws the part of the screen inside `region` and shows it.
    fn redraw(&mut self, region: Rect) {
        let l = self.layout();
        let (w, h) = (self.width, self.height);
        let lang = self.lang;
        let mut hello = [0u8; 96];
        let hello = tr_fmt(lang, "setup.hello", self.name(), &mut hello);
        let continue_state = self.state(Target::Continue, self.name_len > 0);
        let back_state = self.state(Target::Back, true);
        let chip_hover = [self.hover == Some(Target::Lang(0)), self.hover == Some(Target::Lang(1))];
        let mut name = [0u8; 64];
        name[..self.name_len].copy_from_slice(&self.name[..self.name_len]);
        let name = core::str::from_utf8(&name[..self.name_len]).unwrap_or("");
        let (screen, focused, caret) = (self.screen, self.focused, self.caret);
        let f = &self.fonts;
        // Borrow the fonts and the pixels separately (different fields).
        let pixels = self.display.pixels();
        let mut c = Canvas::new(pixels, w, h, w as usize);
        c.set_clip(region);

        c.fill_rect(region, color::CANVAS);
        ui::panel(&mut c, l.panel);
        ui::logo(&mut c, &f.medium28, l.logo);
        let x = l.panel.x + PAD;
        match screen {
            Screen::Welcome => {
                f.medium28.draw(
                    &mut c,
                    x,
                    l.title_y,
                    tr(lang, "setup.welcome.title"),
                    color::FOREGROUND,
                );
                let subtitle = tr(lang, "setup.welcome.subtitle");
                f.regular16.draw_wrapped(
                    &mut c,
                    x,
                    l.subtitle_y,
                    TEXT_W,
                    LINE_16,
                    subtitle,
                    color::MUTED,
                );
                f.medium14.draw(
                    &mut c,
                    x,
                    l.lang_label_y,
                    tr(lang, "setup.language"),
                    color::MUTED,
                );
                for (i, option) in Lang::ALL.iter().enumerate() {
                    ui::chip(
                        &mut c,
                        &f.medium16,
                        l.chips[i],
                        option.native_name(),
                        *option == lang,
                        chip_hover[i],
                    );
                }
                f.medium14.draw(
                    &mut c,
                    x,
                    l.name_label_y,
                    tr(lang, "setup.name.label"),
                    color::FOREGROUND,
                );
                let placeholder = tr(lang, "setup.name.placeholder");
                ui::text_field(&mut c, &f.regular16, l.field, name, placeholder, focused, caret);
                ui::button(
                    &mut c,
                    &f.semibold16,
                    l.button,
                    tr(lang, "setup.continue"),
                    ButtonKind::Primary,
                    continue_state,
                );
            }
            Screen::Hello => {
                f.medium28.draw(&mut c, x, l.title_y, hello, color::FOREGROUND);
                let subtitle = tr(lang, "setup.hello.subtitle");
                f.regular16.draw_wrapped(
                    &mut c,
                    x,
                    l.subtitle_y,
                    TEXT_W,
                    LINE_16,
                    subtitle,
                    color::MUTED,
                );
                ui::button(
                    &mut c,
                    &f.semibold16,
                    l.button,
                    tr(lang, "setup.back"),
                    ButtonKind::Secondary,
                    back_state,
                );
            }
        }
        let footer = tr(lang, "footer.version");
        let fw = f.regular14.width(footer);
        f.regular14.draw(&mut c, (w - fw) / 2, l.footer_y, footer, color::MUTED);
        let r = region.intersect(&c.bounds());
        let _ = self.display.present(r.x, r.y, r.w, r.h);
    }

    fn redraw_all(&mut self) {
        self.redraw(Rect::new(0, 0, self.width, self.height));
    }

    fn redraw_target(&mut self, t: Option<Target>) {
        if let Some(t) = t {
            // A little margin covers anti-aliased edges and focus rings.
            self.redraw(self.target_rect(t).inset(-2));
        }
    }

    fn activate(&mut self, t: Target) {
        match t {
            Target::Lang(i) => {
                let lang = Lang::ALL[i];
                if lang != self.lang {
                    self.lang = lang;
                    println!("setup: language {}", lang.code());
                    self.redraw_all();
                }
            }
            Target::Field => {
                if !self.focused {
                    self.focused = true;
                    self.redraw_target(Some(Target::Field));
                }
            }
            Target::Continue => self.submit(),
            Target::Back => {
                self.screen = Screen::Welcome;
                self.hover = None;
                self.redraw_all();
            }
        }
    }

    fn submit(&mut self) {
        if self.name_len == 0 {
            return;
        }
        println!("setup: name '{}' language {}", self.name(), self.lang.code());
        self.screen = Screen::Hello;
        self.hover = None;
        self.pressed = None;
        self.redraw_all();
    }

    fn key(&mut self, k: u32) {
        if self.screen != Screen::Welcome {
            if k == key::ENTER || k == key::ESCAPE {
                self.activate(Target::Back);
            }
            return;
        }
        let old = self.name_len;
        match k {
            key::ENTER => return self.submit(),
            key::BACKSPACE => {
                if self.name_len > 0 {
                    self.name_len -= 1;
                    while self.name_len > 0 && self.name[self.name_len] & 0xc0 == 0x80 {
                        self.name_len -= 1;
                    }
                }
            }
            k => {
                let Some(ch) = char::from_u32(k).filter(|c| !c.is_control() && k < 0xe000) else {
                    return;
                };
                let mut buf = [0u8; 4];
                let enc = ch.encode_utf8(&mut buf).as_bytes();
                if self.name_len + enc.len() <= 32 {
                    self.name[self.name_len..self.name_len + enc.len()].copy_from_slice(enc);
                    self.name_len += enc.len();
                }
            }
        }
        self.focused = true;
        self.caret = true;
        self.redraw_target(Some(Target::Field));
        if (old == 0) != (self.name_len == 0) {
            // Continue becomes enabled or disabled.
            self.redraw_target(Some(Target::Continue));
        }
    }

    fn event(&mut self, e: Event) {
        if e.kind == EventKind::Key as u32 {
            return self.key(e.code);
        }
        let target = self.target_at(e.x, e.y);
        if e.kind == EventKind::MouseMove as u32 {
            if target != self.hover {
                let old = core::mem::replace(&mut self.hover, target);
                self.redraw_target(old);
                self.redraw_target(target);
            }
        } else if e.kind == EventKind::ButtonDown as u32 && e.code == 0 {
            println!("setup: click at {},{}", e.x, e.y);
            self.hover = target;
            self.pressed = target;
            self.redraw_target(target);
        } else if e.kind == EventKind::ButtonUp as u32 && e.code == 0 {
            let pressed = self.pressed.take();
            self.redraw_target(pressed);
            if let Some(t) = pressed.filter(|t| Some(*t) == target) {
                self.activate(t);
            }
        }
    }
}

fn main() -> i32 {
    let display = match Display::connect(DISPLAY) {
        Ok(d) => d,
        Err(e) => {
            println!("setup: cannot reach the display server: error {e}");
            return 1;
        }
    };
    let (width, height) = (display.width as i32, display.height as i32);
    let mut app = App {
        display,
        fonts: Fonts::load(),
        width,
        height,
        screen: Screen::Welcome,
        lang: Lang::English,
        name: [0; 64],
        name_len: 0,
        focused: true,
        caret: true,
        hover: None,
        pressed: None,
    };
    app.redraw_all();
    let n = app.display.notification;
    let _ = ipc::notify_after(n, BLINK, BLINK_MS);
    println!("setup: ready");
    loop {
        let Ok(bits) = app.display.wait() else { return 1 };
        while let Some(e) = app.display.next_event() {
            app.event(e);
        }
        if bits & BLINK != 0 {
            if app.screen == Screen::Welcome && app.focused {
                app.caret = !app.caret;
                app.redraw_target(Some(Target::Field));
            }
            let _ = ipc::notify_after(n, BLINK, BLINK_MS);
        }
    }
}
