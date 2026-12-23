//! A text of many lines being written: where its lines break, and moving
//! and typing in it.

use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

/// The lines of `text` when each is at most `max` wide, as byte ranges
/// without the line end. `advance` is the width of a character. Lines break
/// after spaces, or inside a word longer than a line.
pub fn lines(text: &str, max: i32, advance: impl Fn(char) -> i32) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut from = 0;
    // After the last space of the line, and the width up to there.
    let mut good = (0, 0);
    let mut w = 0;
    for (i, c) in text.char_indices() {
        if c == '\n' {
            out.push(from..i);
            from = i + 1;
            (good, w) = ((from, 0), 0);
            continue;
        }
        let a = advance(c);
        if w + a > max && c != ' ' && i > from {
            if good.0 > from {
                out.push(from..good.0);
                from = good.0;
                w -= good.1;
            } else {
                out.push(from..i);
                from = i;
                w = 0;
            }
            good = (from, 0);
        }
        w += a;
        if c == ' ' || c == '\t' {
            good = (i + c.len_utf8(), w);
        }
    }
    out.push(from..text.len());
    out
}

#[derive(Clone, Debug, Default)]
pub struct Editor {
    pub text: String,
    /// The caret, a byte in `text`.
    pub at: usize,
}

impl Editor {
    pub fn new(text: String) -> Editor {
        Editor { text, at: 0 }
    }

    pub fn insert(&mut self, s: &str, max: usize) {
        for c in s.chars().filter(|c| *c == '\n' || !c.is_control()) {
            if self.text.len() + c.len_utf8() > max {
                return;
            }
            self.text.insert(self.at, c);
            self.at += c.len_utf8();
        }
    }

    pub fn left(&mut self) {
        self.at = self.text[..self.at].char_indices().next_back().map_or(0, |x| x.0);
    }

    pub fn right(&mut self) {
        self.at += self.text[self.at..].chars().next().map_or(0, char::len_utf8);
    }

    pub fn backspace(&mut self) {
        let end = self.at;
        self.left();
        self.text.replace_range(self.at..end, "");
    }

    pub fn delete(&mut self) {
        if self.at < self.text.len() {
            self.text.remove(self.at);
        }
    }

    /// The line the caret is on.
    pub fn line(&self, lines: &[Range<usize>]) -> usize {
        lines.iter().rposition(|l| l.start <= self.at).unwrap_or(0)
    }

    /// Puts the caret in a line, as near as possible to `x`.
    pub fn place(
        &mut self,
        lines: &[Range<usize>],
        line: usize,
        x: i32,
        advance: impl Fn(char) -> i32,
    ) {
        let Some(l) = lines.get(line) else { return };
        let mut w = 0;
        self.at = l.end;
        for (i, c) in self.text[l.clone()].char_indices() {
            let a = advance(c);
            if x < w + a / 2 {
                self.at = l.start + i;
                return;
            }
            w += a;
        }
        // After the space a line breaks at, the caret is on the next one.
        if lines.get(line + 1).is_some_and(|n| n.start == l.end) && l.end > l.start {
            self.left();
        }
    }

    /// Up or down by `by` lines, keeping the column.
    pub fn go(&mut self, lines: &[Range<usize>], by: i32, advance: impl Fn(char) -> i32) {
        let line = self.line(lines);
        let start = lines.get(line).map_or(0, |l| l.start);
        let x = self.text[start..self.at].chars().map(&advance).sum();
        let to = (line as i64 + by as i64).clamp(0, lines.len() as i64 - 1) as usize;
        self.place(lines, to, x, advance);
    }

    pub fn home(&mut self, lines: &[Range<usize>]) {
        self.at = lines.get(self.line(lines)).map_or(0, |l| l.start);
    }

    pub fn end(&mut self, lines: &[Range<usize>], advance: impl Fn(char) -> i32) {
        self.place(lines, self.line(lines), i32::MAX, advance);
    }
}
