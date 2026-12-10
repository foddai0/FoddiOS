//! foddi-locale: looks up user-visible strings in the catalogs of
//! `locale/` (see `locale/README.md`). The catalogs are bundled at build
//! time; lookups scan the text, which is fast enough for UI strings and
//! needs no heap.

#![no_std]

const EN: &str = include_str!("../../../locale/en.txt");
const IT: &str = include_str!("../../../locale/it.txt");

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
