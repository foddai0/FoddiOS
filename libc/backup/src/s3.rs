//! An S3-compatible destination: Amazon S3, MEGA S4, Backblaze B2,
//! Wasabi, MinIO and others. Requests are signed with AWS Signature
//! Version 4, as each provider documents for its S3 API. Buckets are
//! addressed path-style (`https://endpoint/bucket/key`), which these
//! providers accept today (AWS has postponed its deprecation of it).

pub use crate::http::{Http, Response};
use crate::store::Store;
use crate::{Error, hex};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use foddi_crypto::hash::{Hash, Hmac, Sha256};

/// Where the objects go and how to sign for them.
pub struct S3<H: Http> {
    http: H,
    /// The endpoint's host (and `:port`), as the `Host` header carries it.
    host: String,
    bucket: String,
    /// Prepended to every object name, empty or ending in `/`.
    prefix: String,
    region: String,
    key_id: String,
    secret: String,
    /// The time now, in seconds since 1970 (UTC).
    now: fn() -> u64,
}

impl<H: Http> Drop for S3<H> {
    fn drop(&mut self) {
        // SAFETY: zeros keep the String valid UTF-8.
        unsafe { self.secret.as_bytes_mut() }.fill(0);
    }
}

/// `https://endpoint[:port]/bucket[/prefix]` -> (host, bucket, prefix).
pub fn split_url(url: &str) -> Result<(&str, &str, &str), Error> {
    let rest =
        url.strip_prefix("https://").ok_or(Error::Unsupported("S3 needs an https:// address"))?;
    let (host, path) =
        rest.split_once('/').ok_or(Error::Unsupported("the address names no bucket"))?;
    let (bucket, prefix) = path.split_once('/').unwrap_or((path, ""));
    let valid = |b: &str| {
        (3..=63).contains(&b.len())
            && b.bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'.')
    };
    if host.is_empty() || !valid(bucket) {
        return Err(Error::Unsupported("the bucket name is not valid"));
    }
    Ok((host, bucket, prefix.trim_end_matches('/')))
}

impl<H: Http> S3<H> {
    pub fn new(
        http: H,
        url: &str,
        region: &str,
        key_id: &str,
        secret: &str,
        now: fn() -> u64,
    ) -> Result<Self, Error> {
        let (host, bucket, prefix) = split_url(url)?;
        if region.is_empty() || !region.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
            return Err(Error::Unsupported("the region is not valid"));
        }
        let mut p = String::from(prefix);
        if !p.is_empty() {
            p.push('/');
        }
        Ok(S3 {
            http,
            host: String::from(host),
            bucket: String::from(bucket),
            prefix: p,
            region: String::from(region),
            key_id: String::from(key_id),
            secret: String::from(secret),
            now,
        })
    }

    pub fn http(&mut self) -> &mut H {
        &mut self.http
    }

    /// Sends a signed request for `key` (an object key, or "" for the
    /// bucket) with the query `query` (pairs, not yet encoded).
    fn call(
        &mut self,
        method: &str,
        key: &str,
        query: &[(&str, &str)],
        extra: &[(&str, &str)],
        body: &[u8],
    ) -> Result<Response, Error> {
        let uri = format!("/{}/{}", self.bucket, uri_encode(key, false));
        let mut q: Vec<(String, String)> =
            query.iter().map(|(k, v)| (uri_encode(k, true), uri_encode(v, true))).collect();
        q.sort();
        let query = q.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&");
        let date = amz_date((self.now)());
        let payload = hex(&crate::sha256(body));
        let auth = self.authorization(method, &uri, &query, &date, &payload);
        let mut headers: Vec<(&str, &str)> = alloc::vec![
            ("x-amz-date", date.as_str()),
            ("x-amz-content-sha256", payload.as_str()),
            ("Authorization", auth.as_str()),
        ];
        headers.extend_from_slice(extra);
        let path = if query.is_empty() { uri } else { format!("{uri}?{query}") };
        let r = self.http.request(method, &path, &headers, body)?;
        match r.status {
            401 | 403 => Err(Error::Io(format!(
                "{method} {key}: the storage refused the access key ({})",
                error_code(&r.body).unwrap_or("HTTP 403")
            ))),
            _ => Ok(r),
        }
    }

    /// The SigV4 `Authorization` header (host, x-amz-content-sha256 and
    /// x-amz-date signed).
    pub fn authorization(
        &self,
        method: &str,
        uri: &str,
        query: &str,
        date: &str,
        payload: &str,
    ) -> String {
        let signed = "host;x-amz-content-sha256;x-amz-date";
        let canonical = format!(
            "{method}\n{uri}\n{query}\nhost:{}\nx-amz-content-sha256:{payload}\nx-amz-date:{date}\n\n{signed}\n{payload}",
            self.host
        );
        let day = &date[..8];
        let scope = format!("{day}/{}/s3/aws4_request", self.region);
        let to_sign = format!(
            "AWS4-HMAC-SHA256\n{date}\n{scope}\n{}",
            hex(&crate::sha256(canonical.as_bytes()))
        );
        let mut k = [0u8; 32];
        let mut first = String::from("AWS4");
        first.push_str(&self.secret);
        Hmac::<Sha256>::mac(first.as_bytes(), day.as_bytes(), &mut k);
        // SAFETY: zeros keep the String valid UTF-8.
        unsafe { first.as_bytes_mut() }.fill(0);
        for part in [self.region.as_bytes(), b"s3", b"aws4_request"] {
            let prev = k;
            Hmac::<Sha256>::mac(&prev, part, &mut k);
        }
        let mut sig = [0u8; 32];
        Hmac::<Sha256>::mac(&k, to_sign.as_bytes(), &mut sig);
        foddi_crypto::wipe(&mut k);
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={}",
            self.key_id,
            hex(&sig)
        )
    }

    fn key(&self, name: &str) -> String {
        format!("{}{name}", self.prefix)
    }
}

