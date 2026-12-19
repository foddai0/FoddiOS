//! Text for the chat: word wrapping in one pass, and the little Markdown
//! that answers may still carry (headings, bullets, `**bold**` marks and
//! backticks are shown as plain text without the marks).

use foddi_gfx::{Canvas, Color, Font};

/// A wrapped line.
#[derive(Clone, Copy)]
pub struct Line<'a> {
    pub text: &'a str,
    /// Pixels from the left edge of the text.
    pub indent: i32,
    pub heading: bool,
    /// The first line of a list item: a bullet goes before it.
    pub bullet: bool,
}

const BULLET_INDENT: i32 = 18;

/// The characters drawn for `s`: Markdown marks are skipped.
fn shown(s: &str) -> impl Iterator<Item = char> + '_ {
    let mut chars = s.chars().peekable();
    core::iter::from_fn(move || {
        loop {
            let c = chars.next()?;
            if c == '`' {
                continue;
            }
            if c == '*' && chars.peek() == Some(&'*') {
                chars.next();
                continue;
            }
            return Some(c);
        }
    })
}

fn advance(font: &Font, c: char) -> i32 {
    font.glyph(c).map_or(0, |g| g.advance)
}

/// Width of `s` as drawn, in pixels.
pub fn width(font: &Font, s: &str) -> i32 {
    (shown(s).map(|c| advance(font, c)).sum::<i32>() + 63) / 64
}

/// Draws `s` with its baseline at `y`.
pub fn draw(font: &Font, c: &mut Canvas, x: i32, y: i32, s: &str, col: Color) {
    let mut buf = [0u8; 4];
    let mut pen = x * 64;
    for ch in shown(s) {
        // Draw one character at a time at the exact pen position.
        let piece = ch.encode_utf8(&mut buf);
        font.draw(c, (pen + 32) / 64, y, piece, col);
        pen += advance(font, ch);
    }
}

/// The end of `s` that fits in `max_w` pixels (for one-line fields).
pub fn tail_that_fits<'a>(font: &Font, s: &'a str, max_w: i32) -> &'a str {
    let mut w = 0;
    for (i, c) in s.char_indices().rev() {
        w += advance(font, c);
        if (w + 63) / 64 > max_w {
            return &s[i + c.len_utf8()..];
        }
    }
    s
}

/// Splits `text` into lines no wider than `max_w`, paragraph by paragraph.
pub fn wrap<'a>(font: &Font, text: &'a str, max_w: i32, mut f: impl FnMut(Line<'a>)) {
    let space = advance(font, ' ');
    let max = max_w * 64;
    for para in text.split('\n') {
        let mut p = para.trim_end();
        let mut heading = false;
        let mut indent = 0;
        let trimmed = p.trim_start_matches('#');
        if trimmed.len() < p.len() && trimmed.starts_with(' ') {
            heading = true;
            p = trimmed.trim_start();
        } else if let Some(rest) = p.strip_prefix("- ").or_else(|| p.strip_prefix("* ")) {
            indent = BULLET_INDENT;
            p = rest;
        }
        if p.is_empty() {
            if indent == 0 {
                f(Line { text: "", indent: 0, heading: false, bullet: false });
            }
            continue;
        }
        let avail = max - indent * 64;
        let mut start = 0;
        let mut w = 0;
        let mut first = true;
        let mut emit = |line: &'a str, first: &mut bool| {
            f(Line { text: line, indent, heading, bullet: *first && indent > 0 });
            *first = false;
        };
        let mut i = 0;
        let bytes = p.as_bytes();
        while i < p.len() {
            // The next word: p[i..j].
            let mut j = i;
            while j < p.len() && bytes[j] != b' ' {
                j += 1;
            }
            let ww: i32 = shown(&p[i..j]).map(|c| advance(font, c)).sum();
            if w > 0 && w + space + ww > avail {
                emit(p[start..i].trim_end(), &mut first);
                start = i;
                w = 0;
            }
            if w == 0 && ww > avail {
                // A word longer than a line (a link): break it anywhere.
                let mut cw = 0;
                let mut k = i;
                for (off, c) in p[i..j].char_indices() {
                    let a = advance(font, c);
                    if cw + a > avail && i + off > k {
                        emit(&p[k..i + off], &mut first);
                        k = i + off;
                        cw = 0;
                    }
                    cw += a;
                }
                start = k;
                w = cw;
            } else {
                w += if w > 0 { space } else { 0 } + ww;
            }
            i = j;
            while i < p.len() && bytes[i] == b' ' {
                i += 1;
            }
        }
        if start < p.len() {
            emit(p[start..].trim_end(), &mut first);
        }
    }
}
