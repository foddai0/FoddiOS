//! The regular expression engine (ECMA-262 22.2), written from the
//! specification.
//!
//! A pattern is parsed into a tree, compiled into a small program, and run
//! by a backtracking machine with an explicit backtrack stack, so long
//! inputs do not grow the native stack. Lookarounds run as nested
//! sub-programs. Every run has a step budget; patterns that backtrack
//! too much stop with [`Timeout`] instead of hanging the page.
//!
//! Without the `u`/`v` flag the pattern and the input are UTF-16 code
//! units and the lenient syntax of Annex B is accepted; with it they are
//! code points.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::str::JsStr;

#[derive(Clone, Copy, Default, Debug)]
pub struct Flags {
    pub global: bool,
    pub ignore_case: bool,
    pub multiline: bool,
    pub dot_all: bool,
    pub unicode: bool,
    pub sticky: bool,
    pub has_indices: bool,
    pub unicode_sets: bool,
}

impl Flags {
    pub fn parse(s: &str) -> Result<Flags, String> {
        let mut f = Flags::default();
        for c in s.chars() {
            let slot = match c {
                'g' => &mut f.global,
                'i' => &mut f.ignore_case,
                'm' => &mut f.multiline,
                's' => &mut f.dot_all,
                'u' => &mut f.unicode,
                'y' => &mut f.sticky,
                'd' => &mut f.has_indices,
                'v' => &mut f.unicode_sets,
                _ => {
                    return Err(alloc::format!(
                        "Invalid flags supplied to RegExp constructor '{s}'"
                    ));
                }
            };
            if *slot {
                return Err(alloc::format!("Invalid flags supplied to RegExp constructor '{s}'"));
            }
            *slot = true;
        }
        if f.unicode && f.unicode_sets {
            return Err(alloc::format!("Invalid flags supplied to RegExp constructor '{s}'"));
        }
        Ok(f)
    }

    /// The flags in canonical order ("dgimsuvy").
    pub fn to_str(&self) -> String {
        let mut s = String::new();
        for (on, c) in [
            (self.has_indices, 'd'),
            (self.global, 'g'),
            (self.ignore_case, 'i'),
            (self.multiline, 'm'),
            (self.dot_all, 's'),
            (self.unicode, 'u'),
            (self.unicode_sets, 'v'),
            (self.sticky, 'y'),
        ] {
            if on {
                s.push(c);
            }
        }
        s
    }

    fn full_unicode(&self) -> bool {
        self.unicode || self.unicode_sets
    }
}

/// The run used more steps than its budget allowed.
#[derive(Debug)]
pub struct Timeout;

/// Capture positions: `caps[2*i]`, `caps[2*i+1]` for group `i` (0 = whole match).
pub type Captures = Vec<Option<usize>>;

#[derive(Clone, Copy, Debug)]
enum ClassItem {
    Range(u32, u32),
    Digit(bool),
    Word(bool),
    Space(bool),
    Prop(Prop, bool),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Prop {
    Any,
    Ascii,
    Letter,
    Upper,
    Lower,
    Number,
    Digit,
    Punct,
    Symbol,
    Space,
    Alphabetic,
    Emoji,
    Latin,
    Greek,
    Cyrillic,
    Han,
    Hiragana,
    Katakana,
    Arabic,
    Hebrew,
}

#[derive(Clone, Debug)]
struct Class {
    items: Vec<ClassItem>,
    negated: bool,
}

#[derive(Debug)]
enum Node {
    Empty,
    Char(u32),
    Any,
    Class(Class),
    Start,
    End,
    WordB(bool),
    Group(Box<Node>, Option<usize>),
    Look(Box<Node>, bool, bool),
    BackRef(usize),
    NamedRef(Vec<u16>),
    Concat(Vec<Node>),
    Alt(Vec<Node>),
    Repeat(Box<Node>, u32, Option<u32>, bool),
}

#[derive(Clone, Copy, Debug)]
enum Inst {
    Char(u32),
    Any,
    Class(u32),
    Start,
    End,
    WordB(bool),
    Split(u32, u32),
    Jmp(u32),
    Save(u32),
    /// Clears the captures `from..to` (group indices) at a loop iteration.
    ClearCaps(u32, u32),
    /// Remembers the position in register `n` (empty-loop check).
    Mark(u32),
    /// Fails when the position did not move since `Mark(n)`.
    Check(u32),
    BackRef(u32),
    /// A lookaround: ahead?, negated?, the address after its body.
    Look(bool, bool, u32),
    Succeed,
}

pub struct Regex {
    pub source: JsStr,
    pub flags: Flags,
    prog: Vec<Inst>,
    classes: Vec<Class>,
    /// Number of capture groups, group 0 included.
    pub groups: usize,
    pub names: Vec<(JsStr, usize)>,
    regs: usize,
}

const MAX_PROG: usize = 200_000;

impl Regex {
    pub fn new(pattern: &[u16], flags: &str) -> Result<Regex, String> {
        let flags = Flags::parse(flags)?;
        let mut p = Parser {
            src: pattern,
            pos: 0,
            unicode: flags.full_unicode(),
            ngroups: 1,
            names: Vec::new(),
            total_groups: count_groups(pattern),
        };
        let node = p.disjunction()?;
        if p.pos < pattern.len() {
            return Err(p.err("Unmatched ')'"));
        }
        let names = p.names.clone();
        let mut c = Compiler {
            prog: Vec::new(),
            classes: Vec::new(),
            regs: 0,
            unicode: flags.full_unicode(),
            names: &names,
        };
        c.prog.push(Inst::Save(0));
        c.node(&node)?;
        c.prog.push(Inst::Save(1));
        c.prog.push(Inst::Succeed);
        let (prog, classes, regs) = (c.prog, c.classes, c.regs);
        Ok(Regex {
            source: JsStr::from_units(pattern.to_vec()),
            flags,
            prog,
            classes,
            groups: p.ngroups,
            names: names.into_iter().map(|(n, i)| (JsStr::from_units(n), i)).collect(),
            regs,
        })
    }

