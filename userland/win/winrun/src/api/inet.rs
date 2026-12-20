//! The HTTP client behind WinHTTP, WinINet and `URLDownloadToFile`: one
//! request per connection over netd, TLS from `foddi-tls`, the response
//! read as it arrives. Not a DLL of its own.
//!
//! Hosts under the reserved `.test` domain (RFC 6761) are the boot tests'
//! stand-in servers: their names go to the test network's DNS server and
//! their certificates to the test root made at build time (ADR-0030), as
//! in llmd. Every other host is checked against the bundled roots.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use foddi_tls::http::{Stream, Streaming};
use foddi_tls::tls::{Buffers, Client, Config, Transport};
use foddi_tls::{Error, x509};
use libfoddi::syscall;

pub(super) static TEST_ROOT: &[u8] = include_bytes!("../../../../../build/test-keys/root.der");

/// Redirects followed before giving up (`ERROR_*_REDIRECT_FAILED`).
const MAX_REDIRECTS: usize = 10;

/// What went wrong, for each API to turn into its own error code.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Failure {
    NameNotResolved,
    CannotConnect,
    Timeout,
    /// The certificate or the TLS handshake failed.
    Secure,
    /// The server broke HTTP, or closed the connection early.
    InvalidResponse,
    TooManyRedirects,
}

/// A URL taken apart: scheme, host, port, path with its query.
#[derive(Clone, Debug)]
pub struct Url {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl Url {
    pub fn parse(text: &str) -> Option<Url> {
        let (secure, rest) = match strip_prefix_ci(text, "https://") {
            Some(r) => (true, r),
            None => (false, strip_prefix_ci(text, "http://")?),
        };
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..end];
        let mut path = String::from(&rest[end..]);
        if let Some(h) = path.find('#') {
            path.truncate(h);
        }
        if !path.starts_with('/') {
            path.insert(0, '/');
        }
        // No user names in URLs: a password there would go in clear text.
        if authority.contains('@') {
            return None;
        }
        let (host, port) = split_host_port(authority, if secure { 443 } else { 80 })?;
        (!host.is_empty()).then(|| Url { secure, host: String::from(host), port, path })
    }

    pub fn text(&self) -> String {
        let scheme = if self.secure { "https" } else { "http" };
        let default = if self.secure { 443 } else { 80 };
        if self.port == default {
            alloc::format!("{scheme}://{}{}", self.host, self.path)
        } else {
            alloc::format!("{scheme}://{}:{}{}", self.host, self.port, self.path)
        }
    }

    /// `Host` header value.
    fn authority(&self) -> String {
        let default = if self.secure { 443 } else { 80 };
        if self.port == default {
            self.host.clone()
        } else {
            alloc::format!("{}:{}", self.host, self.port)
        }
    }

    /// The URL a `Location` value points to from this one.
    fn join(&self, location: &str) -> Option<Url> {
        if let Some(u) = Url::parse(location) {
            return Some(u);
        }
        if location.starts_with("//") {
            let scheme = if self.secure { "https:" } else { "http:" };
            return Url::parse(&alloc::format!("{scheme}{location}"));
        }
        let mut u = self.clone();
        if location.starts_with('/') {
            u.path = String::from(location);
        } else {
            let dir = u.path.split('?').next().unwrap_or("/");
            let base = &dir[..dir.rfind('/').map_or(0, |i| i + 1)];
            u.path = alloc::format!("{base}{location}");
        }
        Some(u)
    }
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    (s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix))
        .then(|| &s[prefix.len()..])
}

/// "host", "host:port" or "[v6]:port".
fn split_host_port(a: &str, default: u16) -> Option<(&str, u16)> {
    if let Some(rest) = a.strip_prefix('[') {
        let close = rest.find(']')?;
        let host = &rest[..close];
        let port = match &rest[close + 1..] {
            "" => default,
            p => p.strip_prefix(':')?.parse().ok()?,
        };
        return Some((host, port));
    }
    match a.rfind(':') {
        Some(i) => Some((&a[..i], a[i + 1..].parse().ok()?)),
        None => Some((a, default)),
    }
}

pub(super) fn is_test_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h == "test" || h.ends_with(".test")
}

/// A netd TCP connection as a byte stream (waits outside the lock).
struct Tcp {
    id: u64,
    timeout: u64,
}

