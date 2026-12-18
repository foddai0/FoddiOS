//! A WebDAV destination (RFC 4918): Nextcloud, ownCloud, NAS boxes and
//! any server that speaks it. Objects map to files under a base folder,
//! `data/3f/...` to nested collections. The HTTP transport (TCP and TLS
//! on FoddiOS, a fake server in the tests) is behind [`Http`].

use crate::Error;
use crate::store::Store;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// One HTTP response, whole.
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Sends one request to the server and returns its response. `path` is
/// absolute and already percent-encoded.
pub trait Http {
    fn request(
        &mut self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Response, Error>;
}

/// A WebDAV folder seen as a [`Store`].
pub struct WebDav<H: Http> {
    http: H,
    /// `https://host[:port]`, for the `Destination` header of MOVE.
    origin: String,
    /// The folder's path, percent-encoded, ending in `/`.
    base: String,
    /// The same path decoded, to compare with the hrefs of PROPFIND.
    base_plain: String,
    /// `Basic ...`, or empty without credentials.
    auth: String,
    /// Collections known to exist (relative, ending in `/`).
    made: BTreeSet<String>,
    /// Counts temporary uploads, so their names never repeat.
    uploads: u64,
}

/// Splits `https://host[:port]/path` into origin and path. Only HTTPS:
/// the password travels in every request.
pub fn split_url(url: &str) -> Result<(&str, &str), Error> {
    let rest = url
        .strip_prefix("https://")
        .ok_or(Error::Unsupported("WebDAV needs an https:// address"))?;
    let slash = rest.find('/').unwrap_or(rest.len());
    if slash == 0 {
        return Err(Error::Unsupported("the address has no host"));
    }
    let origin = &url[..8 + slash];
    let path = &rest[slash..];
    Ok((origin, if path.is_empty() { "/" } else { path }))
}

impl<H: Http> WebDav<H> {
    /// `url` is the folder that holds the repository (made if missing).
    pub fn new(http: H, url: &str, user: &str, password: &str) -> Result<Self, Error> {
        let (origin, path) = split_url(url)?;
        let mut base = String::from(path);
        if !base.ends_with('/') {
            base.push('/');
        }
        let base_plain =
            percent_decode(&base).ok_or(Error::Unsupported("bad %-escape in the address"))?;
        let auth = if user.is_empty() {
            String::new()
        } else {
            let mut pair = format!("{user}:{password}");
            let a = format!("Basic {}", base64(pair.as_bytes()));
            // SAFETY: writing zeros keeps the String valid UTF-8.
            unsafe { pair.as_bytes_mut() }.fill(0);
            a
        };
        Ok(WebDav {
            http,
            origin: String::from(origin),
            base,
            base_plain,
            auth,
            made: BTreeSet::new(),
            uploads: 0,
        })
    }

    pub fn http(&mut self) -> &mut H {
        &mut self.http
    }

