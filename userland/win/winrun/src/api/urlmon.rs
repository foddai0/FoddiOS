//! urlmon.dll: `URLDownloadToFile`, a GET of an http or https URL (with
//! redirects) saved to a file, over winrun's HTTP client (`inet.rs`).
//! The progress callback is not called.

#![allow(non_snake_case)]

use super::exports;
use super::fileapi::{CloseHandle, CreateFileW, WriteFile};
use super::inet::{self, Timeouts, Url};
use super::winhttp::wide;
use alloc::string::String;
use alloc::vec::Vec;

exports! {
    URLDownloadToFileA, URLDownloadToFileW,
}

const S_OK: u32 = 0;
const E_INVALIDARG: u32 = 0x8007_0057;
const E_FAIL: u32 = 0x8000_4005;
const INET_E_DOWNLOAD_FAILURE: u32 = 0x800C_0008;
const INET_E_UNKNOWN_PROTOCOL: u32 = 0x800C_000D;

const GENERIC_WRITE: u32 = 0x4000_0000;
const CREATE_ALWAYS: u32 = 2;
const INVALID_HANDLE_VALUE: u64 = !0;

fn download(url: Option<String>, file: Option<String>) -> u32 {
    let (Some(url), Some(file)) = (url, file) else { return E_INVALIDARG };
    let Some(u) = Url::parse(&url) else { return INET_E_UNKNOWN_PROTOCOL };
    let mut resp = match inet::send("GET", &u, &[], &[], true, &Timeouts::default()) {
        Ok(r) => r,
        Err(_) => return INET_E_DOWNLOAD_FAILURE,
    };
    if !(200..300).contains(&resp.status) {
        return INET_E_DOWNLOAD_FAILURE;
    }
    let path: Vec<u16> = file.encode_utf16().chain(Some(0)).collect();
    let h = CreateFileW(path.as_ptr(), GENERIC_WRITE, 0, 0, CREATE_ALWAYS, 0, 0);
    if h == INVALID_HANDLE_VALUE {
        return E_FAIL;
    }
    let mut buf = alloc::vec![0u8; 16384];
    let result = loop {
        match resp.read(&mut buf) {
            Ok(0) => break S_OK,
            Ok(n) => {
                let mut written = 0u32;
                if WriteFile(h, buf.as_ptr(), n as u32, &mut written, 0) == 0
                    || written as usize != n
                {
                    break E_FAIL;
                }
            }
            Err(_) => break INET_E_DOWNLOAD_FAILURE,
        }
    };
    CloseHandle(h);
    result
}

fn ansi(p: u64) -> Option<String> {
    if p == 0 {
        return None;
    }
    let mut s = String::new();
    let mut i = 0;
    loop {
        // SAFETY: a zero-terminated string the program passes.
        let b = unsafe { ((p + i) as *const u8).read() };
        if b == 0 {
            break;
        }
        s.push(b as char);
        i += 1;
    }
    Some(s)
}

extern "win64" fn URLDownloadToFileA(
    _caller: u64,
    url: u64,
    file: u64,
    _reserved: u32,
    _callback: u64,
) -> u32 {
    download(ansi(url), ansi(file))
}

extern "win64" fn URLDownloadToFileW(
    _caller: u64,
    url: u64,
    file: u64,
    _reserved: u32,
    _callback: u64,
) -> u32 {
    download(wide(url, u32::MAX), wide(file, u32::MAX))
}
