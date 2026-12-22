//! The names devices give themselves (A5 step 4, ADR-0036): the questions
//! the Security Center sends to a device it already found, and what the
//! answers say. Each question goes to that one device (unicast), so
//! nothing is multicast and no port is opened:
//!
//! - mDNS (RFC 6762, direct unicast queries of section 5.5): the reverse
//!   name of the device's address, `Name.local`;
//! - SSDP (UPnP Device Architecture 1.1, unicast `M-SEARCH`): where the
//!   device's description is, then its `friendlyName`, maker and model;
//! - NetBIOS node status (RFC 1002, section 4.2.17): the computer's name.
//!
//! Everything here comes from other devices: it is reduced to a short
//! printable [`Label`] before it is kept, shown or given to an AI agent.

/// The ports the questions go to.
pub const MDNS_PORT: u16 = 5353;
pub const SSDP_PORT: u16 = 1900;
pub const NBNS_PORT: u16 = 137;

/// Longest label, in bytes.
pub const LABEL_MAX: usize = 40;

/// A short piece of text a device said about itself.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Label {
    b: [u8; LABEL_MAX],
    len: usize,
}

impl Label {
    pub const EMPTY: Label = Label { b: [0; LABEL_MAX], len: 0 };

    /// `text` without control and invisible characters, quotes and
    /// brackets (they delimit names in the network map), single-spaced.
    pub fn new(text: &str) -> Label {
        let mut l = Label::EMPTY;
        for c in text.chars() {
            l.push(c);
        }
        l.trimmed()
    }

    /// Without the space a dropped end can leave.
    fn trimmed(mut self) -> Label {
        while self.len > 0 && self.b[self.len - 1] == b' ' {
            self.len -= 1;
        }
        self
    }

    fn push(&mut self, c: char) {
        let hidden = matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff0}'..='\u{ffff}'
            | '\u{e0000}'..='\u{fffff}');
        let c = if c.is_control() || c.is_whitespace() { ' ' } else { c };
        if hidden || matches!(c, '\'' | '"' | '[' | ']' | '<' | '>' | '`') {
            return;
        }
        if c == ' ' && (self.len == 0 || self.b[self.len - 1] == b' ') {
            return;
        }
        if self.len + c.len_utf8() <= LABEL_MAX {
            self.len += c.encode_utf8(&mut self.b[self.len..]).len();
        }
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.len]).unwrap_or("")
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Bytes put one after the other; `None` once they do not fit.
struct Put<'a> {
    out: &'a mut [u8],
    len: usize,
}

impl Put<'_> {
    fn add(&mut self, b: &[u8]) -> Option<()> {
        self.out.get_mut(self.len..self.len + b.len())?.copy_from_slice(b);
        self.len += b.len();
        Some(())
    }

    fn decimal(&mut self, n: u8) -> Option<()> {
        let digits = [b'0' + n / 100, b'0' + n / 10 % 10, b'0' + n % 10];
        let from = if n >= 100 { 0 } else { usize::from(n < 10) + 1 };
        self.add(&digits[from..])
    }
}

const PTR: u16 = 12;

/// The mDNS question for the name of `ip`; its length in `out`.
pub fn mdns_query(id: u16, ip: u32, out: &mut [u8]) -> Option<usize> {
    let mut p = Put { out, len: 0 };
    p.add(&id.to_be_bytes())?;
    p.add(&[0, 0, 0, 1, 0, 0, 0, 0, 0, 0])?;
    for byte in ip.to_le_bytes() {
        let at = p.len;
        p.add(&[0])?;
        p.decimal(byte)?;
        p.out[at] = (p.len - at - 1) as u8;
    }
    p.add(b"\x07in-addr\x04arpa\0")?;
    p.add(&PTR.to_be_bytes())?;
    p.add(&[0, 1])?;
    Some(p.len)
}

fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

/// The end of the DNS name at `at`.
fn skip_name(b: &[u8], mut at: usize) -> Option<usize> {
    loop {
        match *b.get(at)? {
            0 => return Some(at + 1),
            n if n & 0xc0 == 0xc0 => return Some(at + 2),
            n if n & 0xc0 == 0 => at += 1 + n as usize,
            _ => return None,
        }
    }
}

/// The first label of the DNS name at `at`, following compression.
fn first_label(b: &[u8], mut at: usize) -> Option<&str> {
    for _ in 0..8 {
        let n = *b.get(at)?;
        if n & 0xc0 == 0xc0 {
            at = (be16(b, at)? & 0x3fff) as usize;
            continue;
        }
        if n == 0 || n > 63 {
            return None;
        }
        return core::str::from_utf8(b.get(at + 1..at + 1 + n as usize)?).ok();
    }
    None
}

