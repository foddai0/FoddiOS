//! The calculator's engine: it turns key presses into an expression,
//! evaluates it with the usual precedence and keeps the memory and the
//! history. The app only draws what [`Calc`] reports and feeds it keys.
//!
//! The model follows desktop calculators: numbers are typed into an
//! *entry*; a binary operator moves the entry into the expression; a
//! function (sin, square root, 1/x...) applies at once to the number just
//! typed or the bracket just closed and shows as `sin(30)` in the
//! expression line; `=` evaluates the whole expression, closing open
//! brackets. Precedence, from loosest: `+ -`, `× ÷ mod`, then `^` and
//! `yroot` (right-associative). `%` after `a +` or `a -` is `a × b / 100`,
//! elsewhere `b / 100`. Pressing `=` again repeats the last operation.
//!
//! No heap: everything lives in fixed arrays, and labels that do not fit
//! are cut.

#![no_std]

use core::fmt::Write;
use foddi_math as m;

/// Items in one expression.
const MAX_ITEMS: usize = 64;
/// Bytes of a label (the text of a number or of a function applied to a
/// group), and of the expression line.
const LABEL: usize = 120;
const LINE: usize = 512;
/// Digits typed into one entry.
const MAX_DIGITS: usize = 16;
/// Calculations kept in the history.
pub const HISTORY: usize = 20;
/// Deepest bracket nesting.
const MAX_DEPTH: usize = 25;

/// Fixed-size text that drops what does not fit.
#[derive(Clone, Copy)]
pub struct Text<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> Text<N> {
    pub const fn new() -> Self {
        Text { buf: [0; N], len: 0 }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    pub fn push_str(&mut self, s: &str) {
        let _ = self.write_str(s);
    }

    fn from(s: &str) -> Self {
        let mut t = Self::new();
        t.push_str(s);
        t
    }
}

impl<const N: usize> Default for Text<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Write for Text<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for c in s.chars() {
            let n = c.len_utf8();
            if self.len + n > N {
                break;
            }
            c.encode_utf8(&mut self.buf[self.len..]);
            self.len += n;
        }
        Ok(())
    }
}

pub type Label = Text<LABEL>;
pub type Line = Text<LINE>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bin {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    /// `x ^ y`.
    Pow,
    /// `x yroot y`: the y-th root of x.
    Root,
}

impl Bin {
    fn precedence(self) -> u8 {
        match self {
            Bin::Add | Bin::Sub => 1,
            Bin::Mul | Bin::Div | Bin::Mod => 2,
            Bin::Pow | Bin::Root => 3,
        }
    }

    fn right_assoc(self) -> bool {
        matches!(self, Bin::Pow | Bin::Root)
    }

    pub fn symbol(self) -> &'static str {
        match self {
            Bin::Add => "+",
            Bin::Sub => "−",
            Bin::Mul => "×",
            Bin::Div => "÷",
            Bin::Mod => "mod",
            Bin::Pow => "^",
            Bin::Root => "yroot",
        }
    }

    fn apply(self, a: f64, b: f64) -> Result<f64, Error> {
        let r = match self {
            Bin::Add => a + b,
            Bin::Sub => a - b,
            Bin::Mul => a * b,
            Bin::Div if b == 0.0 => {
                return Err(if a == 0.0 { Error::Undefined } else { Error::DivideByZero });
            }
            Bin::Div => a / b,
            Bin::Mod if b == 0.0 => return Err(Error::DivideByZero),
            Bin::Mod => m::fmod(a, b),
            Bin::Pow => m::pow(a, b),
            Bin::Root => root(a, b)?,
        };
        finite(r)
    }
}

