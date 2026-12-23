//! Tokens of ECMAScript source text (ECMA-262, clause 12).
//!
//! The lexer does not know on its own whether `/` starts a regular
//! expression or a division, or whether `}` closes a block or continues a
//! template literal: the parser tells it, by asking again from the token's
//! start with [`Lexer::rescan_regex`] or [`Lexer::rescan_template`].

use alloc::string::String;
use alloc::vec::Vec;

use crate::str::JsStr;

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    /// An identifier name (keywords are identifiers too; the parser decides).
    Ident(JsStr),
    /// A private name `#x` (without the `#`).
    Private(JsStr),
    Num(f64),
    BigInt(JsStr),
    Str(JsStr),
    /// A template part: cooked text (None when it has an invalid escape),
    /// raw text, and whether it ends the template (`` ` ``) or not (`${`).
    Template(Option<JsStr>, JsStr, bool),
    Regex(JsStr, JsStr),
    Punct(&'static str),
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    /// Start and end offsets in the source (in chars).
    pub start: usize,
    pub end: usize,
    /// A line terminator came between the previous token and this one.
    pub nl_before: bool,
    /// An identifier written with a `\u` escape (cannot be a keyword).
    pub escaped: bool,
}

pub struct Lexer {
    src: Vec<char>,
    pos: usize,
    pub line_starts: Vec<usize>,
}

/// Longest first, so that the first match is the right one.
const PUNCTS: &[&str] = &[
    ">>>=", "...", "===", "!==", "**=", "<<=", ">>=", ">>>", "&&=", "||=", "??=", "=>", "==", "!=",
    "<=", ">=", "&&", "||", "??", "?.", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
    "<<", ">>", "**", "{", "}", "(", ")", "[", "]", ";", ",", "<", ">", "+", "-", "*", "/", "%",
    "&", "|", "^", "!", "~", "?", ":", "=", ".", "@",
];

pub fn is_id_start(c: char) -> bool {
    c.is_alphabetic() || c == '$' || c == '_'
}

pub fn is_id_part(c: char) -> bool {
    c.is_alphanumeric() || c == '$' || c == '_' || c == '\u{200c}' || c == '\u{200d}'
}

fn is_line_term(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

pub fn is_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\u{b}' | '\u{c}' | ' ' | '\u{a0}' | '\u{feff}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{202f}' | '\u{205f}' | '\u{3000}'
    )
}

fn push_char(out: &mut Vec<u16>, c: char) {
    let mut b = [0u16; 2];
    out.extend_from_slice(c.encode_utf16(&mut b));
}

impl Lexer {
    pub fn new(src: &str) -> Lexer {
        let src: Vec<char> = src.chars().collect();
        let mut line_starts = alloc::vec![0];
        for (i, &c) in src.iter().enumerate() {
            if c == '\n' {
                line_starts.push(i + 1);
            }
        }
        Lexer { src, pos: 0, line_starts }
    }

    /// The 1-based line of a source offset.
    pub fn line_of(&self, pos: usize) -> usize {
        match self.line_starts.binary_search(&pos) {
            Ok(i) => i + 1,
            Err(i) => i,
        }
    }

    fn peek(&self, n: usize) -> char {
        *self.src.get(self.pos + n).unwrap_or(&'\0')
    }

    fn at_end(&self) -> bool {
        self.pos >= self.src.len()
    }

    /// Skips white space and comments; returns whether a line ended.
    fn skip_trivia(&mut self) -> Result<bool, String> {
        let mut nl = false;
        loop {
            if self.at_end() {
                return Ok(nl);
            }
            let c = self.peek(0);
            if is_line_term(c) {
                nl = true;
                self.pos += 1;
            } else if is_space(c) {
                self.pos += 1;
            } else if c == '/' && self.peek(1) == '/' {
                while !self.at_end() && !is_line_term(self.peek(0)) {
                    self.pos += 1;
                }
            } else if c == '/' && self.peek(1) == '*' {
                self.pos += 2;
                loop {
                    if self.at_end() {
                        return Err("unterminated comment".into());
                    }
                    if self.peek(0) == '*' && self.peek(1) == '/' {
                        self.pos += 2;
                        break;
                    }
                    if is_line_term(self.peek(0)) {
                        nl = true;
                    }
                    self.pos += 1;
                }
            } else if (c == '<'
                && self.peek(1) == '!'
                && self.peek(2) == '-'
                && self.peek(3) == '-')
                || (c == '-' && self.peek(1) == '-' && self.peek(2) == '>' && (nl || self.pos == 0))
                || (c == '#' && self.pos == 0 && self.peek(1) == '!')
            {
                // HTML-like comments (Annex B), still found in old pages, and `#!`.
                while !self.at_end() && !is_line_term(self.peek(0)) {
                    self.pos += 1;
                }
            } else {
                return Ok(nl);
            }
        }
    }

