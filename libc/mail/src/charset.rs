//! Bytes to text and back: base64, quoted-printable, character sets and the
//! encoded words of header fields (RFC 2045, 2047).

use alloc::string::String;
use alloc::vec::Vec;

/// Base64, skipping what is not of its alphabet, as mail readers do.
pub fn base64_decode(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0);
    for &c in s {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                // The end of a run; another may follow.
                (acc, bits) = (0, 0);
                continue;
            }
            _ => continue,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

fn hex(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

/// Quoted-printable; in a header (`word`), `_` is a space.
pub fn quoted_decode(s: &[u8], word: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            b'=' => {
                let pair =
                    (s.get(i + 1).copied().and_then(hex), s.get(i + 2).copied().and_then(hex));
                if let (Some(a), Some(b)) = pair {
                    out.push(a << 4 | b);
                    i += 3;
                    continue;
                }
                // A soft line break, maybe with spaces before the end.
                let rest = &s[i + 1..];
                let blank = rest.iter().take_while(|c| matches!(c, b' ' | b'\t')).count();
                let rest = &rest[blank..];
                if rest.is_empty() {
                    break;
                }
                let end = if rest.starts_with(b"\r\n") { 2 } else { (rest[0] == b'\n') as usize };
                if end > 0 {
                    i += 1 + blank + end;
                    continue;
                }
                out.push(b'=');
            }
            b'_' if word => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    out
}

/// Windows-1252, 0x80 to 0x9f.
const CP1252: [char; 32] = [
    '€', '\u{fffd}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{fffd}', 'Ž',
    '\u{fffd}', '\u{fffd}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{fffd}',
    'ž', 'Ÿ',
];

/// The text of `b` in the character set named. Unknown sets are read as
/// UTF-8 when they are, and as Windows-1252 otherwise.
pub fn decode(name: &str, b: &[u8]) -> String {
    let is = |n: &str| name.eq_ignore_ascii_case(n);
    if is("utf-16") || is("utf-16le") || is("utf-16be") {
        let big = is("utf-16be") || (is("utf-16") && !b.starts_with(&[0xff, 0xfe]));
        let units = b.chunks_exact(2).map(|p| {
            if big { u16::from_be_bytes([p[0], p[1]]) } else { u16::from_le_bytes([p[0], p[1]]) }
        });
        return char::decode_utf16(units)
            .map(|c| c.unwrap_or('\u{fffd}'))
            .filter(|c| *c != '\u{feff}')
            .collect();
    }
    // Text marked with another set is often UTF-8 all the same.
    if let Ok(s) = core::str::from_utf8(b) {
        return String::from(s.trim_start_matches('\u{feff}'));
    }
    if is("utf-8") || is("utf8") {
        return String::from_utf8_lossy(b).into_owned();
    }
    let latin9 = is("iso-8859-15");
    b.iter()
        .map(|&c| match c {
            0x80..=0x9f => CP1252[c as usize - 0x80],
            0xa4 if latin9 => '€',
            0xa6 if latin9 => 'Š',
            0xa8 if latin9 => 'š',
            0xb4 if latin9 => 'Ž',
            0xb8 if latin9 => 'ž',
            0xbc if latin9 => 'Œ',
            0xbd if latin9 => 'œ',
            0xbe if latin9 => 'Ÿ',
            c => c as char,
        })
        .collect()
}

/// One encoded word at the start of `s`: its set, its bytes, its length.
fn word(s: &str) -> Option<(&str, Vec<u8>, usize)> {
    let inner = s.strip_prefix("=?")?;
    let (set, rest) = inner.split_once('?')?;
    let (kind, rest) = rest.split_once('?')?;
    let end = rest.find("?=")?;
    let data = &rest.as_bytes()[..end];
    if set.is_empty() || set.len() > 40 || data.contains(&b' ') {
        return None;
    }
    let bytes = match kind {
        "B" | "b" => base64_decode(data),
        "Q" | "q" => quoted_decode(data, true),
        _ => return None,
    };
    // RFC 2231: a language may follow the set.
    let set = set.split('*').next().unwrap_or(set);
    Some((set, bytes, s.len() - rest.len() + end + 2))
}

/// A header field's text, with its encoded words decoded.
pub fn header_text(b: &[u8]) -> String {
    let raw = decode("", b);
    let mut s = raw.as_str();
    let mut out = String::new();
    // Bytes of words in a row: a letter may be cut in two between them.
    let mut run: Option<(&str, Vec<u8>)> = None;
    while !s.is_empty() {
        if let Some((set, bytes, n)) = word(s) {
            match &mut run {
                Some((old, b)) if old.eq_ignore_ascii_case(set) => b.extend(bytes),
                _ => {
                    if let Some((old, b)) = run.replace((set, bytes)) {
                        out.push_str(&decode(old, &b));
                    }
                }
            }
            s = &s[n..];
            // The space between two words does not count.
            let next = s.trim_start_matches([' ', '\t', '\r', '\n']);
            if next.starts_with("=?") && word(next).is_some() {
                s = next;
            }
            continue;
        }
        if let Some((set, b)) = run.take() {
            out.push_str(&decode(set, &b));
        }
        let mut it = s.chars();
        out.extend(it.next());
        s = it.as_str();
    }
    if let Some((set, b)) = run {
        out.push_str(&decode(set, &b));
    }
    // One line, whatever was inside.
    out.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// Text for a header field: as it is when plain, else as encoded words.
pub fn header_encode(s: &str) -> String {
    let plain = |c: char| (' '..='~').contains(&c);
    if s.chars().all(plain) && !s.contains("=?") && s.len() <= 200 {
        return String::from(s);
    }
    let mut out = String::new();
    let mut part = String::new();
    let mut flush = |part: &mut String| {
        if !part.is_empty() {
            if !out.is_empty() {
                out.push_str("\r\n ");
            }
            out.push_str("=?utf-8?B?");
            out.push_str(&foddi_online::base64(part.as_bytes()));
            out.push_str("?=");
            part.clear();
        }
    };
    for c in s.chars() {
        // A word is at most 75 characters long.
        if part.len() + c.len_utf8() > 42 {
            flush(&mut part);
        }
        part.push(if c.is_control() { ' ' } else { c });
    }
    flush(&mut part);
    out
}
