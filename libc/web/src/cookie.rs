//! Cookies (RFC 6265): storing what `Set-Cookie` headers ask for and
//! sending the matching ones back in a `Cookie` header.
//!
//! Simplifications: no public suffix list, so a cookie for a domain
//! without a dot (such as "com") is refused but one for "co.uk" is not;
//! `HttpOnly` makes no difference (there are no scripts); `SameSite` is
//! ignored. Cookies live as long as the browser runs.

use crate::url::Url;
use alloc::string::String;
use alloc::vec::Vec;

/// Most cookies kept, and the longest name plus value.
const MAX_COOKIES: usize = 400;
const MAX_SIZE: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Cookie {
    name: String,
    value: String,
    /// Lower case, without a leading dot.
    domain: String,
    /// Sent only to `domain` itself, not to its subdomains.
    host_only: bool,
    path: String,
    secure: bool,
    /// Seconds since 1970; `None` until the browser closes.
    expires: Option<i64>,
}

#[derive(Default)]
pub struct Jar {
    cookies: Vec<Cookie>,
}

/// Whether `host` is `domain` or a name under it (section 5.1.3).
fn domain_match(host: &str, domain: &str) -> bool {
    host == domain
        || (host.len() > domain.len()
            && host.ends_with(domain)
            && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
            && host.parse::<core::net::Ipv4Addr>().is_err())
}

/// The path a cookie gets when it names none (section 5.1.4).
fn default_path(url: &Url) -> String {
    let path = url.path.split(['?', '#']).next().unwrap_or("/");
    match path.rfind('/') {
        Some(0) | None => String::from("/"),
        Some(i) => String::from(&path[..i]),
    }
}

/// Whether a request for `path` gets a cookie with `cookie_path`.
fn path_match(path: &str, cookie_path: &str) -> bool {
    path == cookie_path
        || (path.starts_with(cookie_path)
            && (cookie_path.ends_with('/')
                || path.as_bytes().get(cookie_path.len()) == Some(&b'/')))
}

/// A cookie date (section 5.1.1): the day of the month, a month name, a
/// year and a time, in any order. Returns seconds since 1970.
fn parse_date(s: &str) -> Option<i64> {
    const MONTHS: [&str; 12] =
        ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let (mut time, mut day, mut month, mut year) = (None, None, None, None);
    for token in
        s.split(|c: char| !(c.is_ascii_alphanumeric() || c == ':')).filter(|t| !t.is_empty())
    {
        if time.is_none() && token.contains(':') {
            let mut it = token.split(':').map(|p| p.parse::<i64>().ok());
            if let (Some(Some(h)), Some(Some(m)), Some(Some(sec))) =
                (it.next(), it.next(), it.next())
            {
                time = Some((h, m, sec));
                continue;
            }
        }
        let digits = token.trim_end_matches(|c: char| !c.is_ascii_digit());
        if day.is_none()
            && (1..=2).contains(&digits.len())
            && digits.chars().all(|c| c.is_ascii_digit())
        {
            day = digits.parse::<i64>().ok();
            continue;
        }
        if month.is_none() && token.len() >= 3 {
            let lower = token[..3].to_ascii_lowercase();
            if let Some(m) = MONTHS.iter().position(|&m| m == lower) {
                month = Some(m as i64 + 1);
                continue;
            }
        }
        if year.is_none()
            && (2..=4).contains(&digits.len())
            && digits.chars().all(|c| c.is_ascii_digit())
        {
            let mut y = digits.parse::<i64>().ok()?;
            if (70..=99).contains(&y) {
                y += 1900;
            } else if y < 70 && digits.len() <= 2 {
                y += 2000;
            }
            year = Some(y);
        }
    }
    let ((h, m, sec), d, mo, y) = (time?, day?, month?, year?);
    if !(1..=31).contains(&d) || y < 1601 || h > 23 || m > 59 || sec > 59 {
        return None;
    }
    // Days since 1970 (proleptic Gregorian calendar).
    let (yy, mm) = if mo <= 2 { (y - 1, mo + 9) } else { (y, mo - 3) };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * mm + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3600 + m * 60 + sec)
}

impl Jar {
    pub fn new() -> Jar {
        Jar::default()
    }