    /// Matches starting exactly at `pos`.
    pub fn match_at(
        &self,
        input: &[u16],
        pos: usize,
        budget: &mut u64,
    ) -> Result<Option<Captures>, Timeout> {
        let mut m = Machine {
            re: self,
            input,
            caps: vec![None; self.groups * 2],
            regs: vec![usize::MAX; self.regs],
            budget,
        };
        if m.run(0, pos, None)? {
            return Ok(Some(m.caps));
        }
        Ok(None)
    }

    /// The first match at or after `start` (or only at `start` when sticky).
    pub fn search(
        &self,
        input: &[u16],
        start: usize,
        budget: &mut u64,
    ) -> Result<Option<Captures>, Timeout> {
        if self.flags.sticky {
            return self.match_at(input, start, budget);
        }
        self.search_any(input, start, budget)
    }

    /// The first match at or after `start`, ignoring the sticky flag.
    pub fn search_any(
        &self,
        input: &[u16],
        start: usize,
        budget: &mut u64,
    ) -> Result<Option<Captures>, Timeout> {
        let first = self.first_char();
        let mut pos = start;
        while pos <= input.len() {
            if let Some(c) = first {
                // Skip ahead to the next place the first character occurs.
                match input[pos..].iter().position(|&u| u as u32 == c) {
                    Some(k) => pos += k,
                    None => return Ok(None),
                }
            }
            if let Some(c) = self.match_at(input, pos, budget)? {
                return Ok(Some(c));
            }
            pos += 1;
            if self.flags.full_unicode()
                && pos < input.len()
                && is_trail(input[pos])
                && is_lead(input[pos - 1])
            {
                pos += 1;
            }
        }
        Ok(None)
    }

