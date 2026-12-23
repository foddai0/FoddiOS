//! Clipboard text between Windows and the protocol: Windows keeps
//! UTF-16 with `\r\n` line ends and a zero at the end, the protocol
//! UTF-8 with `\n`.

/// Windows clipboard text (up to its first zero) as protocol text.
pub fn to_frd(wide: &[u16]) -> String {
    let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end]).replace("\r\n", "\n")
}

/// Protocol text as Windows clipboard text, with the zero at the end.
pub fn to_windows(text: &str) -> Vec<u16> {
    let mut out = Vec::with_capacity(text.len() + 1);
    let mut last = '\0';
    for c in text.chars().filter(|&c| c != '\0') {
        // A line end that already has its `\r` keeps it.
        if c == '\n' && last != '\r' {
            out.push('\r' as u16);
        }
        let mut buf = [0u16; 2];
        out.extend_from_slice(c.encode_utf16(&mut buf));
        last = c;
    }
    out.push(0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_ends_and_characters() {
        let wide: Vec<u16> = "one\r\ntwo è 字 😀\0junk".encode_utf16().collect();
        assert_eq!(to_frd(&wide), "one\ntwo è 字 😀");
        let back = to_windows("one\ntwo è 字 😀");
        let expect: Vec<u16> = "one\r\ntwo è 字 😀\0".encode_utf16().collect();
        assert_eq!(back, expect);
        assert_eq!(to_windows("a\r\nb\0c"), "a\r\nbc\0".encode_utf16().collect::<Vec<u16>>());
        assert_eq!(to_frd(&[]), "");
        assert_eq!(to_windows(""), [0]);
    }
}
