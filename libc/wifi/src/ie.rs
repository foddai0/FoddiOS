//! Information elements (IEEE 802.11-2020 section 9.4.2): walking them,
//! the RSN element that says how a network is protected, and the summary
//! of a network that a beacon or probe response gives.

use crate::frame::{BEACON, Mgmt, PROBE_RESP};
use crate::{Buf, Mac, le16};

pub const SSID: u8 = 0;
pub const RATES: u8 = 1;
pub const DS_CHANNEL: u8 = 3;
pub const EXT_RATES: u8 = 50;
pub const RSN: u8 = 48;
pub const HT_OPERATION: u8 = 61;
pub const VENDOR: u8 = 221;
/// RSN extension: bit 5 says that hash-to-element works.
pub const RSNX: u8 = 244;
pub const EXTENSION: u8 = 255;

/// Walks the elements of `b`: (id, body). Stops at a damaged one.
pub fn elements(b: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut rest = b;
    core::iter::from_fn(move || {
        let (id, len) = (*rest.first()?, *rest.get(1)? as usize);
        let body = rest.get(2..2 + len)?;
        rest = &rest[2 + len..];
        Some((id, body))
    })
}

/// The body of the first element with this id.
pub fn find(b: &[u8], id: u8) -> Option<&[u8]> {
    elements(b).find(|e| e.0 == id).map(|e| e.1)
}

const OUI: [u8; 3] = [0x00, 0x0f, 0xac];

/// Cipher suites (table 9-149), the last byte after 00-0F-AC.
pub const CIPHER_TKIP: u8 = 2;
pub const CIPHER_CCMP: u8 = 4;
pub const CIPHER_BIP: u8 = 6;

/// Sign-in suites (table 9-151).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Akm {
    /// WPA2 personal.
    Psk = 2,
    /// WPA2 personal with SHA-256.
    PskSha256 = 6,
    /// WPA3 personal.
    Sae = 8,
}

/// RSN capability bits.
const MFP_REQUIRED: u16 = 1 << 6;
const MFP_CAPABLE: u16 = 1 << 7;

/// What an RSN element says. Suites are bit sets: bit n is suite
/// 00-0F-AC:n.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rsn {
    pub group: u8,
    pub pairwise: u32,
    pub akms: u32,
    /// Protected management frames: possible, and required.
    pub mfp_capable: bool,
    pub mfp_required: bool,
    /// The cipher of group management frames (BIP by default).
    pub group_mgmt: u8,
}

fn suite(b: &[u8]) -> u8 {
    if b[..3] == OUI && b[3] < 32 { b[3] } else { 0 }
}

impl Rsn {
    /// Reads the body of an RSN element. Fields after the group cipher may
    /// be missing; the standard then gives defaults.
    pub fn parse(b: &[u8]) -> Option<Rsn> {
        if le16(b, 0)? != 1 {
            return None;
        }
        // The defaults: CCMP, and 802.1X as the sign-in.
        let mut r = Rsn {
            group: CIPHER_CCMP,
            pairwise: 1 << CIPHER_CCMP,
            akms: 1 << 1,
            mfp_capable: false,
            mfp_required: false,
            group_mgmt: CIPHER_BIP,
        };
        let mut at = 2;
        if b.len() == at {
            return Some(r);
        }
        r.group = suite(b.get(at..at + 4)?);
        at += 4;
        for pairwise in [true, false] {
            if b.len() == at {
                return Some(r);
            }
            let n = le16(b, at)? as usize;
            at += 2;
            let suites = b.get(at..at + 4 * n)?;
            at += 4 * n;
            let set = suites.chunks_exact(4).fold(0, |set, s| set | 1 << suite(s)) & !1;
            *if pairwise { &mut r.pairwise } else { &mut r.akms } = set;
        }
        if b.len() == at {
            return Some(r);
        }
        let caps = le16(b, at)?;
        at += 2;
        r.mfp_capable = caps & MFP_CAPABLE != 0;
        r.mfp_required = caps & MFP_REQUIRED != 0;
        // PMKID list, then the group management cipher.
        if b.len() > at {
            at += 2 + 16 * le16(b, at)? as usize;
            if b.len() > at {
                r.group_mgmt = suite(b.get(at..at + 4)?);
            }
        }
        Some(r)
    }

