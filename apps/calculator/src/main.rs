//! Calculator: a standard and a scientific keypad over `foddi-calc`.
//!
//! The window shows the expression being built above the number on the
//! display, the memory keys (MC, MR, M+, M−, MS) and the keypad. The
//! scientific keypad adds brackets, powers and roots, logarithms, the
//! circular and hyperbolic functions (the 2nd key gives the inverses), the
//! angle unit (DEG, RAD, GRAD), factorials and exponents. The history
//! button shows the last calculations; a click on one brings its result
//! back. Everything can be typed: digits, `.` or `,`, `+ - * / ^ ( ) %`,
//! Enter or `=`, Backspace, Escape (clear), Delete (clear entry); Ctrl+C
//! copies the result and Ctrl+V pastes a number.
//!
//! Capabilities: 0 = display server endpoint (SEND, client badge).
//! Start arguments: as for the welcome app (language in argument 0).

#![no_std]
#![no_main]

use core::fmt::Write;

use foddi_calc::{Angle, Bin, Calc, Error, Fun, Key, Style, Text, format_number};
use foddi_gfx::font::Font;
use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, color, size};
use foddi_gfx::{Canvas, Color, Rect, icon, icons};
use foddi_locale::{Lang, tr};
use libfoddi::display::{Display, EventKind, FLAG_DECORATED, LAYER_NORMAL, PLACE_AUTO, key};
use libfoddi::println;

libfoddi::entry!(main);

const W: i32 = 400;
const H: i32 = 600;
const PAD: i32 = 14;
const TOP_H: i32 = 32;
const EXPR_Y: i32 = PAD + TOP_H + 10;
const DISPLAY_Y: i32 = EXPR_Y + 22;
const DISPLAY_H: i32 = 56;
const MEM_Y: i32 = DISPLAY_Y + DISPLAY_H + 6;
const MEM_H: i32 = 30;
const GRID_Y: i32 = MEM_Y + MEM_H + 8;
const GAP: i32 = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Standard,
    Scientific,
}

