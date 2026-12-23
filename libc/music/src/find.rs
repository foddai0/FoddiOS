//! From what the user says or types ("play my running playlist",
//! "metti Le Rotte") to what is meant.
//!
//! Words are compared without case and accents. The words that people put
//! around a name in English and Italian do not count, a word may be
//! started only (typing) or have one wrong letter (speech recognition).

use alloc::string::String;
use alloc::vec::Vec;

/// What a name belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Playlist,
    Artist,
    Album,
    Song,
}

/// Lower case, without accents, everything but letters and digits as a
/// space.
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        let c = match c {
            'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
            'ç' | 'ć' | 'č' => 'c',
            'è'..='ë' | 'ē' | 'ę' | 'ě' => 'e',
            'ì'..='ï' | 'ī' | 'ı' => 'i',
            'ñ' | 'ń' | 'ň' => 'n',
            'ò'..='ö' | 'ø' | 'ō' | 'ő' => 'o',
            'ù'..='ü' | 'ū' | 'ů' | 'ű' => 'u',
            'ý' | 'ÿ' => 'y',
            'š' | 'ś' | 'ş' => 's',
            'ž' | 'ź' | 'ż' => 'z',
            'ß' => {
                out.push_str("ss");
                continue;
            }
            'æ' => {
                out.push_str("ae");
                continue;
            }
            'œ' => {
                out.push_str("oe");
                continue;
            }
            // The marks that follow a letter when accents are written apart.
            '\u{300}'..='\u{36f}' => continue,
            // "Don't" and "dont" are one word.
            '\'' | '’' => ' ',
            c if c.is_alphanumeric() => c,
            _ => ' ',
        };
        out.push(c);
    }
    out
}

/// Words that ask or join, and do not name anything.
const FILLER: [&str; 63] = [
    "a",
    "al",
    "ascoltare",
    "avvia",
    "brani",
    "brano",
    "by",
    "canzone",
    "canzoni",
    "che",
    "con",
    "da",
    "dal",
    "dei",
    "del",
    "della",
    "delle",
    "di",
    "e",
    "fai",
    "fammi",
    "from",
    "gli",
    "i",
    "il",
    "in",
    "l",
    "la",
    "le",
    "li",
    "lo",
    "me",
    "metti",
    "mi",
    "mia",
    "mie",
    "miei",
    "mio",
    "music",
    "musica",
    "my",
    "of",
    "on",
    "parte",
    "partire",
    "per",
    "play",
    "please",
    "po",
    "put",
    "riproduci",
    "sentire",
    "some",
    "song",
    "songs",
    "suona",
    "the",
    "to",
    "track",
    "tracks",
    "un",
    "una",
    "voglio",
];

/// Words that say which kind of thing is meant.
fn kind_of(word: &str) -> Option<Kind> {
    match word {
        "playlist" | "scaletta" | "lista" => Some(Kind::Playlist),
        "album" | "disco" => Some(Kind::Album),
        "artist" | "artista" | "band" | "cantante" | "gruppo" => Some(Kind::Artist),
        _ => None,
    }
}

/// What the user asked for, taken apart.
pub struct Query {
    words: Vec<String>,
    kind: Option<Kind>,
}

/// True if `a` and `b` differ by one letter at most (changed, added or
/// left out).
fn near(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let (a, b) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    if a.len() < 4 || b.len() - a.len() > 1 {
        return false;
    }
    let same = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let rest = same + (a.len() == b.len()) as usize;
    a.get(rest..).unwrap_or(&[]) == b.get(same + 1..).unwrap_or(&[])
}

impl Query {
    pub fn new(text: &str) -> Query {
        let folded = fold(text);
        let mut kind = None;
        let mut words: Vec<String> = Vec::new();
        for w in folded.split_whitespace() {
            if let Some(k) = kind_of(w) {
                kind = kind.or(Some(k));
            } else if words.len() < 12 {
                words.push(String::from(w));
            }
        }
        // Unless nothing else is left ("The The").
        if words.iter().any(|w| !FILLER.contains(&w.as_str())) {
            words.retain(|w| !FILLER.contains(&w.as_str()));
        } else if words
            .iter()
            .any(|w| matches!(w.as_str(), "play" | "metti" | "music" | "musica" | "suona"))
        {
            words.clear();
        }
        Query { words, kind }
    }