impl Transport for Tcp {
    fn send(&mut self, data: &[u8]) -> Result<(), i64> {
        super::winsock::stream_send(self.id, data, self.timeout)
    }

    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, i64> {
        super::winsock::stream_recv(self.id, buf, self.timeout)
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

/// A connection: plain, or TLS with its buffers. The client borrows the
/// buffers, so it is declared first and dropped before them.
struct Conn {
    tls: Option<Client<'static, Tcp>>,
    _bufs: Option<Box<Buffers>>,
    plain: Option<Tcp>,
    id: u64,
}

impl Conn {
    fn open(url: &Url, timeouts: &Timeouts) -> Result<Conn, Failure> {
        let id =
            super::winsock::stream_open(&url.host, url.port, timeouts.connect).map_err(|e| {
                if e == 11001 || e == 11004 {
                    Failure::NameNotResolved
                } else {
                    Failure::CannotConnect
                }
            })?;
        let tcp = Tcp { id, timeout: timeouts.receive };
        if !url.secure {
            return Ok(Conn { tls: None, _bufs: None, plain: Some(tcp), id });
        }
        let mut bufs = Box::new(Buffers::new());
        // SAFETY: the buffers live in a box owned by this connection and
        // never move; the client that borrows them is dropped first (field
        // order), so the borrow never outlives them.
        let b: &'static mut Buffers = unsafe { &mut *(&mut *bufs as *mut Buffers) };
        let cfg = Config {
            host: &url.host,
            now: (syscall::time_now_ms() / 1000) as i64,
            random: syscall::random,
            roots: if is_test_host(&url.host) { TEST_ROOT } else { x509::ROOTS },
            alpn: Some(b"http/1.1"),
            pin: None,
        };
        match Client::connect(tcp, b, &cfg) {
            Ok(c) => Ok(Conn { tls: Some(c), _bufs: Some(bufs), plain: None, id }),
            Err(e) => {
                super::winsock::stream_close(id);
                Err(match e {
                    Error::Io(e) if e == libfoddi::net::ETIMEDOUT => Failure::Timeout,
                    Error::Io(_) | Error::Closed => Failure::CannotConnect,
                    _ => Failure::Secure,
                })
            }
        }
    }

    fn stream(&mut self) -> &mut dyn Stream {
        match (&mut self.tls, &mut self.plain) {
            (Some(t), _) => t,
            (None, Some(p)) => p,
            (None, None) => unreachable!("a connection is plain or TLS"),
        }
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        if let Some(t) = self.tls.as_mut() {
            t.close();
        }
        self.tls = None;
        super::winsock::stream_close(self.id);
    }
}

/// `dyn Stream` as a `Stream` for the generic `Streaming` calls.
struct Dyn<'a>(&'a mut dyn Stream);

impl Stream for Dyn<'_> {
    fn write_all(&mut self, data: &[u8]) -> Result<(), Error> {
        self.0.write_all(data)
    }

    fn read(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        self.0.read(out)
    }
}

/// Milliseconds; WinHTTP's defaults.
#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    pub connect: u64,
    pub receive: u64,
}

impl Default for Timeouts {
    fn default() -> Timeouts {
        Timeouts { connect: 60_000, receive: 30_000 }
    }
}

/// A response being read.
pub struct Response {
    conn: Conn,
    body: Box<Streaming>,
    pub status: u16,
    /// Status line and header fields, CRLF-separated, without the blank
    /// line.
    pub head: Vec<u8>,
    /// The URL the answer came from (after redirects).
    pub url: Url,
    /// Body bytes read ahead (`QueryDataAvailable`), not yet given out.
    ahead: Vec<u8>,
    done: bool,
}

/// Sends `method` to `url` with the extra header lines `headers` and
/// `body`, following redirects when `follow`, and reads the response head.
pub fn send(
    method: &str,
    url: &Url,
    headers: &[(String, String)],
    body: &[u8],
    follow: bool,
    timeouts: &Timeouts,
) -> Result<Response, Failure> {
    let mut url = url.clone();
    let mut headers = headers.to_vec();
    let mut method = String::from(method);
    let mut body = body;
    for _ in 0..=MAX_REDIRECTS {
        let mut conn = Conn::open(&url, timeouts)?;
        let list: Vec<(&str, &str)> = headers
            .iter()
            .filter(|(n, _)| {
                // Set by the request itself.
                !["host", "connection", "content-length", "user-agent"]
                    .iter()
                    .any(|k| n.eq_ignore_ascii_case(k))
            })
            .map(|(n, v)| (n.as_str(), v.as_str()))
            .collect();
        let mut st = Box::new(Streaming::new());
        st.begin(&mut Dyn(conn.stream()), &method, &url.authority(), &url.path, &list, body)
            .map_err(|e| match e {
                Error::Io(e) if e == libfoddi::net::ETIMEDOUT => Failure::Timeout,
                _ => Failure::InvalidResponse,
            })?;
        let status = st.status;
        let head = Vec::from(st.head());
        let location = st.header("location").map(String::from);
        if follow
            && matches!(status, 301 | 302 | 303 | 307 | 308)
            && let Some(next) = location.and_then(|l| url.join(&l))
        {
            // An https page may not send the request on to http.
            if url.secure && !next.secure {
                return Err(Failure::Secure);
            }
            // Credentials are not sent on to another server.
            if !next.host.eq_ignore_ascii_case(&url.host)
                || next.port != url.port
                || next.secure != url.secure
            {
                headers.retain(|(n, _)| {
                    !["authorization", "proxy-authorization", "cookie"]
                        .iter()
                        .any(|k| n.eq_ignore_ascii_case(k))
                });
            }
            if status == 303 || (matches!(status, 301 | 302) && method == "POST") {
                method = String::from("GET");
                body = &[];
            }
            url = next;
            continue;
        }
        return Ok(Response { conn, body: st, status, head, url, ahead: Vec::new(), done: false });
    }
    Err(Failure::TooManyRedirects)
}