/// What a key shows: plain text, or text with a superscript before or
/// after it (`10ˣ`, `ʸ√x`, `sin⁻¹`).
#[derive(Clone, Copy)]
enum Label {
    Text(&'static str),
    Sup { before: &'static str, base: &'static str, after: &'static str },
}

const fn t(s: &'static str) -> Label {
    Label::Text(s)
}

const fn sup(base: &'static str, after: &'static str) -> Label {
    Label::Sup { before: "", base, after }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Digit,
    Op,
    Fun,
    Equals,
}

/// One key of a keypad.
#[derive(Clone, Copy)]
enum Act {
    Calc(Key),
    /// The 2nd key (inverse functions).
    Second,
    /// The hyp key (hyperbolic functions).
    Hyp,
    /// C, or CE while a number is being typed.
    ClearKey,
}

#[derive(Clone, Copy)]
struct Button {
    label: Label,
    act: Act,
    kind: Kind,
    /// With 2nd on.
    second: Option<(Label, Act)>,
}

const fn b(label: Label, key: Key, kind: Kind) -> Button {
    Button { label, act: Act::Calc(key), kind, second: None }
}

const fn b2(label: Label, key: Key, alt: Label, alt_key: Key) -> Button {
    Button { label, act: Act::Calc(key), kind: Kind::Fun, second: Some((alt, Act::Calc(alt_key))) }
}

const fn digit(d: u8, label: &'static str) -> Button {
    b(t(label), Key::Digit(d), Kind::Digit)
}

const STANDARD_COLS: usize = 4;
const STANDARD: [Button; 24] = [
    b(t("%"), Key::Percent, Kind::Fun),
    b(t("CE"), Key::ClearEntry, Kind::Fun),
    b(t("C"), Key::Clear, Kind::Fun),
    b(t("⌫"), Key::Back, Kind::Fun),
    b(t("1/x"), Key::Fun(Fun::Recip), Kind::Fun),
    b(t("x²"), Key::Fun(Fun::Square), Kind::Fun),
    b(t("√x"), Key::Fun(Fun::Sqrt), Kind::Fun),
    b(t("÷"), Key::Bin(Bin::Div), Kind::Op),
    digit(7, "7"),
    digit(8, "8"),
    digit(9, "9"),
    b(t("×"), Key::Bin(Bin::Mul), Kind::Op),
    digit(4, "4"),
    digit(5, "5"),
    digit(6, "6"),
    b(t("−"), Key::Bin(Bin::Sub), Kind::Op),
    digit(1, "1"),
    digit(2, "2"),
    digit(3, "3"),
    b(t("+"), Key::Bin(Bin::Add), Kind::Op),
    b(t("±"), Key::Negate, Kind::Digit),
    digit(0, "0"),
    b(t("."), Key::Point, Kind::Digit),
    b(t("="), Key::Equals, Kind::Equals),
];

const SCIENTIFIC_COLS: usize = 5;
const SCIENTIFIC: [Button; 40] = [
    Button { label: t("2nd"), act: Act::Second, kind: Kind::Fun, second: None },
    b(t("π"), Key::Pi, Kind::Fun),
    b(t("e"), Key::E, Kind::Fun),
    Button { label: t("C"), act: Act::ClearKey, kind: Kind::Fun, second: None },
    b(t("⌫"), Key::Back, Kind::Fun),
    b2(t("sin"), Key::Fun(Fun::Sin), sup("sin", "−1"), Key::Fun(Fun::Asin)),
    b2(t("cos"), Key::Fun(Fun::Cos), sup("cos", "−1"), Key::Fun(Fun::Acos)),
    b2(t("tan"), Key::Fun(Fun::Tan), sup("tan", "−1"), Key::Fun(Fun::Atan)),
    Button { label: t("hyp"), act: Act::Hyp, kind: Kind::Fun, second: None },
    b(t("exp"), Key::Exponent, Kind::Fun),
    b2(t("x²"), Key::Fun(Fun::Square), t("x³"), Key::Fun(Fun::Cube)),
    b(t("1/x"), Key::Fun(Fun::Recip), Kind::Fun),
    b(t("|x|"), Key::Fun(Fun::Abs), Kind::Fun),
    b(t("n!"), Key::Fun(Fun::Fact), Kind::Fun),
    b(t("mod"), Key::Bin(Bin::Mod), Kind::Fun),
    b2(
        t("√x"),
        Key::Fun(Fun::Sqrt),
        Label::Sup { before: "3", base: "√x", after: "" },
        Key::Fun(Fun::Cbrt),
    ),
    b(t("("), Key::Open, Kind::Fun),
    b(t(")"), Key::Close, Kind::Fun),
    b(t("%"), Key::Percent, Kind::Fun),
    b(t("÷"), Key::Bin(Bin::Div), Kind::Op),
    b2(
        sup("x", "y"),
        Key::Bin(Bin::Pow),
        Label::Sup { before: "y", base: "√x", after: "" },
        Key::Bin(Bin::Root),
    ),
    digit(7, "7"),
    digit(8, "8"),
    digit(9, "9"),
    b(t("×"), Key::Bin(Bin::Mul), Kind::Op),
    b2(sup("10", "x"), Key::Fun(Fun::Pow10), sup("2", "x"), Key::Fun(Fun::Pow2)),
    digit(4, "4"),
    digit(5, "5"),
    digit(6, "6"),
    b(t("−"), Key::Bin(Bin::Sub), Kind::Op),
    b(t("log"), Key::Fun(Fun::Log), Kind::Fun),
    digit(1, "1"),
    digit(2, "2"),
    digit(3, "3"),
    b(t("+"), Key::Bin(Bin::Add), Kind::Op),
    b2(t("ln"), Key::Fun(Fun::Ln), sup("e", "x"), Key::Fun(Fun::Exp)),
    b(t("±"), Key::Negate, Kind::Digit),
    digit(0, "0"),
    b(t("."), Key::Point, Kind::Digit),
    b(t("="), Key::Equals, Kind::Equals),
];

/// The memory row.
const MEMORY: [(&str, Key); 5] = [
    ("MC", Key::MemoryClear),
    ("MR", Key::MemoryRecall),
    ("M+", Key::MemoryAdd),
    ("M−", Key::MemorySub),
    ("MS", Key::MemoryStore),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Mode(usize),
    Angle,
    History,
    Memory(usize),
    Key(usize),
    /// A row of the history.
    Entry(usize),
    ClearHistory,
}

struct App {
    lang: Lang,
    calc: &'static mut Calc,
    mode: Mode,
    second: bool,
    hyp: bool,
    history: bool,
    hover: Option<Target>,
    pressed: Option<Target>,
}

impl App {
    fn keys(&self) -> (&'static [Button], usize) {
        match self.mode {
            Mode::Standard => (&STANDARD, STANDARD_COLS),
            Mode::Scientific => (&SCIENTIFIC, SCIENTIFIC_COLS),
        }
    }

    /// The label and action of a key, with 2nd and hyp applied.
    fn resolve(&self, btn: &Button) -> (Label, Act) {
        let (mut label, mut act) = match (self.second, btn.second) {
            (true, Some(alt)) => alt,
            _ => (btn.label, btn.act),
        };
        if self.hyp {
            let hyp = |f: Fun| match f {
                Fun::Sin | Fun::Asin => Some((t("sinh"), Fun::Sinh)),
                Fun::Cos | Fun::Acos => Some((t("cosh"), Fun::Cosh)),
                Fun::Tan | Fun::Atan => Some((t("tanh"), Fun::Tanh)),
                _ => None,
            };
            if let Act::Calc(Key::Fun(f)) = act
                && let Some((l, h)) = hyp(f)
            {
                (label, act) = (l, Act::Calc(Key::Fun(h)));
            }
        }
        if let Act::Calc(Key::Point) = act {
            label = t(if self.calc.style.decimal == ',' { "," } else { "." });
        }
        if let Act::ClearKey = act {
            label = t(if self.calc.typing() { "CE" } else { "C" });
        }
        (label, act)
    }

    fn act(&mut self, act: Act) {
        match act {
            Act::Second => self.second = !self.second,
            Act::Hyp => self.hyp = !self.hyp,
            Act::ClearKey => {
                let k = if self.calc.typing() { Key::ClearEntry } else { Key::Clear };
                self.press(k);
            }
            Act::Calc(k) => {
                self.press(k);
                // 2nd applies to one function, as on a pocket calculator.
                if matches!(k, Key::Fun(_) | Key::Bin(Bin::Root | Bin::Pow)) {
                    self.second = false;
                }
            }
        }
    }

    fn press(&mut self, k: Key) {
        self.calc.press(k);
        if k == Key::Equals {
            match self.calc.error() {
                Some(e) => println!("calculator: error {e:?}"),
                None => println!("calculator: result {}", self.calc.display().as_str()),
            }
        }
    }

    fn cycle_angle(&mut self) {
        self.calc.angle = match self.calc.angle {
            Angle::Deg => Angle::Rad,
            Angle::Rad => Angle::Grad,
            Angle::Grad => Angle::Deg,
        };
        println!("calculator: angle {:?}", self.calc.angle);
    }

    fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        self.second = false;
        self.hyp = false;
        println!("calculator: mode {mode:?}");
    }
}

// ---- layout -----------------------------------------------------------------

fn mode_rect() -> Rect {
    Rect::new(PAD, PAD, 232, TOP_H)
}

fn history_rect() -> Rect {
    Rect::new(W - PAD - TOP_H, PAD, TOP_H, TOP_H)
}

fn angle_rect() -> Rect {
    Rect::new(W - PAD - TOP_H - 8 - 64, PAD, 64, TOP_H)
}

fn memory_rects() -> [Rect; 5] {
    let w = (W - 2 * PAD) / 5;
    core::array::from_fn(|i| Rect::new(PAD + i as i32 * w, MEM_Y, w, MEM_H))
}

fn key_rect(i: usize, count: usize, cols: usize) -> Rect {
    let rows = count.div_ceil(cols) as i32;
    let cw = (W - 2 * PAD + GAP) / cols as i32;
    let ch = (H - PAD - GRID_Y + GAP) / rows;
    let (col, row) = ((i % cols) as i32, (i / cols) as i32);
    Rect::new(PAD + col * cw, GRID_Y + row * ch, cw - GAP, ch - GAP)
}

/// The history list: the area of the keypad.
fn history_area() -> Rect {
    Rect::new(PAD, MEM_Y, W - 2 * PAD, H - PAD - MEM_Y)
}

const ENTRY_H: i32 = 56;

fn entry_rect(i: usize) -> Rect {
    let a = history_area();
    Rect::new(a.x, a.y + 8 + i as i32 * ENTRY_H, a.w, ENTRY_H)
}

fn clear_history_rect(f: &Fonts, lang: Lang) -> Rect {
    let a = history_area();
    let w = ui::button_width(&f.medium14, tr(lang, "calc.history.clear"));
    Rect::new(a.right() - w - 8, a.bottom() - size::CONTROL_HEIGHT - 8, w, size::CONTROL_HEIGHT)
}

fn visible_entries() -> usize {
    ((history_area().h - 8 - size::CONTROL_HEIGHT - 16) / ENTRY_H) as usize
}

fn target_at(f: &Fonts, app: &App, x: i32, y: i32) -> Option<Target> {
    let seg = ui::segments::<2>(mode_rect());
    if let Some(i) = seg.iter().position(|r| r.contains(x, y)) {
        return Some(Target::Mode(i));
    }
    if history_rect().contains(x, y) {
        return Some(Target::History);
    }
    if app.mode == Mode::Scientific && angle_rect().contains(x, y) {
        return Some(Target::Angle);
    }
    if app.history {
        if app.calc.history().next().is_some() && clear_history_rect(f, app.lang).contains(x, y) {
            return Some(Target::ClearHistory);
        }
        let n = app.calc.history().count().min(visible_entries());
        return (0..n).find(|&i| entry_rect(i).contains(x, y)).map(Target::Entry);
    }
    if let Some(i) = memory_rects().iter().position(|r| r.contains(x, y)) {
        return Some(Target::Memory(i));
    }
    let (keys, cols) = app.keys();
    (0..keys.len()).find(|&i| key_rect(i, keys.len(), cols).contains(x, y)).map(Target::Key)
}

// ---- drawing ----------------------------------------------------------------

fn label_width(f: &Font, small: &Font, l: Label) -> i32 {
    match l {
        Label::Text(s) => f.width(s),
        Label::Sup { before, base, after } => {
            small.width(before) + f.width(base) + small.width(after)
        }
    }
}

fn draw_label(c: &mut Canvas, f: &Font, small: &Font, r: Rect, l: Label, col: Color) {
    let w = label_width(f, small, l);
    let x = r.x + (r.w - w) / 2;
    match l {
        Label::Text(s) => {
            f.draw_centered_v(c, x, r.y, r.h, s, col);
        }
        Label::Sup { before, base, after } => {
            let lift = f.size / 2;
            let mut x = x;
            x = small.draw_centered_v(c, x, r.y - lift, r.h, before, col).max(x);
            x = f.draw_centered_v(c, x, r.y, r.h, base, col).max(x);
            small.draw_centered_v(c, x, r.y - lift, r.h, after, col);
        }
    }
}

fn error_text(lang: Lang, e: Error) -> &'static str {
    tr(
        lang,
        match e {
            Error::DivideByZero => "calc.error.divide",
            Error::Undefined => "calc.error.undefined",
            Error::Invalid => "calc.error.invalid",
            Error::Overflow => "calc.error.overflow",
        },
    )
}

