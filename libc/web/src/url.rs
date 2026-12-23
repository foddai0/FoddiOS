//! URLs (a subset of the WHATWG URL standard): `http`, `https` and the
//! browser's own `about:` pages. Parsing, resolving a link against the
//! page's URL, dot-segment removal and percent-encoding of characters that
//! may not appear in a request line.

use alloc::format;
use alloc::string::{String, ToString};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    /// Lower case: "http", "https" or "about".
    pub scheme: String,
    /// Lower case; empty for `about:`.
    pub host: String,
    pub port: u16,
    /// Path and query, starting with '/' (for `about:` the page name).
    pub path: String,
    /// The part after '#', without it.
    pub fragment: Option<String>,
}

fn default_port(scheme: &str) -> u16 {
    if scheme == "https" { 443 } else { 80 }
}

/// Characters a path or query may carry as they are; the rest is
/// percent-encoded (UTF-8 bytes).
fn keep(b: u8) -> bool {
    b > 0x20
        && b < 0x7f
        && !matches!(b, b'"' | b'<' | b'>' | b'`' | b'{' | b'}' | b'|' | b'\\' | b'^')
}

fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if keep(b) || b == b'%' {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Encodes a form value (application/x-www-form-urlencoded).
pub fn encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'*') {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Removes "." and ".." segments (RFC 3986 section 5.2.4) from a path that
/// starts with '/'. The query is left alone.
fn normalize(path: &str) -> String {
    let (p, query) = match path.find('?') {
        Some(i) => (&path[..i], &path[i..]),
        None => (path, ""),
    };
    let mut parts: alloc::vec::Vec<&str> = alloc::vec::Vec::new();
    let segs: alloc::vec::Vec<&str> = p.split('/').skip(1).collect();
    let n = segs.len();
    for (i, seg) in segs.iter().enumerate() {
        let last = i + 1 == n;
        match *seg {
            "." => {
                if last {
                    parts.push("");
                }
            }
            ".." => {
                parts.pop();
                if last {
                    parts.push("");
                }
            }
            s => parts.push(s),
        }
    }
    let mut out = String::new();
    for s in &parts {
        out.push('/');
        out.push_str(s);
    }
    if out.is_empty() {
        out.push('/');
    }
    out.push_str(query);
    out
}

fn split_fragment(s: &str) -> (&str, Option<String>) {
    match s.find('#') {
        Some(i) => (&s[..i], Some(s[i + 1..].to_string())),
        None => (s, None),
    }
}

/// The scheme of `s` when it starts with one ("scheme:").
fn scheme_of(s: &str) -> Option<&str> {
    let colon = s.find(':')?;
    let scheme = &s[..colon];
    let mut bytes = scheme.bytes();
    let first = bytes.next()?;
    if !first.is_ascii_alphabetic()
        || !bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return None;
    }
    Some(scheme)
}

/// Removes tabs and newlines (the URL standard ignores them) and the
/// spaces around.
fn clean(s: &str) -> String {
    s.trim_matches(|c: char| c <= ' ')
        .chars()
        .filter(|&c| c != '\t' && c != '\n' && c != '\r')
        .collect()
}

impl Url {
    /// Parses an absolute URL. Only `http`, `https` and `about` are
    /// accepted.
    pub fn parse(input: &str) -> Option<Url> {
        let input = clean(input);
        let scheme = scheme_of(&input)?.to_ascii_lowercase();
        let rest = &input[scheme.len() + 1..];
        if scheme == "about" {
            let (page, fragment) = split_fragment(rest);
            return Some(Url {
                scheme,
                host: String::new(),
                port: 0,
                path: page.to_ascii_lowercase(),
                fragment,
            });
        }
        if scheme != "http" && scheme != "https" {
            return None;
        }
        let rest = rest.trim_start_matches(['/', '\\']);
        let end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
        let mut authority = &rest[..end];
        if let Some(at) = authority.rfind('@') {
            authority = &authority[at + 1..];
        }
        let (host, port) = match authority.rfind(':') {
            Some(i) if !authority[i + 1..].is_empty() => {
                (&authority[..i], authority[i + 1..].parse::<u16>().ok()?)
            }
            Some(i) => (&authority[..i], default_port(&scheme)),
            None => (authority, default_port(&scheme)),
        };
        if host.is_empty()
            || !host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
        {
            return None;
        }
        let (path, fragment) = split_fragment(&rest[end..]);
        let path = path.replace('\\', "/");
        let path = if path.starts_with('/') { path } else { format!("/{path}") };
        Some(Url {
            host: host.trim_end_matches('.').to_ascii_lowercase(),
            port,
            path: encode(&normalize(&path)),
            fragment,
            scheme,
        })
    }

    /// Resolves `href` (absolute or relative) against this URL. Returns
    /// `None` for schemes the browser does not handle (`mailto:`,
    /// `javascript:`...).
    pub fn join(&self, href: &str) -> Option<Url> {
        let href = clean(href);
        if scheme_of(&href).is_some() {
            return Url::parse(&href);
        }
        if self.scheme == "about" {
            return None;
        }
        if href.starts_with("//") || href.starts_with("\\\\") {
            return Url::parse(&format!("{}:{}", self.scheme, href));
        }
        let mut u = self.clone();
        let (href, fragment) = split_fragment(&href);
        u.fragment = fragment;
        if href.is_empty() {
            return Some(u);
        }
        let base_path = self.path.split('?').next().unwrap_or("/");
        let path = if let Some(q) = href.strip_prefix('?') {
            format!("{base_path}?{q}")
        } else if href.starts_with('/') || href.starts_with('\\') {
            href.replace('\\', "/")
        } else {
            let dir = &base_path[..base_path.rfind('/').map_or(0, |i| i + 1)];
            format!("{dir}{href}")
        };
        u.path = encode(&normalize(&path));
        Some(u)
    }

