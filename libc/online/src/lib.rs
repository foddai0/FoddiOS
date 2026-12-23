//! What the apps that use online accounts (Calendar, Mail) share: the
//! connection they are given ([`Web`]), addresses, the OAuth 2.0 device
//! sign-in ([`oauth`]) and a small XML reader ([`xml`]). No input or
//! output here.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

#[cfg(feature = "system")]
pub mod net;
pub mod oauth;
pub mod secrets;
#[cfg(feature = "system")]
pub mod worker;
pub mod xml;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Why something with a server did not work, in the terms the user is told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// This computer has no connection.
    Offline,
    /// The server's name does not exist.
    NoServer,
    /// The server does not answer.
    Connect,
    /// The connection is not secure (certificate, TLS).
    Tls,
    /// The server refuses the user name, password or token.
    SignIn,
    /// The account may not do this.
    Denied,
    /// Nothing at this address.
    NotFound,
    /// Someone changed it in the meantime.
    Changed,
    /// The server asks to wait.
    Busy,
    /// Too large to read.
    TooBig,
    /// Not an iCalendar file.
    NotCalendar,
    /// Another HTTP status.
    Http(u16),
    /// An answer that does not follow the protocol.
    Protocol,
}

impl Error {
    /// The error an HTTP status stands for.
    pub fn of_status(status: u16) -> Error {
        match status {
            401 => Error::SignIn,
            403 => Error::Denied,
            404 | 410 => Error::NotFound,
            409 | 412 => Error::Changed,
            429 | 503 => Error::Busy,
            s => Error::Http(s),
        }
    }
}

pub struct Response {
    pub status: u16,
    pub location: Option<String>,
    pub etag: Option<String>,
    pub body: Vec<u8>,
}

impl Response {
    /// The body of a 2xx answer.
    pub fn ok(self) -> Result<Vec<u8>, Error> {
        if (200..300).contains(&self.status) {
            Ok(self.body)
        } else {
            Err(Error::of_status(self.status))
        }
    }
}

/// HTTPS to any host. Redirects are not followed here.
pub trait Web {
    fn send(
        &mut self,
        method: &str,
        url: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Response, Error>;
}

/// An `https://` address in parts: host, port, path with its query.
pub fn split(url: &str) -> Option<(&str, u16, &str)> {
    let rest = url.strip_prefix("https://")?;
    let n = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, path) = rest.split_at(n);
    let (host, port) = match host.split_once(':') {
        Some((h, p)) => (h, p.parse().ok()?),
        None => (host, 443),
    };
    let good = !host.is_empty()
        && host.len() <= 253
        && host.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'.');
    // Nothing that could end the request line or a header field.
    let clean = path.bytes().all(|c| c > b' ' && c < 0x7f);
    let path = path.split('#').next().unwrap_or("");
    (good && clean).then_some((host, port, if path.is_empty() { "/" } else { path }))
}

/// `href` as an absolute address, seen from `base`.
pub fn resolve(base: &str, href: &str) -> Option<String> {
    let href = href.trim();
    if href.starts_with("https://") {
        return split(href).map(|_| String::from(href));
    }
    if href.contains("://") {
        return None;
    }
    let (host, port, path) = split(base)?;
    let origin =
        if port == 443 { format!("https://{host}") } else { format!("https://{host}:{port}") };
    let url = if href.starts_with("//") {
        format!("https:{href}")
    } else if href.starts_with('/') {
        format!("{origin}{href}")
    } else {
        let path = path.split('?').next().unwrap_or("/");
        let dir = &path[..path.rfind('/').map_or(0, |i| i + 1)];
        format!("{origin}{dir}{href}")
    };
    let good = split(&url).is_some();
    good.then_some(url)
}