    /// The next token; `/` is always a punctuator here.
    pub fn next_token(&mut self) -> Result<Token, String> {
        let nl = self.skip_trivia()?;
        let start = self.pos;
        let mut escaped = false;
        let tok = if self.at_end() {
            Tok::Eof
        } else {
            let c = self.peek(0);
            if is_id_start(c) || c == '\\' {
                let (name, esc) = self.ident_name()?;
                escaped = esc;
                Tok::Ident(name)
            } else if c == '#' {
                self.pos += 1;
                let (name, _) = self.ident_name()?;
                Tok::Private(name)
            } else if c.is_ascii_digit() || (c == '.' && self.peek(1).is_ascii_digit()) {
                self.number()?
            } else if c == '"' || c == '\'' {
                self.string(c)?
            } else if c == '`' {
                self.pos += 1;
                self.template()?
            } else {
                self.punct()?
            }
        };
        Ok(Token { tok, start, end: self.pos, nl_before: nl, escaped })
    }

    fn punct(&mut self) -> Result<Tok, String> {
        for p in PUNCTS {
            let n = p.chars().count();
            if p.chars().enumerate().all(|(i, c)| self.peek(i) == c) {
                // `?.` followed by a digit is `?` then a number (`a?.5:b`).
                if *p == "?." && self.peek(2).is_ascii_digit() {
                    continue;
                }
                self.pos += n;
                return Ok(Tok::Punct(p));
            }
        }
        Err(alloc::format!("unexpected character '{}'", self.peek(0)))
    }

    fn unicode_escape(&mut self) -> Result<u32, String> {
        // After `\u`.
        if self.peek(0) == '{' {
            self.pos += 1;
            let mut v: u32 = 0;
            let mut n = 0;
            while self.peek(0) != '}' {
                let d = self.peek(0).to_digit(16).ok_or("bad unicode escape")?;
                v = v.checked_mul(16).ok_or("bad unicode escape")? + d;
                if v > 0x10ffff {
                    return Err("bad unicode escape".into());
                }
                self.pos += 1;
                n += 1;
            }
            if n == 0 {
                return Err("bad unicode escape".into());
            }
            self.pos += 1;
            Ok(v)
        } else {
            let mut v = 0;
            for _ in 0..4 {
                let d = self.peek(0).to_digit(16).ok_or("bad unicode escape")?;
                v = v * 16 + d;
                self.pos += 1;
            }
            Ok(v)
        }
    }

    fn ident_name(&mut self) -> Result<(JsStr, bool), String> {
        let mut out = Vec::new();
        let mut escaped = false;
        let mut first = true;
        loop {
            let c = self.peek(0);
            if c == '\\' && self.peek(1) == 'u' {
                self.pos += 2;
                let v = self.unicode_escape()?;
                let ch = char::from_u32(v).ok_or("bad identifier escape")?;
                if !(if first { is_id_start(ch) } else { is_id_part(ch) }) {
                    return Err("bad identifier escape".into());
                }
                push_char(&mut out, ch);
                escaped = true;
            } else if !self.at_end() && (if first { is_id_start(c) } else { is_id_part(c) }) {
                push_char(&mut out, c);
                self.pos += 1;
            } else {
                break;
            }
            first = false;
        }
        if out.is_empty() {
            return Err("expected an identifier".into());
        }
        Ok((JsStr::from_units(out), escaped))
    }

    fn digits(&mut self, radix: u32, out: &mut String) -> Result<(), String> {
        let mut last_sep = true;
        while !self.at_end() {
            let c = self.peek(0);
            if c == '_' {
                if last_sep || !self.peek(1).is_digit(radix) {
                    return Err("bad numeric separator".into());
                }
                last_sep = true;
                self.pos += 1;
            } else if c.is_digit(radix) {
                out.push(c);
                last_sep = false;
                self.pos += 1;
            } else {
                break;
            }
        }
        Ok(())
    }