    /// Nothing is named: any music will do.
    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// How well `name` fits, 0 to about 120; what is under 50 is not what
    /// was meant. `more` is what else belongs to it (a song's artist).
    pub fn score(&self, kind: Kind, name: &str, more: &str) -> u32 {
        if self.words.is_empty() {
            return 0;
        }
        let (name, more) = (fold(name), fold(more));
        let fits = |w: &str, of: &str| {
            of.split_whitespace()
                .map(|n| match n {
                    n if n == w => 100,
                    n if w.len() >= 3 && n.starts_with(w) => 80,
                    n if near(w, n) => 65,
                    _ => 0,
                })
                .max()
                .unwrap_or(0)
        };
        let (mut sum, mut in_name) = (0, 0);
        for w in &self.words {
            let (a, b) = (fits(w, &name), fits(w, &more) * 9 / 10);
            sum += a.max(b);
            in_name += (a > 0) as u32;
        }
        if in_name == 0 {
            return 0;
        }
        let count = self.words.len() as u32;
        // Of two names that hold every word the shorter one is meant.
        let length = name.split_whitespace().filter(|w| !FILLER.contains(w)).count().max(1) as u32;
        let whole = 15 * in_name.min(length) / length;
        let wanted = match self.kind {
            Some(k) if k == kind => 10,
            Some(_) => return (sum / count).saturating_sub(20),
            None => 0,
        };
        // Between equal ones a playlist is first and a song is last.
        let order = match kind {
            Kind::Playlist => 3,
            Kind::Artist => 2,
            Kind::Album => 1,
            Kind::Song => 0,
        };
        let score = sum / count;
        if score < 50 { score } else { score + whole + wanted + order }
    }
}

/// The least [`Query::score`] of something that was meant.
pub const ENOUGH: u32 = 50;

/// For the search field: every word of `query` starts a word of `text`
/// (both [`fold`]ed).
pub fn matches(query: &str, text: &str) -> bool {
    query.split_whitespace().all(|w| text.split_whitespace().any(|t| t.starts_with(w)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMES: [(Kind, &str, &str); 9] = [
        (Kind::Playlist, "Corsa", ""),
        (Kind::Playlist, "Sera tranquilla", ""),
        (Kind::Artist, "Le Rotte", ""),
        (Kind::Artist, "Marea Lenta", ""),
        (Kind::Album, "Marea", "Le Rotte"),
        (Kind::Song, "Mare di notte", "Marea Lenta"),
        (Kind::Song, "Un altro mare", "Radio Cala"),
        (Kind::Song, "Perché no", "Le Rotte"),
        (Kind::Song, "Corsa", "Radio Cala"),
    ];

    fn best(text: &str) -> Option<(Kind, &'static str)> {
        let q = Query::new(text);
        let all = NAMES.iter().map(|n| (q.score(n.0, n.1, n.2), n));
        let (s, n) = all.rev().max_by_key(|x| x.0)?;
        (s >= ENOUGH).then_some((n.0, n.1))
    }

    #[test]
    fn finds_what_is_meant() {
        assert_eq!(best("metti la mia playlist per la corsa"), Some((Kind::Playlist, "Corsa")));
        assert_eq!(best("play my running playlist"), None);
        assert_eq!(best("suona Le Rotte"), Some((Kind::Artist, "Le Rotte")));
        assert_eq!(best("l'album Marea"), Some((Kind::Album, "Marea")));
        assert_eq!(best("marea lenta"), Some((Kind::Artist, "Marea Lenta")));
        assert_eq!(best("mare di notte di marea lenta"), Some((Kind::Song, "Mare di notte")));
        assert_eq!(best("PERCHE NO"), Some((Kind::Song, "Perché no")));
        // One letter wrong.
        assert_eq!(best("sera tranquila"), Some((Kind::Playlist, "Sera tranquilla")));
        assert_eq!(best("la canzone corsa di radio cala"), Some((Kind::Song, "Corsa")));
        assert_eq!(best("qualcosa che non esiste"), None);
        assert_eq!(best("lenta"), Some((Kind::Artist, "Marea Lenta")));
    }

    #[test]
    fn any_music() {
        for t in ["", "metti un po' di musica", "play some music", "Metti la musica"] {
            assert!(Query::new(t).is_empty(), "{t}");
        }
        assert!(!Query::new("the the").is_empty());
    }

    #[test]
    fn letters() {
        assert!(near("rotte", "rote") && near("rotte", "rotta") && near("marea", "marrea"));
        assert!(!near("rotte", "ratta") && !near("uno", "una") && !near("mare", "marina"));
        assert!(matches("not ma", "mare di notte"));
        assert!(!matches("nottx", "mare di notte"));
        assert_eq!(fold("Caffè_Ñu!"), "caffe nu ");
    }
}
