//! HTTP/1.1 server helpers (RFC 9110, RFC 9112) without a heap: parsing a
//! request head, decoding URLs and forms, reading cookies, and writing
//! responses and HTML into a fixed buffer.

#![no_std]

use core::fmt;

/// Largest request head (request line and headers) a server accepts.
pub const MAX_HEAD: usize = 8192;

/// A parsed request head. Every field borrows from the received bytes.
#[derive(Debug)]
pub struct Request<'a> {
    pub method: &'a str,
    /// The path, still percent-encoded, without the query.
    pub path: &'a str,
    /// The query string after `?`, or "".
    pub query: &'a str,
    /// The header lines (after the request line), each ending in CRLF.
    headers: &'a str,
    /// Length of the head including the blank line: the body starts there.
    pub head_len: usize,
}

/// Why a request was refused.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Error {
    /// Not HTTP/1.x, or a broken request line or header.
    BadRequest,
    /// The head is larger than `MAX_HEAD`.
    TooLarge,
}

/// Parses the request head at the start of `buf`. Returns `Ok(None)` while
/// the head is incomplete (no blank line yet).
pub fn parse(buf: &[u8]) -> Result<Option<Request<'_>>, Error> {
    let Some(end) = find(buf, b"\r\n\r\n") else {
        return if buf.len() >= MAX_HEAD { Err(Error::TooLarge) } else { Ok(None) };
    };
    if end + 4 > MAX_HEAD {
        return Err(Error::TooLarge);
    }
    let head = core::str::from_utf8(&buf[..end + 2]).map_err(|_| Error::BadRequest)?;
    let (line, headers) = head.split_once("\r\n").ok_or(Error::BadRequest)?;
    let mut parts = line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(Error::BadRequest);
    };
    if !version.starts_with("HTTP/1.")
        || method.is_empty()
        || !method.bytes().all(|b| b.is_ascii_uppercase())
        || !target.starts_with('/')
    {
        return Err(Error::BadRequest);
    }
    for h in headers.split("\r\n").filter(|h| !h.is_empty()) {
        // Every header line is "name: value"; obsolete line folding is
        // refused (RFC 9112 5.2).
        let Some((name, _)) = h.split_once(':') else { return Err(Error::BadRequest) };
        if name.is_empty() || name.bytes().any(|b| b <= b' ') {
            return Err(Error::BadRequest);
        }
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    Ok(Some(Request { method, path, query, headers, head_len: end + 4 }))
}

impl<'a> Request<'a> {
    /// The value of header `name` (case-insensitive), trimmed.
    pub fn header(&self, name: &str) -> Option<&'a str> {
        self.headers.split("\r\n").find_map(|h| {
            let (n, v) = h.split_once(':')?;
            n.eq_ignore_ascii_case(name).then(|| v.trim())
        })
    }

    /// The body length announced by `Content-Length` (0 without one).
    /// `None` for an unreadable value, for several `Content-Length` headers
    /// that differ (RFC 9112 6.3) or for a chunked body (not supported).
    pub fn content_length(&self) -> Option<u64> {
        if self.header("Transfer-Encoding").is_some() {
            return None;
        }
        let mut length = None;
        for h in self.headers.split("\r\n") {
            let Some((n, v)) = h.split_once(':') else { continue };
            if !n.eq_ignore_ascii_case("Content-Length") {
                continue;
            }
            let value: u64 = v.trim().parse().ok()?;
            if length.is_some_and(|l| l != value) {
                return None;
            }
            length = Some(value);
        }
        Some(length.unwrap_or(0))
    }

    /// The value of cookie `name`.
    pub fn cookie(&self, name: &str) -> Option<&'a str> {
        self.headers.split("\r\n").find_map(|h| {
            let (n, v) = h.split_once(':')?;
            if !n.eq_ignore_ascii_case("Cookie") {
                return None;
            }
            v.split(';').find_map(|c| {
                let (k, v) = c.trim().split_once('=')?;
                (k == name).then_some(v)
            })
        })
    }

    /// True if the client wants the connection kept open after this
    /// request (the HTTP/1.1 default).
    pub fn keep_alive(&self) -> bool {
        !self.header("Connection").is_some_and(|v| v.eq_ignore_ascii_case("close"))
    }

    /// Picks Italian when the client's preferred language is Italian.
    pub fn prefers_italian(&self) -> bool {
        self.header("Accept-Language").and_then(|v| v.split(',').next()).is_some_and(|first| {
            let tag = first.split(';').next().unwrap_or("").trim();
            tag.len() >= 2 && tag[..2].eq_ignore_ascii_case("it")
        })
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn hex_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Decodes `%XX` escapes (and `+` as a space when `form` is true, as in
/// query strings and form bodies) into `out`. Returns the text, or `None`
/// for a broken escape, invalid UTF-8 or text longer than `out`.
pub fn decode<'o>(input: &str, form: bool, out: &'o mut [u8]) -> Option<&'o str> {
    let b = input.as_bytes();
    let (mut i, mut n) = (0, 0);
    while i < b.len() {
        let c = match b[i] {
            b'%' => {
                let hi = hex_value(*b.get(i + 1)?)?;
                let lo = hex_value(*b.get(i + 2)?)?;
                i += 2;
                hi << 4 | lo
            }
            b'+' if form => b' ',
            c => c,
        };
        *out.get_mut(n)? = c;
        n += 1;
        i += 1;
    }
    core::str::from_utf8(&out[..n]).ok()
}