    /// A literal BMP first character every match starts with, if any.
    fn first_char(&self) -> Option<u32> {
        if self.flags.ignore_case {
            return None;
        }
        match self.prog.get(1) {
            Some(Inst::Char(c)) if *c < 0xD800 => Some(*c),
            _ => None,
        }
    }
}

fn is_lead(u: u16) -> bool {
    (0xD800..0xDC00).contains(&u)
}

fn is_trail(u: u16) -> bool {
    (0xDC00..0xE000).contains(&u)
}

/// Counts capturing groups ahead of parsing (for `\N` and Annex B).
fn count_groups(s: &[u16]) -> usize {
    let mut n = 0;
    let mut i = 0;
    let mut in_class = false;
    while i < s.len() {
        match s[i] {
            0x5C => i += 1,
            0x5B => in_class = true,
            0x5D => in_class = false,
            0x28 if !in_class => {
                let plain = s.get(i + 1) != Some(&(b'?' as u16));
                let named = s.get(i + 2) == Some(&(b'<' as u16))
                    && !matches!(s.get(i + 3), Some(&0x3D) | Some(&0x21));
                if plain || named {
                    n += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    n
}

// ---- parser ----

struct Parser<'a> {
    src: &'a [u16],
    pos: usize,
    unicode: bool,
    ngroups: usize,
    names: Vec<(Vec<u16>, usize)>,
    total_groups: usize,
}

type PR<T> = Result<T, String>;

impl Parser<'_> {
    fn err(&self, m: &str) -> String {
        alloc::format!("Invalid regular expression: /{}/: {m}", String::from_utf16_lossy(self.src))
    }

    fn peek(&self) -> Option<u16> {
        self.src.get(self.pos).copied()
    }

    fn peek_at(&self, k: usize) -> Option<u16> {
        self.src.get(self.pos + k).copied()
    }

    fn eat(&mut self, c: u8) -> bool {
        if self.peek() == Some(c as u16) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    /// The next pattern character as a code point (pairs joined in u-mode).
    fn next_cp(&mut self) -> Option<u32> {
        let u = self.peek()?;
        self.pos += 1;
        if is_lead(u)
            && let Some(t) = self.peek()
            && is_trail(t)
        {
            self.pos += 1;
            return Some(0x10000 + (((u as u32) - 0xD800) << 10) + ((t as u32) - 0xDC00));
        }
        Some(u as u32)
    }

    fn disjunction(&mut self) -> PR<Node> {
        let mut alts = vec![self.alternative()?];
        while self.eat(b'|') {
            alts.push(self.alternative()?);
        }
        Ok(if alts.len() == 1 { alts.pop().unwrap_or(Node::Empty) } else { Node::Alt(alts) })
    }

    fn alternative(&mut self) -> PR<Node> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == b'|' as u16 || c == b')' as u16 {
                break;
            }
            let atom = self.term()?;
            items.push(atom);
        }
        Ok(match items.len() {
            0 => Node::Empty,
            1 => items.pop().unwrap_or(Node::Empty),
            _ => Node::Concat(items),
        })
    }

    fn term(&mut self) -> PR<Node> {
        let c = self.peek().unwrap_or(0);
        let start = self.pos;
        let (atom, quantifiable) = match c {
            0x5E => {
                self.pos += 1;
                (Node::Start, false)
            }
            0x24 => {
                self.pos += 1;
                (Node::End, false)
            }
            0x5C if matches!(self.peek_at(1), Some(0x62) | Some(0x42)) => {
                let neg = self.peek_at(1) == Some(0x42);
                self.pos += 2;
                (Node::WordB(!neg), false)
            }
            0x28 => {
                self.pos += 1;
                if self.eat(b'?') {
                    if self.eat(b':') {
                        let d = self.disjunction()?;
                        self.close()?;
                        (Node::Group(Box::new(d), None), true)
                    } else if self.eat(b'=') || self.eat(b'!') {
                        let neg = self.src[self.pos - 1] == b'!' as u16;
                        let d = self.disjunction()?;
                        self.close()?;
                        (Node::Look(Box::new(d), true, neg), !self.unicode)
                    } else if self.peek() == Some(b'<' as u16)
                        && matches!(self.peek_at(1), Some(0x3D) | Some(0x21))
                    {
                        let neg = self.peek_at(1) == Some(0x21);
                        self.pos += 2;
                        let d = self.disjunction()?;
                        self.close()?;
                        (Node::Look(Box::new(d), false, neg), false)
                    } else if self.eat(b'<') {
                        let name = self.group_name()?;
                        if self.names.iter().any(|(n, _)| *n == name) {
                            return Err(self.err("Duplicate capture group name"));
                        }
                        let idx = self.ngroups;
                        self.ngroups += 1;
                        self.names.push((name, idx));
                        let d = self.disjunction()?;
                        self.close()?;
                        (Node::Group(Box::new(d), Some(idx)), true)
                    } else {
                        return Err(self.err("Invalid group"));
                    }
                } else {
                    let idx = self.ngroups;
                    self.ngroups += 1;
                    let d = self.disjunction()?;
                    self.close()?;
                    (Node::Group(Box::new(d), Some(idx)), true)
                }
            }
            0x2E => {
                self.pos += 1;
                (Node::Any, true)
            }
            0x5B => (self.class()?, true),
            0x5C => (self.atom_escape()?, true),
            0x2A | 0x2B | 0x3F => return Err(self.err("Nothing to repeat")),
            0x7B => {
                if self.unicode || self.try_quantifier_braces().is_some() {
                    self.pos = start;
                    return Err(self.err("Nothing to repeat"));
                }
                self.pos = start + 1;
                (Node::Char(0x7B), true)
            }
            0x7D | 0x5D if self.unicode => return Err(self.err("Lone quantifier brackets")),
            _ => {
                let cp = self.next_cp().unwrap_or(0);
                (Node::Char(cp), true)
            }
        };
        if !quantifiable {
            if matches!(self.peek(), Some(0x2A) | Some(0x2B) | Some(0x3F))
                || (self.peek() == Some(0x7B) && self.try_quantifier_braces().is_some())
            {
                return Err(self.err("Nothing to repeat"));
            }
            return Ok(atom);
        }
        self.quantifier(atom)
    }

    fn close(&mut self) -> PR<()> {
        if self.eat(b')') { Ok(()) } else { Err(self.err("Unterminated group")) }
    }

    fn group_name(&mut self) -> PR<Vec<u16>> {
        let mut name = Vec::new();
        loop {
            match self.peek() {
                Some(0x3E) => {
                    self.pos += 1;
                    break;
                }
                Some(c)
                    if c == b'$' as u16
                        || c == b'_' as u16
                        || (c as u8 as u16 == c && (c as u8).is_ascii_alphanumeric())
                        || c > 0x7F =>
                {
                    name.push(c);
                    self.pos += 1;
                }
                _ => return Err(self.err("Invalid capture group name")),
            }
        }
        if name.is_empty() || (name[0] < 128 && (name[0] as u8).is_ascii_digit()) {
            return Err(self.err("Invalid capture group name"));
        }
        Ok(name)
    }

    /// Parses `{n}`, `{n,}` or `{n,m}` at the cursor without consuming it.
    fn try_quantifier_braces(&self) -> Option<(u32, Option<u32>, usize)> {
        let s = self.src;
        let mut i = self.pos;
        if s.get(i) != Some(&0x7B) {
            return None;
        }
        i += 1;
        let num = |i: &mut usize| -> Option<u32> {
            let st = *i;
            let mut v: u64 = 0;
            while let Some(&c) = s.get(*i) {
                if !(0x30..=0x39).contains(&c) {
                    break;
                }
                v = (v * 10 + (c - 0x30) as u64).min(u32::MAX as u64);
                *i += 1;
            }
            if *i == st { None } else { Some(v as u32) }
        };
        let min = num(&mut i)?;
        let max = if s.get(i) == Some(&0x2C) {
            i += 1;
            if s.get(i) == Some(&0x7D) { None } else { Some(num(&mut i)?) }
        } else {
            Some(min)
        };
        if s.get(i) != Some(&0x7D) {
            return None;
        }
        Some((min, max, i + 1 - self.pos))
    }

    fn quantifier(&mut self, atom: Node) -> PR<Node> {
        let (min, max) = match self.peek() {
            Some(0x2A) => {
                self.pos += 1;
                (0, None)
            }
            Some(0x2B) => {
                self.pos += 1;
                (1, None)
            }
            Some(0x3F) => {
                self.pos += 1;
                (0, Some(1))
            }
            Some(0x7B) => match self.try_quantifier_braces() {
                Some((min, max, len)) => {
                    self.pos += len;
                    if let Some(m) = max
                        && m < min
                    {
                        return Err(self.err("numbers out of order in {} quantifier"));
                    }
                    (min, max)
                }
                None => {
                    if self.unicode {
                        return Err(self.err("Incomplete quantifier"));
                    }
                    return Ok(atom);
                }
            },
            _ => return Ok(atom),
        };
        let greedy = !self.eat(b'?');
        Ok(Node::Repeat(Box::new(atom), min, max, greedy))
    }

    fn hex_digits(&mut self, n: usize) -> Option<u32> {
        let mut v = 0;
        for k in 0..n {
            v = v * 16 + hexv(self.peek_at(k)?)?;
        }
        self.pos += n;
        Some(v)
    }

    /// `\u` escapes: `\uXXXX`, a surrogate pair of them, or `\u{...}` in u-mode.
    fn unicode_escape(&mut self) -> Option<u32> {
        if self.unicode && self.peek() == Some(0x7B) {
            let save = self.pos;
            self.pos += 1;
            let mut v: u32 = 0;
            let mut any = false;
            while let Some(c) = self.peek() {
                if c == 0x7D {
                    break;
                }
                let d = hexv(c)?;
                v = v.saturating_mul(16).saturating_add(d);
                any = true;
                self.pos += 1;
            }
            if !any || !self.eat(b'}') || v > 0x10FFFF {
                self.pos = save;
                return None;
            }
            return Some(v);
        }
        let v = self.hex_digits(4)?;
        if self.unicode
            && (0xD800..0xDC00).contains(&v)
            && self.peek() == Some(0x5C)
            && self.peek_at(1) == Some(0x75)
        {
            let save = self.pos;
            self.pos += 2;
            match self.hex_digits(4) {
                Some(t) if (0xDC00..0xE000).contains(&t) => {
                    return Some(0x10000 + ((v - 0xD800) << 10) + (t - 0xDC00));
                }
                _ => self.pos = save,
            }
        }
        Some(v)
    }

    /// A character escape shared by atoms and classes; `\` is consumed.
    fn char_escape(&mut self, in_class: bool) -> PR<u32> {
        let Some(c) = self.next_cp() else { return Err(self.err("\\ at end of pattern")) };
        Ok(match c {
            0x74 => 9,
            0x6E => 10,
            0x76 => 11,
            0x66 => 12,
            0x72 => 13,
            0x30 if !self.peek().is_some_and(|d| (0x30..=0x39).contains(&d)) => 0,
            0x63 => match self.peek() {
                Some(l) if (l as u8 as u16 == l) && (l as u8).is_ascii_alphabetic() => {
                    self.pos += 1;
                    (l % 32) as u32
                }
                Some(l)
                    if in_class
                        && !self.unicode
                        && ((0x30..=0x39).contains(&l) || l == b'_' as u16) =>
                {
                    self.pos += 1;
                    (l % 32) as u32
                }
                _ => {
                    if self.unicode {
                        return Err(self.err("Invalid unicode escape"));
                    }
                    // Annex B: a lone `\c` is a backslash followed by `c`.
                    self.pos -= 1;
                    0x5C
                }
            },
            0x78 => match self.hex_digits(2) {
                Some(v) => v,
                None if self.unicode => return Err(self.err("Invalid escape")),
                None => 0x78,
            },
            0x75 => match self.unicode_escape() {
                Some(v) => v,
                None if self.unicode => return Err(self.err("Invalid Unicode escape")),
                None => 0x75,
            },
            0x30..=0x37 if !self.unicode => {
                // Annex B legacy octal escape.
                let mut v = c - 0x30;
                for _ in 0..2 {
                    match self.peek() {
                        Some(d)
                            if (0x30..=0x37).contains(&d) && v * 8 + (d as u32 - 0x30) <= 0xFF =>
                        {
                            v = v * 8 + (d as u32 - 0x30);
                            self.pos += 1;
                        }
                        _ => break,
                    }
                }
                v
            }
            0x2D if in_class => 0x2D,
            _ => {
                let syntax = c < 128 && b"^$\\.*+?()[]{}|/".contains(&(c as u8));
                if self.unicode && !syntax {
                    return Err(self.err("Invalid escape"));
                }
                c
            }
        })
    }

    fn atom_escape(&mut self) -> PR<Node> {
        self.pos += 1;
        let Some(c) = self.peek() else { return Err(self.err("\\ at end of pattern")) };
        if let Some(item) = self.class_escape()? {
            return Ok(Node::Class(Class { items: vec![item], negated: false }));
        }
        if (0x31..=0x39).contains(&c) {
            let save = self.pos;
            let mut n: usize = 0;
            while let Some(d) = self.peek() {
                if !(0x30..=0x39).contains(&d) {
                    break;
                }
                n = n.saturating_mul(10).saturating_add((d - 0x30) as usize);
                self.pos += 1;
            }
            if n <= self.total_groups {
                return Ok(Node::BackRef(n));
            }
            if self.unicode {
                return Err(self.err("Invalid escape"));
            }
            self.pos = save;
            if c >= 0x38 {
                self.pos += 1;
                return Ok(Node::Char(c as u32));
            }
        }
        if c == b'k' as u16 && (self.unicode || !self.names_absent()) {
            self.pos += 1;
            if !self.eat(b'<') {
                return Err(self.err("Invalid named reference"));
            }
            let name = self.group_name()?;
            return Ok(Node::NamedRef(name));
        }
        let v = self.char_escape(false)?;
        Ok(Node::Char(v))
    }

    /// Whether the pattern has no named groups (Annex B: `\k` is literal).
    fn names_absent(&self) -> bool {
        let s = self.src;
        !(0..s.len().saturating_sub(2)).any(|i| {
            s[i] == 0x28
                && s[i + 1] == 0x3F
                && s[i + 2] == 0x3C
                && !matches!(s.get(i + 3), Some(&0x3D) | Some(&0x21))
        })
    }

    /// `\d \D \w \W \s \S \p{..} \P{..}` at the cursor (after `\`).
    fn class_escape(&mut self) -> PR<Option<ClassItem>> {
        let Some(c) = self.peek() else { return Ok(None) };
        let item = match c {
            0x64 => ClassItem::Digit(false),
            0x44 => ClassItem::Digit(true),
            0x77 => ClassItem::Word(false),
            0x57 => ClassItem::Word(true),
            0x73 => ClassItem::Space(false),
            0x53 => ClassItem::Space(true),
            0x70 | 0x50 if self.unicode => {
                let neg = c == 0x50;
                self.pos += 1;
                if !self.eat(b'{') {
                    return Err(self.err("Invalid property name"));
                }
                let st = self.pos;
                while self.peek().is_some_and(|c| c != 0x7D) {
                    self.pos += 1;
                }
                let name = String::from_utf16_lossy(&self.src[st..self.pos]);
                if !self.eat(b'}') {
                    return Err(self.err("Invalid property name"));
                }
                let Some(p) = property(&name) else {
                    return Err(self.err("Invalid property name"));
                };
                return Ok(Some(ClassItem::Prop(p, neg)));
            }
            _ => return Ok(None),
        };
        self.pos += 1;
        Ok(Some(item))
    }

    fn class(&mut self) -> PR<Node> {
        self.pos += 1;
        let negated = self.eat(b'^');
        let mut items = Vec::new();
        loop {
            let Some(c) = self.peek() else { return Err(self.err("Unterminated character class")) };
            if c == 0x5D {
                self.pos += 1;
                break;
            }
            let lo = self.class_atom()?;
            if self.peek() == Some(0x2D) && self.peek_at(1).is_some_and(|c| c != 0x5D) {
                self.pos += 1;
                let hi = self.class_atom()?;
                match (lo, hi) {
                    (Err(a), Err(b)) => {
                        if a > b {
                            return Err(self.err("Range out of order in character class"));
                        }
                        items.push(ClassItem::Range(a, b));
                    }
                    (lo, hi) => {
                        if self.unicode {
                            return Err(self.err("Invalid character class"));
                        }
                        // Annex B: `[\d-z]` is the set plus `-` plus `z`.
                        for x in [lo, Err(0x2D), hi] {
                            match x {
                                Ok(i) => items.push(i),
                                Err(c) => items.push(ClassItem::Range(c, c)),
                            }
                        }
                    }
                }
            } else {
                match lo {
                    Ok(i) => items.push(i),
                    Err(c) => items.push(ClassItem::Range(c, c)),
                }
            }
        }
        Ok(Node::Class(Class { items, negated }))
    }

    /// One class atom: `Ok(set)` for an escape class, `Err(char)` for a character.
    fn class_atom(&mut self) -> PR<Result<ClassItem, u32>> {
        if self.peek() == Some(0x5C) {
            self.pos += 1;
            if let Some(i) = self.class_escape()? {
                return Ok(Ok(i));
            }
            if self.peek() == Some(0x62) {
                self.pos += 1;
                return Ok(Err(8));
            }
            if self.unicode && self.peek() == Some(0x2D) {
                self.pos += 1;
                return Ok(Err(0x2D));
            }
            if !self.unicode && self.peek().is_some_and(|d| (0x38..=0x39).contains(&d)) {
                let d = self.peek().unwrap_or(0);
                self.pos += 1;
                return Ok(Err(d as u32));
            }
            if !self.unicode && self.peek() == Some(b'k' as u16) {
                self.pos += 1;
                return Ok(Err(b'k' as u32));
            }
            return Ok(Err(self.char_escape(true)?));
        }
        Ok(Err(self.next_cp().unwrap_or(0)))
    }
}

fn hexv(c: u16) -> Option<u32> {
    match c {
        0x30..=0x39 => Some((c - 0x30) as u32),
        0x41..=0x46 => Some((c - 0x41 + 10) as u32),
        0x61..=0x66 => Some((c - 0x61 + 10) as u32),
        _ => None,
    }
}

fn property(name: &str) -> Option<Prop> {
    let (key, value) = match name.split_once('=') {
        Some((k, v)) => (k, v),
        None => ("", name),
    };
    if key == "Script" || key == "sc" || key == "Script_Extensions" || key == "scx" {
        return Some(match value {
            "Latin" | "Latn" => Prop::Latin,
            "Greek" | "Grek" => Prop::Greek,
            "Cyrillic" | "Cyrl" => Prop::Cyrillic,
            "Han" | "Hani" => Prop::Han,
            "Hiragana" | "Hira" => Prop::Hiragana,
            "Katakana" | "Kana" => Prop::Katakana,
            "Arabic" | "Arab" => Prop::Arabic,
            "Hebrew" | "Hebr" => Prop::Hebrew,
            _ => return None,
        });
    }
    if !key.is_empty() && key != "General_Category" && key != "gc" {
        return None;
    }
    Some(match value {
        "Any" | "Assigned" => Prop::Any,
        "ASCII" => Prop::Ascii,
        "L" | "Letter" => Prop::Letter,
        "Lu" | "Uppercase_Letter" => Prop::Upper,
        "Ll" | "Lowercase_Letter" => Prop::Lower,
        "Uppercase" => Prop::Upper,
        "Lowercase" => Prop::Lower,
        "N" | "Number" => Prop::Number,
        "Nd" | "Decimal_Number" | "digit" => Prop::Digit,
        "P" | "Punctuation" | "punct" => Prop::Punct,
        "S" | "Symbol" => Prop::Symbol,
        "White_Space" | "space" | "Zs" | "Space_Separator" => Prop::Space,
        "Alphabetic" | "Alpha" => Prop::Alphabetic,
        "Emoji" | "Emoji_Presentation" | "Extended_Pictographic" => Prop::Emoji,
        _ => return None,
    })
}

fn prop_has(p: Prop, c: u32) -> bool {
    let ch = char::from_u32(c);
    match p {
        Prop::Any => true,
        Prop::Ascii => c < 128,
        Prop::Letter | Prop::Alphabetic => ch.is_some_and(|c| c.is_alphabetic()),
        Prop::Upper => ch.is_some_and(|c| c.is_uppercase()),
        Prop::Lower => ch.is_some_and(|c| c.is_lowercase()),
        Prop::Number => ch.is_some_and(|c| c.is_numeric()),
        Prop::Digit => ch.is_some_and(|c| {
            c.is_numeric() && c.is_ascii_digit()
                || ('\u{660}'..='\u{669}').contains(&c)
                || ('\u{FF10}'..='\u{FF19}').contains(&c)
        }),
        Prop::Punct => {
            (c < 128 && (c as u8).is_ascii_punctuation() && !b"$+<=>^`|~".contains(&(c as u8)))
                || (0x2010..=0x2027).contains(&c)
                || (0x2030..=0x205E).contains(&c)
                || (0x3001..=0x3003).contains(&c)
                || matches!(c, 0xA1 | 0xA7 | 0xAB | 0xB6 | 0xB7 | 0xBB | 0xBF)
        }
        Prop::Symbol => {
            (c < 128 && b"$+<=>^`|~".contains(&(c as u8)))
                || matches!(c, 0xA2..=0xA6 | 0xA8 | 0xA9 | 0xAC | 0xAE..=0xB1 | 0xB4 | 0xD7 | 0xF7)
                || (0x2190..=0x23FF).contains(&c)
                || (0x20A0..=0x20C0).contains(&c)
        }
        Prop::Space => is_space(c),
        Prop::Emoji => {
            (0x1F300..=0x1FAFF).contains(&c)
                || (0x2600..=0x27BF).contains(&c)
                || (0x1F000..=0x1F2FF).contains(&c)
                || matches!(
                    c,
                    0xA9 | 0xAE
                        | 0x203C
                        | 0x2049
                        | 0x2122
                        | 0x2139
                        | 0x231A
                        | 0x231B
                        | 0x2328
                        | 0x23CF
                        | 0x2B50
                        | 0x2B55
                )
        }
        Prop::Latin => {
            ch.is_some_and(|ch| ch.is_alphabetic())
                && (c < 0x250
                    || (0x1E00..=0x1EFF).contains(&c)
                    || (0x2C60..=0x2C7F).contains(&c)
                    || (0xA720..=0xA7FF).contains(&c)
                    || (0xFF21..=0xFF5A).contains(&c))
        }
        Prop::Greek => (0x370..=0x3FF).contains(&c) || (0x1F00..=0x1FFF).contains(&c),
        Prop::Cyrillic => {
            (0x400..=0x52F).contains(&c)
                || (0x2DE0..=0x2DFF).contains(&c)
                || (0xA640..=0xA69F).contains(&c)
        }
        Prop::Han => {
            (0x4E00..=0x9FFF).contains(&c)
                || (0x3400..=0x4DBF).contains(&c)
                || (0x20000..=0x2FA1F).contains(&c)
                || (0xF900..=0xFAFF).contains(&c)
                || matches!(c, 0x3005 | 0x3007)
        }
        Prop::Hiragana => (0x3041..=0x309F).contains(&c),
        Prop::Katakana => {
            (0x30A0..=0x30FF).contains(&c)
                || (0x31F0..=0x31FF).contains(&c)
                || (0xFF66..=0xFF9D).contains(&c)
        }
        Prop::Arabic => {
            (0x600..=0x6FF).contains(&c)
                || (0x750..=0x77F).contains(&c)
                || (0xFB50..=0xFDFF).contains(&c)
                || (0xFE70..=0xFEFF).contains(&c)
        }
        Prop::Hebrew => (0x591..=0x5FF).contains(&c) || (0xFB1D..=0xFB4F).contains(&c),
    }
}

pub fn is_space(c: u32) -> bool {
    matches!(c, 9..=13 | 0x20 | 0xA0 | 0x1680 | 0x2000..=0x200A | 0x2028 | 0x2029 | 0x202F | 0x205F | 0x3000 | 0xFEFF)
}

fn is_word(c: u32) -> bool {
    c < 128 && ((c as u8).is_ascii_alphanumeric() || c == b'_' as u32)
}

fn is_line_term(c: u32) -> bool {
    matches!(c, 10 | 13 | 0x2028 | 0x2029)
}

/// Case folding for `i`: Canonicalize (22.2.2.7.3), simplified to simple
/// case mappings.
fn canon(c: u32, unicode: bool) -> u32 {
    let Some(ch) = char::from_u32(c) else { return c };
    if unicode {
        // Simple case folding: lower-case of the upper-case form.
        let mut l = ch.to_lowercase();
        return match (l.next(), l.next()) {
            (Some(x), None) => x as u32,
            _ => c,
        };
    }
    if c < 128 {
        return (ch.to_ascii_uppercase()) as u32;
    }
    let mut u = ch.to_uppercase();
    match (u.next(), u.next()) {
        (Some(x), None) => {
            let x = x as u32;
            // Never map a non-ASCII character to ASCII.
            if x < 128 { c } else { x }
        }
        _ => c,
    }
}

// ---- compiler ----

struct Compiler<'a> {
    prog: Vec<Inst>,
    classes: Vec<Class>,
    regs: usize,
    unicode: bool,
    names: &'a [(Vec<u16>, usize)],
}

impl Compiler<'_> {
    fn here(&self) -> u32 {
        self.prog.len() as u32
    }

