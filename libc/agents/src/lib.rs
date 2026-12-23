//! AI agents in FoddiOS (ADR-0064): which providers the user configured,
//! which of them does which task, how many tokens each feature used, what
//! that costs by the providers' public price lists, and the budget that
//! stops background work before it runs up the user's bill.
//!
//! - [`pricing`]: the price list and the cost of a request;
//! - [`usage`]: the ledger of tokens per day, feature, provider and model;
//! - [`budget`]: daily and monthly caps for the system's own work;
//! - [`route`]: providers and the tasks assigned to them
//!   (`FoddiOS/agents.conf`);
//! - [`origin`]: the outside text an agent read, which decides when an
//!   action needs the user (ADR-0100);
//! - [`seen`]: remembers what was already asked, so the same question is
//!   not paid for twice.
//!
//! No I/O and no heap: the servers read and write the files. Tested on
//! the host (`cargo test`).

#![cfg_attr(not(test), no_std)]

pub mod budget;
pub mod keys;
pub mod origin;
pub mod pricing;
pub mod route;
pub mod seen;
pub mod usage;

pub use budget::{Caps, Verdict};
pub use pricing::Provider;
pub use usage::{Feature, Ledger, Total, Usage};

/// Parses a decimal number.
pub(crate) fn number(s: &str) -> Option<u64> {
    if s.is_empty() || s.len() > 19 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(s.bytes().fold(0u64, |n, b| n * 10 + u64::from(b - b'0')))
}

/// A short text kept inline (names, model ids, host names).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Name<const N: usize> {
    buf: [u8; N],
    len: u8,
}

impl<const N: usize> Name<N> {
    pub const fn empty() -> Self {
        Name { buf: [0; N], len: 0 }
    }

    /// Keeps `s`, or `None` when it does not fit or holds characters that
    /// would break the one-line text formats (spaces, control characters).
    pub fn new(s: &str) -> Option<Self> {
        if s.len() > N || s.len() > 255 || !s.bytes().all(|b| b.is_ascii_graphic()) {
            return None;
        }
        let mut buf = [0; N];
        buf[..s.len()].copy_from_slice(s.as_bytes());
        Some(Name { buf, len: s.len() as u8 })
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len as usize]).unwrap_or("")
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl<const N: usize> core::fmt::Debug for Name<N> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Writes text into a byte buffer; `overflow` is set when it did not fit.
pub struct Out<'a> {
    pub buf: &'a mut [u8],
    pub len: usize,
    pub overflow: bool,
}

impl<'a> Out<'a> {
    pub fn new(buf: &'a mut [u8]) -> Self {
        Out { buf, len: 0, overflow: false }
    }
}

impl core::fmt::Write for Out<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let b = s.as_bytes();
        if self.len + b.len() > self.buf.len() {
            self.overflow = true;
            return Err(core::fmt::Error);
        }
        self.buf[self.len..self.len + b.len()].copy_from_slice(b);
        self.len += b.len();
        Ok(())
    }
}

/// Writes an amount of nano-dollars as dollars: `$0.05`, `$1.20`, and
/// `<$0.01` for anything above zero that rounds to no cents.
pub fn write_money(out: &mut impl core::fmt::Write, nano: u64) -> core::fmt::Result {
    let cents = (nano + 5_000_000) / 10_000_000;
    if nano > 0 && cents == 0 {
        return out.write_str("<$0.01");
    }
    write!(out, "${}.{:02}", cents / 100, cents % 100)
}

/// Writes a token count in short form: `950`, `12.3K`, `4.1M`.
pub fn write_tokens(out: &mut impl core::fmt::Write, n: u64) -> core::fmt::Result {
    if n < 1000 {
        write!(out, "{n}")
    } else if n < 1_000_000 {
        write!(out, "{}.{}K", n / 1000, n % 1000 / 100)
    } else {
        write!(out, "{}.{}M", n / 1_000_000, n % 1_000_000 / 100_000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn money(n: u64) -> String {
        let mut s = String::new();
        write_money(&mut s, n).unwrap();
        s
    }

    #[test]
    fn money_and_tokens() {
        assert_eq!(money(0), "$0.00");
        assert_eq!(money(1), "<$0.01");
        assert_eq!(money(50_000_000), "$0.05");
        assert_eq!(money(104_999_999), "$0.10");
        assert_eq!(money(3_000_000_000), "$3.00");
        let mut s = String::new();
        write_tokens(&mut s, 950).unwrap();
        s.push(' ');
        write_tokens(&mut s, 12_345).unwrap();
        s.push(' ');
        write_tokens(&mut s, 4_100_000).unwrap();
        assert_eq!(s, "950 12.3K 4.1M");
    }

    #[test]
    fn names() {
        assert_eq!(Name::<8>::new("kimi-k3").unwrap().as_str(), "kimi-k3");
        assert!(Name::<8>::new("too long name").is_none());
        assert!(Name::<16>::new("two words").is_none());
        assert_eq!(number("250000000"), Some(250_000_000));
        assert_eq!(number("1x"), None);
        assert_eq!(number(""), None);
    }
}