    fn call(
        &mut self,
        method: &str,
        rel: &str,
        extra: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Response, Error> {
        let path = format!("{}{}", self.base, encode_path(rel));
        let mut headers: Vec<(&str, &str)> = Vec::with_capacity(extra.len() + 1);
        if !self.auth.is_empty() {
            headers.push(("Authorization", self.auth.as_str()));
        }
        headers.extend_from_slice(extra);
        let r = self.http.request(method, &path, &headers, body)?;
        match r.status {
            401 | 403 => Err(Error::Io(format!(
                "{method} {rel}: the server refused the user name or password (HTTP {})",
                r.status
            ))),
            507 => Err(Error::Io(String::from("the server is full (HTTP 507)"))),
            _ => Ok(r),
        }
    }

    /// Makes the collection at the absolute, encoded `path` (ending in
    /// `/`), and its parents when the server says they are missing (409).
    fn make_abs(&mut self, path: &str, depth: u32) -> Result<(), Error> {
        let mut headers: Vec<(&str, &str)> = Vec::new();
        if !self.auth.is_empty() {
            headers.push(("Authorization", self.auth.as_str()));
        }
        let r = self.http.request("MKCOL", path, &headers, &[])?;
        match r.status {
            201 | 405 => Ok(()),
            409 if depth < 16 => {
                let p = path.trim_end_matches('/');
                let parent = &p[..p.rfind('/').map_or(0, |i| i + 1)];
                if parent.is_empty() || parent == "/" {
                    return Err(Error::Io(format!("MKCOL {path}: HTTP 409")));
                }
                let parent = String::from(parent);
                self.make_abs(&parent, depth + 1)?;
                self.make_abs(path, depth + 1)
            }
            401 | 403 => Err(Error::Io(format!(
                "MKCOL {path}: the server refused the user name or password (HTTP {})",
                r.status
            ))),
            s if (200..300).contains(&s) => Ok(()),
            s => Err(Error::Io(format!("MKCOL {path}: HTTP {s}"))),
        }
    }

    /// Makes the collection `dir` (relative, ending in `/`) and its parents.
    fn make_dirs(&mut self, dir: &str) -> Result<(), Error> {
        if !self.made.contains("") {
            let base = self.base.clone();
            self.make_abs(&base, 0)?;
            self.made.insert(String::new());
        }
        let mut end = 0;
        while let Some(i) = dir[end..].find('/') {
            end += i + 1;
            let part = &dir[..end];
            if self.made.contains(part) {
                continue;
            }
            let r = self.call("MKCOL", part, &[], &[])?;
            // 201 made; 405 it was already there (RFC 4918, 9.3.1).
            if !matches!(r.status, 201 | 405) && !(200..300).contains(&r.status) {
                return Err(Error::Io(format!("MKCOL {part}: HTTP {}", r.status)));
            }
            self.made.insert(String::from(part));
        }
        Ok(())
    }

    /// Lists `dir` (relative, "" or ending in `/`) and below into `out`.
    fn walk(&mut self, dir: &str, out: &mut Vec<String>) -> Result<(), Error> {
        let r = self.call(
            "PROPFIND",
            dir,
            &[("Depth", "1"), ("Content-Type", "application/xml; charset=utf-8")],
            PROPFIND_BODY,
        )?;
        if r.status == 404 {
            return Ok(());
        }
        if r.status != 207 {
            return Err(Error::Io(format!("PROPFIND {dir}: HTTP {}", r.status)));
        }
        let text = core::str::from_utf8(&r.body)
            .map_err(|_| Error::Io(String::from("PROPFIND: not UTF-8")))?;
        let here = format!("{}{}", self.base_plain, dir);
        let mut subdirs = Vec::new();
        for (href, is_dir) in parse_multistatus(text)? {
            let Some(path) = href_path(&href) else { continue };
            let Some(rel) = path.strip_prefix(here.as_str()) else { continue };
            let rel = rel.trim_end_matches('/');
            if rel.is_empty() || rel.contains('/') {
                continue; // the folder itself, or not a direct child
            }
            if is_dir {
                let sub = format!("{dir}{rel}/");
                self.made.insert(sub.clone());
                subdirs.push(sub);
            } else if !rel.starts_with(".tmp-") {
                out.push(format!("{dir}{rel}"));
            }
        }
        for sub in subdirs {
            self.walk(&sub, out)?;
        }
        Ok(())
    }
}

const PROPFIND_BODY: &[u8] = b"<?xml version=\"1.0\" encoding=\"utf-8\"?>\
<d:propfind xmlns:d=\"DAV:\"><d:prop><d:resourcetype/></d:prop></d:propfind>";

impl<H: Http> Store for WebDav<H> {
    fn put(&mut self, name: &str, data: &[u8]) -> Result<(), Error> {
        let dir = name.rfind('/').map_or("", |i| &name[..=i]);
        self.make_dirs(dir)?;
        // Upload under a temporary name, then move it into place, so a cut
        // upload never shows under the real name.
        self.uploads += 1;
        let tmp = format!("{dir}.tmp-{}-{}", crate::store::base_name(name), self.uploads);
        let r = self.call("PUT", &tmp, &[("Content-Type", "application/octet-stream")], data)?;
        if !(200..300).contains(&r.status) {
            return Err(Error::Io(format!("PUT {name}: HTTP {}", r.status)));
        }
        let dest = format!("{}{}{}", self.origin, self.base, encode_path(name));
        let r =
            self.call("MOVE", &tmp, &[("Destination", dest.as_str()), ("Overwrite", "T")], &[])?;
        if !(200..300).contains(&r.status) {
            let _ = self.call("DELETE", &tmp, &[], &[]);
            return Err(Error::Io(format!("MOVE {name}: HTTP {}", r.status)));
        }
        Ok(())
    }

