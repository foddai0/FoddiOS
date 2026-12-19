//! Text to tokens and back, from the vocabulary stored in a GGUF file.
//!
//! Two kinds, as named by `tokenizer.ggml.model`:
//! - `llama`: SentencePiece-style. Spaces become U+2581, the text starts
//!   with one, and adjacent pieces are merged while their union is in the
//!   vocabulary, the highest-scoring union first. Characters outside the
//!   vocabulary are spelled with the byte tokens `<0xNN>`.
//! - `gpt2`: byte-level BPE. The text is first split into words by a
//!   pattern (which one depends on `tokenizer.ggml.pre`), every byte is
//!   written as a printable character, and adjacent pieces are merged in
//!   the order of `tokenizer.ggml.merges`.
//!
//! In both, control tokens written in the text (such as `<|im_start|>`)
//! become those tokens, as chat templates need.

use crate::gguf::Gguf;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    SentencePiece,
    Bpe,
}

/// The word-splitting pattern of a byte-level BPE tokenizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Split {
    /// GPT-2's pattern.
    Gpt2,
    /// Llama 3's pattern (numbers in groups of up to three digits).
    Llama3,
    /// Qwen 2's pattern (single digits).
    Qwen2,
}

/// Token types of `tokenizer.ggml.token_type`.
const TYPE_CONTROL: i64 = 3;
const TYPE_USER: i64 = 4;
const TYPE_BYTE: i64 = 6;

pub struct Tokenizer {
    pub kind: Kind,
    pub split: Split,
    tokens: Vec<String>,
    scores: Vec<f32>,
    types: Vec<i64>,
    ids: BTreeMap<String, u32>,
    /// BPE merges: the pair of tokens to (rank, merged token).
    merges: BTreeMap<(u32, u32), (u32, u32)>,
    /// Control and user-defined tokens matched in the text, longest first.
    specials: Vec<(String, u32)>,
    /// The byte tokens `<0xNN>` of SentencePiece vocabularies.
    bytes: [Option<u32>; 256],
    pub bos: Option<u32>,
    pub eos: Option<u32>,
    pub add_bos: bool,
    add_space: bool,
    unk: Option<u32>,
}

/// Why a tokenizer could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Missing(&'static str),
    Kind,
    Malformed,
}

/// GPT-2's map from bytes to printable characters: printable Latin-1
/// bytes stand for themselves, the others for U+0100 onwards.
fn byte_char(b: u8) -> char {
    let printable = |b: u8| (b'!'..=b'~').contains(&b) || (0xa1..=0xac).contains(&b) || b >= 0xae;
    if printable(b) {
        return b as char;
    }
    let n = (0..b).filter(|&x| !printable(x)).count() as u32;
    char::from_u32(256 + n).unwrap_or('?')
}

fn char_byte(c: char) -> Option<u8> {
    let v = c as u32;
    if v < 256 {
        let b = v as u8;
        if byte_char(b) == c {
            return Some(b);
        }
    }
    if (256..256 + 68).contains(&v) {
        let n = v - 256;
        let mut seen = 0;
        for b in 0..=255u8 {
            if byte_char(b) as u32 >= 256 {
                if seen == n {
                    return Some(b);
                }
                seen += 1;
            }
        }
    }
    None
}

fn parse_byte_token(s: &str) -> Option<u8> {
    let h = s.strip_prefix("<0x")?.strip_suffix('>')?;
    if h.len() != 2 {
        return None;
    }
    u8::from_str_radix(h, 16).ok()
}