    pub fn is_https(&self) -> bool {
        self.scheme == "https"
    }

    /// "host" or "host:port" when the port is not the default one.
    pub fn host_port(&self) -> String {
        if self.port == default_port(&self.scheme) {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// The origin as text, such as `https://example.org:8443`
    /// (HTML section 7.5, serialization of a tuple origin).
    pub fn origin(&self) -> String {
        format!("{}://{}", self.scheme, self.host_port())
    }

    /// Same scheme, host and port.
    pub fn same_origin(&self, other: &Url) -> bool {
        self.scheme == other.scheme && self.host == other.host && self.port == other.port
    }

    /// The URL without its fragment (what is fetched).
    pub fn without_fragment(&self) -> String {
        if self.scheme == "about" {
            return format!("about:{}", self.path);
        }
        format!("{}://{}{}", self.scheme, self.host_port(), self.path)
    }

    /// The whole URL, as shown in the address field.
    pub fn to_text(&self) -> String {
        let mut s = self.without_fragment();
        if let Some(f) = &self.fragment {
            s.push('#');
            s.push_str(f);
        }
        s
    }
}

/// Turns what the user typed in the address field into a URL: a full URL,
/// a host name (with or without a path), or words to search for with
/// `search` (the words are appended, form-encoded).
pub fn from_input(input: &str, search: &str) -> Option<Url> {
    let t = input.trim();
    if t.is_empty() {
        return None;
    }
    if t.contains("://") || t.starts_with("about:") {
        return Url::parse(t);
    }
    let first = t.split(['/', '?', '#']).next().unwrap_or("");
    let looks_like_host = !t.contains(' ')
        && (first.contains('.') || first.starts_with("localhost"))
        && !first.starts_with('.')
        && !first.ends_with('.');
    if looks_like_host && let Some(u) = Url::parse(&format!("https://{t}")) {
        return Some(u);
    }
    Url::parse(&format!("{search}{}", encode_component(t)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn parses() {
        let u = p("HTTPS://Example.COM/a/b?x=1#top");
        assert_eq!(u.scheme, "https");
        assert_eq!(u.host, "example.com");
        assert_eq!(u.port, 443);
        assert_eq!(u.path, "/a/b?x=1");
        assert_eq!(u.fragment.as_deref(), Some("top"));
        assert_eq!(p("http://h:8080").path, "/");
        assert_eq!(p("http://h:8080").port, 8080);
        assert_eq!(p("http://user:pw@h/").host, "h");
        assert_eq!(p("http://h/a b").path, "/a%20b");
        assert_eq!(p("http://h/città").path, "/citt%C3%A0");
        assert_eq!(p("about:Home").path, "home");
        assert!(Url::parse("ftp://h/").is_none());
        assert_eq!(p("http:///x").host, "x");
        assert!(Url::parse("http://").is_none());
        assert!(Url::parse("http://h:99999/").is_none());
    }

    #[test]
    fn joins() {
        let b = p("https://ex.com/dir/page.html?q=1");
        let j = |h: &str| b.join(h).map(|u| u.to_text());
        assert_eq!(j("other.html").unwrap(), "https://ex.com/dir/other.html");
        assert_eq!(j("../up.html").unwrap(), "https://ex.com/up.html");
        assert_eq!(j("../../../up.html").unwrap(), "https://ex.com/up.html");
        assert_eq!(j("./").unwrap(), "https://ex.com/dir/");
        assert_eq!(j("/root").unwrap(), "https://ex.com/root");
        assert_eq!(j("//cdn.net/x.css").unwrap(), "https://cdn.net/x.css");
        assert_eq!(j("?p=2").unwrap(), "https://ex.com/dir/page.html?p=2");
        assert_eq!(j("#s").unwrap(), "https://ex.com/dir/page.html?q=1#s");
        assert_eq!(j("http://other.org").unwrap(), "http://other.org/");
        assert_eq!(j(" a\nb.html ").unwrap(), "https://ex.com/dir/ab.html");
        assert!(j("mailto:x@y.z").is_none());
        assert!(j("javascript:void(0)").is_none());
    }

    #[test]
    fn input() {
        let s = "https://s.test/?q=";
        let i = |t: &str| from_input(t, s).unwrap().to_text();
        assert_eq!(i("example.com"), "https://example.com/");
        assert_eq!(i("example.com/a?b"), "https://example.com/a?b");
        assert_eq!(i("http://x.org"), "http://x.org/");
        assert_eq!(i("ciao mondo"), "https://s.test/?q=ciao+mondo");
        assert_eq!(i("perché"), "https://s.test/?q=perch%C3%A9");
        assert_eq!(i("localhost:8080/x"), "https://localhost:8080/x");
        assert!(from_input("  ", s).is_none());
    }
}
