//! Character encodings: pages arrive as bytes in UTF-8 (most of the web)
//! or in windows-1252 (the WHATWG name for what pages call ISO-8859-1 or
//! Latin-1).

use alloc::string::String;

/// The characters of windows-1252 bytes 0x80..0x9f (the rest of the upper
/// half is Latin-1, the same code points).
const CP1252_HIGH: [u16; 32] = [
    0x20ac, 0x81, 0x201a, 0x0192, 0x201e, 0x2026, 0x2020, 0x2021, 0x02c6, 0x2030, 0x0160, 0x2039,
    0x0152, 0x8d, 0x017d, 0x8f, 0x90, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2013, 0x2014,
    0x02dc, 0x2122, 0x0161, 0x203a, 0x0153, 0x9d, 0x017e, 0x0178,
];

/// Decodes windows-1252 bytes.
pub fn from_cp1252(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&b| match b {
            0x80..=0x9f => char::from_u32(CP1252_HIGH[(b - 0x80) as usize] as u32).unwrap_or('?'),
            _ => b as char,
        })
        .collect()
}

/// Decodes UTF-8, replacing broken sequences with U+FFFD.
pub fn from_utf8_lossy(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut rest = bytes;
    loop {
        match core::str::from_utf8(rest) {
            Ok(s) => {
                out.push_str(s);
                return out;
            }
            Err(e) => {
                let good = e.valid_up_to();
                // SAFETY: from_utf8 checked these bytes.
                out.push_str(unsafe { core::str::from_utf8_unchecked(&rest[..good]) });
                out.push('\u{fffd}');
                let skip = e.error_len().unwrap_or(rest.len() - good);
                rest = &rest[good + skip..];
            }
        }
    }
}

/// The charset a `Content-Type` value or a `<meta>` tag names, lower case.
pub fn charset_in(s: &str) -> Option<String> {
    let lower = s.to_ascii_lowercase();
    let at = lower.find("charset=")? + 8;
    let v = lower[at..].trim_start_matches(['"', '\'', ' ']);
    let end =
        v.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_')).unwrap_or(v.len());
    (end > 0).then(|| String::from(&v[..end]))
}

fn is_single_byte(charset: &str) -> bool {
    matches!(
        charset,
        "iso-8859-1" | "latin1" | "windows-1252" | "cp1252" | "us-ascii" | "iso-8859-15"
    )
}

/// Decodes a page body. `declared` is the charset from the HTTP header,
/// if any; otherwise the first 1024 bytes are searched for a `<meta>`
/// declaration. Without one, UTF-8 is used when the bytes are valid UTF-8
/// and windows-1252 otherwise.
pub fn decode(body: &[u8], declared: Option<&str>) -> String {
    let sniffed;
    let charset = match declared {
        Some(c) => Some(c),
        None => {
            let head = &body[..body.len().min(1024)];
            let head = from_cp1252(head);
            sniffed = charset_in(&head);
            sniffed.as_deref()
        }
    };
    let body = body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(body);
    match charset {
        Some(c) if is_single_byte(c) => from_cp1252(body),
        Some(_) => from_utf8_lossy(body),
        None => match core::str::from_utf8(body) {
            Ok(s) => String::from(s),
            Err(_) => from_cp1252(body),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes() {
        assert_eq!(decode("città".as_bytes(), None), "città");
        assert_eq!(decode(b"citt\xe0", None), "città");
        assert_eq!(decode(b"\x80 \x93x\x94", None), "€ “x”");
        assert_eq!(
            decode(b"<meta charset=\"iso-8859-1\">\xc3\xa0", None),
            "<meta charset=\"iso-8859-1\">Ã\u{a0}"
        );
        assert_eq!(decode(b"a\xffb", Some("utf-8")), "a\u{fffd}b");
        assert_eq!(charset_in("text/html; charset=UTF-8").as_deref(), Some("utf-8"));
        assert_eq!(charset_in("text/html").as_deref(), None);
    }
}