impl Tokenizer {
    pub fn load(file: &Gguf) -> Result<Tokenizer, Error> {
        let kind = match file
            .get_str("tokenizer.ggml.model")
            .ok_or(Error::Missing("tokenizer.ggml.model"))?
        {
            "llama" => Kind::SentencePiece,
            "gpt2" => Kind::Bpe,
            _ => return Err(Error::Kind),
        };
        let list = file
            .get("tokenizer.ggml.tokens")
            .and_then(|v| v.as_array())
            .ok_or(Error::Missing("tokens"))?;
        let tokens: Vec<String> =
            list.strings().map_err(|_| Error::Malformed)?.into_iter().map(String::from).collect();
        let n = tokens.len();
        let scores = match file.get("tokenizer.ggml.scores").and_then(|v| v.as_array()) {
            Some(a) => a.f32s().map_err(|_| Error::Malformed)?,
            None => alloc::vec![0.0; n],
        };
        let types = match file.get("tokenizer.ggml.token_type").and_then(|v| v.as_array()) {
            Some(a) => a.ints().map_err(|_| Error::Malformed)?,
            None => alloc::vec![1; n],
        };
        if scores.len() != n || types.len() != n || n == 0 || n > u32::MAX as usize {
            return Err(Error::Malformed);
        }
        let mut ids = BTreeMap::new();
        for (i, t) in tokens.iter().enumerate() {
            ids.entry(t.clone()).or_insert(i as u32);
        }
        let mut merges = BTreeMap::new();
        if kind == Kind::Bpe {
            let m = file
                .get("tokenizer.ggml.merges")
                .and_then(|v| v.as_array())
                .ok_or(Error::Missing("merges"))?;
            for (rank, line) in m.strings().map_err(|_| Error::Malformed)?.iter().enumerate() {
                // "a b": the first space after the first character separates
                // the halves (a half can itself be a space).
                let first = line.chars().next().map_or(0, char::len_utf8);
                let Some(sp) = line[first..].find(' ').map(|i| i + first) else { continue };
                let (a, b) = (&line[..sp], &line[sp + 1..]);
                let mut joined = String::from(a);
                joined.push_str(b);
                if let (Some(&ia), Some(&ib), Some(&ij)) =
                    (ids.get(a), ids.get(b), ids.get(joined.as_str()))
                {
                    merges.entry((ia, ib)).or_insert((rank as u32, ij));
                }
            }
        }
        let mut specials: Vec<(String, u32)> = tokens
            .iter()
            .enumerate()
            .filter(|(i, t)| (types[*i] == TYPE_CONTROL || types[*i] == TYPE_USER) && !t.is_empty())
            .map(|(i, t)| (t.clone(), i as u32))
            .collect();
        specials.sort_by_key(|s| core::cmp::Reverse(s.0.len()));
        let mut bytes = [None; 256];
        if kind == Kind::SentencePiece {
            for (i, t) in tokens.iter().enumerate() {
                if types[i] == TYPE_BYTE
                    && let Some(b) = parse_byte_token(t)
                {
                    bytes[b as usize] = Some(i as u32);
                }
            }
        }
        let id = |k: &str| file.get_u64(k).filter(|&v| (v as usize) < n).map(|v| v as u32);
        let flag = |k: &str| file.get(k).and_then(|v| v.as_bool());
        let split = match file.get_str("tokenizer.ggml.pre").unwrap_or("default") {
            "llama-bpe" | "llama3" | "smaug-bpe" => Split::Llama3,
            "qwen2" | "deepseek-r1-qwen" => Split::Qwen2,
            _ => Split::Gpt2,
        };
        Ok(Tokenizer {
            kind,
            split,
            bos: id("tokenizer.ggml.bos_token_id"),
            eos: id("tokenizer.ggml.eos_token_id"),
            unk: id("tokenizer.ggml.unknown_token_id"),
            add_bos: flag("tokenizer.ggml.add_bos_token").unwrap_or(kind == Kind::SentencePiece),
            add_space: flag("tokenizer.ggml.add_space_prefix")
                .unwrap_or(kind == Kind::SentencePiece),
            tokens,
            scores,
            types,
            ids,
            merges,
            specials,
            bytes,
        })
    }

    pub fn len(&self) -> usize {
        self.tokens.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tokens.is_empty()
    }

    /// The id of a token written exactly as `s`.
    pub fn id(&self, s: &str) -> Option<u32> {
        self.ids.get(s).copied()
    }

