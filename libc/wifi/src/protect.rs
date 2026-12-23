//! Protection of frames in software (IEEE 802.11-2020 sections 12.5.3
//! and 12.5.4): CCMP for frames to one station and for group data, BIP
//! for group management frames. Cards usually do this themselves; the
//! stand-in access point and the checks of group goodbyes use it.

use crate::Mac;
use crate::eapol::GroupKey;
use crate::frame::{Frame, HEADER, PROTECTED};
use foddi_crypto::aes::{Aes, Cmac, ccm_open, ccm_seal};
use foddi_crypto::ct_eq;

/// CCMP header and tag lengths.
pub const CCMP_HEADER: usize = 8;
pub const CCMP_TAG: usize = 8;

/// The header length of a frame, its associated data and nonce.
fn ccmp_context(frame: &[u8], pn: u64) -> Option<(usize, [u8; 30], usize, [u8; 13])> {
    if frame.len() < HEADER {
        return None;
    }
    let mgmt = frame[0] >> 2 & 3 == 0;
    let qos = !mgmt && frame[0] & 0x80 != 0;
    let four = frame[1] & 3 == 3;
    if four {
        return None;
    }
    let header = HEADER + if qos { 2 } else { 0 };
    let mut aad = [0u8; 30];
    // Subtype bits of data frames, retry, power and more data masked; the
    // order bit too in QoS frames.
    aad[0] = if mgmt { frame[0] } else { frame[0] & 0x8f };
    aad[1] = (frame[1] & 0xc7 | PROTECTED) & if qos { 0x7f } else { 0xff };
    aad[2..20].copy_from_slice(&frame[4..22]);
    aad[20] = frame[22] & 0xf;
    let mut len = 22;
    let mut tid = 0;
    if qos {
        tid = *frame.get(24)? & 0xf;
        aad[22] = tid;
        len = 24;
    }
    let mut nonce = [0u8; 13];
    nonce[0] = tid | if mgmt { 0x10 } else { 0 };
    nonce[1..7].copy_from_slice(&frame[10..16]);
    nonce[7..].copy_from_slice(&pn.to_be_bytes()[2..]);
    Some((header, aad, len, nonce))
}

/// Encrypts a frame with CCMP under packet number `pn` and key id
/// `key_id`. `None` when it does not fit.
pub fn ccmp_seal(key: &[u8; 16], frame: &[u8], pn: u64, key_id: u8) -> Option<Frame> {
    let (header, aad, aad_len, nonce) = ccmp_context(frame, pn)?;
    let p = pn.to_le_bytes();
    let mut out = Frame::from(frame.get(..header)?);
    out[1] |= PROTECTED;
    out.put(&[p[0], p[1], 0, 0x20 | key_id << 6, p[2], p[3], p[4], p[5]]);
    out.put(&frame[header..]);
    out.put(&[0; CCMP_TAG]);
    if out.full() {
        return None;
    }
    let end = out.len() - CCMP_TAG;
    let (data, tag) = out[header + CCMP_HEADER..].split_at_mut(end - header - CCMP_HEADER);
    ccm_seal(&Aes::new(key), &nonce, &aad[..aad_len], data, tag);
    Some(out)
}

/// The packet number and key id of a CCMP frame.
pub fn ccmp_number(frame: &[u8]) -> Option<(u64, u8)> {
    let (header, ..) = ccmp_context(frame, 0)?;
    let h = frame.get(header..header + CCMP_HEADER)?;
    let pn = u64::from_le_bytes([h[0], h[1], h[4], h[5], h[6], h[7], 0, 0]);
    Some((pn, h[3] >> 6))
}

/// Decrypts a CCMP frame: the result has no CCMP header or tag, but keeps
/// the protected bit. The caller checks that packet numbers only grow.
pub fn ccmp_open(key: &[u8; 16], frame: &[u8]) -> Option<Frame> {
    let (pn, _) = ccmp_number(frame)?;
    let (header, aad, aad_len, nonce) = ccmp_context(frame, pn)?;
    let body = frame.get(header + CCMP_HEADER..)?;
    let (data, tag) = body.split_at(body.len().checked_sub(CCMP_TAG)?);
    let mut out = Frame::from(&frame[..header]);
    out.put(data);
    if out.full() || !ccm_open(&Aes::new(key), &nonce, &aad[..aad_len], &mut out[header..], tag) {
        return None;
    }
    Some(out)
}

/// The keys of one connection in software: what a card does by itself
/// after its keys are installed. Packet numbers only grow, in both
/// directions; a frame that repeats one is dropped.
#[derive(Default)]
pub struct Session {
    pairwise: Option<Pairwise>,
    group: [Option<GroupKey>; 4],
}

struct Pairwise {
    key: [u8; 16],
    sent: u64,
    /// The last number received, for data and for management frames.
    received: [u64; 2],
}

impl Drop for Pairwise {
    fn drop(&mut self) {
        foddi_crypto::wipe(&mut self.key);
    }
}

impl Session {
    pub fn set_pairwise(&mut self, key: &[u8; 16]) {
        self.pairwise = Some(Pairwise { key: *key, sent: 0, received: [0; 2] });
    }

    pub fn set_group(&mut self, key: &GroupKey) {
        self.group[key.id as usize & 3] = Some(key.clone());
    }