impl Response {
    /// The first value of header `name`.
    pub fn header(&self, name: &str) -> Option<&str> {
        foddi_tls::http::header(&self.head, name)
    }

    /// The status line's reason phrase.
    pub fn reason(&self) -> &str {
        let line = self.head.split(|&c| c == b'\r' || c == b'\n').next().unwrap_or(&[]);
        let text = core::str::from_utf8(line).unwrap_or("");
        text.splitn(3, ' ').nth(2).unwrap_or("")
    }

    fn fill(&mut self) -> Result<(), Failure> {
        if !self.ahead.is_empty() || self.done {
            return Ok(());
        }
        let mut buf = [0u8; 8192];
        let n = self
            .body
            .read(&mut Dyn(self.conn.stream()), &mut buf)
            .map_err(|_| Failure::InvalidResponse)?;
        if n == 0 {
            self.done = true;
        }
        self.ahead.extend_from_slice(&buf[..n]);
        Ok(())
    }

    /// Bytes that can be read now without waiting (reads ahead once if
    /// none are buffered); 0 at the end of the body.
    pub fn available(&mut self) -> Result<usize, Failure> {
        self.fill()?;
        Ok(self.ahead.len())
    }

    /// Reads body bytes; 0 at the end.
    pub fn read(&mut self, out: &mut [u8]) -> Result<usize, Failure> {
        let mut done = 0;
        while done < out.len() {
            self.fill()?;
            if self.ahead.is_empty() {
                break;
            }
            let n = (out.len() - done).min(self.ahead.len());
            out[done..done + n].copy_from_slice(&self.ahead[..n]);
            self.ahead.drain(..n);
            done += n;
        }
        Ok(done)
    }
}

/// Header lines given as one string ("Name: value\r\n..."), as WinHTTP
/// and WinINet take them.
pub fn parse_headers(text: &str) -> Vec<(String, String)> {
    text.split('\n')
        .filter_map(|line| {
            let line = line.trim_end_matches('\r');
            let (n, v) = line.split_once(':')?;
            let n = n.trim();
            (!n.is_empty()).then(|| (String::from(n), String::from(v.trim())))
        })
        .collect()
}

/// `HTTP_QUERY_*` / `WINHTTP_QUERY_*` levels (the same numbers in both
/// APIs): the text of the answer, or None when the header is absent.
pub fn query(r: &Response, level: u32, custom: Option<&str>) -> Option<String> {
    const CONTENT_TYPE: u32 = 1;
    const CONTENT_LENGTH: u32 = 5;
    const LOCATION: u32 = 33;
    const STATUS_CODE: u32 = 19;
    const STATUS_TEXT: u32 = 20;
    const RAW_HEADERS: u32 = 21;
    const RAW_HEADERS_CRLF: u32 = 22;
    const CONTENT_ENCODING: u32 = 29;
    const SERVER: u32 = 37;
    const DATE: u32 = 9;
    const LAST_MODIFIED: u32 = 11;
    const VERSION: u32 = 18;
    const CUSTOM: u32 = 65535;
    let named = |n: &str| r.header(n).map(String::from);
    match level {
        STATUS_CODE => Some(alloc::format!("{}", r.status)),
        STATUS_TEXT => Some(String::from(r.reason())),
        VERSION => {
            let line = r.head.split(|&c| c == b' ').next().unwrap_or(b"HTTP/1.1");
            Some(String::from(core::str::from_utf8(line).unwrap_or("HTTP/1.1")))
        }
        RAW_HEADERS_CRLF => {
            let mut t = String::from(core::str::from_utf8(&r.head).unwrap_or(""));
            t.push_str("\r\n\r\n");
            Some(t)
        }
        RAW_HEADERS => {
            // Lines separated by NULs, the list ended by a second NUL.
            let t = core::str::from_utf8(&r.head).unwrap_or("");
            let mut out = String::new();
            for line in t.split("\r\n") {
                out.push_str(line);
                out.push('\0');
            }
            Some(out)
        }
        CONTENT_TYPE => named("content-type"),
        CONTENT_LENGTH => named("content-length"),
        CONTENT_ENCODING => named("content-encoding"),
        LOCATION => named("location"),
        SERVER => named("server"),
        DATE => named("date"),
        LAST_MODIFIED => named("last-modified"),
        CUSTOM => custom.and_then(named),
        _ => None,
    }
}