    fn emit(&mut self, i: Inst) -> PR<u32> {
        if self.prog.len() >= MAX_PROG {
            return Err("Invalid regular expression: too large".into());
        }
        self.prog.push(i);
        Ok(self.here() - 1)
    }

    fn node(&mut self, n: &Node) -> PR<()> {
        match n {
            Node::Empty => {}
            Node::Char(c) => {
                if *c > 0xFFFF && !self.unicode {
                    let v = *c - 0x10000;
                    self.emit(Inst::Char(0xD800 + (v >> 10)))?;
                    self.emit(Inst::Char(0xDC00 + (v & 0x3FF)))?;
                } else {
                    self.emit(Inst::Char(*c))?;
                }
            }
            Node::Any => {
                self.emit(Inst::Any)?;
            }
            Node::Class(c) => {
                self.classes.push(c.clone());
                self.emit(Inst::Class(self.classes.len() as u32 - 1))?;
            }
            Node::Start => {
                self.emit(Inst::Start)?;
            }
            Node::End => {
                self.emit(Inst::End)?;
            }
            Node::WordB(b) => {
                self.emit(Inst::WordB(*b))?;
            }
            Node::Group(d, idx) => {
                if let Some(i) = idx {
                    self.emit(Inst::Save(*i as u32 * 2))?;
                    self.node(d)?;
                    self.emit(Inst::Save(*i as u32 * 2 + 1))?;
                } else {
                    self.node(d)?;
                }
            }
            Node::Look(d, ahead, neg) => {
                let at = self.emit(Inst::Look(*ahead, *neg, 0))?;
                self.node(d)?;
                self.emit(Inst::Succeed)?;
                let end = self.here();
                self.prog[at as usize] = Inst::Look(*ahead, *neg, end);
            }
            Node::BackRef(i) => {
                self.emit(Inst::BackRef(*i as u32))?;
            }
            Node::NamedRef(name) => {
                let Some((_, i)) = self.names.iter().find(|(n, _)| n == name) else {
                    return Err(
                        "Invalid regular expression: invalid named capture referenced".into()
                    );
                };
                self.emit(Inst::BackRef(*i as u32))?;
            }
            Node::Concat(v) => {
                for x in v {
                    self.node(x)?;
                }
            }
            Node::Alt(v) => {
                let mut jumps = Vec::new();
                for (k, x) in v.iter().enumerate() {
                    if k + 1 < v.len() {
                        let split = self.emit(Inst::Split(0, 0))?;
                        self.node(x)?;
                        jumps.push(self.emit(Inst::Jmp(0))?);
                        let next = self.here();
                        self.prog[split as usize] = Inst::Split(split + 1, next);
                    } else {
                        self.node(x)?;
                    }
                }
                let end = self.here();
                for j in jumps {
                    self.prog[j as usize] = Inst::Jmp(end);
                }
            }
            Node::Repeat(body, min, max, greedy) => self.repeat(body, *min, *max, *greedy)?,
        }
        Ok(())
    }