    /// Whether `t` is a control token (never shown as text).
    pub fn is_control(&self, t: u32) -> bool {
        self.types.get(t as usize) == Some(&TYPE_CONTROL)
    }

    /// Text to tokens. With `specials`, control tokens written in the text
    /// become their tokens; otherwise they are ordinary text. The start
    /// token is added in front when the vocabulary asks for it and
    /// `bos` is true.
    pub fn encode(&self, text: &str, bos: bool, specials: bool) -> Vec<u32> {
        let mut out = Vec::new();
        if bos
            && self.add_bos
            && let Some(b) = self.bos
        {
            out.push(b);
        }
        let mut first = true;
        let mut rest = text;
        while !rest.is_empty() {
            // The next special token in the text, if any.
            let next = if specials {
                let mut best: Option<(usize, &(String, u32))> = None;
                for sp in &self.specials {
                    if let Some(at) = rest.find(sp.0.as_str())
                        && best.is_none_or(|(b, s)| at < b || (at == b && sp.0.len() > s.0.len()))
                    {
                        best = Some((at, sp));
                    }
                }
                best
            } else {
                None
            };
            let (plain, special) = match next {
                Some((at, sp)) => (&rest[..at], Some(sp)),
                None => (rest, None),
            };
            if !plain.is_empty() {
                self.encode_plain(plain, first, &mut out);
            }
            match special {
                Some((s, id)) => {
                    out.push(*id);
                    rest = &rest[plain.len() + s.len()..];
                }
                None => rest = "",
            }
            first = false;
        }
        out
    }

    fn encode_plain(&self, text: &str, first: bool, out: &mut Vec<u32>) {
        match self.kind {
            Kind::SentencePiece => {
                let mut s = String::new();
                if self.add_space && first {
                    s.push('\u{2581}');
                }
                for ch in text.chars() {
                    s.push(if ch == ' ' { '\u{2581}' } else { ch });
                }
                self.spm(&s, out);
            }
            Kind::Bpe => {
                for word in split_words(text, self.split) {
                    let mapped: String = word.bytes().map(byte_char).collect();
                    self.bpe(&mapped, out);
                }
            }
        }
    }

    /// SentencePiece merging: repeatedly join the adjacent pair whose union
    /// is a token with the highest score (the leftmost on ties).
    fn spm(&self, s: &str, out: &mut Vec<u32>) {
        let mut pieces: Vec<&str> = Vec::new();
        let mut start = 0;
        for (i, _) in s.char_indices().skip(1) {
            pieces.push(&s[start..i]);
            start = i;
        }
        if start < s.len() {
            pieces.push(&s[start..]);
        }
        // Pieces are kept as ranges of `s`, so a union is a slice.
        let mut ranges: Vec<(usize, usize)> = Vec::with_capacity(pieces.len());
        let mut at = 0;
        for p in &pieces {
            ranges.push((at, at + p.len()));
            at += p.len();
        }
        loop {
            let mut best: Option<(f32, usize)> = None;
            for i in 0..ranges.len().saturating_sub(1) {
                let joined = &s[ranges[i].0..ranges[i + 1].1];
                if let Some(&id) = self.ids.get(joined) {
                    let score = self.scores[id as usize];
                    if best.is_none_or(|(b, _)| score > b) {
                        best = Some((score, i));
                    }
                }
            }
            let Some((_, i)) = best else { break };
            ranges[i].1 = ranges[i + 1].1;
            ranges.remove(i + 1);
        }
        for (a, b) in ranges {
            let piece = &s[a..b];
            match self.ids.get(piece) {
                Some(&id) => out.push(id),
                None => {
                    for byte in piece.bytes() {
                        if let Some(id) = self.bytes[byte as usize].or(self.unk) {
                            out.push(id);
                        }
                    }
                }
            }
        }
    }