/// Draws `text` right-aligned in `r`, cut on the left when too wide.
fn right_text(c: &mut Canvas, f: &Font, r: Rect, text: &str, col: Color) {
    let w = f.width(text);
    let old = c.set_clip(r.intersect(&c.clip()));
    f.draw_centered_v(c, r.right() - w, r.y, r.h, text, col);
    c.set_clip(old);
}

fn draw(c: &mut Canvas, f: &Fonts, app: &App) {
    let lang = app.lang;
    c.fill_rect(Rect::new(0, 0, W, H), color::canvas());
    let hover = app.hover;
    let pressed = |t: Target| app.pressed == Some(t) && app.hover == Some(t);

    // Top: mode, angle unit, history.
    let modes = [tr(lang, "calc.mode.standard"), tr(lang, "calc.mode.scientific")];
    let selected = if app.mode == Mode::Standard { 0 } else { 1 };
    let hover_mode = match hover {
        Some(Target::Mode(i)) => Some(i),
        _ => None,
    };
    ui::segmented(c, &f.medium14, mode_rect(), modes, selected, hover_mode);
    let flat = |c: &mut Canvas, r: Rect, t: Target, on: bool| {
        let fill = if pressed(t) {
            color::control_pressed()
        } else if on {
            color::nav_active()
        } else if hover == Some(t) {
            color::nav_hover()
        } else {
            return;
        };
        c.fill_round_rect(r, size::CONTROL_RADIUS, fill);
    };
    flat(c, history_rect(), Target::History, app.history);
    let hr = history_rect();
    let hcol = if app.history { color::nav_active_text() } else { color::muted() };
    icon::draw(c, icons::CLOCK, hr.x + 7, hr.y + 7, 18, hcol);
    if app.mode == Mode::Scientific {
        let r = angle_rect();
        flat(c, r, Target::Angle, false);
        let unit = match app.calc.angle {
            Angle::Deg => "DEG",
            Angle::Rad => "RAD",
            Angle::Grad => "GRAD",
        };
        let x = r.x + (r.w - f.medium14.width(unit)) / 2;
        f.medium14.draw_centered_v(c, x, r.y, r.h, unit, color::foreground());
    }

    // Expression and display.
    let expr = app.calc.expression();
    right_text(
        c,
        &f.regular16,
        Rect::new(PAD, EXPR_Y, W - 2 * PAD, 20),
        expr.as_str(),
        color::muted(),
    );
    let display_r = Rect::new(PAD, DISPLAY_Y, W - 2 * PAD, DISPLAY_H);
    match app.calc.error() {
        Some(e) => {
            right_text(c, &f.medium28, display_r, error_text(lang, e), color::foreground());
        }
        None => {
            let text = app.calc.display();
            let s = text.as_str();
            let font = [&f.medium44, &f.medium28, &f.medium20]
                .into_iter()
                .find(|font| font.width(s) <= display_r.w)
                .unwrap_or(&f.medium20);
            right_text(c, font, display_r, s, color::foreground());
        }
    }
    if app.calc.memory().is_some() {
        f.medium14.draw_centered_v(c, PAD, EXPR_Y, 20, "M", color::muted());
    }
    if app.calc.depth() > 0 {
        let mut open = Text::<16>::new();
        let _ = write!(open, "( {}", app.calc.depth());
        let x = if app.calc.memory().is_some() { PAD + 22 } else { PAD };
        f.medium14.draw_centered_v(c, x, EXPR_Y, 20, open.as_str(), color::muted());
    }

    if app.history {
        draw_history(c, f, app);
        return;
    }

    // Memory row: MC and MR need something in memory.
    for (i, (r, (label, _))) in memory_rects().into_iter().zip(MEMORY).enumerate() {
        let off = i < 2 && app.calc.memory().is_none();
        if !off {
            flat(c, r.inset(2), Target::Memory(i), false);
        }
        let col = if off { color::tile_disabled() } else { color::foreground() };
        let x = r.x + (r.w - f.medium14.width(label)) / 2;
        f.medium14.draw_centered_v(c, x, r.y, r.h, label, col);
    }

    // Keypad.
    let (keys, cols) = app.keys();
    for (i, btn) in keys.iter().enumerate() {
        let r = key_rect(i, keys.len(), cols);
        let t = Target::Key(i);
        let (label, act) = app.resolve(btn);
        let toggled = match act {
            Act::Second => app.second,
            Act::Hyp => app.hyp,
            _ => false,
        };
        let (fill, text) = match btn.kind {
            Kind::Equals => {
                let fill = if pressed(t) {
                    color::primary_pressed()
                } else if hover == Some(t) {
                    color::primary_hover()
                } else {
                    color::primary()
                };
                (fill, color::on_primary())
            }
            _ if toggled => (color::nav_active(), color::nav_active_text()),
            kind => {
                let base = if kind == Kind::Digit { color::surface() } else { color::nav_fill() };
                let fill = if pressed(t) {
                    color::control_pressed()
                } else if hover == Some(t) {
                    color::control_hover()
                } else {
                    base
                };
                (fill, color::foreground())
            }
        };
        c.fill_round_rect(r, size::CONTROL_RADIUS, fill);
        let font = if btn.kind == Kind::Digit { &f.medium20 } else { &f.medium16 };
        let font = if matches!(label, Label::Text("⌫")) { &f.medium16 } else { font };
        if let Label::Text("⌫") = label {
            // The backspace key: an icon (the font has no such sign).
            icon::draw(c, icons::DELETE, r.x + (r.w - 20) / 2, r.y + (r.h - 20) / 2, 20, text);
        } else {
            draw_label(c, font, &f.regular14, r, label, text);
        }
    }
}