    /// Stores the cookie of one `Set-Cookie` header received from `url`
    /// at time `now` (section 5.2 and 5.3).
    pub fn set(&mut self, url: &Url, header: &str, now: i64) {
        let mut parts = header.split(';');
        let Some((name, value)) = parts.next().and_then(|p| p.split_once('=')) else { return };
        let (name, value) = (name.trim(), value.trim());
        if name.is_empty() || name.len() + value.len() > MAX_SIZE {
            return;
        }
        let host = url.host.to_ascii_lowercase();
        let mut c = Cookie {
            name: String::from(name),
            value: String::from(value),
            domain: host.clone(),
            host_only: true,
            path: default_path(url),
            secure: false,
            expires: None,
        };
        let mut max_age: Option<i64> = None;
        for attr in parts {
            let (k, v) = attr.split_once('=').unwrap_or((attr, ""));
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
            match k.as_str() {
                "expires" => {
                    if let Some(t) = parse_date(v) {
                        c.expires = Some(t);
                    }
                }
                "max-age" => {
                    if let Ok(n) = v.parse::<i64>() {
                        max_age = Some(n);
                    }
                }
                "domain" => {
                    let d = v.trim_start_matches('.').to_ascii_lowercase();
                    if !d.is_empty() {
                        // Only the host itself or a domain above it, and
                        // never a top-level name.
                        if !domain_match(&host, &d) || !d.contains('.') {
                            return;
                        }
                        c.domain = d;
                        c.host_only = false;
                    }
                }
                "path" => {
                    if v.starts_with('/') {
                        c.path = String::from(v);
                    }
                }
                "secure" => c.secure = true,
                _ => {}
            }
        }
        if let Some(n) = max_age {
            c.expires = Some(if n <= 0 { i64::MIN } else { now.saturating_add(n) });
        }
        // Only secure pages may set or replace secure cookies.
        if c.secure && !url.is_https() {
            return;
        }
        let same = |o: &Cookie| o.name == c.name && o.domain == c.domain && o.path == c.path;
        self.cookies.retain(|o| !same(o));
        if c.expires.is_some_and(|t| t <= now) {
            return; // a deletion
        }
        if self.cookies.len() >= MAX_COOKIES {
            self.cookies.remove(0);
        }
        self.cookies.push(c);
    }

    /// The `Cookie` header for a request to `url` at time `now`, if any
    /// cookie matches (section 5.4: longer paths first).
    pub fn header(&mut self, url: &Url, now: i64) -> Option<String> {
        self.cookies.retain(|c| c.expires.is_none_or(|t| t > now));
        let host = url.host.to_ascii_lowercase();
        let path = url.path.split(['?', '#']).next().unwrap_or("/");
        let mut found: Vec<&Cookie> = self
            .cookies
            .iter()
            .filter(|c| {
                (if c.host_only { host == c.domain } else { domain_match(&host, &c.domain) })
                    && path_match(path, &c.path)
                    && (!c.secure || url.is_https())
            })
            .collect();
        if found.is_empty() {
            return None;
        }
        found.sort_by_key(|c| core::cmp::Reverse(c.path.len()));
        let mut out = String::new();
        for c in found {
            if !out.is_empty() {
                out.push_str("; ");
            }
            out.push_str(&c.name);
            out.push('=');
            out.push_str(&c.value);
        }
        Some(out)
    }

    /// How many cookies are stored.
    pub fn len(&self) -> usize {
        self.cookies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cookies.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn dates() {
        assert_eq!(parse_date("Wed, 09 Jun 2021 10:18:14 GMT"), Some(1_623_233_894));
        assert_eq!(parse_date("Thu, 01-Jan-1970 00:00:01 GMT"), Some(1));
        assert_eq!(parse_date("Sunday, 06-Nov-94 08:49:37 GMT"), Some(784_111_777));
        assert_eq!(parse_date("not a date"), None);
    }

    #[test]
    fn set_and_send() {
        let mut jar = Jar::new();
        let now = 1_000_000;
        let page = u("https://www.example.org/shop/cart?x=1");
        jar.set(&page, "sid=abc; Path=/; Secure; HttpOnly", now);
        jar.set(&page, "lang=it", now); // path /shop, this host only
        jar.set(&page, "wide=1; Domain=.example.org; Path=/; Max-Age=60", now);
        jar.set(&page, "bad=1; Domain=other.org", now);
        jar.set(&page, "tld=1; Domain=org", now);
        assert_eq!(jar.len(), 3);
        assert_eq!(
            jar.header(&u("https://www.example.org/shop/item"), now).as_deref(),
            Some("lang=it; sid=abc; wide=1")
        );
        // Not over plain HTTP (secure), not on other paths, subdomains
        // only for the Domain cookie.
        assert_eq!(
            jar.header(&u("http://www.example.org/shop"), now).as_deref(),
            Some("lang=it; wide=1")
        );
        assert_eq!(
            jar.header(&u("https://www.example.org/shopping"), now).as_deref(),
            Some("sid=abc; wide=1")
        );
        assert_eq!(jar.header(&u("https://example.org/"), now).as_deref(), Some("wide=1"));
        assert_eq!(jar.header(&u("https://example.com/"), now), None);
        // Expiry, replacement and deletion.
        assert_eq!(jar.header(&u("https://example.org/"), now + 61), None);
        jar.set(&page, "lang=en; Path=/shop", now);
        assert_eq!(jar.header(&u("http://www.example.org/shop"), now).as_deref(), Some("lang=en"));
        jar.set(&page, "lang=; Path=/shop; Expires=Thu, 01 Jan 1970 00:00:00 GMT", now);
        jar.set(&page, "sid=; Path=/; Max-Age=0", now);
        assert_eq!(jar.header(&u("https://www.example.org/shop/x"), now), None);
        // A plain HTTP page cannot set a secure cookie.
        jar.set(&u("http://www.example.org/"), "s=1; Secure", now);
        assert!(jar.is_empty());
    }
}