/// The host name in the answer to [`mdns_query`] `id`, without `.local`.
pub fn mdns_name(id: u16, b: &[u8]) -> Option<Label> {
    // An answer without an error; the identifier may be 0 in mDNS.
    let got = be16(b, 0)?;
    let flags = be16(b, 2)?;
    if (got != id && got != 0) || flags & 0x8000 == 0 || flags & 0xf != 0 {
        return None;
    }
    let (questions, answers) = (be16(b, 4)?, be16(b, 6)?);
    let mut at = 12;
    for _ in 0..questions.min(4) {
        at = skip_name(b, at)? + 4;
    }
    for _ in 0..answers.min(16) {
        at = skip_name(b, at)?;
        let (kind, len) = (be16(b, at)?, be16(b, at + 8)? as usize);
        at += 10;
        if kind == PTR {
            let l = Label::new(first_label(b, at)?);
            return (!l.is_empty()).then_some(l);
        }
        at += len;
    }
    None
}

/// The NetBIOS node status question; its length in `out`.
pub fn netbios_query(id: u16, out: &mut [u8]) -> Option<usize> {
    let mut p = Put { out, len: 0 };
    p.add(&id.to_be_bytes())?;
    p.add(&[0, 0, 0, 1, 0, 0, 0, 0, 0, 0])?;
    // The name `*` and 15 zero bytes, each half byte written as a letter.
    p.add(b"\x20CK")?;
    p.add(&[b'A'; 30])?;
    p.add(&[0, 0, 0x21, 0, 1])?;
    Some(p.len)
}

/// The computer's name in the answer to [`netbios_query`] `id`.
pub fn netbios_name(id: u16, b: &[u8]) -> Option<Label> {
    if be16(b, 0)? != id || be16(b, 2)? & 0x8000 == 0 || be16(b, 6)? == 0 {
        return None;
    }
    let mut at = 12;
    for _ in 0..be16(b, 4)?.min(4) {
        at = skip_name(b, at)? + 4;
    }
    at = skip_name(b, at)?;
    if be16(b, at)? != 0x21 {
        return None;
    }
    at += 10;
    let count = *b.get(at)?;
    at += 1;
    for _ in 0..count {
        let e = b.get(at..at + 18)?;
        at += 18;
        // The workstation's own name (suffix 0), not a group's.
        if e[15] == 0 && e[16] & 0x80 == 0 {
            let l = Label::new(core::str::from_utf8(&e[..15]).ok()?);
            return (!l.is_empty()).then_some(l);
        }
    }
    None
}

/// The SSDP question to one device; its length in `out`.
pub fn ssdp_query(ip: u32, out: &mut [u8]) -> Option<usize> {
    let mut p = Put { out, len: 0 };
    p.add(b"M-SEARCH * HTTP/1.1\r\nHOST: ")?;
    for (i, byte) in ip.to_be_bytes().into_iter().enumerate() {
        if i > 0 {
            p.add(b".")?;
        }
        p.decimal(byte)?;
    }
    p.add(b":1900\r\nMAN: \"ssdp:discover\"\r\nST: upnp:rootdevice\r\n\r\n")?;
    Some(p.len)
}

/// Where a device's description is, from the answer to [`ssdp_query`]: the
/// port and the path. Only an address on `ip` itself is accepted, so a
/// device cannot send this computer elsewhere.
pub fn ssdp_location(ip: u32, b: &[u8]) -> Option<(u16, &str)> {
    let text = core::str::from_utf8(b).ok()?;
    let mut lines = text.lines();
    if !lines.next()?.starts_with("HTTP/1.1 200") {
        return None;
    }
    let url = lines.find_map(|l| {
        let (name, value) = l.split_once(':')?;
        name.trim().eq_ignore_ascii_case("location").then(|| value.trim())
    })?;
    let rest = url.get(..7).filter(|s| s.eq_ignore_ascii_case("http://")).map(|_| &url[7..])?;
    let slash = rest.find('/')?;
    let (host, path) = rest.split_at(slash);
    let (host, port) = match host.split_once(':') {
        Some((h, p)) => (h, p.parse().ok()?),
        None => (host, 80),
    };
    let mut octets = [0u8; 4];
    let mut parts = host.split('.');
    for o in &mut octets {
        *o = parts.next()?.parse().ok()?;
    }
    let ok = parts.next().is_none()
        && u32::from_be_bytes(octets) == ip
        && port != 0
        && path.len() <= 128
        && path.bytes().all(|c| c.is_ascii_graphic());
    ok.then_some((port, path))
}

/// The text of the first `<tag>` in a device description, with the
/// characters XML writes as entities put back.
pub fn description(xml: &str, tag: &str) -> Option<Label> {
    let mut rest = xml;
    let value = loop {
        let at = rest.find('<')?;
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix(tag)
            && let Some(value) = after.strip_prefix('>')
        {
            break &value[..value.find('<')?];
        }
    };
    let mut l = Label::EMPTY;
    let mut rest = value.trim();
    while let Some(c) = rest.chars().next() {
        let entity =
            [("&amp;", '&'), ("&apos;", '\u{2019}'), ("&quot;", ' '), ("&lt;", ' '), ("&gt;", ' ')]
                .into_iter()
                .find(|(e, _)| rest.starts_with(e));
        let (c, n) = entity.map_or((c, c.len_utf8()), |(e, c)| (c, e.len()));
        l.push(c);
        rest = &rest[n..];
    }
    let l = l.trimmed();
    (!l.is_empty()).then_some(l)
}