    pub fn has(&self, akm: Akm) -> bool {
        self.akms & 1 << akm as u32 != 0
    }

    /// The whole element (id and length included) with which a station
    /// asks for one sign-in suite, CCMP, and protected management frames
    /// when `mfp`. An access point announces itself the same way
    /// (`required`: it insists on the protection).
    pub fn element(akms: &[Akm], mfp: bool, required: bool) -> Buf<48> {
        let mut e = Buf::new();
        e.put(&[RSN, 0, 1, 0]);
        let put_suite = |e: &mut Buf<48>, s: u8| {
            e.put(&OUI);
            e.put(&[s]);
        };
        put_suite(&mut e, CIPHER_CCMP);
        e.put(&[1, 0]);
        put_suite(&mut e, CIPHER_CCMP);
        e.put(&[akms.len() as u8, 0]);
        for a in akms {
            put_suite(&mut e, *a as u8);
        }
        let caps = if mfp { MFP_CAPABLE } else { 0 } | if required { MFP_REQUIRED } else { 0 };
        e.put(&caps.to_le_bytes());
        if mfp {
            // No PMKIDs, then the group management cipher.
            e.put(&[0, 0]);
            put_suite(&mut e, CIPHER_BIP);
        }
        let len = (e.len() - 2) as u8;
        e[1] = len;
        e
    }
}

/// How a network is protected, as the user sees it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Security {
    /// No password, no encryption.
    Open = 0,
    /// WEP, WPA with TKIP: broken, FoddiOS does not join these.
    Outdated = 1,
    Wpa2 = 2,
    /// WPA2 and WPA3 side by side.
    Wpa2Wpa3 = 3,
    Wpa3 = 4,
    /// Sign-in with a company or school account (802.1X): not supported.
    Enterprise = 5,
    /// Another protection FoddiOS does not know (enhanced open, for one).
    Unsupported = 6,
}

impl Security {
    pub fn from_u8(v: u8) -> Security {
        match v {
            0 => Security::Open,
            1 => Security::Outdated,
            2 => Security::Wpa2,
            3 => Security::Wpa2Wpa3,
            4 => Security::Wpa3,
            5 => Security::Enterprise,
            _ => Security::Unsupported,
        }
    }

    /// Whether FoddiOS can join such a network.
    pub fn supported(self) -> bool {
        matches!(self, Security::Open | Security::Wpa2 | Security::Wpa2Wpa3 | Security::Wpa3)
    }

    pub fn needs_password(self) -> bool {
        self.supported() && self != Security::Open
    }
}

/// A network as one access point announces it.
#[derive(Clone)]
pub struct Bss {
    pub bssid: Mac,
    pub ssid: Buf<32>,
    pub channel: u8,
    /// Signal strength in dBm.
    pub signal: i8,
    pub beacon_interval: u16,
    pub capabilities: u16,
    /// Basic and supported rates, in units of 500 kb/s (bit 7: basic).
    pub rates: Buf<24>,
    pub security: Security,
    pub rsn: Option<Rsn>,
    /// The RSN and RSN extension elements exactly as announced (with id
    /// and length): the four-way handshake repeats them, protected, and
    /// they must be the same.
    pub rsn_element: Buf<257>,
    pub rsnx_element: Buf<18>,
}

/// Capability bit 4: the network is encrypted.
const PRIVACY: u16 = 1 << 4;

