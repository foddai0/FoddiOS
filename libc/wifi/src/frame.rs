//! 802.11 frames (IEEE 802.11-2020 chapter 9): the header, management
//! frame builders, and data frames to and from Ethernet frames.

use crate::{Buf, Mac, le16};

/// The largest management or data frame handled (one that is not an
/// aggregate).
pub const MAX_FRAME: usize = 2400;
pub type Frame = Buf<MAX_FRAME>;

/// Management header length: frame control, duration, three addresses,
/// sequence control.
pub const HEADER: usize = 24;

// Management subtypes.
pub const ASSOC_REQ: u8 = 0;
pub const ASSOC_RESP: u8 = 1;
pub const PROBE_REQ: u8 = 4;
pub const PROBE_RESP: u8 = 5;
pub const BEACON: u8 = 8;
pub const DISASSOC: u8 = 10;
pub const AUTH: u8 = 11;
pub const DEAUTH: u8 = 12;
pub const ACTION: u8 = 13;

const TYPE_MGMT: u8 = 0;
const TYPE_DATA: u8 = 2;

// Second byte of the frame control field.
const TO_DS: u8 = 0x01;
const FROM_DS: u8 = 0x02;
const MORE_FRAGMENTS: u8 = 0x04;
pub const PROTECTED: u8 = 0x40;
const ORDER: u8 = 0x80;

pub const ETHERTYPE_EAPOL: u16 = 0x888e;

/// The LLC/SNAP header of RFC 1042, before the EtherType.
const SNAP: [u8; 6] = [0xaa, 0xaa, 3, 0, 0, 0];
/// The bridge-tunnel form, for AppleTalk and IPX.
const SNAP_BRIDGE: [u8; 6] = [0xaa, 0xaa, 3, 0, 0, 0xf8];

fn mac(b: &[u8], at: usize) -> Mac {
    let mut m = [0; 6];
    m.copy_from_slice(&b[at..at + 6]);
    m
}

/// A management frame, taken apart.
#[derive(Clone, Copy)]
pub struct Mgmt<'a> {
    pub subtype: u8,
    /// The protected bit: the body is encrypted, or was until the card
    /// decrypted it.
    pub protected: bool,
    pub to: Mac,
    pub from: Mac,
    pub bssid: Mac,
    pub body: &'a [u8],
}

impl<'a> Mgmt<'a> {
    /// Reads a management frame; `None` for anything else, for fragments
    /// and for damaged ones.
    pub fn parse(f: &'a [u8]) -> Option<Mgmt<'a>> {
        if f.len() < HEADER || f[0] & 3 != 0 || f[0] >> 2 & 3 != TYPE_MGMT {
            return None;
        }
        if f[1] & MORE_FRAGMENTS != 0 || f[22] & 0xf != 0 {
            return None;
        }
        // The order bit announces an HT control field.
        let start = if f[1] & ORDER != 0 { HEADER + 4 } else { HEADER };
        Some(Mgmt {
            subtype: f[0] >> 4,
            protected: f[1] & PROTECTED != 0,
            to: mac(f, 4),
            from: mac(f, 10),
            bssid: mac(f, 16),
            body: f.get(start..)?,
        })
    }
}

/// Starts a management frame. The card fills in the sequence number.
pub fn mgmt(subtype: u8, to: &Mac, from: &Mac, bssid: &Mac) -> Frame {
    let mut f = Frame::new();
    f.put(&[subtype << 4 | TYPE_MGMT << 2, 0, 0, 0]);
    f.put(to);
    f.put(from);
    f.put(bssid);
    f.put(&[0, 0]);
    f
}

/// An authentication frame: algorithm (0 open, 3 SAE), step, status and
/// what follows.
pub fn auth(to: &Mac, from: &Mac, bssid: &Mac, head: [u16; 3], body: &[u8]) -> Frame {
    let mut f = mgmt(AUTH, to, from, bssid);
    for v in head {
        f.put(&v.to_le_bytes());
    }
    f.put(body);
    f
}

/// A deauthentication or disassociation frame.
pub fn goodbye(subtype: u8, to: &Mac, from: &Mac, bssid: &Mac, reason: u16) -> Frame {
    let mut f = mgmt(subtype, to, from, bssid);
    f.put(&reason.to_le_bytes());
    f
}

/// Puts an Ethernet frame into an 802.11 data frame from a station to its
/// access point (`to_ap`) or the other way round. With `qos`, the frame
/// has a QoS control field (best effort). `None` when the frame is too
/// short or too long.
pub fn from_ethernet(ether: &[u8], bssid: &Mac, to_ap: bool, qos: bool) -> Option<Frame> {
    if ether.len() < 14 {
        return None;
    }
    let (dst, src) = (mac(ether, 0), mac(ether, 6));
    let mut f = Frame::new();
    let kind = TYPE_DATA << 2 | if qos { 0x80 } else { 0 };
    f.put(&[kind, if to_ap { TO_DS } else { FROM_DS }, 0, 0]);
    if to_ap {
        f.put(bssid);
        f.put(&src);
        f.put(&dst);
    } else {
        f.put(&dst);
        f.put(bssid);
        f.put(&src);
    }
    f.put(&[0, 0]);
    if qos {
        f.put(&[0, 0]);
    }
    let ethertype = u16::from_be_bytes([ether[12], ether[13]]);
    if ethertype >= 0x600 {
        f.put(if matches!(ethertype, 0x80f3 | 0x8137) { &SNAP_BRIDGE } else { &SNAP });
        f.put(&ether[12..]);
    } else {
        // An 802.3 length: the LLC header is already in the frame.
        f.put(&ether[14..]);
    }
    (!f.full()).then_some(f)
}

/// A data frame, taken apart.
#[derive(Clone, Copy)]
pub struct Data<'a> {
    pub to: Mac,
    pub from: Mac,
    pub bssid: Mac,
    /// The sending radio (the access point, for frames we receive).
    pub transmitter: Mac,
    pub protected: bool,
    /// The body is an A-MSDU: several frames, each with a small header.
    pub aggregate: bool,
    /// Length of the 802.11 header.
    pub header: usize,
    pub body: &'a [u8],
}

