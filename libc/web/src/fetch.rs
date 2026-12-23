//! The rules for the requests page scripts make (`fetch`,
//! `XMLHttpRequest`): which requests the browser sends, with which
//! headers, and which answers the script may read. Written from the
//! WHATWG Fetch standard, simplified on the safe side: requests to other
//! origins are limited to what needs no CORS preflight (the browser does
//! not send preflights yet), never carry cookies, and are readable only
//! when the server allows the page's origin.

use alloc::string::String;
use alloc::vec::Vec;

use crate::script::NetRequest;
use crate::url::Url;

/// How to send a script's request.
#[derive(Debug, PartialEq)]
pub struct Plan {
    pub url: Url,
    pub method: String,
    /// To another origin than the page's.
    pub cross_origin: bool,
    /// The `Accept` to send.
    pub accept: String,
    pub content_type: Option<String>,
    /// The other headers to send, `Origin` included where it belongs.
    pub headers: Vec<(String, String)>,
}

/// Headers a script may not set (Fetch section 2.2.2, "forbidden request
/// header"), plus `user-agent`, which the browser sets itself.
fn forbidden(name: &str) -> bool {
    matches!(
        name,
        "accept-charset"
            | "accept-encoding"
            | "access-control-request-headers"
            | "access-control-request-method"
            | "access-control-request-private-network"
            | "connection"
            | "content-length"
            | "cookie"
            | "cookie2"
            | "date"
            | "dnt"
            | "expect"
            | "host"
            | "keep-alive"
            | "origin"
            | "referer"
            | "set-cookie"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "user-agent"
            | "via"
            | "x-http-method"
            | "x-http-method-override"
            | "x-method-override"
    ) || name.starts_with("proxy-")
        || name.starts_with("sec-")
}

/// A header value the HTTP request can carry as it is.
fn clean(v: &str) -> bool {
    v.len() <= 4096 && !v.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
}

fn token(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 256
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// Content types a request to another origin may carry without a
/// preflight (Fetch, "CORS-safelisted request-header").
fn simple_content_type(v: &str) -> bool {
    let essence = v.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    matches!(
        essence.as_str(),
        "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain"
    )
}

/// Decides whether and how to send `r`, made by a script of the page at
/// `page`. An `Err` says why it is refused; the script sees a network
/// error.
pub fn plan(page: &Url, r: &NetRequest) -> Result<Plan, &'static str> {
    let url = Url::parse(&r.url).ok_or("not a valid URL")?;
    if !matches!(url.scheme.as_str(), "http" | "https") {
        return Err("only http and https requests are supported");
    }
    if page.is_https() && !url.is_https() {
        return Err("insecure request from a secure page");
    }
    let method = r.method.to_ascii_uppercase();
    if !matches!(method.as_str(), "GET" | "HEAD" | "POST" | "PUT" | "DELETE" | "PATCH" | "OPTIONS")
    {
        return Err("method not allowed");
    }
    let cross_origin = !page.same_origin(&url);
    let mut accept = String::from("*/*");
    let mut content_type = None;
    let mut headers = Vec::new();
    for (name, value) in &r.headers {
        let name = name.to_ascii_lowercase();
        if forbidden(&name) || !token(&name) || !clean(value) {
            continue;
        }
        match name.as_str() {
            "accept" => accept = value.clone(),
            "content-type" => content_type = Some(value.clone()),
            "accept-language" | "content-language" => headers.push((name, value.clone())),
            _ if cross_origin => return Err("cross-origin request needs a CORS preflight"),
            _ => headers.push((name, value.clone())),
        }
    }
    if cross_origin {
        if !matches!(method.as_str(), "GET" | "HEAD" | "POST") {
            return Err("cross-origin request needs a CORS preflight");
        }
        if content_type.as_deref().is_some_and(|t| !simple_content_type(t)) {
            return Err("cross-origin request needs a CORS preflight");
        }
    }
    if cross_origin || !matches!(method.as_str(), "GET" | "HEAD") {
        headers.push((String::from("origin"), page.origin()));
    }
    Ok(Plan { url, method, cross_origin, accept, content_type, headers })
}

/// Whether a script's request may follow a redirect to `next` (Fetch,
/// "HTTP-redirect fetch", simplified on the safe side like [`plan`]): never
/// from a secure page to an insecure URL, and to another origin only when
/// the request is one that needs no preflight. `method`, `content_type` and
/// `headers` are the request as it is sent on that hop.
pub fn redirect_allowed(
    page: &Url,
    next: &Url,
    method: &str,
    content_type: Option<&str>,
    headers: &[(String, String)],
) -> Result<(), &'static str> {
    if !matches!(next.scheme.as_str(), "http" | "https") {
        return Err("redirect to an unsupported scheme");
    }
    if page.is_https() && !next.is_https() {
        return Err("redirect to an insecure URL from a secure page");
    }
    if page.same_origin(next) {
        return Ok(());
    }
    let simple_headers = headers
        .iter()
        .all(|(k, _)| matches!(k.as_str(), "accept-language" | "content-language" | "origin"));
    if !matches!(method, "GET" | "HEAD" | "POST")
        || content_type.is_some_and(|t| !simple_content_type(t))
        || !simple_headers
    {
        return Err("redirect to another origin needs a CORS preflight");
    }
    Ok(())
}

/// Response headers a script may read from another origin without the
/// server listing them (Fetch, "CORS-safelisted response-header name").
const SAFE_RESPONSE: &[&str] = &[
    "cache-control",
    "content-language",
    "content-length",
    "content-type",
    "expires",
    "last-modified",
    "pragma",
];

