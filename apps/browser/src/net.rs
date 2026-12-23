//! Fetching pages: DNS through netd, a TCP connection, TLS 1.3 for
//! `https`, an HTTP/1.1 GET or POST, cookies, redirects, and
//! gzip-compressed bodies.
//!
//! Hosts under `.test` (a name reserved for testing, RFC 6761) are looked
//! up with the boot test's DNS helper and trusted only with the test root
//! made by `tools/mktestkeys.sh`; every other host uses the DHCP DNS server and the
//! bundled roots.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use foddi_tls::http::{self, Stream};
use foddi_tls::tls::{Buffers, Client, Config, Transport};
use foddi_tls::{Error, x509};
use foddi_web::cookie::Jar;
use foddi_web::url::Url;
use libfoddi::ipc::Handle;
use libfoddi::net::{Ipv4, Net};
use libfoddi::syscall;

const NETD: Handle = 1;
/// Where the buffer shared with netd is mapped.
const NET_BUF: u64 = 0x1000_0000;
/// Largest body read; the rest of a page is cut.
pub const MAX_BODY: usize = 3 << 20;
/// Largest body after gzip decompression.
const MAX_UNPACKED: usize = 8 << 20;
const MAX_REDIRECTS: usize = 8;

static TEST_ROOT: &[u8] = include_bytes!("../../../build/test-keys/root.der");

static mut NET: Option<Net> = None;
static mut TLS: Buffers = Buffers::new();

#[derive(Debug)]
pub enum FetchError {
    /// netd has no network card.
    NoNetwork,
    /// The name could not be resolved.
    NotFound,
    /// TCP failed (connection refused, timeout...).
    Connect(i64),
    /// The TLS handshake or a record failed.
    Tls(Error),
    /// The response is not valid HTTP, or its compression is broken.
    Protocol,
    TooManyRedirects,
    /// A script's request was redirected where it may not go.
    Refused(&'static str),
}

pub struct Fetched {
    /// The URL the body came from (after redirects).
    pub url: Url,
    pub status: u16,
    /// Lower case, without parameters ("text/html").
    pub mime: String,
    pub charset: Option<String>,
    pub body: Vec<u8>,
    /// The body was longer than `MAX_BODY`.
    pub truncated: bool,
    /// Every header of the answer, names in lower case, in order.
    pub headers: Vec<(String, String)>,
}

/// The headers of a response head, names in lower case.
fn all_headers(head: &[u8]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in head.split(|&c| c == b'\n').skip(1) {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let Some(colon) = line.iter().position(|&c| c == b':') else { continue };
        let (Ok(k), Ok(v)) =
            (core::str::from_utf8(&line[..colon]), core::str::from_utf8(&line[colon + 1..]))
        else {
            continue;
        };
        if out.len() < 100 {
            out.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    out
}

fn net() -> Result<&'static mut Net, FetchError> {
    // SAFETY: one thread; NET is only touched here, and each caller uses
    // the reference only for the duration of one call.
    let slot = unsafe { &mut *core::ptr::addr_of_mut!(NET) };
    if slot.is_none() {
        *slot = Some(Net::connect(NETD, NET_BUF).map_err(|_| FetchError::NoNetwork)?);
    }
    Ok(slot.as_mut().unwrap())
}

struct Tcp {
    socket: u64,
}

impl Transport for Tcp {
    fn send(&mut self, data: &[u8]) -> Result<(), i64> {
        net().map_err(|_| syscall::ENODEV)?.tcp_send(self.socket, data)
    }

    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, i64> {
        net().map_err(|_| syscall::ENODEV)?.tcp_recv(self.socket, buf)
    }
}

impl Stream for Tcp {
    fn write_all(&mut self, data: &[u8]) -> Result<(), Error> {
        self.send(data).map_err(Error::Io)
    }

    fn read(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        self.recv(out).map_err(Error::Io)
    }
}

impl Drop for Tcp {
    fn drop(&mut self) {
        if let Ok(n) = net() {
            n.tcp_close(self.socket);
        }
    }
}

fn random(out: &mut [u8]) {
    syscall::random(out);
}

fn is_test_host(host: &str) -> bool {
    host == "test" || host.ends_with(".test")
}

fn connect(url: &Url) -> Result<Tcp, FetchError> {
    let n = net()?;
    if !n.status().is_ok_and(|s| s.online()) {
        return Err(FetchError::NoNetwork);
    }
    let dns = is_test_host(&url.host).then_some((Ipv4::new(10, 0, 2, 2), 5353));
    // Every address of the name, IPv6 first when the network has it.
    let addrs = n.resolve_all(&url.host, dns).map_err(|_| FetchError::NotFound)?;
    let (socket, _) = n.connect_any(&addrs, url.port).map_err(FetchError::Connect)?;
    Ok(Tcp { socket })
}

/// What to ask for.
pub struct Request<'a> {
    /// "GET" or "POST".
    pub method: &'a str,
    /// The body of a POST.
    pub body: &'a [u8],
    pub content_type: Option<&'a str>,
    pub accept: &'a str,
    /// More headers (lower-case names), already checked by the caller.
    pub headers: &'a [(String, String)],
    /// Which hops get the cookies of the jar, and may set new ones.
    pub cookies: Cookies<'a>,
}

/// Cookie handling of a request.
#[derive(Clone, Copy)]
pub enum Cookies<'a> {
    /// Every hop (pages, pictures, forms).
    All,
    /// Only the hops to this page's origin (script requests, as `fetch`'s
    /// default "same-origin" credentials mode).
    SameOrigin(&'a Url),
}

impl Request<'_> {
    pub fn get(accept: &str) -> Request<'_> {
        Request {
            method: "GET",
            body: &[],
            content_type: None,
            accept,
            headers: &[],
            cookies: Cookies::All,
        }
    }
}