impl<'a> Data<'a> {
    /// Reads a data frame that travels to or from an access point.
    /// `None` for anything else, for frames without data, and for
    /// fragments (FoddiOS never asks for them, and mixing them up has
    /// been used in attacks).
    pub fn parse(f: &'a [u8]) -> Option<Data<'a>> {
        if f.len() < HEADER || f[0] & 3 != 0 || f[0] >> 2 & 3 != TYPE_DATA {
            return None;
        }
        // Subtype bit 2: no data.
        if f[0] & 0x40 != 0 || f[1] & MORE_FRAGMENTS != 0 || f[22] & 0xf != 0 {
            return None;
        }
        let qos = f[0] & 0x80 != 0;
        let mut header = HEADER;
        let mut aggregate = false;
        if qos {
            aggregate = le16(f, header)? & 0x80 != 0;
            header += 2;
            if f[1] & ORDER != 0 {
                header += 4;
            }
        }
        let (a1, a2, a3) = (mac(f, 4), mac(f, 10), mac(f, 16));
        let (to, from, bssid) = match f[1] & (TO_DS | FROM_DS) {
            TO_DS => (a3, a2, a1),
            FROM_DS => (a1, a3, a2),
            _ => return None,
        };
        Some(Data {
            to,
            from,
            bssid,
            transmitter: a2,
            protected: f[1] & PROTECTED != 0,
            aggregate,
            header,
            body: f.get(header..)?,
        })
    }

    /// Gives every Ethernet frame inside (one, or those of an A-MSDU) to
    /// `each`. The body must be decrypted already.
    pub fn ethernet(&self, each: &mut dyn FnMut(&[u8])) {
        if !self.aggregate {
            if let Some(f) = to_ethernet(&self.to, &self.from, self.body) {
                each(&f);
            }
            return;
        }
        let mut rest = self.body;
        // The aggregate bit is not protected by the encryption: a normal
        // frame made to look like an aggregate starts with the LLC header
        // where an address belongs (CVE-2020-24588). Drop it whole.
        if rest.starts_with(&SNAP) {
            return;
        }
        while rest.len() >= 14 {
            let len = u16::from_be_bytes([rest[12], rest[13]]) as usize;
            let Some(body) = rest.get(14..14 + len) else { return };
            if let Some(f) = to_ethernet(&mac(rest, 0), &mac(rest, 6), body) {
                each(&f);
            }
            // Each but the last is padded to four bytes.
            let next = (14 + len).next_multiple_of(4);
            rest = rest.get(next..).unwrap_or(&[]);
        }
    }
}

/// An Ethernet frame from an LLC body.
fn to_ethernet(to: &Mac, from: &Mac, body: &[u8]) -> Option<Frame> {
    let mut f = Frame::new();
    f.put(to);
    f.put(from);
    if body.len() >= 8 && (body.starts_with(&SNAP) || body.starts_with(&SNAP_BRIDGE)) {
        f.put(&body[6..]);
    } else {
        f.put(&(u16::try_from(body.len()).ok()?).to_be_bytes());
        f.put(body);
    }
    (!f.full()).then_some(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AP: Mac = [2, 0, 0, 0, 0, 1];
    const STA: Mac = [2, 0, 0, 0, 0, 2];
    const PEER: Mac = [2, 0, 0, 0, 0, 3];

    fn ether(to: &Mac, from: &Mac, payload: &[u8]) -> Frame {
        let mut e = Frame::from(to);
        e.put(from);
        e.put(&[0x08, 0x00]);
        e.put(payload);
        e
    }

    #[test]
    fn ethernet_round_trip() {
        for (to_ap, qos) in [(true, false), (true, true), (false, false), (false, true)] {
            let e = ether(&PEER, &STA, b"ciao");
            let f = from_ethernet(&e, &AP, to_ap, qos).unwrap();
            let d = Data::parse(&f).unwrap();
            assert_eq!((d.to, d.from, d.bssid), (PEER, STA, AP));
            assert!(!d.protected && !d.aggregate);
            let mut n = 0;
            d.ethernet(&mut |out| {
                assert_eq!(out, &e[..]);
                n += 1;
            });
            assert_eq!(n, 1);
        }
        assert!(from_ethernet(&[0; 13], &AP, true, true).is_none());
        assert!(from_ethernet(&[0; MAX_FRAME], &AP, true, true).is_none());
    }

    #[test]
    fn aggregates() {
        let mut f = Frame::new();
        f.put(&[0x88, FROM_DS, 0, 0]);
        f.put(&STA);
        f.put(&AP);
        f.put(&AP);
        f.put(&[0, 0, 0x80, 0]);
        for (i, text) in [&b"one"[..], b"second"].iter().enumerate() {
            f.put(&STA);
            f.put(&PEER);
            f.put(&((8 + text.len()) as u16).to_be_bytes());
            f.put(&SNAP);
            f.put(&[0x08, 0x00]);
            f.put(text);
            if i == 0 {
                while !(f.len() - 26).is_multiple_of(4) {
                    f.put(&[0]);
                }
            }
        }
        let d = Data::parse(&f).unwrap();
        assert!(d.aggregate);
        let mut got = [Frame::new(), Frame::new()];
        let mut n = 0;
        d.ethernet(&mut |e| {
            got[n] = Frame::from(e);
            n += 1;
        });
        assert_eq!(n, 2);
        assert_eq!(&got[0][..], &ether(&STA, &PEER, b"one")[..]);
        assert_eq!(&got[1][..], &ether(&STA, &PEER, b"second")[..]);
        // A normal frame with the bit turned on is dropped.
        let mut f = from_ethernet(&ether(&STA, &PEER, &[0; 60]), &AP, false, true).unwrap();
        f[24] |= 0x80;
        Data::parse(&f).unwrap().ethernet(&mut |_| panic!("accepted"));
        // A length past the end stops the walk.
        let cut = &f[..40];
        Data::parse(cut).unwrap().ethernet(&mut |_| panic!("accepted"));
    }

    #[test]
    fn refuses_what_it_should() {
        let mut f = auth(&AP, &STA, &AP, [0, 1, 0], &[]);
        let m = Mgmt::parse(&f).unwrap();
        assert_eq!((m.subtype, m.to, m.from, m.bssid), (AUTH, AP, STA, AP));
        assert_eq!(m.body, [0, 0, 1, 0, 0, 0]);
        assert!(Data::parse(&f).is_none());
        f[1] |= MORE_FRAGMENTS;
        assert!(Mgmt::parse(&f).is_none());
        let mut d = from_ethernet(&ether(&STA, &PEER, b"x"), &AP, false, false).unwrap();
        d[22] = 1;
        assert!(Data::parse(&d).is_none());
        assert!(Mgmt::parse(&[0; 10]).is_none());
    }
}
