//! A reader for DER, the encoding of X.509 certificates (ITU-T X.690).

use crate::Error;

pub const BOOLEAN: u8 = 0x01;
pub const INTEGER: u8 = 0x02;
pub const BIT_STRING: u8 = 0x03;
pub const OCTET_STRING: u8 = 0x04;
pub const NULL: u8 = 0x05;
pub const OID: u8 = 0x06;
pub const UTC_TIME: u8 = 0x17;
pub const GENERALIZED_TIME: u8 = 0x18;
pub const SEQUENCE: u8 = 0x30;
pub const SET: u8 = 0x31;

/// Reads DER elements one after the other from a byte string.
#[derive(Clone, Copy)]
pub struct Der<'a> {
    data: &'a [u8],
}

/// One element: its tag, its contents and its whole encoding.
#[derive(Clone, Copy)]
pub struct Element<'a> {
    pub tag: u8,
    pub value: &'a [u8],
    pub raw: &'a [u8],
}

impl<'a> Der<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Der { data }
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn peek_tag(&self) -> Option<u8> {
        self.data.first().copied()
    }

    /// The next element.
    pub fn read(&mut self) -> Result<Element<'a>, Error> {
        let d = self.data;
        if d.len() < 2 {
            return Err(Error::BadCertificate);
        }
        let tag = d[0];
        // Multi-byte tags are not used in certificates.
        if tag & 0x1f == 0x1f {
            return Err(Error::BadCertificate);
        }
        let (len, head) = match d[1] {
            n @ 0..=0x7f => (n as usize, 2),
            0x81..=0x84 => {
                let count = (d[1] & 0x7f) as usize;
                if d.len() < 2 + count {
                    return Err(Error::BadCertificate);
                }
                let mut len = 0usize;
                for &b in &d[2..2 + count] {
                    len = len << 8 | b as usize;
                }
                (len, 2 + count)
            }
            // Indefinite lengths are not DER.
            _ => return Err(Error::BadCertificate),
        };
        if d.len() - head < len {
            return Err(Error::BadCertificate);
        }
        let raw = &d[..head + len];
        self.data = &d[head + len..];
        Ok(Element { tag, value: &raw[head..], raw })
    }

    /// The next element, which must have tag `tag`; returns its contents.
    pub fn expect(&mut self, tag: u8) -> Result<&'a [u8], Error> {
        let e = self.read()?;
        if e.tag != tag {
            return Err(Error::BadCertificate);
        }
        Ok(e.value)
    }

    /// The next element if it has tag `tag`.
    pub fn optional(&mut self, tag: u8) -> Result<Option<&'a [u8]>, Error> {
        if self.peek_tag() == Some(tag) { self.expect(tag).map(Some) } else { Ok(None) }
    }
}

/// An INTEGER's contents without the leading zero byte DER adds to keep
/// positive numbers positive.
pub fn unsigned(int: &[u8]) -> &[u8] {
    if int.len() > 1 && int[0] == 0 { &int[1..] } else { int }
}

/// Seconds since 1970-01-01 for a date in the proleptic Gregorian
/// calendar.
pub fn unix_time(year: i64, month: i64, day: i64, h: i64, m: i64, s: i64) -> i64 {
    // Days from 1970-01-01, counting years from March so that leap days
    // fall at the end.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400 + h * 3600 + m * 60 + s
}

/// A UTCTime (YYMMDDHHMMSSZ) or GeneralizedTime (YYYYMMDDHHMMSSZ) as
/// seconds since 1970.
pub fn time(e: &Element) -> Result<i64, Error> {
    let v = e.value;
    let digits = |s: &[u8]| -> Result<i64, Error> {
        let mut n = 0i64;
        for &c in s {
            if !c.is_ascii_digit() {
                return Err(Error::BadCertificate);
            }
            n = n * 10 + (c - b'0') as i64;
        }
        Ok(n)
    };
    let (year, rest) = match (e.tag, v.len()) {
        (UTC_TIME, 13) => {
            let yy = digits(&v[..2])?;
            (if yy < 50 { 2000 + yy } else { 1900 + yy }, &v[2..])
        }
        (GENERALIZED_TIME, 15) => (digits(&v[..4])?, &v[4..]),
        _ => return Err(Error::BadCertificate),
    };
    if rest[10] != b'Z' {
        return Err(Error::BadCertificate);
    }
    let month = digits(&rest[0..2])?;
    let day = digits(&rest[2..4])?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return Err(Error::BadCertificate);
    }
    Ok(unix_time(
        year,
        month,
        day,
        digits(&rest[4..6])?,
        digits(&rest[6..8])?,
        digits(&rest[8..10])?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(unix_time(1970, 1, 1, 0, 0, 0), 0);
        assert_eq!(unix_time(2000, 3, 1, 0, 0, 0), 951_868_800);
        assert_eq!(unix_time(2026, 12, 10, 1, 18, 8), 1_796_865_488);
        let e = Element { tag: UTC_TIME, value: b"261210011808Z", raw: &[] };
        assert_eq!(time(&e).unwrap(), 1_796_865_488);
        let e = Element { tag: GENERALIZED_TIME, value: b"20261210011808Z", raw: &[] };
        assert_eq!(time(&e).unwrap(), 1_796_865_488);
    }
}
