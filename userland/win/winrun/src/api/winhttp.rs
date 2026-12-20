//! winhttp.dll: WinHTTP in its synchronous mode over winrun's HTTP
//! client (`inet.rs`). A request is sent when its whole body is known
//! (`WinHttpSendRequest`, or the last `WinHttpWriteData`).
//!
//! Not supported: asynchronous sessions (`WINHTTP_FLAG_ASYNC`) and status
//! callbacks, proxies (connections are direct), authentication schemes,
//! and turning certificate checks off (`SECURITY_FLAG_IGNORE_*` are
//! accepted and have no effect).

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use super::inet::{self, Failure, Object, Request, Timeouts, Url};
use crate::process::set_last_error;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

exports! {
    WinHttpAddRequestHeaders, WinHttpCheckPlatform, WinHttpCloseHandle, WinHttpConnect,
    WinHttpCrackUrl, WinHttpGetDefaultProxyConfiguration, WinHttpGetIEProxyConfigForCurrentUser,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders,
    WinHttpQueryOption, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetStatusCallback, WinHttpSetTimeouts, WinHttpWriteData,
}

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_WINHTTP_TIMEOUT: u32 = 12002;
const ERROR_WINHTTP_INVALID_URL: u32 = 12005;
const ERROR_WINHTTP_NAME_NOT_RESOLVED: u32 = 12007;
const ERROR_WINHTTP_INCORRECT_HANDLE_TYPE: u32 = 12018;
const ERROR_WINHTTP_INCORRECT_HANDLE_STATE: u32 = 12019;
const ERROR_WINHTTP_CANNOT_CONNECT: u32 = 12029;
const ERROR_WINHTTP_HEADER_NOT_FOUND: u32 = 12150;
const ERROR_WINHTTP_INVALID_SERVER_RESPONSE: u32 = 12152;
const ERROR_WINHTTP_REDIRECT_FAILED: u32 = 12156;
const ERROR_WINHTTP_SECURE_FAILURE: u32 = 12175;

const WINHTTP_FLAG_ASYNC: u32 = 0x1000_0000;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_ADDREQ_FLAG_REPLACE: u32 = 0x8000_0000;
const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
const WINHTTP_QUERY_FLAG_REQUEST_HEADERS: u32 = 0x8000_0000;

const WINHTTP_OPTION_CONNECT_TIMEOUT: u32 = 3;
const WINHTTP_OPTION_SEND_TIMEOUT: u32 = 5;
const WINHTTP_OPTION_RECEIVE_TIMEOUT: u32 = 6;
const WINHTTP_OPTION_URL: u32 = 34;
const WINHTTP_OPTION_DISABLE_FEATURE: u32 = 63;
const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
const WINHTTP_DISABLE_REDIRECTS: u32 = 0x2;

fn fail<T>(code: u32, v: T) -> T {
    set_last_error(code);
    v
}

pub fn error_of(f: Failure) -> u32 {
    match f {
        Failure::NameNotResolved => ERROR_WINHTTP_NAME_NOT_RESOLVED,
        Failure::CannotConnect => ERROR_WINHTTP_CANNOT_CONNECT,
        Failure::Timeout => ERROR_WINHTTP_TIMEOUT,
        Failure::Secure => ERROR_WINHTTP_SECURE_FAILURE,
        Failure::InvalidResponse => ERROR_WINHTTP_INVALID_SERVER_RESPONSE,
        Failure::TooManyRedirects => ERROR_WINHTTP_REDIRECT_FAILED,
    }
}

/// A wide string argument: `len` characters, or up to its zero when
/// `len` is `u32::MAX` (-1).
pub fn wide(p: u64, len: u32) -> Option<String> {
    if p == 0 {
        return None;
    }
    let mut units = Vec::new();
    let mut i = 0u64;
    loop {
        if len != u32::MAX && i >= len as u64 {
            break;
        }
        // SAFETY: a string the program passes.
        let u = unsafe { ((p + 2 * i) as *const u16).read_unaligned() };
        if u == 0 && len == u32::MAX {
            break;
        }
        units.push(u);
        i += 1;
    }
    Some(String::from_utf16_lossy(&units))
}

fn store(p: *mut u32, v: u32) {
    if !p.is_null() {
        // SAFETY: a DWORD the program passes.
        unsafe { p.write_unaligned(v) };
    }
}

extern "win64" fn WinHttpCheckPlatform() -> BOOL {
    TRUE
}