    fn repeat(&mut self, body: &Node, min: u32, max: Option<u32>, greedy: bool) -> PR<()> {
        let (g0, g1) = group_range(body);
        let clear = |c: &mut Self| -> PR<()> {
            if g1 > g0 {
                c.emit(Inst::ClearCaps(g0 as u32, g1 as u32))?;
            }
            Ok(())
        };
        // Large finite counts would blow up the program.
        let copies = min as u64 + max.map(|m| (m - min) as u64).unwrap_or(1);
        if copies > 1000 {
            return Err("Invalid regular expression: quantifier too large".into());
        }
        for _ in 0..min {
            clear(self)?;
            self.node(body)?;
        }
        match max {
            None => {
                let reg = self.regs as u32;
                self.regs += 1;
                let top = self.emit(Inst::Split(0, 0))?;
                self.emit(Inst::Mark(reg))?;
                clear(self)?;
                self.node(body)?;
                self.emit(Inst::Check(reg))?;
                self.emit(Inst::Jmp(top))?;
                let end = self.here();
                self.prog[top as usize] =
                    if greedy { Inst::Split(top + 1, end) } else { Inst::Split(end, top + 1) };
            }
            Some(m) => {
                let mut splits = Vec::new();
                for _ in min..m {
                    splits.push(self.emit(Inst::Split(0, 0))?);
                    clear(self)?;
                    self.node(body)?;
                }
                let end = self.here();
                for s in splits {
                    self.prog[s as usize] =
                        if greedy { Inst::Split(s + 1, end) } else { Inst::Split(end, s + 1) };
                }
            }
        }
        Ok(())
    }
}