/// Whether the page at `page` may read an answer that came from `from`
/// with `headers` (lower-case names), and which of the headers it sees.
/// `None`: the answer is hidden and the script gets a network error.
pub fn readable(
    page: &Url,
    from: &Url,
    headers: &[(String, String)],
) -> Option<Vec<(String, String)>> {
    let get = |n: &str| headers.iter().find(|(k, _)| k == n).map(|(_, v)| v.trim());
    let visible = |k: &str| !matches!(k, "set-cookie" | "set-cookie2");
    if page.same_origin(from) {
        return Some(headers.iter().filter(|(k, _)| visible(k)).cloned().collect());
    }
    let allowed = get("access-control-allow-origin")?;
    if allowed != "*" && allowed != page.origin() {
        return None;
    }
    let exposed: Vec<String> = get("access-control-expose-headers")
        .unwrap_or("")
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    Some(
        headers
            .iter()
            .filter(|(k, _)| {
                visible(k)
                    && (SAFE_RESPONSE.contains(&k.as_str()) || exposed.iter().any(|e| e == k))
            })
            .cloned()
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    fn req(method: &str, url: &str, headers: &[(&str, &str)]) -> NetRequest {
        NetRequest {
            id: 1,
            method: method.to_string(),
            url: url.to_string(),
            headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            body: None,
        }
    }

    fn h(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn same_origin_requests() {
        let page = Url::parse("https://example.org/app/").unwrap();
        let p = plan(
            &page,
            &req(
                "put",
                "https://example.org/api",
                &[
                    ("content-type", "application/json"),
                    ("x-token", "abc"),
                    ("cookie", "a=b"),
                    ("host", "evil"),
                    ("x-bad", "a\r\nInjected: 1"),
                ],
            ),
        )
        .unwrap();
        assert!(!p.cross_origin);
        assert_eq!(p.method, "PUT");
        assert_eq!(p.content_type.as_deref(), Some("application/json"));
        assert_eq!(p.headers, h(&[("x-token", "abc"), ("origin", "https://example.org")]));
        let g = plan(&page, &req("GET", "https://example.org/x", &[])).unwrap();
        assert!(g.headers.is_empty());
        assert_eq!(
            plan(&page, &req("GET", "http://example.org/x", &[])),
            Err("insecure request from a secure page")
        );
        assert_eq!(
            plan(&page, &req("TRACE", "https://example.org/x", &[])),
            Err("method not allowed")
        );
        assert!(plan(&page, &req("GET", "file:///etc/passwd", &[])).is_err());
    }

    #[test]
    fn cross_origin_requests() {
        let page = Url::parse("https://example.org/").unwrap();
        let p = plan(
            &page,
            &req("GET", "https://api.example.net/v1", &[("accept", "application/json")]),
        )
        .unwrap();
        assert!(p.cross_origin);
        assert_eq!(p.accept, "application/json");
        assert_eq!(p.headers, h(&[("origin", "https://example.org")]));
        let preflight = Err("cross-origin request needs a CORS preflight");
        assert_eq!(plan(&page, &req("PUT", "https://api.example.net/", &[])), preflight);
        assert_eq!(
            plan(
                &page,
                &req("POST", "https://api.example.net/", &[("content-type", "application/json")])
            ),
            preflight
        );
        assert_eq!(
            plan(&page, &req("GET", "https://api.example.net/", &[("x-a", "1")])),
            preflight
        );
        // Another port is another origin.
        assert!(plan(&page, &req("GET", "https://example.org:8443/", &[])).unwrap().cross_origin);
    }

    #[test]
    fn redirects() {
        let page = Url::parse("https://example.org/").unwrap();
        let other = Url::parse("https://api.example.net/").unwrap();
        let same = Url::parse("https://example.org/b").unwrap();
        let insecure = Url::parse("http://example.org/b").unwrap();
        assert_eq!(
            redirect_allowed(
                &page,
                &same,
                "PUT",
                Some("application/json"),
                &h(&[("x-token", "1")])
            ),
            Ok(())
        );
        assert!(redirect_allowed(&page, &insecure, "GET", None, &[]).is_err());
        assert_eq!(
            redirect_allowed(&page, &other, "GET", None, &h(&[("origin", "https://example.org")])),
            Ok(())
        );
        assert!(redirect_allowed(&page, &other, "DELETE", None, &[]).is_err());
        assert!(
            redirect_allowed(&page, &other, "GET", None, &h(&[("authorization", "x")])).is_err()
        );
        assert!(redirect_allowed(&page, &other, "POST", Some("application/json"), &[]).is_err());
    }

    #[test]
    fn reading_answers() {
        let page = Url::parse("https://example.org/").unwrap();
        let same = Url::parse("https://example.org/a").unwrap();
        let other = Url::parse("https://api.example.net/a").unwrap();
        let resp = h(&[("content-type", "text/plain"), ("set-cookie", "s=1"), ("x-id", "7")]);
        assert_eq!(
            readable(&page, &same, &resp),
            Some(h(&[("content-type", "text/plain"), ("x-id", "7")]))
        );
        assert_eq!(readable(&page, &other, &resp), None);
        let mut star = resp.clone();
        star.push((String::from("access-control-allow-origin"), String::from("*")));
        assert_eq!(readable(&page, &other, &star), Some(h(&[("content-type", "text/plain")])));
        let mut mine = resp.clone();
        mine.push((
            String::from("access-control-allow-origin"),
            String::from("https://example.org"),
        ));
        mine.push((String::from("access-control-expose-headers"), String::from("X-Id")));
        assert_eq!(
            readable(&page, &other, &mine),
            Some(h(&[("content-type", "text/plain"), ("x-id", "7")]))
        );
        let mut wrong = resp;
        wrong.push((
            String::from("access-control-allow-origin"),
            String::from("https://evil.example"),
        ));
        assert_eq!(readable(&page, &other, &wrong), None);
    }
}