extern "win64" fn WinHttpOpen(
    _agent: u64,
    _access: u32,
    _proxy: u64,
    _bypass: u64,
    flags: u32,
) -> u64 {
    if flags & WINHTTP_FLAG_ASYNC != 0 {
        return fail(ERROR_NOT_SUPPORTED, 0);
    }
    set_last_error(0);
    inet::insert(Object::Session { timeouts: Timeouts::default(), follow: true })
}

extern "win64" fn WinHttpConnect(session: u64, server: u64, port: u16, _reserved: u32) -> u64 {
    let Some(Object::Session { timeouts, follow, .. }) = inet::get(session) else {
        return fail(ERROR_INVALID_HANDLE, 0);
    };
    let (timeouts, follow) = (*timeouts, *follow);
    let Some(host) = wide(server, u32::MAX).filter(|h| !h.is_empty()) else {
        return fail(ERROR_WINHTTP_INVALID_URL, 0);
    };
    set_last_error(0);
    inet::insert(Object::Connect { host, port, timeouts, follow })
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn WinHttpOpenRequest(
    connect: u64,
    verb: u64,
    object: u64,
    _version: u64,
    _referrer: u64,
    _accept: u64,
    flags: u32,
) -> u64 {
    let Some(Object::Connect { host, port, timeouts, follow, .. }) = inet::get(connect) else {
        return fail(ERROR_INVALID_HANDLE, 0);
    };
    let secure = flags & WINHTTP_FLAG_SECURE != 0;
    let port = match *port {
        0 if secure => 443,
        0 => 80,
        p => p,
    };
    let mut path = wide(object, u32::MAX).unwrap_or_else(|| String::from("/"));
    if !path.starts_with('/') {
        path.insert(0, '/');
    }
    let method =
        wide(verb, u32::MAX).filter(|v| !v.is_empty()).unwrap_or_else(|| String::from("GET"));
    let url = Url { secure, host: host.clone(), port, path };
    let r = Request {
        method,
        url,
        headers: Vec::new(),
        body: Vec::new(),
        total: 0,
        follow: *follow,
        timeouts: *timeouts,
        response: None,
    };
    set_last_error(0);
    inet::insert(Object::Request(Box::new(r)))
}

extern "win64" fn WinHttpAddRequestHeaders(h: u64, headers: u64, len: u32, modifiers: u32) -> BOOL {
    let Some(r) = inet::request(h) else { return fail(ERROR_INVALID_HANDLE, FALSE) };
    let Some(text) = wide(headers, len) else { return fail(ERROR_INVALID_PARAMETER, FALSE) };
    inet::add_headers(r, &text, modifiers & WINHTTP_ADDREQ_FLAG_REPLACE != 0);
    TRUE
}

fn send_now(r: &mut Request) -> BOOL {
    match inet::perform(r) {
        Ok(()) => TRUE,
        Err(f) => fail(error_of(f), FALSE),
    }
}

extern "win64" fn WinHttpSendRequest(
    h: u64,
    headers: u64,
    len: u32,
    optional: u64,
    optional_len: u32,
    total: u32,
    _context: u64,
) -> BOOL {
    let Some(r) = inet::request(h) else { return fail(ERROR_INVALID_HANDLE, FALSE) };
    if r.response.is_some() {
        return fail(ERROR_WINHTTP_INCORRECT_HANDLE_STATE, FALSE);
    }
    if let Some(text) = wide(headers, len) {
        inet::add_headers(r, &text, false);
    }
    r.body.clear();
    if optional != 0 && optional_len > 0 {
        // SAFETY: the program passes `optional_len` bytes.
        r.body.extend_from_slice(unsafe {
            core::slice::from_raw_parts(optional as *const u8, optional_len as usize)
        });
    }
    r.total = (total as usize).max(r.body.len());
    if r.body.len() < r.total {
        // The rest comes with WinHttpWriteData.
        return TRUE;
    }
    send_now(r)
}

extern "win64" fn WinHttpWriteData(h: u64, buf: u64, len: u32, written: *mut u32) -> BOOL {
    let Some(r) = inet::request(h) else { return fail(ERROR_INVALID_HANDLE, FALSE) };
    if r.response.is_some() || buf == 0 {
        return fail(ERROR_WINHTTP_INCORRECT_HANDLE_STATE, FALSE);
    }
    // SAFETY: the program passes `len` bytes.
    r.body
        .extend_from_slice(unsafe { core::slice::from_raw_parts(buf as *const u8, len as usize) });
    store(written, len);
    if r.body.len() >= r.total {
        return send_now(r);
    }
    TRUE
}

extern "win64" fn WinHttpReceiveResponse(h: u64, _reserved: u64) -> BOOL {
    let Some(r) = inet::request(h) else { return fail(ERROR_INVALID_HANDLE, FALSE) };
    if r.response.is_some() {
        return TRUE;
    }
    send_now(r)
}

/// Answers a header query for WinHTTP and WinINet: the text (or number)
/// of `level` into `buf`.
pub fn query_headers(
    r: &Request,
    level: u32,
    name: Option<String>,
    buf: u64,
    len: *mut u32,
    index: *mut u32,
    wide: bool,
) -> Result<(), u32> {
    if len.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let Some(resp) = r.response.as_ref() else { return Err(ERROR_WINHTTP_INCORRECT_HANDLE_STATE) };
    // Only the first of repeated headers.
    // SAFETY: a DWORD the program passes.
    if !index.is_null() && unsafe { index.read_unaligned() } > 0 {
        return Err(ERROR_WINHTTP_HEADER_NOT_FOUND);
    }
    if level & WINHTTP_QUERY_FLAG_REQUEST_HEADERS != 0 {
        return Err(ERROR_WINHTTP_HEADER_NOT_FOUND);
    }
    let text =
        inet::query(resp, level & 0xffff, name.as_deref()).ok_or(ERROR_WINHTTP_HEADER_NOT_FOUND)?;
    if level & WINHTTP_QUERY_FLAG_NUMBER != 0 {
        let n: u32 = text.trim().parse().map_err(|_| ERROR_WINHTTP_INVALID_SERVER_RESPONSE)?;
        // SAFETY: as above.
        if buf == 0 || unsafe { len.read_unaligned() } < 4 {
            store(len, 4);
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }
        // SAFETY: the buffer holds a DWORD.
        unsafe { (buf as *mut u32).write_unaligned(n) };
        store(len, 4);
    } else if !inet::put_text(&text, buf, len, wide) {
        return Err(ERROR_INSUFFICIENT_BUFFER);
    }
    if !index.is_null() {
        store(index, 1);
    }
    Ok(())
}

extern "win64" fn WinHttpQueryHeaders(
    h: u64,
    level: u32,
    name: u64,
    buf: u64,
    len: *mut u32,
    index: *mut u32,
) -> BOOL {
    let Some(r) = inet::request(h) else { return fail(ERROR_INVALID_HANDLE, FALSE) };
    match query_headers(r, level, wide(name, u32::MAX), buf, len, index, true) {
        Ok(()) => TRUE,
        Err(e) => fail(e, FALSE),
    }
}

/// Bytes ready to read, for both APIs.
pub fn available(h: u64) -> Result<u32, u32> {
    let r = inet::request(h).ok_or(ERROR_INVALID_HANDLE)?;
    let resp = r.response.as_mut().ok_or(ERROR_WINHTTP_INCORRECT_HANDLE_STATE)?;
    resp.available().map(|n| n as u32).map_err(error_of)
}

/// Reads body bytes, for both APIs.
pub fn read(h: u64, buf: u64, len: u32) -> Result<u32, u32> {
    let r = inet::request(h).ok_or(ERROR_INVALID_HANDLE)?;
    let resp = r.response.as_mut().ok_or(ERROR_WINHTTP_INCORRECT_HANDLE_STATE)?;
    if buf == 0 && len > 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if len == 0 {
        return Ok(0);
    }
    // SAFETY: the program passes `len` writable bytes.
    let out = unsafe { core::slice::from_raw_parts_mut(buf as *mut u8, len as usize) };
    resp.read(out).map(|n| n as u32).map_err(error_of)
}

extern "win64" fn WinHttpQueryDataAvailable(h: u64, avail: *mut u32) -> BOOL {
    match available(h) {
        Ok(n) => {
            store(avail, n);
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

extern "win64" fn WinHttpReadData(h: u64, buf: u64, len: u32, got: *mut u32) -> BOOL {
    match read(h, buf, len) {
        Ok(n) => {
            store(got, n);
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

extern "win64" fn WinHttpCloseHandle(h: u64) -> BOOL {
    if inet::close(h) { TRUE } else { fail(ERROR_INVALID_HANDLE, FALSE) }
}

fn timeouts_of(h: u64) -> Option<&'static mut Timeouts> {
    match inet::get(h)? {
        Object::Session { timeouts, .. } | Object::Connect { timeouts, .. } => Some(timeouts),
        Object::Request(r) => Some(&mut r.timeouts),
    }
}

fn follow_of(h: u64) -> Option<&'static mut bool> {
    match inet::get(h)? {
        Object::Session { follow, .. } | Object::Connect { follow, .. } => Some(follow),
        Object::Request(r) => Some(&mut r.follow),
    }
}

/// A time-out in ms; 0 and -1 mean "for ever" (a day here).
fn ms(v: i32) -> u64 {
    if v <= 0 { 86_400_000 } else { v as u64 }
}

extern "win64" fn WinHttpSetTimeouts(
    h: u64,
    _resolve: i32,
    connect: i32,
    send: i32,
    receive: i32,
) -> BOOL {
    let Some(t) = timeouts_of(h) else { return fail(ERROR_INVALID_HANDLE, FALSE) };
    if connect < -1 || send < -1 || receive < -1 {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    t.connect = ms(connect);
    t.receive = ms(receive).max(ms(send));
    TRUE
}

extern "win64" fn WinHttpSetOption(h: u64, option: u32, buf: u64, len: u32) -> BOOL {
    if inet::get(h).is_none() && h != 0 {
        return fail(ERROR_INVALID_HANDLE, FALSE);
    }
    let value = if buf != 0 && len >= 4 {
        // SAFETY: the program passes `len` bytes.
        unsafe { (buf as *const u32).read_unaligned() }
    } else {
        0
    };
    match option {
        WINHTTP_OPTION_CONNECT_TIMEOUT => {
            if let Some(t) = timeouts_of(h) {
                t.connect = ms(value as i32);
            }
        }
        WINHTTP_OPTION_SEND_TIMEOUT | WINHTTP_OPTION_RECEIVE_TIMEOUT => {
            if let Some(t) = timeouts_of(h) {
                t.receive = ms(value as i32);
            }
        }
        WINHTTP_OPTION_REDIRECT_POLICY => {
            if let Some(f) = follow_of(h) {
                *f = value != 0;
            }
        }
        WINHTTP_OPTION_DISABLE_FEATURE if value & WINHTTP_DISABLE_REDIRECTS != 0 => {
            if let Some(f) = follow_of(h) {
                *f = false;
            }
        }
        // Accepted without effect: resolve time-out, security flags
        // (certificates are always checked), TLS protocol choices, ...
        _ => {}
    }
    TRUE
}

extern "win64" fn WinHttpQueryOption(h: u64, option: u32, buf: u64, len: *mut u32) -> BOOL {
    if len.is_null() {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    match (option, inet::get(h)) {
        (WINHTTP_OPTION_URL, Some(Object::Request(r))) => {
            let url = r.response.as_ref().map_or_else(|| r.url.text(), |resp| resp.url.text());
            if inet::put_text(&url, buf, len, true) {
                TRUE
            } else {
                fail(ERROR_INSUFFICIENT_BUFFER, FALSE)
            }
        }
        (_, None) => fail(ERROR_INVALID_HANDLE, FALSE),
        _ => fail(ERROR_WINHTTP_INCORRECT_HANDLE_TYPE, FALSE),
    }
}

extern "win64" fn WinHttpSetStatusCallback(
    _h: u64,
    _callback: u64,
    _flags: u32,
    _reserved: u64,
) -> u64 {
    // No previous callback; synchronous sessions report nothing.
    0
}

/// `WINHTTP_CURRENT_USER_IE_PROXY_CONFIG`: no proxy, nothing detected.
extern "win64" fn WinHttpGetIEProxyConfigForCurrentUser(cfg: u64) -> BOOL {
    if cfg == 0 {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    // SAFETY: a 32-byte structure the program passes.
    unsafe { core::ptr::write_bytes(cfg as *mut u8, 0, 32) };
    TRUE
}

/// `WINHTTP_PROXY_INFO`: `WINHTTP_ACCESS_TYPE_NO_PROXY`.
extern "win64" fn WinHttpGetDefaultProxyConfiguration(info: u64) -> BOOL {
    if info == 0 {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    // SAFETY: a 24-byte structure the program passes.
    unsafe {
        core::ptr::write_bytes(info as *mut u8, 0, 24);
        (info as *mut u32).write_unaligned(1);
    }
    TRUE
}

extern "win64" fn WinHttpCrackUrl(url: u64, len: u32, _flags: u32, uc: u64) -> BOOL {
    let n = if len == 0 { u32::MAX } else { len };
    let Some(text) = wide(url, n) else { return fail(ERROR_INVALID_PARAMETER, FALSE) };
    if uc == 0 {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    if inet::crack(&text, url, true, uc) {
        TRUE
    } else if Url::parse(&text).is_none() {
        fail(ERROR_WINHTTP_INVALID_URL, FALSE)
    } else {
        fail(ERROR_INSUFFICIENT_BUFFER, FALSE)
    }
}