/// The y-th root of x; odd whole roots of negative numbers are allowed.
fn root(x: f64, y: f64) -> Result<f64, Error> {
    if y == 0.0 {
        return Err(Error::Invalid);
    }
    if x < 0.0 {
        let whole = m::trunc(y) == y;
        if whole && m::fmod(y, 2.0) != 0.0 {
            return Ok(-m::pow(-x, 1.0 / y));
        }
        return Err(Error::Invalid);
    }
    if y == 2.0 {
        return Ok(m::sqrt(x));
    }
    if y == 3.0 {
        return Ok(m::cbrt(x));
    }
    Ok(m::pow(x, 1.0 / y))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fun {
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Sinh,
    Cosh,
    Tanh,
    Ln,
    Log,
    /// e^x.
    Exp,
    /// 10^x.
    Pow10,
    /// 2^x.
    Pow2,
    Square,
    Cube,
    Sqrt,
    Cbrt,
    Recip,
    Abs,
    Fact,
    Negate,
}

impl Fun {
    /// How the function shows around its argument: (before, after).
    fn wrap(self) -> (&'static str, &'static str) {
        match self {
            Fun::Sin => ("sin(", ")"),
            Fun::Cos => ("cos(", ")"),
            Fun::Tan => ("tan(", ")"),
            Fun::Asin => ("asin(", ")"),
            Fun::Acos => ("acos(", ")"),
            Fun::Atan => ("atan(", ")"),
            Fun::Sinh => ("sinh(", ")"),
            Fun::Cosh => ("cosh(", ")"),
            Fun::Tanh => ("tanh(", ")"),
            Fun::Ln => ("ln(", ")"),
            Fun::Log => ("log(", ")"),
            Fun::Exp => ("e^(", ")"),
            Fun::Pow10 => ("10^(", ")"),
            Fun::Pow2 => ("2^(", ")"),
            Fun::Square => ("sqr(", ")"),
            Fun::Cube => ("cube(", ")"),
            Fun::Sqrt => ("√(", ")"),
            Fun::Cbrt => ("cbrt(", ")"),
            Fun::Recip => ("1/(", ")"),
            Fun::Abs => ("|", "|"),
            Fun::Fact => ("fact(", ")"),
            Fun::Negate => ("negate(", ")"),
        }
    }

    fn apply(self, x: f64, angle: Angle) -> Result<f64, Error> {
        let rad = |x: f64| match angle {
            Angle::Deg => m::to_radians(x),
            Angle::Rad => x,
            Angle::Grad => x * (m::PI / 200.0),
        };
        let from_rad = |r: f64| match angle {
            Angle::Deg => m::to_degrees(r),
            Angle::Rad => r,
            Angle::Grad => r * (200.0 / m::PI),
        };
        // Whole quarter turns in degrees or grads are exact (sin 180° is 0,
        // not 1.2e-16), as on a pocket calculator.
        let quarter = match angle {
            Angle::Deg => Some(90.0),
            Angle::Grad => Some(100.0),
            Angle::Rad => None,
        };
        let quadrant = quarter.and_then(|q| {
            let k = x / q;
            (m::trunc(k) == k && m::abs(k) < 1e15).then(|| {
                let r = m::fmod(k, 4.0);
                (if r < 0.0 { r + 4.0 } else { r }) as u8
            })
        });
        let r = match self {
            Fun::Sin => match quadrant {
                Some(0 | 2) => 0.0,
                Some(1) => 1.0,
                Some(_) => -1.0,
                None => m::sin(rad(x)),
            },
            Fun::Cos => match quadrant {
                Some(1 | 3) => 0.0,
                Some(0) => 1.0,
                Some(_) => -1.0,
                None => m::cos(rad(x)),
            },
            Fun::Tan => match quadrant {
                Some(1 | 3) => return Err(Error::Invalid),
                Some(_) => 0.0,
                None => m::tan(rad(x)),
            },
            Fun::Asin | Fun::Acos if !(-1.0..=1.0).contains(&x) => return Err(Error::Invalid),
            Fun::Asin => from_rad(m::asin(x)),
            Fun::Acos => from_rad(m::acos(x)),
            Fun::Atan => from_rad(m::atan(x)),
            Fun::Sinh => m::sinh(x),
            Fun::Cosh => m::cosh(x),
            Fun::Tanh => m::tanh(x),
            Fun::Ln | Fun::Log if x <= 0.0 => return Err(Error::Invalid),
            Fun::Ln => m::ln(x),
            Fun::Log => m::log10(x),
            Fun::Exp => m::exp(x),
            Fun::Pow10 => m::pow(10.0, x),
            Fun::Pow2 => m::pow(2.0, x),
            Fun::Square => x * x,
            Fun::Cube => x * x * x,
            Fun::Sqrt if x < 0.0 => return Err(Error::Invalid),
            Fun::Sqrt => m::sqrt(x),
            Fun::Cbrt => m::cbrt(x),
            Fun::Recip if x == 0.0 => return Err(Error::DivideByZero),
            Fun::Recip => 1.0 / x,
            Fun::Abs => m::abs(x),
            Fun::Fact => m::factorial(x).ok_or(Error::Invalid)?,
            Fun::Negate => -x,
        };
        finite(r)
    }
}

fn finite(r: f64) -> Result<f64, Error> {
    if m::is_nan(r) {
        Err(Error::Invalid)
    } else if !m::is_finite(r) {
        Err(Error::Overflow)
    } else {
        Ok(r)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Angle {
    #[default]
    Deg,
    Rad,
    Grad,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    DivideByZero,
    /// 0 ÷ 0.
    Undefined,
    /// Outside the function's domain (square root of a negative number...).
    Invalid,
    Overflow,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Key {
    Digit(u8),
    Point,
    /// Starts the exponent of the number being typed (`1.5e3`).
    Exponent,
    Bin(Bin),
    Fun(Fun),
    Open,
    Close,
    Equals,
    Percent,
    /// ± : changes the sign of the number being typed or just computed.
    Negate,
    Back,
    ClearEntry,
    Clear,
    Pi,
    E,
    /// A number to put in place of the operand (a history entry, a paste).
    Value(f64),
    MemoryClear,
    MemoryRecall,
    MemoryAdd,
    MemorySub,
    MemoryStore,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Item {
    Num(f64),
    Op(Bin),
    Open,
    Close,
}

/// How numbers are written: the decimal mark and the thousands separator.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Style {
    pub decimal: char,
    pub group: Option<char>,
}

impl Style {
    pub const ENGLISH: Style = Style { decimal: '.', group: Some(',') };
    pub const ITALIAN: Style = Style { decimal: ',', group: Some('.') };
}

/// One finished calculation.
#[derive(Clone, Copy)]
pub struct Entry {
    pub expression: Line,
    pub result: f64,
}

pub struct Calc {
    items: [Item; MAX_ITEMS],
    labels: [Label; MAX_ITEMS],
    n: usize,
    /// What is being typed: digits, '.', 'e' and '-' as ASCII.
    entry: Text<32>,
    typing: bool,
    /// The last key was `=`: the next number starts a new calculation.
    done: bool,
    /// The value shown when nothing is being typed.
    shown: f64,
    error: Option<Error>,
    /// The expression line frozen by `=` ("12 + 30 =").
    finished: Line,
    /// For `=` pressed again: the last operator and its right operand.
    repeat: Option<(Bin, f64)>,
    pub angle: Angle,
    memory: Option<f64>,
    history: [Option<Entry>; HISTORY],
    /// The next history slot (the history is a ring).
    next: usize,
    pub style: Style,
}

impl Calc {
    pub const fn new(style: Style) -> Calc {
        Calc {
            items: [Item::Open; MAX_ITEMS],
            labels: [Label::new(); MAX_ITEMS],
            n: 0,
            entry: Text::new(),
            typing: false,
            done: false,
            shown: 0.0,
            error: None,
            finished: Line::new(),
            repeat: None,
            angle: Angle::Deg,
            memory: None,
            history: [None; HISTORY],
            next: 0,
            style,
        }
    }

    pub fn error(&self) -> Option<Error> {
        self.error
    }

    /// A number is being typed (CE clears only it).
    pub fn typing(&self) -> bool {
        self.typing
    }

    pub fn memory(&self) -> Option<f64> {
        self.memory
    }

    /// The value on the display: the number being typed or the last result.
    pub fn value(&self) -> f64 {
        if self.typing { entry_value(self.entry.as_str()) } else { self.shown }
    }

    /// The main display line (empty when there is an error: the app shows
    /// the error's message instead).
    pub fn display(&self) -> Line {
        let mut out = Line::new();
        if self.error.is_some() {
            return out;
        }
        if self.typing {
            write_entry(&mut out, self.entry.as_str(), self.style);
        } else {
            format_number(&mut out, self.shown, self.style);
        }
        out
    }

    /// The expression line above the display.
    pub fn expression(&self) -> Line {
        if self.done {
            return self.finished;
        }
        let mut out = Line::new();
        for i in 0..self.n {
            if i > 0
                && !matches!(self.items[i], Item::Close)
                && !matches!(self.items[i - 1], Item::Open)
            {
                out.push_str(" ");
            }
            out.push_str(self.labels[i].as_str());
        }
        out
    }

    /// Open brackets not yet closed.
    pub fn depth(&self) -> usize {
        let mut d = 0usize;
        for it in &self.items[..self.n] {
            match it {
                Item::Open => d += 1,
                Item::Close => d = d.saturating_sub(1),
                _ => {}
            }
        }
        d
    }

    /// The finished calculations, newest first.
    pub fn history(&self) -> impl Iterator<Item = &Entry> {
        (1..=HISTORY)
            .filter_map(move |k| self.history[(self.next + HISTORY - k) % HISTORY].as_ref())
    }

    pub fn clear_history(&mut self) {
        self.history = [None; HISTORY];
        self.next = 0;
    }

    pub fn press(&mut self, key: Key) {
        if self.error.is_some() {
            match key {
                // Memory and angle keys keep working; anything else starts over.
                Key::MemoryClear => {}
                _ => self.reset(),
            }
            if matches!(key, Key::Clear | Key::ClearEntry | Key::Back | Key::Equals) {
                return;
            }
        }
        if let Err(e) = self.handle(key) {
            self.error = Some(e);
            self.typing = false;
        }
    }

    fn reset(&mut self) {
        self.n = 0;
        self.entry.clear();
        self.typing = false;
        self.done = false;
        self.shown = 0.0;
        self.error = None;
        self.finished.clear();
        self.repeat = None;
    }

    fn handle(&mut self, key: Key) -> Result<(), Error> {
        match key {
            Key::Digit(d) => self.digit(b'0' + d.min(9)),
            Key::Point => self.point(),
            Key::Exponent => {
                let e = self.entry.as_str();
                if self.typing && !e.contains('e') {
                    self.entry.push_str("e");
                } else if !self.typing {
                    self.start_entry("1e");
                }
            }
            Key::Bin(op) => self.binary(op),
            Key::Fun(Fun::Negate) | Key::Negate => self.negate()?,
            Key::Fun(f) => self.function(f)?,
            Key::Open => self.open(),
            Key::Close => self.close()?,
            Key::Equals => self.equals()?,
            Key::Percent => self.percent()?,
            Key::Back => self.back(),
            Key::ClearEntry => {
                if self.done {
                    self.reset();
                } else {
                    self.entry = Text::from("0");
                    self.typing = true;
                }
            }
            Key::Clear => self.reset(),
            Key::Pi => self.operand(m::PI, "π"),
            Key::E => self.operand(m::E, "e"),
            Key::Value(v) => {
                let mut l = Label::new();
                format_number(&mut l, v, self.style);
                self.operand(v, l.as_str());
            }
            Key::MemoryClear => self.memory = None,
            Key::MemoryRecall => {
                if let Some(v) = self.memory {
                    self.press_value(v);
                }
            }
            Key::MemoryAdd => self.memory = Some(self.memory.unwrap_or(0.0) + self.value()),
            Key::MemorySub => self.memory = Some(self.memory.unwrap_or(0.0) - self.value()),
            Key::MemoryStore => self.memory = Some(self.value()),
        }
        Ok(())
    }

    fn press_value(&mut self, v: f64) {
        let mut l = Label::new();
        format_number(&mut l, v, self.style);
        self.operand(v, l.as_str());
    }

    fn last(&self) -> Option<Item> {
        self.n.checked_sub(1).map(|i| self.items[i])
    }

    fn push(&mut self, item: Item, label: &str) {
        if self.n < MAX_ITEMS {
            self.items[self.n] = item;
            self.labels[self.n] = Label::from(label);
            self.n += 1;
        }
    }

    fn push_op(&mut self, op: Bin) {
        self.push(Item::Op(op), op.symbol());
    }

    /// Before a new operand: start over after `=`, and make room for it
    /// (a number just computed is replaced, a closed bracket is followed
    /// by ×).
    fn prepare_operand(&mut self) {
        if self.done {
            self.reset();
        }
        match self.last() {
            Some(Item::Num(_)) if !self.typing => self.n -= 1,
            Some(Item::Close) => self.push_op(Bin::Mul),
            _ => {}
        }
    }

    fn start_entry(&mut self, s: &str) {
        self.prepare_operand();
        self.entry = Text::from(s);
        self.typing = true;
    }

    fn digit(&mut self, d: u8) {
        if !self.typing {
            self.start_entry(core::str::from_utf8(&[d]).unwrap_or("0"));
            return;
        }
        let e = self.entry.as_str();
        let mantissa = e.split('e').next().unwrap_or("");
        let digits = mantissa.bytes().filter(u8::is_ascii_digit).count();
        if e.contains('e') {
            let exp = e.split('e').nth(1).unwrap_or("");
            if exp.trim_start_matches('-').len() < 3 {
                self.entry.push_str(core::str::from_utf8(&[d]).unwrap_or(""));
            }
            return;
        }
        if mantissa == "0" || mantissa == "-0" {
            // A leading zero is replaced.
            let neg = mantissa.starts_with('-');
            self.entry.clear();
            if neg {
                self.entry.push_str("-");
            }
        } else if digits >= MAX_DIGITS {
            return;
        }
        self.entry.push_str(core::str::from_utf8(&[d]).unwrap_or(""));
    }

    fn point(&mut self) {
        if !self.typing {
            self.start_entry("0.");
        } else if !self.entry.as_str().contains(['.', 'e']) {
            self.entry.push_str(".");
        }
    }

    /// Moves the number being typed into the expression.
    fn commit(&mut self) {
        if !self.typing {
            return;
        }
        let v = entry_value(self.entry.as_str());
        let mut l = Label::new();
        write_entry(&mut l, self.entry.as_str(), self.style);
        if l.as_str().ends_with(self.style.decimal) {
            l.len -= self.style.decimal.len_utf8();
        }
        self.push(Item::Num(v), l.as_str());
        self.typing = false;
        self.shown = v;
    }

    /// Makes sure the expression ends with an operand to work on: the
    /// number typed, the last result, or the shown value.
    fn ensure_operand(&mut self) {
        if self.done {
            let v = self.shown;
            self.reset();
            self.shown = v;
            self.press_value_raw(v);
            return;
        }
        if self.typing {
            self.commit();
            return;
        }
        match self.last() {
            Some(Item::Num(_)) | Some(Item::Close) => {}
            _ => {
                let v = self.shown;
                self.press_value_raw(v);
            }
        }
    }

    fn press_value_raw(&mut self, v: f64) {
        let mut l = Label::new();
        format_number(&mut l, v, self.style);
        self.push(Item::Num(v), l.as_str());
    }

    fn binary(&mut self, op: Bin) {
        match self.last() {
            Some(Item::Op(_)) if !self.typing && !self.done => {
                self.items[self.n - 1] = Item::Op(op);
                self.labels[self.n - 1] = Label::from(op.symbol());
                return;
            }
            Some(Item::Open) if !self.typing => return,
            _ => {}
        }
        self.ensure_operand();
        // The running value: the part that this operator completes (in
        // `2 + 3 ×` that is 3, in `2 + 3 +` it is 5).
        let from = self.tail_start(op);
        if let Ok(v) = evaluate(&self.items[from..self.n]) {
            self.shown = v;
        }
        self.push_op(op);
    }

    /// Where the part of the expression that `op` completes begins: after
    /// the last operator of the same bracket level that binds less
    /// tightly, or after the open bracket.
    fn tail_start(&self, op: Bin) -> usize {
        let mut depth = 0i32;
        for i in (0..self.n).rev() {
            match self.items[i] {
                Item::Close => depth += 1,
                Item::Open if depth == 0 => return i + 1,
                Item::Open => depth -= 1,
                Item::Op(o) if depth == 0 && o.precedence() < op.precedence() => return i + 1,
                _ => {}
            }
        }
        0
    }

    /// The group that the last operand is: its first item.
    fn last_operand_start(&self) -> Option<usize> {
        match self.last()? {
            Item::Num(_) => Some(self.n - 1),
            Item::Close => {
                let mut depth = 0usize;
                for i in (0..self.n).rev() {
                    match self.items[i] {
                        Item::Close => depth += 1,
                        Item::Open => {
                            depth -= 1;
                            if depth == 0 {
                                return Some(i);
                            }
                        }
                        _ => {}
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// Joins the labels of items `from..self.n` into one.
    fn group_label(&self, from: usize) -> Label {
        let mut l = Label::new();
        for i in from..self.n {
            if i > from
                && !matches!(self.items[i], Item::Close)
                && !matches!(self.items[i - 1], Item::Open)
            {
                l.push_str(" ");
            }
            l.push_str(self.labels[i].as_str());
        }
        l
    }

    /// Replaces the last operand by `value` with a label made by `make`.
    fn replace_operand(&mut self, value: f64, make: impl FnOnce(&str) -> Label) -> Option<()> {
        let start = self.last_operand_start()?;
        let inner = self.group_label(start);
        // A bracket group loses its own brackets inside a function.
        let text = inner.as_str();
        let text = if matches!(self.items[start], Item::Open) {
            text.strip_prefix('(').and_then(|t| t.strip_suffix(')')).unwrap_or(text)
        } else {
            text
        };
        let label = make(text);
        self.n = start;
        self.push(Item::Num(value), label.as_str());
        self.shown = value;
        Some(())
    }

    fn operand_value(&self) -> Result<f64, Error> {
        let start = self.last_operand_start().ok_or(Error::Invalid)?;
        evaluate(&self.items[start..self.n])
    }

    fn function(&mut self, f: Fun) -> Result<(), Error> {
        self.ensure_operand();
        let x = self.operand_value()?;
        let r = f.apply(x, self.angle)?;
        let (before, after) = f.wrap();
        self.replace_operand(r, |inner| {
            let mut l = Label::new();
            l.push_str(before);
            l.push_str(inner);
            l.push_str(after);
            l
        });
        Ok(())
    }

    fn negate(&mut self) -> Result<(), Error> {
        if self.typing {
            let e = self.entry.as_str();
            let mut t = Text::<32>::new();
            if let Some(i) = e.find('e') {
                // In the exponent: change its sign.
                let (mant, exp) = e.split_at(i + 1);
                t.push_str(mant);
                match exp.strip_prefix('-') {
                    Some(rest) => t.push_str(rest),
                    None => {
                        t.push_str("-");
                        t.push_str(exp);
                    }
                }
            } else {
                match e.strip_prefix('-') {
                    Some(rest) => t.push_str(rest),
                    None => {
                        t.push_str("-");
                        t.push_str(e);
                    }
                }
            }
            self.entry = t;
            return Ok(());
        }
        self.function(Fun::Negate)
    }

    fn operand(&mut self, v: f64, label: &str) {
        if self.typing {
            self.typing = false;
        }
        self.prepare_operand();
        self.push(Item::Num(v), label);
        self.shown = v;
    }

    fn open(&mut self) {
        if self.done {
            self.reset();
        }
        if self.depth() >= MAX_DEPTH {
            return;
        }
        if self.typing {
            self.commit();
        }
        if matches!(self.last(), Some(Item::Num(_)) | Some(Item::Close)) {
            self.push_op(Bin::Mul);
        }
        self.push(Item::Open, "(");
    }

    fn close(&mut self) -> Result<(), Error> {
        if self.depth() == 0 || self.done {
            return Ok(());
        }
        self.commit();
        match self.last() {
            Some(Item::Op(_)) | Some(Item::Open) => {
                let v = self.shown;
                self.press_value_raw(v);
            }
            _ => {}
        }
        self.push(Item::Close, ")");
        if let Some(start) = self.last_operand_start() {
            self.shown = evaluate(&self.items[start..self.n])?;
        }
        Ok(())
    }

    fn percent(&mut self) -> Result<(), Error> {
        self.ensure_operand();
        let b = self.operand_value()?;
        let start = self.last_operand_start().ok_or(Error::Invalid)?;
        // `a + b%`: b percent of a; otherwise b / 100.
        let base = match start.checked_sub(1).map(|i| self.items[i]) {
            Some(Item::Op(Bin::Add | Bin::Sub)) => Some(self.evaluate(start - 1)?),
            _ => None,
        };
        let r = match base {
            Some(a) => a * b / 100.0,
            None => b / 100.0,
        };
        let style = self.style;
        self.replace_operand(r, |_| {
            let mut l = Label::new();
            format_number(&mut l, r, style);
            l
        });
        Ok(())
    }

    fn back(&mut self) {
        if self.done {
            // Keep the result, forget the finished expression.
            self.finished.clear();
            return;
        }
        if !self.typing {
            return;
        }
        let e = self.entry.as_str();
        let mut t = Text::<32>::new();
        let mut cut = e.len().saturating_sub(1);
        while !e.is_char_boundary(cut) {
            cut -= 1;
        }
        t.push_str(&e[..cut]);
        if t.as_str().is_empty() || t.as_str() == "-" {
            t = Text::from("0");
        }
        self.entry = t;
    }

    fn equals(&mut self) -> Result<(), Error> {
        if self.done {
            // Repeat the last operation on the result.
            let Some((op, b)) = self.repeat else { return Ok(()) };
            let a = self.shown;
            let r = op.apply(a, b)?;
            let mut expr = Line::new();
            format_number(&mut expr, a, self.style);
            let _ = write!(expr, " {} ", op.symbol());
            format_number(&mut expr, b, self.style);
            expr.push_str(" =");
            self.finish(expr, r);
            return Ok(());
        }
        self.commit();
        if self.n == 0 {
            let v = self.shown;
            self.press_value_raw(v);
        }
        // A trailing operator uses the value before it (`5 × =` is 25),
        // as desktop calculators do.
        if let Some(Item::Op(_)) = self.last() {
            let v = self.evaluate(self.n - 1)?;
            self.press_value_raw(v);
        }
        while matches!(self.last(), Some(Item::Open)) {
            self.n -= 1;
        }
        for _ in 0..self.depth() {
            self.push(Item::Close, ")");
        }
        let r = self.evaluate(self.n)?;
        self.repeat = self.last_top_level_op();
        let mut expr = self.expression();
        expr.push_str(" =");
        self.finish(expr, r);
        Ok(())
    }

    fn finish(&mut self, expr: Line, r: f64) {
        self.history[self.next] = Some(Entry { expression: expr, result: r });
        self.next = (self.next + 1) % HISTORY;
        self.finished = expr;
        self.shown = r;
        self.done = true;
        self.typing = false;
        self.n = 0;
    }

    /// The last operator outside brackets and the value of what follows
    /// it, for repeating with `=`.
    fn last_top_level_op(&self) -> Option<(Bin, f64)> {
        let mut depth = 0i32;
        for i in (0..self.n).rev() {
            match self.items[i] {
                Item::Close => depth += 1,
                Item::Open => depth -= 1,
                Item::Op(op) if depth == 0 => {
                    return evaluate(&self.items[i + 1..self.n]).ok().map(|v| (op, v));
                }
                _ => {}
            }
        }
        None
    }

    /// Evaluates items `0..end`.
    fn evaluate(&self, end: usize) -> Result<f64, Error> {
        evaluate(&self.items[..end])
    }
}

/// Evaluates `items`, ignoring a trailing operator and closing open
/// brackets (shunting-yard with two stacks).
fn evaluate(items: &[Item]) -> Result<f64, Error> {
    {
        let mut values = [0.0f64; MAX_ITEMS];
        let mut nv = 0;
        let mut ops: [Option<Bin>; MAX_ITEMS] = [None; MAX_ITEMS]; // None = '('
        let mut no = 0;
        fn reduce(values: &mut [f64], nv: &mut usize, op: Bin) -> Result<(), Error> {
            if *nv < 2 {
                return Err(Error::Invalid);
            }
            let b = values[*nv - 1];
            let a = values[*nv - 2];
            *nv -= 2;
            values[*nv] = op.apply(a, b)?;
            *nv += 1;
            Ok(())
        }
        let mut end = items.len();
        while end > 0 && matches!(items[end - 1], Item::Op(_) | Item::Open) {
            end -= 1;
        }
        for &item in &items[..end] {
            match item {
                Item::Num(v) => {
                    values[nv] = v;
                    nv += 1;
                }
                Item::Open => {
                    ops[no] = None;
                    no += 1;
                }
                Item::Close => {
                    while no > 0 {
                        no -= 1;
                        match ops[no] {
                            Some(op) => reduce(&mut values, &mut nv, op)?,
                            None => break,
                        }
                    }
                }
                Item::Op(op) => {
                    while no > 0 {
                        let Some(top) = ops[no - 1] else { break };
                        let pops = if op.right_assoc() {
                            top.precedence() > op.precedence()
                        } else {
                            top.precedence() >= op.precedence()
                        };
                        if !pops {
                            break;
                        }
                        no -= 1;
                        reduce(&mut values, &mut nv, top)?;
                    }
                    ops[no] = Some(op);
                    no += 1;
                }
            }
        }
        while no > 0 {
            no -= 1;
            if let Some(op) = ops[no] {
                reduce(&mut values, &mut nv, op)?;
            }
        }
        if nv == 0 {
            return Ok(0.0);
        }
        Ok(values[nv - 1])
    }
}

/// The value of a typed entry ("12.5", "-3e-4", "7.").
fn entry_value(s: &str) -> f64 {
    let (mant, exp) = match s.split_once('e') {
        Some((a, b)) => (a, b),
        None => (s, ""),
    };
    let neg = mant.starts_with('-');
    let mant = mant.trim_start_matches('-');
    let (int, frac) = mant.split_once('.').unwrap_or((mant, ""));
    // Exact: all digits as one integer, then one division by a power of
    // ten (the result is correctly rounded for up to 16 digits... nearly;
    // a power of ten above 10^22 is not exact, which does not matter here).
    let mut digits = 0u64;
    for b in int.bytes().chain(frac.bytes()) {
        if b.is_ascii_digit() {
            digits = digits.saturating_mul(10).saturating_add((b - b'0') as u64);
        }
    }
    let e: i32 = parse_int(exp) - frac.len() as i32;
    let v = digits as f64;
    let v = if e >= 0 { v * m::pow_int(10.0, e) } else { v / m::pow_int(10.0, -e) };
    if neg { -v } else { v }
}

fn parse_int(s: &str) -> i32 {
    let neg = s.starts_with('-');
    let mut v: i32 = 0;
    for b in s.trim_start_matches('-').bytes() {
        if b.is_ascii_digit() {
            v = v.saturating_mul(10).saturating_add((b - b'0') as i32);
        }
    }
    if neg { -v } else { v }
}

/// Writes the integer part of a number with thousands separators.
fn write_grouped<const N: usize>(out: &mut Text<N>, digits: &str, style: Style) {
    let n = digits.len();
    for (i, c) in digits.chars().enumerate() {
        if i > 0
            && (n - i).is_multiple_of(3)
            && let Some(g) = style.group
        {
            let _ = out.write_char(g);
        }
        let _ = out.write_char(c);
    }
}

/// Writes a typed entry in the given style, keeping a trailing decimal
/// mark and the zeros typed after it.
fn write_entry<const N: usize>(out: &mut Text<N>, e: &str, style: Style) {
    let (mant, exp) = match e.split_once('e') {
        Some((a, b)) => (a, Some(b)),
        None => (e, None),
    };
    let (sign, mant) = match mant.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", mant),
    };
    out.push_str(sign);
    let (int, frac) = match mant.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (mant, None),
    };
    write_grouped(out, if int.is_empty() { "0" } else { int }, style);
    if let Some(frac) = frac {
        let _ = out.write_char(style.decimal);
        out.push_str(frac);
    }
    if let Some(exp) = exp {
        out.push_str("e");
        if !exp.starts_with('-') {
            out.push_str("+");
        }
        out.push_str(exp);
    }
}

/// Writes `v` with up to 15 significant digits: plainly between 10^-9
/// and 10^15, in scientific notation outside.
pub fn format_number<const N: usize>(out: &mut Text<N>, v: f64, style: Style) {
    if m::is_nan(v) {
        out.push_str("NaN");
        return;
    }
    if !m::is_finite(v) {
        out.push_str(if v > 0.0 { "∞" } else { "-∞" });
        return;
    }
    if v == 0.0 {
        out.push_str("0");
        return;
    }
    // core's formatting rounds correctly: 15 significant digits.
    let mut sci = Text::<40>::new();
    let _ = write!(sci, "{:.14e}", m::abs(v));
    let s = sci.as_str();
    let (mant, exp) = s.split_once('e').unwrap_or((s, "0"));
    let exp = parse_int(exp);
    let digits: Text<20> = {
        let mut d = Text::<20>::new();
        for c in mant.chars().filter(char::is_ascii_digit) {
            let _ = d.write_char(c);
        }
        d
    };
    let digits = digits.as_str().trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    if v < 0.0 {
        out.push_str("-");
    }
    if (-9..15).contains(&exp) {
        if exp >= 0 {
            let int_len = exp as usize + 1;
            let mut int = Text::<20>::new();
            for i in 0..int_len {
                let c = digits.as_bytes().get(i).copied().unwrap_or(b'0');
                let _ = int.write_char(c as char);
            }
            write_grouped(out, int.as_str(), style);
            if digits.len() > int_len {
                let _ = out.write_char(style.decimal);
                out.push_str(&digits[int_len..]);
            }
        } else {
            out.push_str("0");
            let _ = out.write_char(style.decimal);
            for _ in 0..(-exp - 1) {
                out.push_str("0");
            }
            out.push_str(digits);
        }
    } else {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            let _ = out.write_char(style.decimal);
            out.push_str(&digits[1..]);
        }
        let _ = write!(out, "e{}{}", if exp < 0 { "-" } else { "+" }, exp.unsigned_abs());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(keys: &str) -> Calc {
        let mut c = Calc::new(Style::ENGLISH);
        type_keys(&mut c, keys);
        c
    }

    /// Keys as text: digits, `.`, `+ - * / ^ ( ) % =`, `n` (±), `<`
    /// (backspace), `C`, `E` (clear entry), `x` (exponent), `p` (pi),
    /// `[name]` for a function.
    fn type_keys(c: &mut Calc, keys: &str) {
        let mut rest = keys;
        while let Some(ch) = rest.chars().next() {
            rest = &rest[ch.len_utf8()..];
            let key = match ch {
                '0'..='9' => Key::Digit(ch as u8 - b'0'),
                '.' => Key::Point,
                '+' => Key::Bin(Bin::Add),
                '-' => Key::Bin(Bin::Sub),
                '*' => Key::Bin(Bin::Mul),
                '/' => Key::Bin(Bin::Div),
                '^' => Key::Bin(Bin::Pow),
                '(' => Key::Open,
                ')' => Key::Close,
                '%' => Key::Percent,
                '=' => Key::Equals,
                'n' => Key::Negate,
                '<' => Key::Back,
                'C' => Key::Clear,
                'E' => Key::ClearEntry,
                'x' => Key::Exponent,
                'p' => Key::Pi,
                ' ' => continue,
                '[' => {
                    let (name, after) = rest.split_once(']').unwrap();
                    rest = after;
                    Key::Fun(match name {
                        "sin" => Fun::Sin,
                        "cos" => Fun::Cos,
                        "tan" => Fun::Tan,
                        "asin" => Fun::Asin,
                        "sqrt" => Fun::Sqrt,
                        "sqr" => Fun::Square,
                        "inv" => Fun::Recip,
                        "ln" => Fun::Ln,
                        "log" => Fun::Log,
                        "fact" => Fun::Fact,
                        "mod" => {
                            c.press(Key::Bin(Bin::Mod));
                            continue;
                        }
                        "root" => {
                            c.press(Key::Bin(Bin::Root));
                            continue;
                        }
                        other => panic!("unknown function {other}"),
                    })
                }
                other => panic!("unknown key {other}"),
            };
            c.press(key);
        }
    }

    fn shows(keys: &str, display: &str) {
        let c = run(keys);
        assert_eq!(
            c.display().as_str(),
            display,
            "keys {keys:?}, expression {:?}",
            c.expression().as_str()
        );
    }

    #[test]
    fn arithmetic_and_precedence() {
        shows("12+30=", "42");
        shows("2+3*4=", "14");
        shows("(2+3)*4=", "20");
        shows("2^3^2=", "512");
        shows("10-4-3=", "3");
        shows("100/8=", "12.5");
        shows("0.1+0.2=", "0.3");
        shows("1/3=", "0.333333333333333");
        shows("2*(3+4", "4");
        shows("2*(3+4=", "14");
        shows("2(3)=", "6");
        shows("7[mod]3=", "1");
        shows("27[root]3=", "3");
        shows("1234567*1000=", "1,234,567,000");
    }

    #[test]
    fn running_value_and_operator_change() {
        shows("2+3*", "3");
        shows("2+3+", "5");
        shows("2+*3=", "6");
        shows("5*=", "25");
    }

    #[test]
    fn repeat_equals() {
        shows("2+3===", "11");
        shows("10/2==", "2.5");
    }

    #[test]
    fn functions() {
        shows("30[sin]", "0.5");
        shows("180[sin]", "0");
        shows("90[cos]", "0");
        shows("9[sqrt]", "3");
        shows("2+9[sqrt]=", "5");
        shows("(1+3)[sqrt]=", "2");
        shows("4[inv]", "0.25");
        shows("5[fact]", "120");
        shows("100[log]", "2");
        shows("0.5[asin]", "30");
        let c = run("2+9[sqrt]");
        assert_eq!(c.expression().as_str(), "2 + √(9)");
        let c = run("(1+3)[sqrt]");
        assert_eq!(c.expression().as_str(), "√(1 + 3)");
        let mut c = Calc::new(Style::ENGLISH);
        c.angle = Angle::Rad;
        type_keys(&mut c, "p[cos]");
        assert_eq!(c.display().as_str(), "-1");
    }

    #[test]
    fn percent() {
        shows("200+10%=", "220");
        shows("200-10%=", "180");
        shows("50*10%=", "5");
        shows("10%", "0.1");
    }

    #[test]
    fn entry_editing() {
        shows("123<", "12");
        shows("1<<", "0");
        shows("5n", "-5");
        shows("5nn", "5");
        shows("3+5E2=", "5");
        shows("1.5x3", "1.5e+3");
        shows("1.5x3=", "1,500");
        shows("1.5x3n=", "0.0015");
        shows("000", "0");
        shows("1.", "1.");
        shows(".5+.5=", "1");
        shows("1234567.25", "1,234,567.25");
    }

    #[test]
    fn after_equals() {
        // A digit starts over, an operator goes on with the result.
        shows("2+3=7", "7");
        shows("2+3=*2=", "10");
        shows("9=[sqrt]", "3");
        let c = run("2+3=");
        assert_eq!(c.expression().as_str(), "2 + 3 =");
        assert_eq!(c.history().next().unwrap().result, 5.0);
    }

    #[test]
    fn errors() {
        let c = run("5/0=");
        assert_eq!(c.error(), Some(Error::DivideByZero));
        let c = run("0/0=");
        assert_eq!(c.error(), Some(Error::Undefined));
        let c = run("4n[sqrt]");
        assert_eq!(c.error(), Some(Error::Invalid));
        let mut c = run("10^400=");
        assert_eq!(c.error(), Some(Error::Overflow));
        c.press(Key::Digit(3));
        assert_eq!(c.error(), None);
        assert_eq!(c.display().as_str(), "3");
        let c = run("90[tan]");
        assert_eq!(c.error(), Some(Error::Invalid));
    }

    #[test]
    fn memory_and_history() {
        let mut c = run("12+30=");
        c.press(Key::MemoryStore);
        type_keys(&mut c, "C8");
        c.press(Key::MemoryAdd);
        assert_eq!(c.memory(), Some(50.0));
        type_keys(&mut c, "+");
        c.press(Key::MemoryRecall);
        type_keys(&mut c, "=");
        assert_eq!(c.display().as_str(), "58");
        let results: [f64; 2] = {
            let mut it = c.history().map(|e| e.result);
            [it.next().unwrap(), it.next().unwrap()]
        };
        assert_eq!(results, [58.0, 42.0]);
        for _ in 0..30 {
            type_keys(&mut c, "1+1=");
        }
        assert_eq!(c.history().count(), HISTORY);
    }

    #[test]
    fn formatting() {
        let f = |v: f64, style: Style| {
            let mut t = Line::new();
            format_number(&mut t, v, style);
            std::string::String::from(t.as_str())
        };
        extern crate std;
        assert_eq!(f(1234567.891, Style::ITALIAN), "1.234.567,891");
        assert_eq!(f(0.000123, Style::ENGLISH), "0.000123");
        assert_eq!(f(1e20, Style::ENGLISH), "1e+20");
        assert_eq!(f(-2.5e-12, Style::ENGLISH), "-2.5e-12");
        assert_eq!(f(123456789012345.0, Style::ENGLISH), "123,456,789,012,345");
        assert_eq!(f(1e15, Style::ENGLISH), "1e+15");
        assert_eq!(f(-0.5, Style::ITALIAN), "-0,5");
        let mut c = Calc::new(Style::ITALIAN);
        type_keys(&mut c, "1234.5");
        assert_eq!(c.display().as_str(), "1.234,5");
    }
}
