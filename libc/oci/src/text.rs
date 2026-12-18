//! Small helpers around `foddi-json`.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Decodes a JSON string value (with quotes). `null` and a missing value
/// give `None`.
pub fn string(v: Option<&[u8]>) -> Option<String> {
    let v = v?;
    if v == b"null" {
        return None;
    }
    // A decoded string is never longer than its escaped form.
    let mut out = vec![0u8; v.len()];
    let n = foddi_json::string(v, &mut out)?;
    out.truncate(n);
    String::from_utf8(out).ok()
}

/// A non-negative integer value.
pub fn number(v: Option<&[u8]>) -> Option<u64> {
    let v = v?;
    if v.is_empty() || v.len() > 20 {
        return None;
    }
    let mut n: u64 = 0;
    for &c in v {
        if !c.is_ascii_digit() {
            return None;
        }
        n = n.checked_mul(10)?.checked_add(u64::from(c - b'0'))?;
    }
    Some(n)
}

/// An array of strings; `null` or a missing value give an empty list.
/// `None` if the value is neither an array of strings nor `null`.
pub fn strings(v: Option<&[u8]>) -> Option<Vec<String>> {
    let Some(v) = v else { return Some(Vec::new()) };
    if v == b"null" {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    let mut ok = true;
    let well_formed = foddi_json::items(v, |item| match string(Some(item)) {
        Some(s) => out.push(s),
        None => ok = false,
    });
    (well_formed && ok).then_some(out)
}

/// The keys of an object; `null` or a missing value give an empty list.
pub fn keys(v: Option<&[u8]>) -> Option<Vec<String>> {
    let Some(v) = v else { return Some(Vec::new()) };
    if v == b"null" {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    let mut ok = true;
    let well_formed = foddi_json::members(v, |k, _| match core::str::from_utf8(k) {
        // Keys are compared raw; a key with escapes is refused.
        Ok(s) if !s.contains('\\') => out.push(String::from(s)),
        _ => ok = false,
    });
    (well_formed && ok).then_some(out)
}