/// Finds field `name` in a query string or an
/// `application/x-www-form-urlencoded` body and decodes it into `out`.
pub fn field<'o>(form: &str, name: &str, out: &'o mut [u8]) -> Option<&'o str> {
    let raw = form.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        (k == name).then_some(v)
    })?;
    decode(raw, true, out)
}

/// Writes text into a fixed buffer; remembers an overflow instead of
/// failing, so a page can be built with `write!` and checked once.
pub struct Out<'a> {
    buf: &'a mut [u8],
    pub len: usize,
    pub overflow: bool,
}

impl<'a> Out<'a> {
    pub fn new(buf: &'a mut [u8]) -> Self {
        Out { buf, len: 0, overflow: false }
    }

    pub fn bytes(&mut self, b: &[u8]) {
        match self.buf.get_mut(self.len..self.len + b.len()) {
            Some(dst) => {
                dst.copy_from_slice(b);
                self.len += b.len();
            }
            None => self.overflow = true,
        }
    }

    pub fn str(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }

    /// Text with the HTML special characters escaped (safe in element
    /// content and in quoted attribute values).
    pub fn html(&mut self, s: &str) {
        let mut rest = s;
        while let Some(i) = rest.find(['&', '<', '>', '"', '\'']) {
            self.str(&rest[..i]);
            self.str(match rest.as_bytes()[i] {
                b'&' => "&amp;",
                b'<' => "&lt;",
                b'>' => "&gt;",
                b'"' => "&quot;",
                _ => "&#39;",
            });
            rest = &rest[i + 1..];
        }
        self.str(rest);
    }

    /// Text percent-encoded for use in a URL path: everything but
    /// unreserved characters and `/` is escaped.
    pub fn url(&mut self, s: &str) {
        for &b in s.as_bytes() {
            if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
                self.bytes(&[b]);
            } else {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                self.bytes(&[b'%', HEX[(b >> 4) as usize], HEX[(b & 15) as usize]]);
            }
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    /// Moves the written text `by` bytes later in the buffer, to make room
    /// in front of it (for response headers written after the body).
    pub fn shift(&mut self, by: usize) -> bool {
        if self.len + by > self.buf.len() {
            self.overflow = true;
            return false;
        }
        self.buf.copy_within(0..self.len, by);
        self.len += by;
        true
    }

    pub fn buf_mut(&mut self) -> &mut [u8] {
        self.buf
    }
}

impl fmt::Write for Out<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.str(s);
        Ok(())
    }
}

/// The reason phrase of a status code.
pub fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        303 => "See Other",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        507 => "Insufficient Storage",
        _ => "",
    }
}

/// Writes a status line and the common headers into `out`. The referrer
/// policy is `same-origin`: with `no-referrer` browsers send `Origin: null`
/// on form posts, and servers could no longer check where a form came from. `extra` holds
/// more header lines, each ending in CRLF. The caller writes the body
/// after it (exactly `length` bytes).
pub fn head(out: &mut Out, status: u16, content_type: &str, length: u64, extra: &str) {
    use fmt::Write;
    let _ = write!(
        out,
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {length}\r\n\
         Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\n\
         Referrer-Policy: same-origin\r\n{extra}\r\n",
        reason(status)
    );
}

