//! wininet.dll: the HTTP part of WinINet, synchronous, over winrun's HTTP
//! client (`inet.rs`), sharing WinHTTP's request handling. A request is
//! sent by `HttpSendRequest` or `InternetOpenUrl`.
//!
//! Not supported: FTP and Gopher, asynchronous sessions
//! (`INTERNET_FLAG_ASYNC`) and status callbacks, the cache (every request
//! goes to the server), cookies kept between requests, proxies, and
//! turning certificate checks off.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use super::inet::{self, Failure, Object, Request, Timeouts, Url};
use super::winhttp::{self, wide};
use crate::process::set_last_error;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

exports! {
    HttpAddRequestHeadersA, HttpAddRequestHeadersW, HttpOpenRequestA, HttpOpenRequestW,
    HttpQueryInfoA, HttpQueryInfoW, HttpSendRequestA, HttpSendRequestW, InternetCloseHandle,
    InternetConnectA, InternetConnectW, InternetCrackUrlA, InternetCrackUrlW,
    InternetGetConnectedState, InternetOpenA, InternetOpenUrlA, InternetOpenUrlW, InternetOpenW,
    InternetQueryDataAvailable, InternetQueryOptionA, InternetQueryOptionW, InternetReadFile,
    InternetSetOptionA, InternetSetOptionW,
}

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_INTERNET_INVALID_URL: u32 = 12005;
const ERROR_INTERNET_UNRECOGNIZED_SCHEME: u32 = 12006;
const ERROR_INTERNET_INCORRECT_HANDLE_TYPE: u32 = 12018;
const ERROR_INTERNET_SECURITY_CHANNEL_ERROR: u32 = 12157;

const INTERNET_FLAG_ASYNC: u32 = 0x1000_0000;
const INTERNET_FLAG_SECURE: u32 = 0x0080_0000;
const INTERNET_FLAG_NO_AUTO_REDIRECT: u32 = 0x0020_0000;
const INTERNET_SERVICE_HTTP: u32 = 3;
const HTTP_ADDREQ_FLAG_REPLACE: u32 = 0x8000_0000;
const INTERNET_OPTION_URL: u32 = 34;
const INTERNET_CONNECTION_LAN: u32 = 2;

fn fail<T>(code: u32, v: T) -> T {
    set_last_error(code);
    v
}

/// WinINet's codes are WinHTTP's, except for TLS.
fn error_of(f: Failure) -> u32 {
    match f {
        Failure::Secure => ERROR_INTERNET_SECURITY_CHANNEL_ERROR,
        f => winhttp::error_of(f),
    }
}

/// An ANSI string argument: `len` bytes, or up to its zero when `len` is
/// `u32::MAX` (-1).
fn ansi(p: u64, len: u32) -> Option<String> {
    if p == 0 {
        return None;
    }
    let mut bytes = Vec::new();
    let mut i = 0u64;
    loop {
        if len != u32::MAX && i >= len as u64 {
            break;
        }
        // SAFETY: a string the program passes.
        let b = unsafe { ((p + i) as *const u8).read() };
        if b == 0 && len == u32::MAX {
            break;
        }
        bytes.push(b);
        i += 1;
    }
    Some(bytes.iter().map(|&b| b as char).collect())
}

fn text(p: u64, len: u32, w: bool) -> Option<String> {
    if w { wide(p, len) } else { ansi(p, len) }
}

fn store(p: *mut u32, v: u32) {
    if !p.is_null() {
        // SAFETY: a DWORD the program passes.
        unsafe { p.write_unaligned(v) };
    }
}

fn open(flags: u32) -> u64 {
    if flags & INTERNET_FLAG_ASYNC != 0 {
        return fail(ERROR_NOT_SUPPORTED, 0);
    }
    set_last_error(0);
    inet::insert(Object::Session { timeouts: Timeouts::default(), follow: true })
}

extern "win64" fn InternetOpenA(
    _agent: u64,
    _access: u32,
    _proxy: u64,
    _bypass: u64,
    flags: u32,
) -> u64 {
    open(flags)
}