fn now() -> i64 {
    (syscall::time_now_ms() / 1000) as i64
}

/// One request, no redirects. Returns the response and its head.
fn get_once(
    url: &Url,
    req: &Request,
    cookie: Option<&str>,
    body: &mut [u8],
    head: &mut [u8],
) -> Result<(http::Response, usize), FetchError> {
    let mut headers: Vec<(&str, &str)> = vec![
        ("Accept", req.accept),
        ("Accept-Language", "en,it;q=0.8"),
        ("Accept-Encoding", "gzip"),
    ];
    if let Some(c) = cookie {
        headers.push(("Cookie", c));
    }
    if let Some(t) = req.content_type {
        headers.push(("Content-Type", t));
    }
    for (k, v) in req.headers {
        headers.push((k, v));
    }
    let host = url.host_port();
    let tcp = connect(url)?;
    if !url.is_https() {
        let mut tcp = tcp;
        return http::request_with_head(
            &mut tcp, req.method, &host, &url.path, &headers, req.body, body, head,
        )
        .map_err(|e| match e {
            Error::Io(code) => FetchError::Connect(code),
            _ => FetchError::Protocol,
        });
    }
    let roots = if is_test_host(&url.host) { TEST_ROOT } else { x509::ROOTS };
    let cfg = Config {
        host: &url.host,
        now: (syscall::time_now_ms() / 1000) as i64,
        random,
        roots,
        alpn: Some(b"http/1.1"),
        pin: None,
    };
    // SAFETY: one thread, and one connection at a time: the client holding
    // this borrow is dropped before this function returns.
    let bufs = unsafe { &mut *core::ptr::addr_of_mut!(TLS) };
    let mut tls = Client::connect(tcp, bufs, &cfg).map_err(FetchError::Tls)?;
    let result = http::request_with_head(
        &mut tls, req.method, &host, &url.path, &headers, req.body, body, head,
    );
    tls.close();
    result.map_err(|e| match e {
        Error::Protocol => FetchError::Protocol,
        e => FetchError::Tls(e),
    })
}

/// What a page asks for.
pub const ACCEPT_PAGE: &str =
    "text/html,application/xhtml+xml,text/plain;q=0.9,text/css;q=0.8,*/*;q=0.5";
/// What a picture asks for: the formats the browser can show.
pub const ACCEPT_IMAGE: &str = "image/png,image/jpeg,image/gif;q=0.9";

/// Fetches `url`, following redirects, sending the cookies of `jar` and
/// keeping the ones the server sets. Bodies the server compressed with
/// gzip are unpacked. A POST that is redirected with 301, 302 or 303
/// becomes a GET, as browsers do.
pub fn fetch(url: &Url, req: &Request, jar: &mut Jar) -> Result<Fetched, FetchError> {
    let mut url = url.clone();
    let mut req = Request { ..*req };
    let mut body = vec![0u8; MAX_BODY];
    let mut head = vec![0u8; 16 * 1024];
    for _ in 0..MAX_REDIRECTS {
        let with_cookies = match req.cookies {
            Cookies::All => true,
            Cookies::SameOrigin(page) => page.same_origin(&url),
        };
        let cookie = if with_cookies { jar.header(&url, now()) } else { None };
        let (resp, head_len) = get_once(&url, &req, cookie.as_deref(), &mut body, &mut head)?;
        let head = &head[..head_len];
        if with_cookies {
            for c in http::headers(head, "set-cookie") {
                jar.set(&url, c, now());
            }
        }
        if matches!(resp.status, 301 | 302 | 303 | 307 | 308)
            && let Some(next) = http::header(head, "location").and_then(|l| url.join(l))
        {
            if resp.status <= 303 {
                req = Request { method: "GET", body: &[], content_type: None, ..req };
            }
            if let Cookies::SameOrigin(page) = req.cookies {
                foddi_web::fetch::redirect_allowed(
                    page,
                    &next,
                    req.method,
                    req.content_type,
                    req.headers,
                )
                .map_err(FetchError::Refused)?;
            }
            let fragment = url.fragment.take();
            url = next;
            if url.fragment.is_none() {
                url.fragment = fragment;
            }
            continue;
        }
        let ctype = http::header(head, "content-type").unwrap_or("text/html").to_ascii_lowercase();
        let mime = ctype.split(';').next().unwrap_or("").trim().to_string();
        let charset = foddi_web::text::charset_in(&ctype);
        body.truncate(resp.body_len);
        let mut truncated = resp.truncated;
        let packed = http::header(head, "content-encoding")
            .is_some_and(|e| e.trim().eq_ignore_ascii_case("gzip"));
        if packed {
            use foddi_image::inflate::{self, Error as Inflate};
            let mut unpacked = Vec::new();
            match inflate::gzip_into(&body, &mut unpacked, MAX_UNPACKED) {
                Ok(()) => {}
                // A body cut short, by the server or by the size limits,
                // still gives the part that arrived.
                Err(Inflate::Truncated) if truncated => {}
                Err(Inflate::TooBig) => truncated = true,
                Err(_) => return Err(FetchError::Protocol),
            }
            body = unpacked;
        }
        let headers = all_headers(head);
        return Ok(Fetched { url, status: resp.status, mime, charset, body, truncated, headers });
    }
    Err(FetchError::TooManyRedirects)
}