/// The capture groups inside a node: `from..to`.
fn group_range(n: &Node) -> (usize, usize) {
    let mut lo = usize::MAX;
    let mut hi = 0;
    fn walk(n: &Node, lo: &mut usize, hi: &mut usize) {
        match n {
            Node::Group(d, idx) => {
                if let Some(i) = idx {
                    *lo = (*lo).min(*i);
                    *hi = (*hi).max(*i + 1);
                }
                walk(d, lo, hi);
            }
            Node::Look(d, ..) | Node::Repeat(d, ..) => walk(d, lo, hi),
            Node::Concat(v) | Node::Alt(v) => v.iter().for_each(|x| walk(x, lo, hi)),
            _ => {}
        }
    }
    walk(n, &mut lo, &mut hi);
    if lo == usize::MAX { (0, 0) } else { (lo, hi) }
}

// ---- the machine ----

enum Back {
    /// Try `pc` at `pos`.
    Branch(u32, usize),
    /// Restore capture `slot` to the old value.
    Cap(u32, Option<usize>),
    /// Restore register `n`.
    Reg(u32, usize),
}

struct Machine<'a> {
    re: &'a Regex,
    input: &'a [u16],
    caps: Captures,
    regs: Vec<usize>,
    budget: &'a mut u64,
}

