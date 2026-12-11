//! Minimal JSON (RFC 8259) without a heap: writing escaped strings into a
//! buffer, and looking up fields in a document by path.

#![no_std]

/// Writes into a fixed buffer; reports overflow instead of panicking.
pub struct Writer<'a> {
    buf: &'a mut [u8],
    pub len: usize,
    pub overflow: bool,
}

impl<'a> Writer<'a> {
    pub fn new(buf: &'a mut [u8]) -> Self {
        Writer { buf, len: 0, overflow: false }
    }

    /// Raw JSON text (punctuation, numbers, literals).
    pub fn raw(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }

    fn bytes(&mut self, b: &[u8]) {
        if self.len + b.len() > self.buf.len() {
            self.overflow = true;
            return;
        }
        self.buf[self.len..self.len + b.len()].copy_from_slice(b);
        self.len += b.len();
    }

    /// A quoted, escaped string.
    pub fn string(&mut self, s: &str) {
        self.bytes(b"\"");
        for c in s.chars() {
            match c {
                '"' => self.bytes(b"\\\""),
                '\\' => self.bytes(b"\\\\"),
                '\n' => self.bytes(b"\\n"),
                '\r' => self.bytes(b"\\r"),
                '\t' => self.bytes(b"\\t"),
                c if (c as u32) < 0x20 => {
                    const HEX: &[u8; 16] = b"0123456789abcdef";
                    let v = c as u32;
                    self.bytes(&[
                        b'\\',
                        b'u',
                        b'0',
                        b'0',
                        HEX[(v >> 4) as usize],
                        HEX[(v & 15) as usize],
                    ]);
                }
                c => {
                    let mut tmp = [0u8; 4];
                    self.bytes(c.encode_utf8(&mut tmp).as_bytes());
                }
            }
        }
        self.bytes(b"\"");
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

fn skip_ws(s: &[u8], mut i: usize) -> usize {
    while i < s.len() && matches!(s[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    i
}

/// The end (exclusive) of the value starting at `i`.
fn value_end(s: &[u8], i: usize) -> Option<usize> {
    let i = skip_ws(s, i);
    match *s.get(i)? {
        b'"' => {
            let mut j = i + 1;
            while j < s.len() {
                match s[j] {
                    b'\\' => j += 2,
                    b'"' => return Some(j + 1),
                    _ => j += 1,
                }
            }
            None
        }
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut j = i;
            while j < s.len() {
                match s[j] {
                    b'"' => {
                        j = value_end(s, j)?;
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(j + 1);
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            None
        }
        _ => {
            let mut j = i;
            while j < s.len() && !matches!(s[j], b',' | b'}' | b']' | b' ' | b'\n' | b'\r' | b'\t')
            {
                j += 1;
            }
            Some(j)
        }
    }
}

/// The value of `key` in the object `obj` (raw JSON text).
pub fn field<'a>(obj: &'a [u8], key: &str) -> Option<&'a [u8]> {
    let mut i = skip_ws(obj, 0);
    if obj.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    loop {
        i = skip_ws(obj, i);
        if obj.get(i)? == &b'}' {
            return None;
        }
        let kend = value_end(obj, i)?;
        let k = &obj[i..kend];
        i = skip_ws(obj, kend);
        if obj.get(i)? != &b':' {
            return None;
        }
        let vstart = skip_ws(obj, i + 1);
        let vend = value_end(obj, vstart)?;
        if k.len() >= 2 && &k[1..k.len() - 1] == key.as_bytes() {
            return Some(&obj[vstart..vend]);
        }
        i = skip_ws(obj, vend);
        match obj.get(i)? {
            b',' => i += 1,
            _ => return None,
        }
    }
}

/// Follows a path of object keys.
pub fn path<'a>(mut v: &'a [u8], keys: &[&str]) -> Option<&'a [u8]> {
    for k in keys {
        v = field(v, k)?;
    }
    Some(v)
}

/// Decodes a JSON string value (with its quotes) into `out`; returns the
/// number of UTF-8 bytes written (cut at `out.len()` on a character
/// boundary).
pub fn string(v: &[u8], out: &mut [u8]) -> Option<usize> {
    if v.len() < 2 || v[0] != b'"' || v[v.len() - 1] != b'"' {
        return None;
    }
    let s = &v[1..v.len() - 1];
    let mut n = 0;
    let mut i = 0;
    fn put(out: &mut [u8], c: char, n: &mut usize) {
        let mut tmp = [0u8; 4];
        let e = c.encode_utf8(&mut tmp).as_bytes();
        if *n + e.len() <= out.len() {
            out[*n..*n + e.len()].copy_from_slice(e);
            *n += e.len();
        }
    }
    let hex4 = |b: &[u8]| -> Option<u32> {
        let t = core::str::from_utf8(b.get(..4)?).ok()?;
        u32::from_str_radix(t, 16).ok()
    };
    while i < s.len() {
        let b = s[i];
        if b != b'\\' {
            // Copy a run of plain bytes (already UTF-8).
            let start = i;
            while i < s.len() && s[i] != b'\\' {
                i += 1;
            }
            let run = &s[start..i];
            let take = run.len().min(out.len() - n);
            // Do not cut a character in two.
            let mut take2 = take;
            while take2 > 0 && take2 < run.len() && (run[take2] & 0xc0) == 0x80 {
                take2 -= 1;
            }
            out[n..n + take2].copy_from_slice(&run[..take2]);
            n += take2;
            continue;
        }
        let e = *s.get(i + 1)?;
        i += 2;
        let c = match e {
            b'n' => '\n',
            b't' => '\t',
            b'r' => '\r',
            b'b' => '\u{8}',
            b'f' => '\u{c}',
            b'/' => '/',
            b'\\' => '\\',
            b'"' => '"',
            b'u' => {
                let mut cp = hex4(&s[i..])?;
                i += 4;
                if (0xd800..0xdc00).contains(&cp)
                    && s.get(i) == Some(&b'\\')
                    && s.get(i + 1) == Some(&b'u')
                {
                    let lo = hex4(&s[i + 2..])?;
                    if (0xdc00..0xe000).contains(&lo) {
                        cp = 0x10000 + ((cp - 0xd800) << 10) + (lo - 0xdc00);
                        i += 6;
                    }
                }
                char::from_u32(cp).unwrap_or('\u{fffd}')
            }
            _ => return None,
        };
        put(out, c, &mut n);
    }
    Some(n)
}

/// A string field compared to `expect` (for short values such as types).
pub fn is(v: Option<&[u8]>, expect: &str) -> bool {
    match v {
        Some(v) => v.len() == expect.len() + 2 && &v[1..v.len() - 1] == expect.as_bytes(),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_and_unescape() {
        let doc = "{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Ciao \\\"Valerio\\\"\\n\\u00e8 \\ud83d\\ude00 ok\"},\"x\":[1,{\"a\":\"}\"}]}".as_bytes();
        assert!(is(field(doc, "type"), "content_block_delta"));
        assert_eq!(field(doc, "index"), Some(&b"0"[..]));
        assert!(is(path(doc, &["delta", "type"]), "text_delta"));
        let mut out = [0u8; 64];
        let n = string(path(doc, &["delta", "text"]).unwrap(), &mut out).unwrap();
        assert_eq!(core::str::from_utf8(&out[..n]).unwrap(), "Ciao \"Valerio\"\nè 😀 ok");
        assert!(field(doc, "missing").is_none());
    }

    #[test]
    fn write_strings() {
        let mut buf = [0u8; 64];
        let mut w = Writer::new(&mut buf);
        w.raw("{\"t\":");
        w.string("a\"b\\c\nè\u{1}");
        w.raw("}");
        assert_eq!(w.as_bytes(), "{\"t\":\"a\\\"b\\\\c\\nè\\u0001\"}".as_bytes());
        assert!(!w.overflow);
    }
}