    pub fn has_pairwise(&self) -> bool {
        self.pairwise.is_some()
    }

    pub fn clear(&mut self) {
        *self = Session::default();
    }

    /// Encrypts a frame to one station with the pairwise key.
    pub fn seal(&mut self, frame: &[u8]) -> Option<Frame> {
        let p = self.pairwise.as_mut()?;
        p.sent += 1;
        ccmp_seal(&p.key, frame, p.sent, 0)
    }

    /// Decrypts a frame, with the pairwise key when it is addressed to one
    /// station and with a group key otherwise.
    pub fn open(&mut self, frame: &[u8]) -> Option<Frame> {
        let (pn, id) = ccmp_number(frame)?;
        if frame[4] & 1 != 0 {
            let g = self.group[id as usize].as_mut()?;
            let f = ccmp_open(&g.key, frame)?;
            if pn <= g.pn {
                return None;
            }
            g.pn = pn;
            return Some(f);
        }
        let p = self.pairwise.as_mut()?;
        let f = ccmp_open(&p.key, frame)?;
        let last = &mut p.received[usize::from(frame[0] >> 2 & 3 == 0)];
        if pn <= *last {
            return None;
        }
        *last = pn;
        Some(f)
    }
}

/// The management MIC element: id 76, 16 bytes (key id, packet number,
/// MIC).
const MMIE: usize = 18;

fn bip_mac(key: &[u8; 16], frame: &[u8]) -> [u8; 16] {
    let mut c = Cmac::new(key);
    c.update(&[frame[0], frame[1] & 0xc7]);
    c.update(&frame[4..22]);
    c.update(&frame[HEADER..frame.len() - 8]);
    c.update(&[0; 8]);
    c.finish()
}

/// Adds the MIC element to a group management frame.
pub fn bip_seal(key: &[u8; 16], key_id: u16, pn: u64, frame: &mut Frame) {
    frame.put(&[76, 16]);
    frame.put(&key_id.to_le_bytes());
    frame.put(&pn.to_le_bytes()[..6]);
    frame.put(&[0; 8]);
    if frame.full() {
        return;
    }
    let mac = bip_mac(key, frame);
    let at = frame.len() - 8;
    frame[at..].copy_from_slice(&mac[..8]);
}

/// Checks the MIC element of a group management frame: its packet number
/// when the MIC and the key id are right.
pub fn bip_check(key: &[u8; 16], key_id: u16, frame: &[u8]) -> Option<u64> {
    let at = frame.len().checked_sub(MMIE)?;
    if at < HEADER || frame[at..at + 2] != [76, 16] {
        return None;
    }
    let e = &frame[at + 2..];
    if u16::from_le_bytes([e[0], e[1]]) != key_id {
        return None;
    }
    let pn = u64::from_le_bytes([e[2], e[3], e[4], e[5], e[6], e[7], 0, 0]);
    ct_eq(&bip_mac(key, frame)[..8], &e[8..]).then_some(pn)
}

/// Whether an address is a group one (broadcast or multicast).
pub fn is_group(m: &Mac) -> bool {
    m[0] & 1 != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{DEAUTH, Mgmt, goodbye};
    use crate::testutil::hex;

    /// IEEE 802.11-2020 annex J.6.4 (the CCMP test vector).
    #[test]
    fn ccmp_vector() {
        let key: [u8; 16] = hex("c97c1f67ce371185514a8a19f2bdd52f").try_into().unwrap();
        let plain = hex("0848c32c0fd2e128a57c5030f1844408abaea5b8fcba8033\
             f8ba1a55d02f85ae967bb62fb6cda8eb7e78a050");
        let sealed = ccmp_seal(&key, &plain, 0xb5039776e70c, 0).unwrap();
        assert_eq!(
            sealed.to_vec(),
            hex("0848c32c0fd2e128a57c5030f1844408abaea5b8fcba8033\
                 0ce70020769703b5f3d0a2fe9a3dbf2342a643e43246e80c3c04d0197845ce0b16f97623")
        );
        assert_eq!(ccmp_number(&sealed), Some((0xb5039776e70c, 0)));
        let open = ccmp_open(&key, &sealed).unwrap();
        assert_eq!(open[24..], plain[24..]);
        for i in [0, 5, 24, 40, sealed.len() - 1] {
            let mut bad = sealed.clone();
            bad[i] ^= 0x80;
            assert!(ccmp_open(&key, &bad).is_none(), "byte {i}");
        }
        assert!(ccmp_open(&key, &sealed[..30]).is_none());
    }

    #[test]
    fn group_goodbye() {
        let ap = [2, 0, 0, 0, 0, 1];
        let mut f = goodbye(DEAUTH, &crate::BROADCAST, &ap, &ap, 3);
        assert_eq!(bip_check(&[1; 16], 4, &f), None);
        bip_seal(&[1; 16], 4, 77, &mut f);
        assert_eq!(bip_check(&[1; 16], 4, &f), Some(77));
        assert_eq!(bip_check(&[1; 16], 5, &f), None);
        assert_eq!(bip_check(&[2; 16], 4, &f), None);
        assert_eq!(Mgmt::parse(&f).unwrap().body[..2], [3, 0]);
        f[24] = 4;
        assert_eq!(bip_check(&[1; 16], 4, &f), None);
    }
}