    /// Byte-level BPE: start from single characters and apply the merges in
    /// rank order (the leftmost of equal rank first).
    fn bpe(&self, word: &str, out: &mut Vec<u32>) {
        if let Some(&id) = self.ids.get(word) {
            out.push(id);
            return;
        }
        let mut syms: Vec<u32> = Vec::new();
        let mut buf = [0u8; 4];
        for ch in word.chars() {
            match self.ids.get(&*ch.encode_utf8(&mut buf)) {
                Some(&id) => syms.push(id),
                None => {
                    if let Some(u) = self.unk {
                        syms.push(u);
                    }
                }
            }
        }
        loop {
            let mut best: Option<(u32, usize, u32)> = None;
            for i in 0..syms.len().saturating_sub(1) {
                if let Some(&(rank, merged)) = self.merges.get(&(syms[i], syms[i + 1]))
                    && best.is_none_or(|(r, _, _)| rank < r)
                {
                    best = Some((rank, i, merged));
                }
            }
            let Some((_, i, merged)) = best else { break };
            syms[i] = merged;
            syms.remove(i + 1);
        }
        out.extend_from_slice(&syms);
    }

    /// The bytes a token stands for (empty for control tokens).
    pub fn piece(&self, t: u32, out: &mut Vec<u8>) {
        let Some(s) = self.tokens.get(t as usize) else { return };
        let ty = self.types[t as usize];
        if ty == TYPE_CONTROL {
            return;
        }
        match self.kind {
            Kind::SentencePiece => {
                if ty == TYPE_BYTE
                    && let Some(b) = parse_byte_token(s)
                {
                    out.push(b);
                    return;
                }
                for ch in s.chars() {
                    if ch == '\u{2581}' {
                        out.push(b' ');
                    } else {
                        let mut buf = [0u8; 4];
                        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                    }
                }
            }
            Kind::Bpe => {
                if ty == TYPE_USER {
                    out.extend_from_slice(s.as_bytes());
                    return;
                }
                for ch in s.chars() {
                    match char_byte(ch) {
                        Some(b) => out.push(b),
                        None => {
                            let mut buf = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        }
                    }
                }
            }
        }
    }