impl Bss {
    /// Reads a beacon or a probe response. `channel` is the one the card
    /// was tuned to: the frame's own statement wins, because a frame can
    /// be heard on a neighbouring channel. `None` for other frames and for
    /// hidden networks (an empty or zeroed name).
    pub fn parse(frame: &[u8], channel: u8, signal: i8) -> Option<Bss> {
        let m = Mgmt::parse(frame)?;
        if m.subtype != BEACON && m.subtype != PROBE_RESP {
            return None;
        }
        // Timestamp (8), beacon interval (2), capabilities (2).
        let ies = m.body.get(12..)?;
        let ssid = find(ies, SSID)?;
        if ssid.len() > 32 || ssid.iter().all(|b| *b == 0) {
            return None;
        }
        let mut b = Bss {
            bssid: m.bssid,
            ssid: Buf::from(ssid),
            channel,
            signal,
            beacon_interval: le16(m.body, 8)?,
            capabilities: le16(m.body, 10)?,
            rates: Buf::new(),
            security: Security::Open,
            rsn: None,
            rsn_element: Buf::new(),
            rsnx_element: Buf::new(),
        };
        let mut wpa1 = false;
        let mut damaged = false;
        for (id, body) in elements(ies) {
            match id {
                RATES | EXT_RATES => b.rates.put(body),
                DS_CHANNEL if body.len() == 1 => b.channel = body[0],
                HT_OPERATION if !body.is_empty() => b.channel = body[0],
                RSN if b.rsn_element.is_empty() => {
                    b.rsn_element.put(&[id, body.len() as u8]);
                    b.rsn_element.put(body);
                    b.rsn = Rsn::parse(body);
                    damaged = b.rsn.is_none();
                }
                RSNX if b.rsnx_element.is_empty() && body.len() <= 16 => {
                    b.rsnx_element.put(&[id, body.len() as u8]);
                    b.rsnx_element.put(body);
                }
                VENDOR if body.starts_with(&[0x00, 0x50, 0xf2, 1]) => wpa1 = true,
                _ => {}
            }
        }
        b.security = match b.rsn {
            Some(r) => classify(&r),
            None if damaged => Security::Unsupported,
            None if wpa1 || b.capabilities & PRIVACY != 0 => Security::Outdated,
            None => Security::Open,
        };
        Some(b)
    }

    /// Whether the access point takes hash-to-element.
    pub fn h2e(&self) -> bool {
        self.rsnx_element.get(2).is_some_and(|b| b & 1 << 5 != 0)
    }
}

fn classify(r: &Rsn) -> Security {
    if r.pairwise & 1 << CIPHER_CCMP == 0 || r.group != CIPHER_CCMP {
        let old = r.pairwise & 1 << CIPHER_TKIP != 0 || r.group == CIPHER_TKIP;
        return if old { Security::Outdated } else { Security::Unsupported };
    }
    // SAE needs protected management frames, with the BIP we know.
    let bip = r.mfp_capable && r.group_mgmt == CIPHER_BIP;
    let sae = r.has(Akm::Sae) && bip;
    let psk = r.has(Akm::Psk) && !r.mfp_required
        || r.has(Akm::PskSha256) && bip
        || r.has(Akm::Psk) && bip;
    match (psk, sae) {
        (true, true) => Security::Wpa2Wpa3,
        (true, false) => Security::Wpa2,
        (false, true) => Security::Wpa3,
        // 802.1X in its forms: 1, 3, 5, 11, 12, 13.
        _ if r.akms & 0b0011_1000_0010_1010 != 0 => Security::Enterprise,
        _ => Security::Unsupported,
    }
}