impl Machine<'_> {
    fn unicode(&self) -> bool {
        self.re.flags.full_unicode()
    }

    /// The character at `pos` and its length in units.
    fn read(&self, pos: usize) -> Option<(u32, usize)> {
        let u = *self.input.get(pos)?;
        if self.unicode()
            && is_lead(u)
            && let Some(&t) = self.input.get(pos + 1)
            && is_trail(t)
        {
            return Some((0x10000 + (((u as u32) - 0xD800) << 10) + ((t as u32) - 0xDC00), 2));
        }
        Some((u as u32, 1))
    }

    fn read_back(&self, pos: usize) -> Option<u32> {
        if pos == 0 {
            return None;
        }
        let u = self.input[pos - 1];
        if self.unicode() && is_trail(u) && pos >= 2 && is_lead(self.input[pos - 2]) {
            return self.read(pos - 2).map(|r| r.0);
        }
        Some(u as u32)
    }

    fn class_has(&self, cls: &Class, c: u32) -> bool {
        let ic = self.re.flags.ignore_case;
        let uni = self.unicode();
        let test = |c: u32| {
            cls.items.iter().any(|it| match *it {
                ClassItem::Range(a, b) => a <= c && c <= b,
                ClassItem::Digit(n) => (0x30..=0x39).contains(&c) != n,
                ClassItem::Word(n) => is_word(c) != n,
                ClassItem::Space(n) => is_space(c) != n,
                ClassItem::Prop(p, n) => prop_has(p, c) != n,
            })
        };
        let mut hit = test(c);
        if !hit && ic {
            let k = canon(c, uni);
            hit = test(k);
            if !hit && let Some(ch) = char::from_u32(c) {
                let mut lo = ch.to_lowercase();
                if let (Some(x), None) = (lo.next(), lo.next()) {
                    hit = test(x as u32);
                }
                if !hit {
                    let mut up = ch.to_uppercase();
                    if let (Some(x), None) = (up.next(), up.next()) {
                        hit = test(x as u32);
                    }
                }
            }
        }
        hit != cls.negated
    }

    fn eq_char(&self, a: u32, b: u32) -> bool {
        a == b
            || (self.re.flags.ignore_case && canon(a, self.unicode()) == canon(b, self.unicode()))
    }

    /// Runs from `pc` at `pos` until a `Succeed` (at `need` when given).
    fn run(&mut self, pc: u32, pos: usize, need: Option<usize>) -> Result<bool, Timeout> {
        let mut stack: Vec<Back> = Vec::new();
        let mut pc = pc as usize;
        let mut pos = pos;
        let prog = &self.re.prog;
        loop {
            if *self.budget == 0 {
                return Err(Timeout);
            }
            *self.budget -= 1;
            let ok = match prog[pc] {
                Inst::Char(c) => match self.read(pos) {
                    Some((x, n)) if self.eq_char(x, c) => {
                        pos += n;
                        pc += 1;
                        true
                    }
                    _ => false,
                },
                Inst::Any => match self.read(pos) {
                    Some((x, n)) if self.re.flags.dot_all || !is_line_term(x) => {
                        pos += n;
                        pc += 1;
                        true
                    }
                    _ => false,
                },
                Inst::Class(k) => match self.read(pos) {
                    Some((x, n)) if self.class_has(&self.re.classes[k as usize], x) => {
                        pos += n;
                        pc += 1;
                        true
                    }
                    _ => false,
                },
                Inst::Start => {
                    let ok = pos == 0
                        || (self.re.flags.multiline && is_line_term(self.input[pos - 1] as u32));
                    pc += 1;
                    ok
                }
                Inst::End => {
                    let ok = pos == self.input.len()
                        || (self.re.flags.multiline && is_line_term(self.input[pos] as u32));
                    pc += 1;
                    ok
                }
                Inst::WordB(want) => {
                    let a = self.read_back(pos).is_some_and(is_word);
                    let b = self.read(pos).is_some_and(|(c, _)| is_word(c));
                    pc += 1;
                    (a != b) == want
                }
                Inst::Split(x, y) => {
                    stack.push(Back::Branch(y, pos));
                    pc = x as usize;
                    true
                }
                Inst::Jmp(x) => {
                    pc = x as usize;
                    true
                }
                Inst::Save(s) => {
                    stack.push(Back::Cap(s, self.caps[s as usize]));
                    self.caps[s as usize] = Some(pos);
                    pc += 1;
                    true
                }
                Inst::ClearCaps(a, b) => {
                    for g in a..b {
                        for s in [g * 2, g * 2 + 1] {
                            stack.push(Back::Cap(s, self.caps[s as usize]));
                            self.caps[s as usize] = None;
                        }
                    }
                    pc += 1;
                    true
                }
                Inst::Mark(r) => {
                    stack.push(Back::Reg(r, self.regs[r as usize]));
                    self.regs[r as usize] = pos;
                    pc += 1;
                    true
                }
                Inst::Check(r) => {
                    pc += 1;
                    self.regs[r as usize] != pos
                }
                Inst::BackRef(g) => {
                    let (s, t) = (
                        self.caps.get(g as usize * 2).copied().flatten(),
                        self.caps.get(g as usize * 2 + 1).copied().flatten(),
                    );
                    pc += 1;
                    match (s, t) {
                        (Some(s), Some(t)) if t >= s => {
                            let len = t - s;
                            if pos + len > self.input.len() {
                                false
                            } else {
                                let ok = (0..len).all(|k| {
                                    self.eq_char(
                                        self.input[s + k] as u32,
                                        self.input[pos + k] as u32,
                                    )
                                });
                                if ok {
                                    pos += len;
                                }
                                ok
                            }
                        }
                        _ => true,
                    }
                }
                Inst::Look(ahead, neg, end) => {
                    let saved = self.caps.clone();
                    let saved_regs = self.regs.clone();
                    let found = if ahead {
                        self.run(pc as u32 + 1, pos, None)?
                    } else {
                        let mut f = false;
                        for k in (0..=pos).rev() {
                            if self.run(pc as u32 + 1, k, Some(pos))? {
                                f = true;
                                break;
                            }
                        }
                        f
                    };
                    self.regs = saved_regs;
                    if neg || !found {
                        self.caps = saved;
                    } else {
                        // Keep the captures; undo them on backtracking.
                        for (i, old) in saved.into_iter().enumerate() {
                            if old != self.caps[i] {
                                stack.push(Back::Cap(i as u32, old));
                            }
                        }
                    }
                    pc = end as usize;
                    found != neg
                }
                Inst::Succeed => {
                    if need.is_none_or(|n| n == pos) {
                        return Ok(true);
                    }
                    false
                }
            };
            if ok {
                continue;
            }
            // Backtrack.
            loop {
                match stack.pop() {
                    None => return Ok(false),
                    Some(Back::Cap(s, v)) => self.caps[s as usize] = v,
                    Some(Back::Reg(r, v)) => self.regs[r as usize] = v,
                    Some(Back::Branch(p, at)) => {
                        pc = p as usize;
                        pos = at;
                        break;
                    }
                }
            }
        }
    }
}
