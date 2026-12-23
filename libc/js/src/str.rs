//! JavaScript strings: immutable sequences of UTF-16 code units, shared by
//! reference counting.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JsStr(Rc<[u16]>);

impl JsStr {
    pub fn from_units(v: Vec<u16>) -> JsStr {
        JsStr(Rc::from(v))
    }

    pub fn units(&self) -> &[u16] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn concat(&self, other: &JsStr) -> JsStr {
        if other.is_empty() {
            return self.clone();
        }
        if self.is_empty() {
            return other.clone();
        }
        let mut v = Vec::with_capacity(self.len() + other.len());
        v.extend_from_slice(&self.0);
        v.extend_from_slice(&other.0);
        JsStr::from_units(v)
    }

    pub fn slice(&self, from: usize, to: usize) -> JsStr {
        let to = to.min(self.len());
        let from = from.min(to);
        JsStr::from_units(self.0[from..to].to_vec())
    }

    /// UTF-8 text; lone surrogates become U+FFFD.
    pub fn to_rust(&self) -> String {
        char::decode_utf16(self.0.iter().copied()).map(|r| r.unwrap_or('\u{fffd}')).collect()
    }

    pub fn eq_str(&self, s: &str) -> bool {
        let mut it = self.0.iter();
        for u in s.encode_utf16() {
            if it.next() != Some(&u) {
                return false;
            }
        }
        it.next().is_none()
    }

    /// The array index this string names, if it is one (`"0"`, `"12"`).
    pub fn as_index(&self) -> Option<u32> {
        let u = &self.0;
        if u.is_empty() || u.len() > 10 || (u.len() > 1 && u[0] == b'0' as u16) {
            return None;
        }
        let mut v: u64 = 0;
        for &c in u.iter() {
            if !(b'0' as u16..=b'9' as u16).contains(&c) {
                return None;
            }
            v = v * 10 + (c - b'0' as u16) as u64;
        }
        if v < u32::MAX as u64 { Some(v as u32) } else { None }
    }

    pub fn find(&self, needle: &JsStr, from: usize) -> Option<usize> {
        let (h, n) = (&self.0, &needle.0);
        if n.len() > h.len() {
            return None;
        }
        (from..=h.len() - n.len()).find(|&i| h[i..i + n.len()] == n[..])
    }

    pub fn rfind(&self, needle: &JsStr, from: usize) -> Option<usize> {
        let (h, n) = (&self.0, &needle.0);
        if n.len() > h.len() {
            return None;
        }
        let top = from.min(h.len() - n.len());
        (0..=top).rev().find(|&i| h[i..i + n.len()] == n[..])
    }
}

impl From<&str> for JsStr {
    fn from(s: &str) -> JsStr {
        JsStr::from_units(s.encode_utf16().collect())
    }
}

impl From<String> for JsStr {
    fn from(s: String) -> JsStr {
        JsStr::from(s.as_str())
    }
}

impl fmt::Debug for JsStr {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{:?}", self.to_rust())
    }
}

impl fmt::Display for JsStr {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.to_rust())
    }
}