// ---- Handles shared by WinHTTP and WinINet ------------------------------------------

use core::cell::UnsafeCell;

/// A request: what to send, then the answer.
pub struct Request {
    pub method: String,
    pub url: Url,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Bytes of body announced (`WinHttpSendRequest`'s total length).
    pub total: usize,
    pub follow: bool,
    pub timeouts: Timeouts,
    pub response: Option<Response>,
}

pub enum Object {
    /// `WinHttpOpen`, `InternetOpen`. The program's user agent is not
    /// sent: requests say "FoddiOS".
    Session {
        timeouts: Timeouts,
        follow: bool,
    },
    Connect {
        host: String,
        port: u16,
        timeouts: Timeouts,
        follow: bool,
    },
    Request(Box<Request>),
}

struct Table(UnsafeCell<Vec<Option<Object>>>);

// SAFETY: only used under the winrun lock.
unsafe impl Sync for Table {}

static HANDLES: Table = Table(UnsafeCell::new(Vec::new()));

/// Handle values: multiples of 4 above a base, apart from other handles.
const HANDLE_BASE: u64 = 0x6000;

fn table() -> &'static mut Vec<Option<Object>> {
    // SAFETY: under the winrun lock; callers keep no reference across a
    // `call_out` other than through this table, whose entries stay put.
    unsafe { &mut *HANDLES.0.get() }
}

pub fn insert(o: Object) -> u64 {
    let t = table();
    let i = match t.iter().position(Option::is_none) {
        Some(i) => i,
        None => {
            t.push(None);
            t.len() - 1
        }
    };
    t[i] = Some(o);
    HANDLE_BASE + 4 * i as u64
}

pub fn get(h: u64) -> Option<&'static mut Object> {
    let i = h.checked_sub(HANDLE_BASE)?;
    if !i.is_multiple_of(4) {
        return None;
    }
    table().get_mut((i / 4) as usize)?.as_mut()
}

pub fn request(h: u64) -> Option<&'static mut Request> {
    match get(h)? {
        Object::Request(r) => Some(r),
        _ => None,
    }
}

pub fn close(h: u64) -> bool {
    let Some(i) = h.checked_sub(HANDLE_BASE).filter(|i| i.is_multiple_of(4)) else { return false };
    match table().get_mut((i / 4) as usize) {
        Some(slot @ Some(_)) => {
            *slot = None;
            true
        }
        _ => false,
    }
}

/// Settings a new connection or request takes from its parent.
pub fn inherited(h: u64) -> Option<(Timeouts, bool)> {
    match get(h)? {
        Object::Session { timeouts, follow, .. } | Object::Connect { timeouts, follow, .. } => {
            Some((*timeouts, *follow))
        }
        Object::Request(r) => Some((r.timeouts, r.follow)),
    }
}

/// Adds header lines; with `replace`, a header of the same name is
/// replaced instead of repeated.
pub fn add_headers(r: &mut Request, text: &str, replace: bool) {
    for (n, v) in parse_headers(text) {
        if replace {
            r.headers.retain(|(m, _)| !m.eq_ignore_ascii_case(&n));
        }
        r.headers.push((n, v));
    }
}

/// Sends the request now (once).
pub fn perform(r: &mut Request) -> Result<(), Failure> {
    let resp = send(&r.method, &r.url, &r.headers, &r.body, r.follow, &r.timeouts)?;
    r.response = Some(resp);
    Ok(())
}