extern "win64" fn InternetOpenW(
    _agent: u64,
    _access: u32,
    _proxy: u64,
    _bypass: u64,
    flags: u32,
) -> u64 {
    open(flags)
}

fn connect(session: u64, server: Option<String>, port: u16, service: u32) -> u64 {
    let Some(Object::Session { timeouts, follow, .. }) = inet::get(session) else {
        return fail(ERROR_INVALID_HANDLE, 0);
    };
    let (timeouts, follow) = (*timeouts, *follow);
    if service != INTERNET_SERVICE_HTTP {
        return fail(ERROR_NOT_SUPPORTED, 0);
    }
    let Some(host) = server.filter(|h| !h.is_empty()) else {
        return fail(ERROR_INTERNET_INVALID_URL, 0);
    };
    set_last_error(0);
    inet::insert(Object::Connect { host, port, timeouts, follow })
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn InternetConnectA(
    session: u64,
    server: u64,
    port: u16,
    _user: u64,
    _password: u64,
    service: u32,
    _flags: u32,
    _context: u64,
) -> u64 {
    connect(session, ansi(server, u32::MAX), port, service)
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn InternetConnectW(
    session: u64,
    server: u64,
    port: u16,
    _user: u64,
    _password: u64,
    service: u32,
    _flags: u32,
    _context: u64,
) -> u64 {
    connect(session, wide(server, u32::MAX), port, service)
}

fn open_request(connect: u64, verb: Option<String>, object: Option<String>, flags: u32) -> u64 {
    let Some(Object::Connect { host, port, timeouts, follow, .. }) = inet::get(connect) else {
        return fail(ERROR_INVALID_HANDLE, 0);
    };
    let secure = flags & INTERNET_FLAG_SECURE != 0;
    let port = match *port {
        0 if secure => 443,
        0 => 80,
        p => p,
    };
    let mut path = object.unwrap_or_else(|| String::from("/"));
    if !path.starts_with('/') {
        path.insert(0, '/');
    }
    let r = Request {
        method: verb.filter(|v| !v.is_empty()).unwrap_or_else(|| String::from("GET")),
        url: Url { secure, host: host.clone(), port, path },
        headers: Vec::new(),
        body: Vec::new(),
        total: 0,
        follow: *follow && flags & INTERNET_FLAG_NO_AUTO_REDIRECT == 0,
        timeouts: *timeouts,
        response: None,
    };
    set_last_error(0);
    inet::insert(Object::Request(Box::new(r)))
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn HttpOpenRequestA(
    connect: u64,
    verb: u64,
    object: u64,
    _version: u64,
    _referrer: u64,
    _accept: u64,
    flags: u32,
    _context: u64,
) -> u64 {
    open_request(connect, ansi(verb, u32::MAX), ansi(object, u32::MAX), flags)
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn HttpOpenRequestW(
    connect: u64,
    verb: u64,
    object: u64,
    _version: u64,
    _referrer: u64,
    _accept: u64,
    flags: u32,
    _context: u64,
) -> u64 {
    open_request(connect, wide(verb, u32::MAX), wide(object, u32::MAX), flags)
}

fn add_headers(h: u64, headers: Option<String>, modifiers: u32) -> BOOL {
    let Some(r) = inet::request(h) else { return fail(ERROR_INVALID_HANDLE, FALSE) };
    let Some(t) = headers else { return fail(ERROR_INVALID_PARAMETER, FALSE) };
    inet::add_headers(r, &t, modifiers & HTTP_ADDREQ_FLAG_REPLACE != 0);
    TRUE
}

extern "win64" fn HttpAddRequestHeadersA(h: u64, headers: u64, len: u32, modifiers: u32) -> BOOL {
    add_headers(h, ansi(headers, len), modifiers)
}

extern "win64" fn HttpAddRequestHeadersW(h: u64, headers: u64, len: u32, modifiers: u32) -> BOOL {
    add_headers(h, wide(headers, len), modifiers)
}

fn send_request(h: u64, headers: Option<String>, optional: u64, optional_len: u32) -> BOOL {
    let Some(r) = inet::request(h) else { return fail(ERROR_INVALID_HANDLE, FALSE) };
    if let Some(t) = headers {
        inet::add_headers(r, &t, false);
    }
    r.body.clear();
    if optional != 0 && optional_len > 0 {
        // SAFETY: the program passes `optional_len` bytes.
        r.body.extend_from_slice(unsafe {
            core::slice::from_raw_parts(optional as *const u8, optional_len as usize)
        });
    }
    // Sending again reuses the handle with a new answer.
    r.response = None;
    match inet::perform(r) {
        Ok(()) => TRUE,
        Err(f) => fail(error_of(f), FALSE),
    }
}

extern "win64" fn HttpSendRequestA(
    h: u64,
    headers: u64,
    len: u32,
    optional: u64,
    optional_len: u32,
) -> BOOL {
    let n = if len == 0 { u32::MAX } else { len };
    send_request(h, ansi(headers, n), optional, optional_len)
}

extern "win64" fn HttpSendRequestW(
    h: u64,
    headers: u64,
    len: u32,
    optional: u64,
    optional_len: u32,
) -> BOOL {
    let n = if len == 0 { u32::MAX } else { len };
    send_request(h, wide(headers, n), optional, optional_len)
}

/// `InternetOpenUrl`: a GET of an http or https URL, sent at once.
fn open_url(session: u64, url: Option<String>, headers: Option<String>, flags: u32) -> u64 {
    let Some((timeouts, follow)) = inet::inherited(session) else {
        return fail(ERROR_INVALID_HANDLE, 0);
    };
    let Some(text) = url else { return fail(ERROR_INVALID_PARAMETER, 0) };
    let Some(u) = Url::parse(&text) else {
        let known = text.contains("://");
        return fail(
            if known { ERROR_INTERNET_UNRECOGNIZED_SCHEME } else { ERROR_INTERNET_INVALID_URL },
            0,
        );
    };
    let mut r = Request {
        method: String::from("GET"),
        url: u,
        headers: Vec::new(),
        body: Vec::new(),
        total: 0,
        follow: follow && flags & INTERNET_FLAG_NO_AUTO_REDIRECT == 0,
        timeouts,
        response: None,
    };
    if let Some(t) = headers {
        inet::add_headers(&mut r, &t, false);
    }
    if let Err(f) = inet::perform(&mut r) {
        return fail(error_of(f), 0);
    }
    set_last_error(0);
    inet::insert(Object::Request(Box::new(r)))
}

extern "win64" fn InternetOpenUrlA(
    session: u64,
    url: u64,
    headers: u64,
    len: u32,
    flags: u32,
    _ctx: u64,
) -> u64 {
    let n = if len == 0 { u32::MAX } else { len };
    open_url(session, ansi(url, u32::MAX), ansi(headers, n), flags)
}

extern "win64" fn InternetOpenUrlW(
    session: u64,
    url: u64,
    headers: u64,
    len: u32,
    flags: u32,
    _ctx: u64,
) -> u64 {
    let n = if len == 0 { u32::MAX } else { len };
    open_url(session, wide(url, u32::MAX), wide(headers, n), flags)
}

extern "win64" fn InternetReadFile(h: u64, buf: u64, len: u32, got: *mut u32) -> BOOL {
    match winhttp::read(h, buf, len) {
        Ok(n) => {
            store(got, n);
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

extern "win64" fn InternetQueryDataAvailable(
    h: u64,
    avail: *mut u32,
    _flags: u32,
    _ctx: u64,
) -> BOOL {
    match winhttp::available(h) {
        Ok(n) => {
            store(avail, n);
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

fn query_info(h: u64, level: u32, buf: u64, len: *mut u32, index: *mut u32, w: bool) -> BOOL {
    let Some(r) = inet::request(h) else { return fail(ERROR_INVALID_HANDLE, FALSE) };
    // HTTP_QUERY_CUSTOM: the header's name comes in the buffer.
    let name = if level & 0xffff == 65535 { text(buf, u32::MAX, w) } else { None };
    match winhttp::query_headers(r, level, name, buf, len, index, w) {
        Ok(()) => TRUE,
        Err(e) => fail(e, FALSE),
    }
}

extern "win64" fn HttpQueryInfoA(
    h: u64,
    level: u32,
    buf: u64,
    len: *mut u32,
    index: *mut u32,
) -> BOOL {
    query_info(h, level, buf, len, index, false)
}

extern "win64" fn HttpQueryInfoW(
    h: u64,
    level: u32,
    buf: u64,
    len: *mut u32,
    index: *mut u32,
) -> BOOL {
    query_info(h, level, buf, len, index, true)
}

extern "win64" fn InternetCloseHandle(h: u64) -> BOOL {
    if inet::close(h) { TRUE } else { fail(ERROR_INVALID_HANDLE, FALSE) }
}

/// Accepted without effect (time-outs keep their defaults; certificate
/// checks stay on).
extern "win64" fn InternetSetOptionA(h: u64, _option: u32, _buf: u64, _len: u32) -> BOOL {
    if h != 0 && inet::get(h).is_none() { fail(ERROR_INVALID_HANDLE, FALSE) } else { TRUE }
}

extern "win64" fn InternetSetOptionW(h: u64, option: u32, buf: u64, len: u32) -> BOOL {
    InternetSetOptionA(h, option, buf, len)
}

fn query_option(h: u64, option: u32, buf: u64, len: *mut u32, w: bool) -> BOOL {
    if len.is_null() {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    match (option, inet::get(h)) {
        (INTERNET_OPTION_URL, Some(Object::Request(r))) => {
            let url = r.response.as_ref().map_or_else(|| r.url.text(), |resp| resp.url.text());
            if inet::put_text(&url, buf, len, w) {
                TRUE
            } else {
                fail(ERROR_INSUFFICIENT_BUFFER, FALSE)
            }
        }
        (_, None) => fail(ERROR_INVALID_HANDLE, FALSE),
        _ => fail(ERROR_INTERNET_INCORRECT_HANDLE_TYPE, FALSE),
    }
}

extern "win64" fn InternetQueryOptionA(h: u64, option: u32, buf: u64, len: *mut u32) -> BOOL {
    query_option(h, option, buf, len, false)
}

extern "win64" fn InternetQueryOptionW(h: u64, option: u32, buf: u64, len: *mut u32) -> BOOL {
    query_option(h, option, buf, len, true)
}

/// Online when netd has an address (a LAN connection).
extern "win64" fn InternetGetConnectedState(flags: *mut u32, _reserved: u32) -> BOOL {
    let online =
        super::winsock::net().ok().and_then(|n| n.status().ok()).is_some_and(|s| s.online());
    store(flags, if online { INTERNET_CONNECTION_LAN } else { 0 });
    online as BOOL
}

fn crack(url: u64, len: u32, uc: u64, w: bool) -> BOOL {
    let n = if len == 0 { u32::MAX } else { len };
    let Some(t) = text(url, n, w) else { return fail(ERROR_INVALID_PARAMETER, FALSE) };
    if uc == 0 {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    if inet::crack(&t, url, w, uc) {
        TRUE
    } else if Url::parse(&t).is_none() {
        fail(ERROR_INTERNET_INVALID_URL, FALSE)
    } else {
        fail(ERROR_INSUFFICIENT_BUFFER, FALSE)
    }
}

extern "win64" fn InternetCrackUrlA(url: u64, len: u32, _flags: u32, uc: u64) -> BOOL {
    crack(url, len, uc, false)
}

extern "win64" fn InternetCrackUrlW(url: u64, len: u32, _flags: u32, uc: u64) -> BOOL {
    crack(url, len, uc, true)
}