fn draw_history(c: &mut Canvas, f: &Fonts, app: &App) {
    let lang = app.lang;
    let a = history_area();
    ui::panel(c, a);
    if app.calc.history().next().is_none() {
        let s = tr(lang, "calc.history.empty");
        let x = a.x + (a.w - f.regular14.width(s)) / 2;
        f.regular14.draw_centered_v(c, x, a.y, 60, s, color::muted());
        return;
    }
    for (i, e) in app.calc.history().take(visible_entries()).enumerate() {
        let r = entry_rect(i).inset(4);
        if app.hover == Some(Target::Entry(i)) {
            c.fill_round_rect(r, size::CONTROL_RADIUS, color::nav_hover());
        }
        let inner = Rect::new(r.x + 10, r.y, r.w - 20, r.h);
        right_text(
            c,
            &f.regular14,
            Rect::new(inner.x, r.y + 4, inner.w, 18),
            e.expression.as_str(),
            color::muted(),
        );
        let mut v = Text::<64>::new();
        format_number(&mut v, e.result, app.calc.style);
        right_text(
            c,
            &f.medium20,
            Rect::new(inner.x, r.y + 22, inner.w, 24),
            v.as_str(),
            color::foreground(),
        );
    }
    let r = clear_history_rect(f, lang);
    let state =
        if app.pressed == Some(Target::ClearHistory) && app.hover == Some(Target::ClearHistory) {
            ui::State::Pressed
        } else if app.hover == Some(Target::ClearHistory) {
            ui::State::Hover
        } else {
            ui::State::Normal
        };
    ui::button(c, &f.medium14, r, tr(lang, "calc.history.clear"), ui::ButtonKind::Secondary, state);
}