impl<H: Http> Store for S3<H> {
    fn put(&mut self, name: &str, data: &[u8]) -> Result<(), Error> {
        // A PUT replaces the object atomically: no temporary name needed.
        let key = self.key(name);
        let r =
            self.call("PUT", &key, &[], &[("Content-Type", "application/octet-stream")], data)?;
        if r.status == 200 {
            Ok(())
        } else {
            Err(Error::Io(format!("PUT {name}: {}", status_text(&r))))
        }
    }

    fn get(&mut self, name: &str) -> Result<Vec<u8>, Error> {
        let key = self.key(name);
        let r = self.call("GET", &key, &[], &[], &[])?;
        match r.status {
            200 => Ok(r.body),
            404 => Err(Error::NotFound(String::from(name))),
            _ => Err(Error::Io(format!("GET {name}: {}", status_text(&r)))),
        }
    }

    fn get_range(&mut self, name: &str, offset: u64, len: usize) -> Result<Vec<u8>, Error> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let key = self.key(name);
        let range = format!("bytes={}-{}", offset, offset + len as u64 - 1);
        let r = self.call("GET", &key, &[], &[("Range", range.as_str())], &[])?;
        match r.status {
            206 if r.body.len() == len => Ok(r.body),
            206 => Err(Error::Corrupt("range past the end")),
            200 => {
                let start =
                    usize::try_from(offset).map_err(|_| Error::Corrupt("range past the end"))?;
                r.body
                    .get(start..start + len)
                    .map(Vec::from)
                    .ok_or(Error::Corrupt("range past the end"))
            }
            404 => Err(Error::NotFound(String::from(name))),
            _ => Err(Error::Io(format!("GET {name}: {}", status_text(&r)))),
        }
    }

    fn list(&mut self, prefix: &str) -> Result<Vec<String>, Error> {
        let full = self.key(prefix);
        let mut out = Vec::new();
        let mut token = String::new();
        loop {
            let mut q = alloc::vec![("list-type", "2"), ("prefix", full.as_str())];
            if !token.is_empty() {
                q.push(("continuation-token", token.as_str()));
            }
            let r = self.call("GET", "", &q, &[], &[])?;
            if r.status != 200 {
                return Err(Error::Io(format!("listing {prefix}: {}", status_text(&r))));
            }
            let xml = core::str::from_utf8(&r.body)
                .map_err(|_| Error::Io(String::from("listing: not UTF-8")))?;
            for k in elements(xml, "Key") {
                if let Some(rel) = k.strip_prefix(self.prefix.as_str()) {
                    out.push(String::from(rel));
                }
            }
            let truncated = elements(xml, "IsTruncated").first().is_some_and(|v| v == "true");
            match elements(xml, "NextContinuationToken").pop() {
                Some(t) if truncated => token = t,
                _ => break,
            }
        }
        Ok(out)
    }

    fn delete(&mut self, name: &str) -> Result<(), Error> {
        let key = self.key(name);
        let r = self.call("DELETE", &key, &[], &[], &[])?;
        if matches!(r.status, 200 | 204 | 404) {
            Ok(())
        } else {
            Err(Error::Io(format!("DELETE {name}: {}", status_text(&r))))
        }
    }
}

/// URI-encodes as SigV4 asks: everything but `A-Z a-z 0-9 - . _ ~`, and
/// `/` too when `slash` is set (query values).
pub fn uri_encode(s: &str, slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for &c in s.as_bytes() {
        if c.is_ascii_alphanumeric() || b"-._~".contains(&c) || (c == b'/' && !slash) {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}

/// `YYYYMMDDTHHMMSSZ` for `t` seconds since 1970.
pub fn amz_date(t: u64) -> String {
    let days = (t / 86_400) as i64;
    let s = t % 86_400;
    // Civil date from a day count (H. Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

/// The texts of every `<name>...</name>` element, XML entities decoded.
fn elements(xml: &str, name: &str) -> Vec<String> {
    let (open, close) = (format!("<{name}>"), format!("</{name}>"));
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find(open.as_str()) {
        rest = &rest[i + open.len()..];
        let Some(j) = rest.find(close.as_str()) else { break };
        out.push(
            rest[..j]
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&apos;", "'")
                .replace("&amp;", "&"),
        );
        rest = &rest[j + close.len()..];
    }
    out
}

/// The `<Code>` of an S3 error body.
fn error_code(body: &[u8]) -> Option<&str> {
    let s = core::str::from_utf8(body).ok()?;
    let a = s.find("<Code>")? + 6;
    let b = a + s[a..].find("</Code>")?;
    Some(&s[a..b])
}

fn status_text(r: &Response) -> String {
    match error_code(&r.body) {
        Some(c) => format!("HTTP {} {c}", r.status),
        None => format!("HTTP {}", r.status),
    }
}

/// SHA-256 of `data` as lower-case hex (also for tests and servers).
pub fn sha256_hex(data: &[u8]) -> String {
    let mut out = [0u8; 32];
    Sha256::digest(data, &mut out);
    hex(&out)
}