    /// Tokens to text (invalid UTF-8 is replaced).
    pub fn decode(&self, tokens: &[u32]) -> String {
        let mut bytes = Vec::new();
        for &t in tokens {
            self.piece(t, &mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

fn is_letter(c: char) -> bool {
    c.is_alphabetic()
}

fn is_number(c: char) -> bool {
    c.is_numeric()
}

fn is_space(c: char) -> bool {
    c.is_whitespace()
}

/// Splits text into words with the given pattern. The patterns are the
/// regular expressions of the tokenizers, written out as code:
///
/// - GPT-2: `'s|'t|'re|'ve|'m|'ll|'d| ?\p{L}+| ?\p{N}+| ?[^\s\p{L}\p{N}]+|\s+(?!\S)|\s+`
/// - Llama 3: `(?i:'s|'t|'re|'ve|'m|'ll|'d)|[^\r\n\p{L}\p{N}]?\p{L}+|\p{N}{1,3}| ?[^\s\p{L}\p{N}]+[\r\n]*|\s*[\r\n]+|\s+(?!\S)|\s+`
/// - Qwen 2: as Llama 3 with `\p{N}` for single digits.
///
/// Letters and numbers are Unicode's alphabetic and numeric characters.
pub fn split_words(text: &str, split: Split) -> Vec<&str> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let n = chars.len();
    let at = |i: usize| if i < n { Some(chars[i].1) } else { None };
    let byte = |i: usize| if i < n { chars[i].0 } else { text.len() };
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        let len = match split {
            Split::Gpt2 => gpt2_match(&at, i),
            Split::Llama3 => llama3_match(&at, i, 3),
            Split::Qwen2 => llama3_match(&at, i, 1),
        };
        let len = len.max(1);
        out.push(&text[byte(i)..byte(i + len)]);
        i += len;
    }
    out
}

fn contraction(at: &dyn Fn(usize) -> Option<char>, i: usize, ignore_case: bool) -> usize {
    if at(i) != Some('\'') {
        return 0;
    }
    let low = |c: Option<char>| c.map(|c| if ignore_case { c.to_ascii_lowercase() } else { c });
    let (a, b) = (low(at(i + 1)), low(at(i + 2)));
    match (a, b) {
        (Some('r'), Some('e')) | (Some('v'), Some('e')) | (Some('l'), Some('l')) => 3,
        (Some('s' | 't' | 'm' | 'd'), _) => 2,
        _ => 0,
    }
}

fn run(at: &dyn Fn(usize) -> Option<char>, mut i: usize, f: impl Fn(char) -> bool) -> usize {
    let start = i;
    while at(i).is_some_and(&f) {
        i += 1;
    }
    i - start
}

/// `\s+(?!\S)|\s+` at `i` (which is whitespace).
fn spaces(at: &dyn Fn(usize) -> Option<char>, i: usize) -> usize {
    let n = run(at, i, is_space);
    if n == 0 {
        return 0;
    }
    if at(i + n).is_some() && n > 1 {
        // Followed by a non-space: leave the last space to the next word.
        n - 1
    } else {
        n
    }
}

fn gpt2_match(at: &dyn Fn(usize) -> Option<char>, i: usize) -> usize {
    let c = contraction(at, i, false);
    if c > 0 {
        return c;
    }
    let sp = usize::from(at(i) == Some(' '));
    let other = |c: char| !is_space(c) && !is_letter(c) && !is_number(c);
    for class in [is_letter as fn(char) -> bool, is_number, other] {
        let n = run(at, i + sp, class);
        if n > 0 {
            return sp + n;
        }
    }
    spaces(at, i)
}

fn llama3_match(at: &dyn Fn(usize) -> Option<char>, i: usize, digits: usize) -> usize {
    let c = contraction(at, i, true);
    if c > 0 {
        return c;
    }
    let newline = |c: char| c == '\r' || c == '\n';
    // [^\r\n\p{L}\p{N}]?\p{L}+
    if let Some(c0) = at(i) {
        let lead = usize::from(!newline(c0) && !is_letter(c0) && !is_number(c0));
        let n = run(at, i + lead, is_letter);
        if n > 0 {
            return lead + n;
        }
        if lead == 1 {
            // The optional character may also be absent: \p{L}+ at i
            // already failed, so nothing else to try here.
        }
    }
    // \p{N}{1,digits}
    let n = run(at, i, is_number);
    if n > 0 {
        return n.min(digits);
    }
    //  ?[^\s\p{L}\p{N}]+[\r\n]*
    let sp = usize::from(at(i) == Some(' '));
    let other = |c: char| !is_space(c) && !is_letter(c) && !is_number(c);
    let n = run(at, i + sp, other);
    if n > 0 {
        return sp + n + run(at, i + sp + n, newline);
    }
    // \s*[\r\n]+
    let ws = run(at, i, is_space);
    if let Some(last_nl) = (0..ws).rev().find(|&k| at(i + k).is_some_and(newline)) {
        return last_nl + 1;
    }
    spaces(at, i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_map_round_trips() {
        for b in 0..=255u8 {
            assert_eq!(char_byte(byte_char(b)), Some(b), "{b}");
        }
        assert_eq!(byte_char(b' '), '\u{120}');
        assert_eq!(byte_char(b'\n'), '\u{10a}');
        assert_eq!(byte_char(b'A'), 'A');
    }

    #[test]
    fn gpt2_words() {
        let w = split_words("Hello world, it's 2026!  Ok\n", Split::Gpt2);
        assert_eq!(w, ["Hello", " world", ",", " it", "'s", " 2026", "!", " ", " Ok", "\n"]);
    }

    #[test]
    fn llama3_words() {
        let w = split_words("Hello world, IT'S 123456!\n\nCiao", Split::Llama3);
        assert_eq!(w, ["Hello", " world", ",", " IT", "'S", " ", "123", "456", "!\n\n", "Ciao"]);
        let w = split_words("a  \n b", Split::Qwen2);
        assert_eq!(w, ["a", "  \n", " b"]);
        let w = split_words("x 12", Split::Qwen2);
        assert_eq!(w, ["x", " ", "1", "2"]);
    }
}