/// A key typed on the keyboard.
fn typed(app: &mut App, d: &Display, code: u32) {
    let ctrl = code & key::CTRL != 0;
    let plain = code & !(key::CTRL | key::SHIFT);
    if ctrl {
        match char::from_u32(plain) {
            Some('c') => {
                let text = app.calc.display();
                let _ = d.set_clipboard(text.as_str().as_bytes());
                println!("calculator: copied {}", text.as_str());
            }
            Some('v') => {
                let mut buf = [0u8; 64];
                if let Ok((len, _)) = d.clipboard(&mut buf)
                    && let Some(v) = parse_number(&buf[..len.min(buf.len())], app.calc.style)
                {
                    app.press(Key::Value(v));
                }
            }
            _ => {}
        }
        return;
    }
    let k = match key::plain(code) {
        key::ENTER => Key::Equals,
        key::BACKSPACE => Key::Back,
        key::ESCAPE => Key::Clear,
        key::DELETE => Key::ClearEntry,
        c => match char::from_u32(c) {
            Some(ch @ '0'..='9') => Key::Digit(ch as u8 - b'0'),
            Some('.' | ',') => Key::Point,
            Some('+') => Key::Bin(Bin::Add),
            Some('-') => Key::Bin(Bin::Sub),
            Some('*' | 'x') => Key::Bin(Bin::Mul),
            Some('/') => Key::Bin(Bin::Div),
            Some('^') => Key::Bin(Bin::Pow),
            Some('(') => Key::Open,
            Some(')') => Key::Close,
            Some('%') => Key::Percent,
            Some('=') => Key::Equals,
            Some('!') => Key::Fun(Fun::Fact),
            Some('@') => Key::Fun(Fun::Sqrt),
            Some('q') => Key::Fun(Fun::Square),
            Some('r') => Key::Fun(Fun::Recip),
            Some('p') => Key::Pi,
            Some('e') => Key::Exponent,
            Some('s') => Key::Fun(Fun::Sin),
            Some('o') => Key::Fun(Fun::Cos),
            Some('t') => Key::Fun(Fun::Tan),
            Some('l') => Key::Fun(Fun::Log),
            Some('n') => Key::Fun(Fun::Ln),
            Some('m') => Key::Bin(Bin::Mod),
            _ => return,
        },
    };
    app.press(k);
}