/// Whether the password for `home` may go to `other` too: the same host, or
/// one of the same organization (`caldav.example.com` and
/// `p12.example.com`), as large services spread over several hosts.
pub fn same_site(home: &str, other: &str) -> bool {
    let (Some((h, hp, _)), Some((o, op, _))) = (split(home), split(other)) else { return false };
    let (h, o) = (h.to_ascii_lowercase(), o.to_ascii_lowercase());
    if h == o {
        return hp == op;
    }
    if hp != op {
        return false;
    }
    let labels: Vec<&str> = h.split('.').collect();
    let site = if labels.len() >= 3 {
        let parent = &labels[1..];
        // `co.uk`, `com.au`, `gov.it`: shared by strangers.
        let public = parent.len() == 2 && parent[1].len() == 2 && parent[0].len() <= 3;
        if public { h.as_str() } else { &h[labels[0].len() + 1..] }
    } else {
        h.as_str()
    };
    // An address in numbers has no parent.
    let numeric = h.bytes().all(|c| c.is_ascii_digit() || c == b'.');
    !numeric && (o == site || o.strip_suffix(site).is_some_and(|p| p.ends_with('.')))
}

/// Standard base64 (RFC 4648).
pub fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut o = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                o.push(A[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                o.push('=');
            }
        }
    }
    o
}

/// `s` with everything but unreserved characters percent-encoded.
pub fn uri_encode(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

/// Clears a secret from memory.
pub fn wipe(s: &mut String) {
    // SAFETY: zeros keep the String valid UTF-8.
    foddi_crypto::wipe(unsafe { s.as_bytes_mut() });
    s.clear();
}

/// A JSON string's value.
pub fn json_text(v: Option<&[u8]>) -> Option<String> {
    let v = v?;
    // A decoded string is never longer than its escaped form.
    let mut out = alloc::vec![0u8; v.len()];
    let n = foddi_json::string(v, &mut out)?;
    out.truncate(n);
    String::from_utf8(out).ok()
}

/// The string in field `name` of a JSON object.
pub fn json_field(obj: &[u8], name: &str) -> Option<String> {
    json_text(foddi_json::field(obj, name))
}

/// `s` as a JSON string, quotes included.
pub fn json_quoted(s: &str) -> String {
    let mut buf = alloc::vec![0u8; s.len() * 6 + 2];
    let mut w = foddi_json::Writer::new(&mut buf);
    w.string(s);
    let n = w.len;
    buf.truncate(n);
    String::from_utf8(buf).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(split("https://a.example"), Some(("a.example", 443, "/")));
        assert_eq!(split("https://a.example:8443/x?y=1#z"), Some(("a.example", 8443, "/x?y=1")));
        for bad in [
            "http://a.example/",
            "https:///x",
            "https://a b/",
            "https://a/x y",
            "https://a/x\r\nHost: b",
            "https://user@a/",
            "https://a:99999/",
        ] {
            assert_eq!(split(bad), None, "{bad}");
        }
        let b = "https://dav.example.com/a/b?c";
        assert_eq!(resolve(b, "/x/").unwrap(), "https://dav.example.com/x/");
        assert_eq!(resolve(b, "x").unwrap(), "https://dav.example.com/a/x");
        assert_eq!(resolve(b, "https://o.example/").unwrap(), "https://o.example/");
        assert_eq!(resolve(b, "http://dav.example.com/x"), None);
        assert_eq!(resolve("https://h.example:8443/a", "/b").unwrap(), "https://h.example:8443/b");
    }

    #[test]
    fn where_a_password_may_go() {
        let ok = |a: &str, b: &str| same_site(&format!("https://{a}/"), &format!("https://{b}/"));
        assert!(ok("caldav.example.com", "p12-caldav.example.com"));
        assert!(ok("example.com", "dav.example.com") && ok("Dav.example.com", "dav.EXAMPLE.com"));
        assert!(!ok("caldav.example.com", "example.org"));
        assert!(!ok("caldav.example.com", "evilexample.com"));
        assert!(!ok("example.co.uk", "other.co.uk"));
        assert!(!ok("dav.example.com", "dav.example.com:8443"));
        assert!(!ok("192.0.2.1", "198.0.2.1") && ok("dav.example.co.uk", "x.example.co.uk"));
    }

    #[test]
    fn encodings() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(uri_encode("a b/\u{e8}"), "a%20b%2F%C3%A8");
        assert_eq!(json_quoted("a\"\n"), "\"a\\\"\\n\"");
        assert_eq!(json_field(b"{\"a\":\"\\u00e8\"}", "a").unwrap(), "\u{e8}");
    }
}
