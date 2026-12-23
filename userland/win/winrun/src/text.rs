//! Character facts shared by GDI, Uniscribe and DirectWrite: scripts,
//! combining marks, and the composition of a letter and a mark into the
//! precomposed letter the bundled faces draw (ADR-0125). The data are
//! Unicode's (the Blocks and Scripts files and the canonical
//! decompositions of UnicodeData.txt), written out for what FoddiOS
//! needs.

use alloc::string::String;

/// The scripts winrun tells apart. The numbers are Uniscribe's script
/// numbers in FoddiOS (`SCRIPT_ANALYSIS.eScript`): programs learn what
/// each one is from `ScriptGetProperties`, never from the number.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Script {
    /// Spaces, punctuation, symbols and controls: they take the script
    /// of the text around them.
    Neutral = 0,
    Latin = 1,
    /// ASCII and other European digits.
    Digits = 2,
    Greek = 3,
    Cyrillic = 4,
    Hebrew = 5,
    Arabic = 6,
    /// Han, kana and hangul.
    Cjk = 7,
    /// Scripts that need shaping FoddiOS does not do (Indic, Thai and
    /// others): drawn one character at a time.
    Complex = 8,
}

pub const SCRIPT_COUNT: usize = 9;

impl Script {
    pub fn of(c: char) -> Script {
        let u = c as u32;
        match u {
            0x30..=0x39 => Script::Digits,
            0x41..=0x5a | 0x61..=0x7a | 0xaa | 0xba | 0xc0..=0xd6 | 0xd8..=0xf6 | 0xf8..=0x24f => {
                Script::Latin
            }
            0x1e00..=0x1eff
            | 0x2c60..=0x2c7f
            | 0xa720..=0xa7ff
            | 0xff21..=0xff3a
            | 0xff41..=0xff5a => Script::Latin,
            0x370..=0x3ff | 0x1f00..=0x1fff => Script::Greek,
            0x400..=0x52f => Script::Cyrillic,
            0x591..=0x5ff | 0xfb1d..=0xfb4f => Script::Hebrew,
            0x600..=0x6ff | 0x750..=0x77f | 0xfb50..=0xfdff | 0xfe70..=0xfeff => Script::Arabic,
            0x900..=0xdff | 0xe00..=0xeff | 0x1000..=0x109f | 0x1780..=0x17ff => Script::Complex,
            0x1100..=0x11ff | 0x2e80..=0x9fff | 0xac00..=0xd7af | 0xf900..=0xfaff => Script::Cjk,
            0x20000..=0x3ffff => Script::Cjk,
            _ => Script::Neutral,
        }
    }

    /// Written right to left.
    pub fn rtl(self) -> bool {
        matches!(self, Script::Hebrew | Script::Arabic)
    }

    /// Needs shaping beyond one glyph for each character.
    pub fn complex(self) -> bool {
        matches!(self, Script::Hebrew | Script::Arabic | Script::Complex)
    }
}

/// A combining mark (Combining Diacritical Marks and its supplements).
pub fn is_mark(c: char) -> bool {
    matches!(c as u32, 0x300..=0x36f | 0x1ab0..=0x1aff | 0x1dc0..=0x1dff | 0x20d0..=0x20ff | 0xfe20..=0xfe2f)
        || matches!(c as u32, 0x591..=0x5bd | 0x64b..=0x65f | 0x670)
}

/// The marks the bundled faces' precomposed letters combine, with the
/// base letters and the letters they make (Unicode's canonical
/// decompositions of Latin-1).
const COMPOSITIONS: [(char, &str, &str); 7] = [
    ('\u{300}', "AEIOUaeiou", "ÀÈÌÒÙàèìòù"),
    ('\u{301}', "AEIOUYaeiouy", "ÁÉÍÓÚÝáéíóúý"),
    ('\u{302}', "AEIOUaeiou", "ÂÊÎÔÛâêîôû"),
    ('\u{303}', "ANOano", "ÃÑÕãñõ"),
    ('\u{308}', "AEIOUaeiouy", "ÄËÏÖÜäëïöüÿ"),
    ('\u{30a}', "Aa", "Åå"),
    ('\u{327}', "Cc", "Çç"),
];

/// The precomposed letter of `base` followed by `mark`, if there is one.
pub fn compose(base: char, mark: char) -> Option<char> {
    let (_, bases, made) = COMPOSITIONS.iter().find(|(m, _, _)| *m == mark)?;
    let i = bases.chars().position(|b| b == base)?;
    made.chars().nth(i)
}

/// `text` with each letter and combining mark that have a precomposed
/// letter replaced by it, as the bundled faces draw it.
pub fn composed(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        match it.peek().and_then(|&m| compose(c, m)) {
            Some(p) => {
                out.push(p);
                it.next();
            }
            None => out.push(c),
        }
    }
    out
}

/// Characters that are spaces for line breaking.
pub fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{a0}' | '\u{3000}' | '\u{2000}'..='\u{200a}')
}
