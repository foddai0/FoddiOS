//! foddi-locale: looks up user-visible strings in the catalogs of
//! `locale/` (see `locale/README.md`), followed by the app names from the
//! apps' `app.txt` and the bundled apps' own catalogs (ADR-0054, built by
//! `build.rs`). The catalogs are bundled at build time; lookups scan the text, which is fast enough for UI strings and
//! needs no heap.

#![no_std]

pub mod time;

const EN: &str = include_str!(concat!(env!("OUT_DIR"), "/en.txt"));
const IT: &str = include_str!(concat!(env!("OUT_DIR"), "/it.txt"));

/// A user interface language.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Lang {
    #[default]
    English,
    Italian,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::English, Lang::Italian];

    /// The language's own name, as shown in a language picker.
    pub const fn native_name(self) -> &'static str {
        match self {
            Lang::English => "English",
            Lang::Italian => "Italiano",
        }
    }

    /// The ISO 639-1 code.
    pub const fn code(self) -> &'static str {
        match self {
            Lang::English => "en",
            Lang::Italian => "it",
        }
    }

    /// The language with this index in [`Lang::ALL`] (programs receive it
    /// as a start argument); English for unknown values.
    pub fn from_index(i: u64) -> Lang {
        Lang::ALL.get(i as usize).copied().unwrap_or_default()
    }

    pub fn index(self) -> u64 {
        Lang::ALL.iter().position(|l| *l == self).unwrap_or(0) as u64
    }

    fn catalog(self) -> &'static str {
        match self {
            Lang::English => EN,
            Lang::Italian => IT,
        }
    }
}

fn lookup(catalog: &'static str, key: &str) -> Option<&'static str> {
    catalog.lines().find_map(|line| {
        let line = line.trim_start();
        if line.starts_with('#') {
            return None;
        }
        let (k, v) = line.split_once('=')?;
        (k.trim() == key).then(|| v.trim())
    })
}

/// The text for `key` in `lang`, falling back to English and then to the
/// key itself.
pub fn tr(lang: Lang, key: &'static str) -> &'static str {
    lookup(lang.catalog(), key).or_else(|| lookup(EN, key)).unwrap_or(key)
}

/// Like [`tr`] for keys built at run time (such as `month.3`).
pub fn tr_dyn(lang: Lang, key: &str) -> &str {
    lookup(lang.catalog(), key).or_else(|| lookup(EN, key)).unwrap_or(key)
}

/// A small fixed-capacity string for formatting without a heap.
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

    /// Removes the last character.
    pub fn pop(&mut self) {
        if let Some((i, _)) = self.as_str().char_indices().next_back() {
            self.len = i;
        }
    }

    /// Overwrites the text with zeros and empties it (for passphrases);
    /// volatile writes, so the compiler keeps them.
    pub fn wipe(&mut self) {
        for b in self.buf.iter_mut() {
            // SAFETY: `b` is a valid, aligned, exclusive reference.
            unsafe { core::ptr::write_volatile(b, 0) };
        }
        self.len = 0;
    }
}

impl<const N: usize> Default for Text<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> core::fmt::Write for Text<N> {
    /// Appends what fits; text past the capacity is dropped on a
    /// character boundary.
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

/// Writes `tr(lang, key)` into `out`, replacing the first `{}` with `arg`.
/// Returns the formatted text (truncated to `out`'s size on a character
/// boundary).
pub fn tr_fmt<'a>(lang: Lang, key: &'static str, arg: &str, out: &'a mut [u8]) -> &'a str {
    let text = tr(lang, key);
    let (head, tail) = text.split_once("{}").unwrap_or((text, ""));
    let mut len = 0;
    for part in [head, arg, tail] {
        for c in part.chars() {
            let n = c.len_utf8();
            if len + n > out.len() {
                return core::str::from_utf8(&out[..len]).unwrap_or("");
            }
            c.encode_utf8(&mut out[len..]);
            len += n;
        }
    }
    core::str::from_utf8(&out[..len]).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_exists_in_every_language() {
        for line in EN.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')) {
            let key = line.split_once('=').unwrap().0.trim();
            assert!(lookup(IT, key).is_some(), "missing Italian text for {key}");
        }
    }
}