/// The sign-in to use with a network: the strongest both sides have, and
/// whether management frames are protected. `sae_only` refuses anything
/// but WPA3 (a network already joined with it must not fall back).
pub fn choose(r: &Rsn, sae_only: bool) -> Option<(Akm, bool)> {
    let mfp = r.mfp_capable && r.group_mgmt == CIPHER_BIP;
    if r.pairwise & 1 << CIPHER_CCMP == 0 || r.group != CIPHER_CCMP {
        return None;
    }
    if r.has(Akm::Sae) && mfp {
        return Some((Akm::Sae, true));
    }
    if sae_only || r.mfp_required && !mfp {
        return None;
    }
    if r.has(Akm::PskSha256) && mfp {
        return Some((Akm::PskSha256, true));
    }
    r.has(Akm::Psk).then_some((Akm::Psk, mfp))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::mgmt;
    use crate::testutil::hex;

    const AP: Mac = [2, 0, 0, 0, 0, 1];

    fn beacon(privacy: bool, ies: &[u8]) -> crate::frame::Frame {
        let mut f = mgmt(BEACON, &crate::BROADCAST, &AP, &AP);
        f.put(&[0; 8]);
        f.put(&100u16.to_le_bytes());
        f.put(&[if privacy { 0x11 } else { 1 }, 0]);
        f.put(&[SSID, 4]);
        f.put(b"casa");
        f.put(&[RATES, 2, 0x82, 0x84, DS_CHANNEL, 1, 6]);
        f.put(ies);
        f
    }

    fn security(privacy: bool, ies: &[u8]) -> Security {
        Bss::parse(&beacon(privacy, ies), 1, -40).unwrap().security
    }

    #[test]
    fn networks() {
        let b = Bss::parse(&beacon(false, &[]), 1, -40).unwrap();
        assert_eq!((&b.ssid[..], b.channel, b.signal, b.bssid), (&b"casa"[..], 6, -40, AP));
        assert_eq!((b.security, b.beacon_interval), (Security::Open, 100));
        assert_eq!(b.rates[..], [0x82, 0x84]);
        // WEP: encrypted, no element. WPA: a vendor element.
        assert_eq!(security(true, &[]), Security::Outdated);
        assert_eq!(security(true, &hex("dd060050f2010100")), Security::Outdated);
        // WPA2 with CCMP, as most routers announce it.
        assert_eq!(
            security(true, &hex("30140100000fac040100000fac040100000fac020000")),
            Security::Wpa2
        );
        // Mixed WPA/WPA2: the group cipher is TKIP.
        assert_eq!(
            security(true, &hex("30180100000fac020200000fac02000fac040100000fac020000")),
            Security::Outdated
        );
        // 802.1X.
        assert_eq!(
            security(true, &hex("30140100000fac040100000fac040100000fac010000")),
            Security::Enterprise
        );
        // Cut short in the middle of a list.
        assert_eq!(security(true, &hex("30080100000fac040200")), Security::Unsupported);
        let e = Rsn::element(&[Akm::Sae], true, true);
        assert_eq!(security(true, &e), Security::Wpa3);
        let e = Rsn::element(&[Akm::Psk, Akm::Sae], true, false);
        assert_eq!(security(true, &e), Security::Wpa2Wpa3);
        // SAE without protected management frames is not allowed.
        let e = Rsn::element(&[Akm::Sae], false, false);
        assert_eq!(security(true, &e), Security::Unsupported);
        // A hidden network.
        let mut f = mgmt(BEACON, &crate::BROADCAST, &AP, &AP);
        f.put(&[0; 12]);
        f.put(&[SSID, 0]);
        assert!(Bss::parse(&f, 1, 0).is_none());
    }

    #[test]
    fn strongest_sign_in() {
        let rsn = |akms: &[Akm], mfp, req| Rsn::parse(&Rsn::element(akms, mfp, req)[2..]).unwrap();
        use Akm::*;
        assert_eq!(choose(&rsn(&[Psk], false, false), false), Some((Psk, false)));
        assert_eq!(choose(&rsn(&[Psk], true, false), false), Some((Psk, true)));
        assert_eq!(choose(&rsn(&[Psk, PskSha256], true, false), false), Some((PskSha256, true)));
        assert_eq!(choose(&rsn(&[Psk, Sae], true, false), false), Some((Sae, true)));
        assert_eq!(choose(&rsn(&[Psk], true, false), true), None);
        assert_eq!(choose(&rsn(&[Sae], false, false), false), None);
    }

    #[test]
    fn damaged_elements_do_not_panic() {
        let whole = Rsn::element(&[Akm::Psk, Akm::Sae], true, true);
        for n in 0..whole.len() - 2 {
            let _ = Rsn::parse(&whole[2..2 + n]);
        }
        let f = beacon(true, &whole);
        for n in 0..f.len() {
            let _ = Bss::parse(&f[..n], 1, 0);
        }
        assert_eq!(elements(&[1, 5, 0]).count(), 0);
    }
}