    fn get(&mut self, name: &str) -> Result<Vec<u8>, Error> {
        let r = self.call("GET", name, &[], &[])?;
        match r.status {
            200 => Ok(r.body),
            404 => Err(Error::NotFound(String::from(name))),
            s => Err(Error::Io(format!("GET {name}: HTTP {s}"))),
        }
    }

    fn get_range(&mut self, name: &str, offset: u64, len: usize) -> Result<Vec<u8>, Error> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let range = format!("bytes={}-{}", offset, offset + len as u64 - 1);
        let r = self.call("GET", name, &[("Range", range.as_str())], &[])?;
        match r.status {
            206 if r.body.len() == len => Ok(r.body),
            206 => Err(Error::Corrupt("range past the end")),
            // A server without ranges sends everything.
            200 => {
                let start =
                    usize::try_from(offset).map_err(|_| Error::Corrupt("range past the end"))?;
                r.body
                    .get(start..start + len)
                    .map(Vec::from)
                    .ok_or(Error::Corrupt("range past the end"))
            }
            404 => Err(Error::NotFound(String::from(name))),
            s => Err(Error::Io(format!("GET {name}: HTTP {s}"))),
        }
    }

    fn list(&mut self, prefix: &str) -> Result<Vec<String>, Error> {
        let dir = prefix.rfind('/').map_or("", |i| &prefix[..=i]);
        let mut out = Vec::new();
        self.walk(dir, &mut out)?;
        out.retain(|n| n.starts_with(prefix));
        Ok(out)
    }

    fn delete(&mut self, name: &str) -> Result<(), Error> {
        let r = self.call("DELETE", name, &[], &[])?;
        if (200..300).contains(&r.status) || r.status == 404 {
            Ok(())
        } else {
            Err(Error::Io(format!("DELETE {name}: HTTP {}", r.status)))
        }
    }
}

/// The local part of an XML name (`d:href` -> `href`).
fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// The `(href, is a collection)` of each `response` in a 207 Multi-Status
/// body. Namespace prefixes vary between servers, so only local names count.
pub fn parse_multistatus(xml: &str) -> Result<Vec<(String, bool)>, Error> {
    let mut out = Vec::new();
    let mut href: Option<String> = None;
    let mut is_dir = false;
    let mut in_response = false;
    let mut rest = xml;
    while let Some(lt) = rest.find('<') {
        let text = &rest[..lt];
        rest = &rest[lt + 1..];
        let gt = rest.find('>').ok_or(Error::Io(String::from("PROPFIND: broken XML")))?;
        let tag = &rest[..gt];
        rest = &rest[gt + 1..];
        if tag.starts_with('?') || tag.starts_with('!') {
            continue;
        }
        let closing = tag.starts_with('/');
        let name = tag
            .trim_start_matches('/')
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("");
        let _ = text;
        match (local(name), closing) {
            ("response", false) => {
                in_response = true;
                href = None;
                is_dir = false;
            }
            ("response", true) => {
                if let Some(h) = href.take() {
                    out.push((h, is_dir));
                }
                in_response = false;
            }
            ("href", false) if in_response && !tag.ends_with('/') => {
                let end = rest.find('<').ok_or(Error::Io(String::from("PROPFIND: broken XML")))?;
                href = Some(unescape_xml(rest[..end].trim()));
            }
            ("collection", false) if in_response => is_dir = true,
            _ => {}
        }
    }
    Ok(out)
}

fn unescape_xml(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// The decoded path of an href, which may be a full URL.
fn href_path(href: &str) -> Option<String> {
    let path = match href.find("://") {
        Some(i) => {
            let after = &href[i + 3..];
            &after[after.find('/')?..]
        }
        None => href,
    };
    percent_decode(path)
}

/// Decodes `%xx` escapes; `None` if one is broken or the result is not UTF-8.
pub fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = core::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Percent-encodes a relative object name (our names are hex, `.`, `-`
/// and `/`, but stay safe for anything).
fn encode_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &c in s.as_bytes() {
        if c.is_ascii_alphanumeric() || b"/-._~".contains(&c) {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}

/// Standard Base64 with padding (RFC 4648), for Basic authentication.
pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            if k <= c.len() {
                out.push(T[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}
