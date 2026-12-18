//! Registry authentication. A registry that wants a token answers `401`
//! with `WWW-Authenticate: Bearer realm="...",service="...",scope="..."`
//! (RFC 6750 section 3). The client asks the realm for a token, with the
//! user's credentials (HTTP Basic, RFC 7617) or anonymously, and repeats
//! the request with `Authorization: Bearer <token>`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use foddi_json::field;

use crate::Error;
use crate::text::{number, string};

/// The scheme of a challenge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Bearer,
    Basic,
}

/// A parsed `WWW-Authenticate` challenge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    pub scheme: Scheme,
    pub realm: String,
    pub service: Option<String>,
    pub scope: Option<String>,
}

/// Reads `token` or `"quoted string"` from the start of `s`; returns the
/// value and the rest.
fn value(s: &str) -> Option<(String, &str)> {
    if let Some(rest) = s.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => return Some((out, &rest[i + 1..])),
                '\\' => out.push(chars.next()?.1),
                c => out.push(c),
            }
        }
        None
    } else {
        let end = s.find([',', ' ', '\t']).unwrap_or(s.len());
        (end > 0).then(|| (String::from(&s[..end]), &s[end..]))
    }
}

impl Challenge {
    /// Parses the first challenge of a `WWW-Authenticate` value.
    pub fn parse(header: &str) -> Result<Challenge, Error> {
        let header = header.trim();
        let (scheme, mut rest) = header.split_once([' ', '\t']).unwrap_or((header, ""));
        let scheme = if scheme.eq_ignore_ascii_case("bearer") {
            Scheme::Bearer
        } else if scheme.eq_ignore_ascii_case("basic") {
            Scheme::Basic
        } else {
            return Err(Error::BadChallenge);
        };
        let (mut realm, mut service, mut scope) = (None, None, None);
        loop {
            rest = rest.trim_start_matches([' ', '\t', ',']);
            if rest.is_empty() {
                break;
            }
            let (name, after) = rest.split_once('=').ok_or(Error::BadChallenge)?;
            let name = name.trim();
            let (v, after) = value(after.trim_start()).ok_or(Error::BadChallenge)?;
            match name.to_ascii_lowercase().as_str() {
                "realm" => realm = Some(v),
                "service" => service = Some(v),
                "scope" => scope = Some(v),
                _ => {}
            }
            rest = after;
            // Another challenge starts after a comma with a scheme and no
            // '=' before the next space: stop at the first one.
            let next = rest.trim_start_matches([' ', '\t', ',']);
            let word_end = next.find([' ', '\t', '=', ',']).unwrap_or(next.len());
            if !next.is_empty() && next.as_bytes().get(word_end) != Some(&b'=') {
                break;
            }
        }
        Ok(Challenge { scheme, realm: realm.ok_or(Error::BadChallenge)?, service, scope })
    }

    /// The host (and port) of the realm. Credentials saved for a registry
    /// may only be sent when this is the registry itself or the realm host
    /// the user confirmed (ADR-0056).
    pub fn realm_host(&self) -> Option<&str> {
        let rest = self.realm.strip_prefix("https://")?;
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let host = &rest[..end];
        (!host.is_empty() && !host.contains('@')).then_some(host)
    }

    /// The address to ask for a pull token for `repository`. Only HTTPS
    /// realms are used, so credentials and tokens never travel in clear.
    pub fn token_url(&self, repository: &str) -> Result<String, Error> {
        if self.scheme != Scheme::Bearer {
            return Err(Error::BadChallenge);
        }
        if !self.realm.starts_with("https://") {
            return Err(Error::InsecureRealm);
        }
        let mut url = self.realm.clone();
        let mut sep = if url.contains('?') { '&' } else { '?' };
        if let Some(s) = &self.service {
            url.push(sep);
            url.push_str("service=");
            url.push_str(&percent(s));
            sep = '&';
        }
        url.push(sep);
        url.push_str("scope=");
        url.push_str(&percent(&format!("repository:{repository}:pull")));
        Ok(url)
    }
}

/// Percent-encodes everything but the unreserved characters (RFC 3986).
fn percent(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[usize::from(b >> 4)] as char);
            out.push(HEX[usize::from(b & 15)] as char);
        }
    }
    out
}

/// A token from a token service. Its `Debug` form hides the token, so
/// it never reaches a log.
#[derive(Clone, PartialEq, Eq)]
pub struct Token {
    pub token: String,
    /// Lifetime in seconds (60 when the service does not say).
    pub expires_in: u64,
}

impl Token {
    /// Parses a token response (`token`, or `access_token` from OAuth 2
    /// services).
    pub fn parse(data: &[u8]) -> Result<Token, Error> {
        let token = string(field(data, "token"))
            .or_else(|| string(field(data, "access_token")))
            .filter(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_graphic()))
            .ok_or(Error::BadDocument)?;
        let expires_in = number(field(data, "expires_in")).unwrap_or(60).max(60);
        Ok(Token { token, expires_in })
    }

    /// The `Authorization` header value.
    pub fn header(&self) -> String {
        format!("Bearer {}", self.token)
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Token")
            .field("token", &"<redacted>")
            .field("expires_in", &self.expires_in)
            .finish()
    }
}

/// The `Authorization` value for HTTP Basic credentials (RFC 7617).
pub fn basic(user: &str, password: &str) -> String {
    let mut s = String::from("Basic ");
    s.push_str(&base64(format!("{user}:{password}").as_bytes()));
    s
}

fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        out.push(A[(n >> 18) as usize & 63]);
        out.push(A[(n >> 12) as usize & 63]);
        out.push(if chunk.len() > 1 { A[(n >> 6) as usize & 63] } else { b'=' });
        out.push(if chunk.len() > 2 { A[n as usize & 63] } else { b'=' });
    }
    // Only ASCII was pushed.
    String::from_utf8(out).unwrap_or_default()
}