/// A number from the clipboard, in either style ("1,234.5" or "1.234,5").
fn parse_number(bytes: &[u8], style: Style) -> Option<f64> {
    let s = core::str::from_utf8(bytes).ok()?.trim();
    let mut calc = Calc::new(style);
    let mut any = false;
    let mut chars = s.chars().peekable();
    if let Some('-') = chars.peek() {
        chars.next();
    }
    for ch in chars {
        match ch {
            '0'..='9' => {
                calc.press(Key::Digit(ch as u8 - b'0'));
                any = true;
            }
            c if c == style.decimal => calc.press(Key::Point),
            c if Some(c) == style.group => {}
            'e' | 'E' => calc.press(Key::Exponent),
            '-' => calc.press(Key::Negate),
            '+' => {}
            _ => return None,
        }
    }
    let v = calc.value();
    any.then_some(if s.starts_with('-') { -v } else { v })
}

/// The engine is about 20 KB: it lives here rather than on the 128 KB
/// stack, which drawing also needs.
static mut CALC: Calc = Calc::new(Style::ENGLISH);

fn main() -> i32 {
    let lang = Lang::from_index(libfoddi::start_args()[0] & 0xff);
    let Ok(mut d) = Display::connect(0) else { return 1 };
    foddi_gfx::theme::apply(d.appearance);
    let f = Fonts::load();
    let Ok(mut win) = d.create(
        W,
        H,
        PLACE_AUTO,
        PLACE_AUTO,
        LAYER_NORMAL | FLAG_DECORATED,
        tr(lang, "app.calculator"),
    ) else {
        return 1;
    };
    let style = if lang == Lang::Italian { Style::ITALIAN } else { Style::ENGLISH };
    // SAFETY: one thread, and this is the only reference ever made to CALC.
    let calc = unsafe { &mut *core::ptr::addr_of_mut!(CALC) };
    calc.style = style;
    let mut app = App {
        lang,
        calc,
        mode: Mode::Standard,
        second: false,
        hyp: false,
        history: false,
        hover: None,
        pressed: None,
    };
    let redraw = |win: &mut libfoddi::display::Surface, d: &Display, app: &App| {
        let mut c = Canvas::new(win.pixels(), W, H, W as usize);
        draw(&mut c, &f, app);
        let _ = d.present_all(win);
    };
    redraw(&mut win, &d, &app);
    let _ = d.show(&win, true);
    println!("calculator: ready");

    loop {
        if d.wait().is_err() {
            return 1;
        }
        let mut dirty = false;
        while let Some(e) = d.next_event() {
            if e.is(EventKind::Close) {
                println!("calculator: closed");
                return 0;
            }
            if e.is(EventKind::AppearanceChanged) {
                foddi_gfx::theme::apply(e.code);
                dirty = true;
            } else if e.is(EventKind::MouseMove) || e.is(EventKind::Leave) {
                let t = if e.is(EventKind::Leave) { None } else { target_at(&f, &app, e.x, e.y) };
                dirty |= t != app.hover;
                app.hover = t;
            } else if e.is(EventKind::ButtonDown) && e.code == 0 {
                app.hover = target_at(&f, &app, e.x, e.y);
                app.pressed = app.hover;
                dirty = true;
            } else if e.is(EventKind::ButtonUp) && e.code == 0 {
                let t = target_at(&f, &app, e.x, e.y);
                if let Some(t) = app.pressed.take().filter(|p| Some(*p) == t) {
                    click(&mut app, t);
                }
                app.hover = target_at(&f, &app, e.x, e.y);
                dirty = true;
            } else if e.is(EventKind::Key) {
                typed(&mut app, &d, e.code);
                dirty = true;
            }
        }
        if dirty {
            redraw(&mut win, &d, &app);
        }
    }
}

fn click(app: &mut App, t: Target) {
    match t {
        Target::Mode(0) => app.set_mode(Mode::Standard),
        Target::Mode(_) => app.set_mode(Mode::Scientific),
        Target::Angle => app.cycle_angle(),
        Target::History => {
            app.history = !app.history;
            println!("calculator: history {}", if app.history { "shown" } else { "hidden" });
        }
        Target::Memory(i) => app.press(MEMORY[i].1),
        Target::Key(i) => {
            let (keys, _) = app.keys();
            let (_, act) = app.resolve(&keys[i]);
            app.act(act);
        }
        Target::Entry(i) => {
            let v = app.calc.history().nth(i).map(|e| e.result);
            if let Some(v) = v {
                app.press(Key::Value(v));
                app.history = false;
            }
        }
        Target::ClearHistory => app.calc.clear_history(),
    }
}