/// Writes `text` into a caller's buffer of `*len` bytes (wide or ANSI,
/// with a terminating zero) as the query functions do: false with the
/// size needed in `*len` when it does not fit; else the length written
/// without the zero.
pub fn put_text(text: &str, buf: u64, len: *mut u32, wide: bool) -> bool {
    // SAFETY: the program passes its buffer's size.
    let room = unsafe { len.read_unaligned() } as usize;
    if wide {
        let units: Vec<u16> = text.encode_utf16().collect();
        let need = 2 * (units.len() + 1);
        if buf == 0 || room < need {
            // SAFETY: as above.
            unsafe { len.write_unaligned(need as u32) };
            return false;
        }
        for (i, u) in units.iter().chain(Some(&0)).enumerate() {
            // SAFETY: `need` bytes fit in the buffer.
            unsafe { ((buf + 2 * i as u64) as *mut u16).write_unaligned(*u) };
        }
        // SAFETY: as above.
        unsafe { len.write_unaligned(2 * units.len() as u32) };
    } else {
        let bytes = text.as_bytes();
        if buf == 0 || room < bytes.len() + 1 {
            // SAFETY: as above.
            unsafe { len.write_unaligned(bytes.len() as u32 + 1) };
            return false;
        }
        // SAFETY: the bytes and the zero fit in the buffer.
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), buf as *mut u8, bytes.len());
            ((buf + bytes.len() as u64) as *mut u8).write(0);
            len.write_unaligned(bytes.len() as u32);
        }
    }
    true
}

/// `URL_COMPONENTS` (104 bytes) filled from `url`, for
/// `WinHttpCrackUrl` and `InternetCrackUrl`. Each part whose length field
/// is not zero is given: as a pointer into `text_ptr` (the caller's
/// string) when its buffer pointer is null, else copied into that buffer.
pub fn crack(text: &str, text_ptr: u64, wide: bool, uc: u64) -> bool {
    let rd32 = |off: u64| {
        // SAFETY: inside the caller's structure.
        unsafe { ((uc + off) as *const u32).read_unaligned() }
    };
    let rd64 = |off: u64| {
        // SAFETY: as above.
        unsafe { ((uc + off) as *const u64).read_unaligned() }
    };
    let wr32 = |off: u64, v: u32| {
        // SAFETY: as above.
        unsafe { ((uc + off) as *mut u32).write_unaligned(v) }
    };
    let wr64 = |off: u64, v: u64| {
        // SAFETY: as above.
        unsafe { ((uc + off) as *mut u64).write_unaligned(v) }
    };
    let Some(u) = Url::parse(text) else { return false };
    // Character offsets of the parts in `text`.
    let scheme_len = if u.secure { 5 } else { 4 };
    let host_at = text.find("://").map_or(0, |i| i + 3);
    let host_len = u.host.len() + if text[host_at..].starts_with('[') { 2 } else { 0 };
    let path_at = text[host_at..].find(['/', '?', '#']).map_or(text.len(), |i| host_at + i);
    let extra_at = text[path_at..].find(['?', '#']).map_or(text.len(), |i| path_at + i);
    let unit = if wide { 2 } else { 1 };
    // (pointer field, length field, start, length)
    let parts = [
        (8u64, 16u64, 0, scheme_len),
        (24, 32, host_at, host_len),
        (40, 48, 0, 0),
        (56, 64, 0, 0),
        (72, 80, path_at, extra_at - path_at),
        (88, 96, extra_at, text.len() - extra_at),
    ];
    for (pf, lf, start, n) in parts {
        let asked = rd32(lf);
        if asked == 0 {
            continue;
        }
        let p = rd64(pf);
        if p == 0 {
            wr64(pf, if n == 0 { 0 } else { text_ptr + (unit * start) as u64 });
            wr32(lf, n as u32);
        } else {
            if (asked as usize) < n + 1 {
                wr32(lf, n as u32 + 1);
                return false;
            }
            let part = &text[start..start + n];
            if wide {
                for (i, c) in part.encode_utf16().chain(Some(0)).enumerate() {
                    // SAFETY: the caller's buffer holds `asked` characters.
                    unsafe { ((p + 2 * i as u64) as *mut u16).write_unaligned(c) };
                }
            } else {
                // SAFETY: as above.
                unsafe {
                    core::ptr::copy_nonoverlapping(part.as_ptr(), p as *mut u8, n);
                    ((p + n as u64) as *mut u8).write(0);
                }
            }
            wr32(lf, n as u32);
        }
    }
    // nScheme: INTERNET_SCHEME_HTTP 1, HTTPS 2; nPort.
    wr32(20, if u.secure { 2 } else { 1 });
    // SAFETY: inside the caller's structure.
    unsafe { ((uc + 36) as *mut u16).write_unaligned(u.port) };
    true
}