    fn number(&mut self) -> Result<Tok, String> {
        let c = self.peek(0);
        let n = self.peek(1).to_ascii_lowercase();
        if c == '0' && (n == 'x' || n == 'o' || n == 'b') {
            self.pos += 2;
            let radix = match n {
                'x' => 16,
                'o' => 8,
                _ => 2,
            };
            let mut s = String::new();
            self.digits(radix, &mut s)?;
            if s.is_empty() {
                return Err("missing digits".into());
            }
            if self.peek(0) == 'n' {
                self.pos += 1;
                return Ok(Tok::BigInt(JsStr::from(alloc::format!("0{n}{s}").as_str())));
            }
            self.after_number()?;
            return Ok(Tok::Num(crate::number::parse_radix(&s, radix)));
        }
        let mut s = String::new();
        // Legacy octal (`017`) in sloppy code.
        if c == '0' && self.peek(1).is_ascii_digit() {
            let save = self.pos;
            self.digits(10, &mut s)?;
            if s.chars().all(|d| d < '8') && self.peek(0) != '.' {
                self.after_number()?;
                return Ok(Tok::Num(crate::number::parse_radix(&s, 8)));
            }
            self.pos = save;
            s.clear();
        }
        self.digits(10, &mut s)?;
        if self.peek(0) == 'n' {
            self.pos += 1;
            return Ok(Tok::BigInt(JsStr::from(s.as_str())));
        }
        if self.peek(0) == '.' {
            self.pos += 1;
            s.push('.');
            self.digits(10, &mut s)?;
        }
        if self.peek(0) == 'e' || self.peek(0) == 'E' {
            let save = self.pos;
            self.pos += 1;
            let mut e = String::from("e");
            if self.peek(0) == '+' || self.peek(0) == '-' {
                e.push(self.peek(0));
                self.pos += 1;
            }
            let before = e.len();
            self.digits(10, &mut e)?;
            if e.len() == before {
                self.pos = save;
                return Err("missing exponent".into());
            }
            s.push_str(&e);
        }
        self.after_number()?;
        if s.starts_with('.') {
            s.insert(0, '0');
        }
        if s.ends_with('.') {
            s.push('0');
        }
        Ok(Tok::Num(s.parse::<f64>().map_err(|_| "bad number")?))
    }

    fn after_number(&self) -> Result<(), String> {
        let c = self.peek(0);
        if !self.at_end() && (is_id_start(c) || c.is_ascii_digit()) {
            return Err("identifier directly after number".into());
        }
        Ok(())
    }

    /// An escape after `\` in a string or template. Returns false for an
    /// escape that is not valid in a template (only allowed raw).
    fn escape(&mut self, out: &mut Vec<u16>, template: bool) -> Result<bool, String> {
        let c = self.peek(0);
        self.pos += 1;
        match c {
            'n' => out.push(10),
            't' => out.push(9),
            'r' => out.push(13),
            'b' => out.push(8),
            'f' => out.push(12),
            'v' => out.push(11),
            '0' if !self.peek(0).is_ascii_digit() => out.push(0),
            '0'..='7' => {
                if template {
                    return Ok(false);
                }
                let mut v = c.to_digit(8).unwrap_or(0);
                let max = if c <= '3' { 2 } else { 1 };
                for _ in 0..max {
                    match self.peek(0).to_digit(8) {
                        Some(d) => {
                            v = v * 8 + d;
                            self.pos += 1;
                        }
                        None => break,
                    }
                }
                out.push(v as u16);
            }
            '8' | '9' => {
                if template {
                    return Ok(false);
                }
                out.push(c as u16);
            }
            'x' => {
                let a = self.peek(0).to_digit(16);
                let b = self.peek(1).to_digit(16);
                match (a, b) {
                    (Some(a), Some(b)) => {
                        self.pos += 2;
                        out.push((a * 16 + b) as u16);
                    }
                    _ if template => return Ok(false),
                    _ => return Err("bad hex escape".into()),
                }
            }
            'u' => {
                let save = self.pos;
                match self.unicode_escape() {
                    Ok(v) if v > 0xffff => {
                        let ch = char::from_u32(v).ok_or("bad unicode escape")?;
                        push_char(out, ch);
                    }
                    Ok(v) => out.push(v as u16),
                    Err(e) => {
                        if template {
                            self.pos = save;
                            return Ok(false);
                        }
                        return Err(e);
                    }
                }
            }
            '\r' => {
                if self.peek(0) == '\n' {
                    self.pos += 1;
                }
            }
            '\n' | '\u{2028}' | '\u{2029}' => {}
            '\0' if self.at_end() => return Err("unterminated string".into()),
            c => push_char(out, c),
        }
        Ok(true)
    }