#[cfg(test)]
mod tests {
    use super::*;

    const IP: u32 = u32::from_be_bytes([192, 168, 1, 20]);

    #[test]
    fn mdns() {
        let mut q = [0u8; 64];
        let n = mdns_query(0x1234, IP, &mut q).unwrap();
        assert_eq!(&q[..12], b"\x12\x34\0\0\0\x01\0\0\0\0\0\0");
        assert_eq!(&q[12..n], b"\x0220\x011\x03168\x03192\x07in-addr\x04arpa\0\0\x0c\0\x01");
        assert_eq!(mdns_query(1, IP, &mut [0; 20]), None);

        // Question repeated, then PTR `Salotto TV.local` (name compressed).
        let mut a = [0u8; 128];
        a[..n].copy_from_slice(&q[..n]);
        a[2] = 0x84;
        a[7] = 1;
        let tail = b"\xc0\x0c\0\x0c\0\x01\0\0\0\x0a\0\x12\x0aSalotto TV\x05local\0";
        a[n..n + tail.len()].copy_from_slice(tail);
        let a = &a[..n + tail.len()];
        assert_eq!(mdns_name(0x1234, a).unwrap().as_str(), "Salotto TV");
        assert!(mdns_name(0x1235, a).is_none());
        // Cut or looping answers give nothing and do not hang.
        for k in 0..a.len() {
            let _ = mdns_name(0x1234, &a[..k]);
        }
        let mut lost = [0u8; 40];
        lost[..12].copy_from_slice(b"\0\0\x84\0\0\0\0\x01\0\0\0\0");
        lost[12..24].copy_from_slice(b"\xc0\x0c\0\x0c\0\x01\0\0\0\x0a\0\x02");
        lost[24..26].copy_from_slice(b"\xc0\x18");
        assert!(mdns_name(0, &lost).is_none());
    }

    #[test]
    fn netbios() {
        let mut q = [0u8; 64];
        let n = netbios_query(7, &mut q).unwrap();
        assert_eq!(n, 50);
        let mut a = [0u8; 256];
        a[..12].copy_from_slice(b"\0\x07\x84\0\0\0\0\x01\0\0\0\0");
        a[12..46].copy_from_slice(&q[12..46]);
        a[46..57].copy_from_slice(b"\0\x21\0\x01\0\0\0\0\0\x25\x02");
        a[57..75].copy_from_slice(b"WORKGROUP      \0\x84\0");
        a[75..93].copy_from_slice(b"NAS-CASA       \0\x04\0");
        assert_eq!(netbios_name(7, &a).unwrap().as_str(), "NAS-CASA");
        assert!(netbios_name(8, &a).is_none());
        for k in 0..93 {
            let _ = netbios_name(7, &a[..k]);
        }
    }

    #[test]
    fn ssdp() {
        let mut q = [0u8; 128];
        let n = ssdp_query(IP, &mut q).unwrap();
        assert!(q[..n].starts_with(b"M-SEARCH * HTTP/1.1\r\nHOST: 192.168.1.20:1900\r\n"));
        let yes = b"HTTP/1.1 200 OK\r\nST: upnp:rootdevice\r\nLocation: http://192.168.1.20:49152/d.xml\r\n\r\n";
        assert_eq!(ssdp_location(IP, yes), Some((49152, "/d.xml")));
        for no in [
            "http://192.168.1.21:80/d.xml",
            "http://example.com/d.xml",
            "https://192.168.1.20/d.xml",
            "http://192.168.1.20",
            "http://192.168.1.20:0/x",
            "http://192.168.1.20/a b",
        ] {
            let mut a = [0u8; 160];
            let mut p = Put { out: &mut a, len: 0 };
            for part in ["HTTP/1.1 200 OK\r\nLOCATION: ", no, "\r\n\r\n"] {
                p.add(part.as_bytes()).unwrap();
            }
            let n = p.len;
            assert_eq!(ssdp_location(IP, &a[..n]), None, "{no}");
        }
    }

    #[test]
    fn descriptions() {
        let xml = "<?xml version=\"1.0\"?><root><device><friendlyName>TV &amp; Radio\n &lt;b&gt;</friendlyName><manufacturer>Acme</manufacturer><modelName></modelName></device></root>";
        assert_eq!(description(xml, "friendlyName").unwrap().as_str(), "TV & Radio b");
        assert_eq!(description(xml, "manufacturer").unwrap().as_str(), "Acme");
        assert!(description(xml, "modelName").is_none());
        assert!(description(xml, "modelNumber").is_none());
        assert!(description("<friendlyName>cut", "friendlyName").is_none());
    }

    #[test]
    fn labels_are_tame() {
        assert_eq!(Label::new(" a\u{202e}b'c\"[d]\u{200b}\r\n e ").as_str(), "abcd e");
        assert_eq!(Label::new(&"è".repeat(30)).as_str().len(), 40);
    }
    extern crate std;
    use std::prelude::v1::*;
}