/// The content type for a file name, from its extension.
pub fn content_type(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    let is = |e: &str| ext.eq_ignore_ascii_case(e);
    if is("txt") || is("md") || is("log") || is("csv") {
        "text/plain; charset=utf-8"
    } else if is("png") {
        "image/png"
    } else if is("jpg") || is("jpeg") {
        "image/jpeg"
    } else if is("gif") {
        "image/gif"
    } else if is("pdf") {
        "application/pdf"
    } else if is("json") {
        "application/json"
    } else {
        "application/octet-stream"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use core::fmt::Write;

    #[test]
    fn parses_a_request() {
        let raw = b"GET /files/Docs%20x?sort=name&x=1 HTTP/1.1\r\nHost: nas\r\n\
            Cookie: a=1; foddi_session=abc123\r\nAccept-Language: it-IT,it;q=0.9,en;q=0.8\r\n\
            Content-Length: 12\r\n\r\nbody";
        let r = parse(raw).unwrap().unwrap();
        assert_eq!(r.method, "GET");
        assert_eq!(r.path, "/files/Docs%20x");
        assert_eq!(r.query, "sort=name&x=1");
        assert_eq!(r.header("host"), Some("nas"));
        assert_eq!(r.cookie("foddi_session"), Some("abc123"));
        assert_eq!(r.cookie("missing"), None);
        assert_eq!(r.content_length(), Some(12));
        assert!(r.prefers_italian());
        assert!(r.keep_alive());
        assert_eq!(&raw[r.head_len..], b"body");
    }

    #[test]
    fn incomplete_and_bad_requests() {
        assert!(parse(b"GET / HTTP/1.1\r\nHost: x\r\n").unwrap().is_none());
        assert_eq!(parse(b"GET / SMTP\r\n\r\n").unwrap_err(), Error::BadRequest);
        assert_eq!(parse(b"get / HTTP/1.1\r\n\r\n").unwrap_err(), Error::BadRequest);
        assert_eq!(parse(b"GET x HTTP/1.1\r\n\r\n").unwrap_err(), Error::BadRequest);
        assert_eq!(parse(b"GET / HTTP/1.1\r\n folded\r\n\r\n").unwrap_err(), Error::BadRequest);
        assert_eq!(parse(&[b'a'; MAX_HEAD]).unwrap_err(), Error::TooLarge);
        let chunked = b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n";
        assert_eq!(parse(chunked).unwrap().unwrap().content_length(), None);
        let twice = b"POST / HTTP/1.1\r\nContent-Length: 3\r\ncontent-length: 3\r\n\r\n";
        assert_eq!(parse(twice).unwrap().unwrap().content_length(), Some(3));
        let differ = b"POST / HTTP/1.1\r\nContent-Length: 3\r\nContent-Length: 30\r\n\r\n";
        assert_eq!(parse(differ).unwrap().unwrap().content_length(), None);
        let close = b"GET / HTTP/1.1\r\nConnection: close\r\n\r\n";
        assert!(!parse(close).unwrap().unwrap().keep_alive());
        let english = b"GET / HTTP/1.1\r\nAccept-Language: en-US,it;q=0.5\r\n\r\n";
        assert!(!parse(english).unwrap().unwrap().prefers_italian());
    }

    #[test]
    fn decodes_urls_and_forms() {
        let mut out = [0u8; 64];
        assert_eq!(decode("Citt%C3%A0%20nuova", false, &mut out), Some("Città nuova"));
        assert_eq!(decode("a+b", false, &mut out), Some("a+b"));
        assert_eq!(decode("a+b", true, &mut out), Some("a b"));
        assert_eq!(decode("%zz", false, &mut out), None);
        assert_eq!(decode("%4", false, &mut out), None);
        assert_eq!(decode("%FF", false, &mut out), None);
        let mut small = [0u8; 2];
        assert_eq!(decode("abc", false, &mut small), None);
        let form = "user=admin&password=p%26ss+word&empty=";
        assert_eq!(field(form, "password", &mut out), Some("p&ss word"));
        assert_eq!(field(form, "empty", &mut out), Some(""));
        assert_eq!(field(form, "nope", &mut out), None);
    }

    #[test]
    fn writes_html_and_urls() {
        let mut buf = [0u8; 128];
        let mut o = Out::new(&mut buf);
        o.html("<a href=\"x\">Tom & 'Jerry'</a>");
        assert_eq!(
            core::str::from_utf8(o.as_bytes()).unwrap(),
            "&lt;a href=&quot;x&quot;&gt;Tom &amp; &#39;Jerry&#39;&lt;/a&gt;"
        );
        let mut buf = [0u8; 64];
        let mut o = Out::new(&mut buf);
        o.url("/Docs/città & co.txt");
        assert_eq!(core::str::from_utf8(o.as_bytes()).unwrap(), "/Docs/citt%C3%A0%20%26%20co.txt");
        let mut tiny = [0u8; 4];
        let mut o = Out::new(&mut tiny);
        let _ = write!(o, "{}", 12345);
        assert!(o.overflow);
    }

    #[test]
    fn writes_a_response_head() {
        let mut buf = [0u8; 512];
        let mut o = Out::new(&mut buf);
        head(&mut o, 404, "text/html; charset=utf-8", 5, "Set-Cookie: a=b\r\n");
        let text = core::str::from_utf8(o.as_bytes()).unwrap();
        assert!(text.starts_with("HTTP/1.1 404 Not Found\r\n"));
        assert!(text.contains("Content-Length: 5\r\n"));
        assert!(text.contains("Set-Cookie: a=b\r\n"));
        assert!(text.ends_with("\r\n\r\n"));
        assert_eq!(content_type("Foto.JPG"), "image/jpeg");
        assert_eq!(content_type("archive"), "application/octet-stream");
    }

    #[test]
    fn shifts_a_body() {
        let mut buf = [0u8; 16];
        let mut o = Out::new(&mut buf);
        o.str("body");
        assert!(o.shift(3));
        o.buf_mut()[..3].copy_from_slice(b"hd:");
        assert_eq!(o.as_bytes(), b"hd:body");
        assert!(!o.shift(20));
    }
}