    fn string(&mut self, q: char) -> Result<Tok, String> {
        self.pos += 1;
        let mut out = Vec::new();
        loop {
            if self.at_end() {
                return Err("unterminated string".into());
            }
            let c = self.peek(0);
            if c == q {
                self.pos += 1;
                break;
            }
            if c == '\n' || c == '\r' {
                return Err("unterminated string".into());
            }
            self.pos += 1;
            if c == '\\' {
                self.escape(&mut out, false)?;
            } else {
                push_char(&mut out, c);
            }
        }
        Ok(Tok::Str(JsStr::from_units(out)))
    }

    /// A template part, after `` ` `` or `}`.
    fn template(&mut self) -> Result<Tok, String> {
        let mut cooked = Vec::new();
        let mut raw = Vec::new();
        let mut valid = true;
        loop {
            if self.at_end() {
                return Err("unterminated template".into());
            }
            let c = self.peek(0);
            if c == '`' {
                self.pos += 1;
                let cooked = valid.then(|| JsStr::from_units(cooked));
                return Ok(Tok::Template(cooked, JsStr::from_units(raw), true));
            }
            if c == '$' && self.peek(1) == '{' {
                self.pos += 2;
                let cooked = valid.then(|| JsStr::from_units(cooked));
                return Ok(Tok::Template(cooked, JsStr::from_units(raw), false));
            }
            self.pos += 1;
            if c == '\\' {
                let start = self.pos;
                if !self.escape(&mut cooked, true)? {
                    valid = false;
                    // Skip the bad escape's character so the raw text keeps it.
                    if self.pos == start {
                        self.pos += 1;
                    }
                }
                raw.push('\\' as u16);
                for i in start..self.pos {
                    let ch = self.src[i];
                    push_char(&mut raw, if ch == '\r' { '\n' } else { ch });
                }
            } else if c == '\r' {
                // CR and CRLF become LF in both cooked and raw text.
                if self.peek(0) == '\n' {
                    self.pos += 1;
                }
                cooked.push(10);
                raw.push(10);
            } else {
                push_char(&mut cooked, c);
                push_char(&mut raw, c);
            }
        }
    }

    /// Rescans from `start` (a `/` or `/=` token) as a regular expression.
    pub fn rescan_regex(&mut self, start: usize, nl: bool) -> Result<Token, String> {
        self.pos = start + 1;
        let mut body = Vec::new();
        let mut in_class = false;
        loop {
            if self.at_end() || is_line_term(self.peek(0)) {
                return Err("unterminated regular expression".into());
            }
            let c = self.peek(0);
            self.pos += 1;
            if c == '\\' {
                push_char(&mut body, c);
                if self.at_end() || is_line_term(self.peek(0)) {
                    return Err("unterminated regular expression".into());
                }
                push_char(&mut body, self.peek(0));
                self.pos += 1;
                continue;
            }
            if c == '[' {
                in_class = true;
            } else if c == ']' {
                in_class = false;
            } else if c == '/' && !in_class {
                break;
            }
            push_char(&mut body, c);
        }
        let mut flags = Vec::new();
        while !self.at_end() && is_id_part(self.peek(0)) {
            push_char(&mut flags, self.peek(0));
            self.pos += 1;
        }
        Ok(Token {
            tok: Tok::Regex(JsStr::from_units(body), JsStr::from_units(flags)),
            start,
            end: self.pos,
            nl_before: nl,
            escaped: false,
        })
    }

    /// Rescans from `start` (a `}` token) as the next part of a template.
    pub fn rescan_template(&mut self, start: usize) -> Result<Token, String> {
        self.pos = start + 1;
        let tok = self.template()?;
        Ok(Token { tok, start, end: self.pos, nl_before: false, escaped: false })
    }

    /// Moves back to `pos` (the parser's lookahead tricks).
    pub fn reset(&mut self, pos: usize) {
        self.pos = pos;
    }
}
