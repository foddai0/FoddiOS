//! The four-way and group key handshakes (IEEE 802.11-2020 sections
//! 12.7.2, 12.7.6 and 12.7.7), the side of the station: after the
//! association, the access point and the station prove to each other that
//! they hold the same master key, derive a fresh session key from it, and
//! the access point hands over the group keys.
//!
//! A key already in use is never installed again, whatever is repeated
//! (the "KRACK" attacks, CVE-2017-13077 and following), and what the
//! beacon said about the network's security must match what the access
//! point repeats here under the session key.

use crate::ie::{Akm, RSN, RSNX, elements};
use crate::kdf::{kdf_sha256, prf_sha1, unwrap};
use crate::{Buf, Mac, be16};
use foddi_crypto::aes::Cmac;
use foddi_crypto::hash::Hmac;
use foddi_crypto::legacy::Sha1;
use foddi_crypto::{ct_eq, wipe};

/// The largest EAPOL frame handled.
pub const MAX_EAPOL: usize = 1024;
pub type Eapol = Buf<MAX_EAPOL>;

const TYPE_KEY: u8 = 3;
const DESCRIPTOR_RSN: u8 = 2;
/// Offset of the key frame's fields, from the EAPOL header on.
const INFO: usize = 5;
const REPLAY: usize = 9;
const NONCE: usize = 17;
const RSC: usize = 65;
const MIC: usize = 81;
const DATA_LEN: usize = 97;
const DATA: usize = 99;

// Key information bits.
pub const PAIRWISE: u16 = 1 << 3;
pub const INSTALL: u16 = 1 << 6;
pub const ACK: u16 = 1 << 7;
pub const HAS_MIC: u16 = 1 << 8;
pub const SECURE: u16 = 1 << 9;
pub const ERROR: u16 = 1 << 10;
pub const REQUEST: u16 = 1 << 11;
pub const ENCRYPTED: u16 = 1 << 12;

/// Key data elements: vendor element 221 with 00-0F-AC and a type.
pub const KDE_GTK: [u8; 4] = [0x00, 0x0f, 0xac, 1];
pub const KDE_IGTK: [u8; 4] = [0x00, 0x0f, 0xac, 9];
/// The Wi-Fi Alliance's transition disable: the network no longer needs
/// its older sign-in, so do not use it again.
pub const KDE_TRANSITION_DISABLE: [u8; 4] = [0x50, 0x6f, 0x9a, 0x20];

/// The session key in its three parts.
#[derive(Clone, PartialEq, Eq)]
pub struct Ptk {
    pub kck: [u8; 16],
    pub kek: [u8; 16],
    pub tk: [u8; 16],
}

impl Drop for Ptk {
    fn drop(&mut self) {
        wipe(&mut self.kck);
        wipe(&mut self.kek);
        wipe(&mut self.tk);
    }
}

impl Ptk {
    /// Derives the session key from the master key, both addresses and
    /// both nonces.
    pub fn derive(akm: Akm, pmk: &[u8; 32], a: &Mac, b: &Mac, n1: &[u8], n2: &[u8]) -> Ptk {
        let (m1, m2) = if a < b { (a, b) } else { (b, a) };
        let (n1, n2) = if n1 < n2 { (n1, n2) } else { (n2, n1) };
        let label = b"Pairwise key expansion";
        let data: [&[u8]; 4] = [m1, m2, n1, n2];
        let mut out = [0u8; 48];
        match akm {
            Akm::Psk => prf_sha1(pmk, label, &data, &mut out),
            Akm::PskSha256 | Akm::Sae => kdf_sha256(pmk, label, &data, &mut out),
        }
        let part = |i: usize| -> [u8; 16] { out[16 * i..16 * (i + 1)].try_into().unwrap() };
        let ptk = Ptk { kck: part(0), kek: part(1), tk: part(2) };
        wipe(&mut out);
        ptk
    }
}

/// The key descriptor version a sign-in suite uses.
pub fn descriptor_version(akm: Akm) -> u16 {
    match akm {
        Akm::Psk => 2,
        Akm::PskSha256 => 3,
        Akm::Sae => 0,
    }
}

fn mic(akm: Akm, kck: &[u8; 16], frame: &[u8]) -> [u8; 16] {
    let parts: [&[u8]; 3] = [&frame[..MIC], &[0; 16], &frame[MIC + 16..]];
    if akm == Akm::Psk {
        let mut h = Hmac::<Sha1>::new(kck);
        parts.iter().for_each(|p| h.update(p));
        let mut t = [0u8; 64];
        h.finish(&mut t);
        return t[..16].try_into().unwrap();
    }
    let mut c = Cmac::new(kck);
    parts.iter().for_each(|p| c.update(p));
    c.finish()
}

/// An EAPOL-Key frame.
#[derive(Clone, Copy)]
pub struct KeyFrame<'a> {
    pub info: u16,
    pub replay: u64,
    pub nonce: &'a [u8; 32],
    /// The group key's packet number so far.
    pub rsc: [u8; 8],
    pub data: &'a [u8],
}

impl<'a> KeyFrame<'a> {
    /// Reads a key frame; `None` for other EAPOL frames and damaged ones.
    /// The frame's own length decides where it ends.
    pub fn parse(b: &'a [u8]) -> Option<(KeyFrame<'a>, &'a [u8])> {
        let b = b.get(..4 + be16(b, 2)? as usize)?;
        if b.len() < DATA || b[1] != TYPE_KEY || b[4] != DESCRIPTOR_RSN {
            return None;
        }
        let data = b.get(DATA..DATA + be16(b, DATA_LEN)? as usize)?;
        let k = KeyFrame {
            info: be16(b, INFO)?,
            replay: u64::from_be_bytes(b[REPLAY..REPLAY + 8].try_into().ok()?),
            nonce: b[NONCE..NONCE + 32].try_into().ok()?,
            rsc: b[RSC..RSC + 8].try_into().ok()?,
            data,
        };
        Some((k, b))
    }

    /// Writes the frame, with a MIC when `kck` is given.
    pub fn write(&self, akm: Akm, kck: Option<&[u8; 16]>) -> Eapol {
        let mut f = Eapol::new();
        let len = (DATA - 4 + self.data.len()) as u16;
        // EAPOL version 2 (802.1X-2004), as every device accepts it.
        f.put(&[2, TYPE_KEY]);
        f.put(&len.to_be_bytes());
        f.put(&[DESCRIPTOR_RSN]);
        f.put(&self.info.to_be_bytes());
        // The key length: only the access point states it (CCMP: 16).
        f.put(&[0, if self.info & (ACK | PAIRWISE) == ACK | PAIRWISE { 16 } else { 0 }]);
        f.put(&self.replay.to_be_bytes());
        f.put(self.nonce);
        f.put(&[0; 16]);
        f.put(&self.rsc);
        f.put(&[0; 8 + 16]);
        f.put(&(self.data.len() as u16).to_be_bytes());
        f.put(self.data);
        if let Some(kck) = kck
            && !f.full()
        {
            let m = mic(akm, kck, &f);
            f[MIC..MIC + 16].copy_from_slice(&m);
        }
        f
    }
}

/// Whether the MIC of a whole key frame is right.
pub fn check_mic(akm: Akm, kck: &[u8; 16], frame: &[u8]) -> bool {
    frame.len() >= DATA && ct_eq(&mic(akm, kck, frame), &frame[MIC..MIC + 16])
}

/// A group key from the access point.
#[derive(Clone, PartialEq, Eq)]
pub struct GroupKey {
    pub id: u8,
    pub key: [u8; 16],
    /// Packets up to this number were sent before we got the key.
    pub pn: u64,
}

impl Drop for GroupKey {
    fn drop(&mut self) {
        wipe(&mut self.key);
    }
}

/// What a message of the handshake leads to, in this order: send the
/// reply, then install the keys.
#[derive(Default)]
pub struct Outcome {
    pub reply: Option<Eapol>,
    pub pairwise: Option<[u8; 16]>,
    pub group: Option<GroupKey>,
    pub group_mgmt: Option<GroupKey>,
    /// The four-way handshake is complete.
    pub complete: bool,
    /// The access point says that this network needs only WPA3.
    pub wpa3_only: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HandshakeError {
    /// Not a message for us, damaged, repeated, or with a wrong MIC: it is
    /// ignored, because anyone can send one.
    Ignored,
    /// The access point's protected answer does not match its beacon:
    /// somebody tried to make the sign-in weaker.
    Downgrade,
}

/// The station's side.
pub struct Supplicant {
    akm: Akm,
    pmk: [u8; 32],
    own: Mac,
    ap: Mac,
    /// Our RSN and RSN extension elements, as in the association request.
    own_elements: Buf<64>,
    /// The access point's, as in its beacon.
    ap_rsn: Buf<257>,
    ap_rsnx: Buf<18>,
    mfp: bool,
    anonce: [u8; 32],
    snonce: [u8; 32],
    /// The key of the running exchange, not proven yet, and the one in
    /// use.
    candidate: Option<Ptk>,
    ptk: Option<Ptk>,
    replay: Option<u64>,
    group: [Option<GroupKey>; 4],
    group_mgmt: [Option<GroupKey>; 2],
}

impl Drop for Supplicant {
    fn drop(&mut self) {
        wipe(&mut self.pmk);
    }
}

impl Supplicant {
    pub fn new(
        akm: Akm,
        pmk: [u8; 32],
        own: Mac,
        own_elements: &[u8],
        bss: &crate::ie::Bss,
        mfp: bool,
    ) -> Supplicant {
        Supplicant {
            akm,
            pmk,
            own,
            ap: bss.bssid,
            own_elements: Buf::from(own_elements),
            ap_rsn: bss.rsn_element.clone(),
            ap_rsnx: bss.rsnx_element.clone(),
            mfp,
            anonce: [0; 32],
            snonce: [0; 32],
            candidate: None,
            ptk: None,
            replay: None,
            group: [const { None }; 4],
            group_mgmt: [const { None }; 2],
        }
    }

    /// Handles an EAPOL frame (from its version byte on).
    pub fn input(
        &mut self,
        frame: &[u8],
        random: &mut dyn FnMut(&mut [u8]),
    ) -> Result<Outcome, HandshakeError> {
        let ignored = HandshakeError::Ignored;
        let (k, whole) = KeyFrame::parse(frame).ok_or(ignored)?;
        if k.info & 7 != descriptor_version(self.akm)
            || k.info & ACK == 0
            || k.info & (ERROR | REQUEST) != 0
            || self.replay.is_some_and(|r| k.replay <= r)
        {
            return Err(ignored);
        }
        match (k.info & PAIRWISE != 0, k.info & HAS_MIC != 0) {
            (true, false) => Ok(self.message_1(&k, random)),
            (true, true) => self.message_3(&k, whole),
            (false, true) => self.group_message(&k, whole),
            (false, false) => Err(ignored),
        }
    }

    /// Whether the first message was answered, and the third not seen yet.
    pub fn answered(&self) -> bool {
        self.candidate.is_some()
    }

    fn reply(&self, ptk: &Ptk, info: u16, k: &KeyFrame, nonce: &[u8; 32], data: &[u8]) -> Eapol {
        let info = info | HAS_MIC | descriptor_version(self.akm);
        KeyFrame { info, replay: k.replay, nonce, rsc: [0; 8], data }
            .write(self.akm, Some(&ptk.kck))
    }

    fn message_1(&mut self, k: &KeyFrame, random: &mut dyn FnMut(&mut [u8])) -> Outcome {
        // The same access point nonce again: it did not hear our answer,
        // and gets the same one.
        if self.candidate.is_none() || *k.nonce != self.anonce {
            self.anonce = *k.nonce;
            random(&mut self.snonce);
            self.candidate = Some(Ptk::derive(
                self.akm,
                &self.pmk,
                &self.own,
                &self.ap,
                &self.anonce,
                &self.snonce,
            ));
        }
        let reply = self
            .candidate
            .as_ref()
            .map(|p| self.reply(p, PAIRWISE, k, &self.snonce, &self.own_elements));
        Outcome { reply, ..Default::default() }
    }

    fn message_3(&mut self, k: &KeyFrame, whole: &[u8]) -> Result<Outcome, HandshakeError> {
        let ignored = HandshakeError::Ignored;
        // Either the end of the running exchange, or a repetition of the
        // last one because our answer was lost.
        let ptk = self.candidate.as_ref().or(self.ptk.as_ref()).ok_or(ignored)?;
        if k.info & ENCRYPTED == 0
            || *k.nonce != self.anonce
            || !check_mic(self.akm, &ptk.kck, whole)
        {
            return Err(ignored);
        }
        let ptk = ptk.clone();
        let data = open_data(&ptk.kek, k.data).ok_or(ignored)?;
        self.replay = Some(k.replay);
        let mut rsn: &[u8] = &[];
        let mut rsnx: &[u8] = &[];
        let mut at = 0;
        for (id, body) in elements(&data) {
            let whole = &data[at..at + 2 + body.len()];
            at += whole.len();
            match id {
                RSN if rsn.is_empty() => rsn = whole,
                RSNX if rsnx.is_empty() => rsnx = whole,
                _ => {}
            }
        }
        if *rsn != *self.ap_rsn || *rsnx != *self.ap_rsnx {
            return Err(HandshakeError::Downgrade);
        }
        let mut out = Outcome { complete: true, ..Default::default() };
        self.take_group_keys(&data, &k.rsc, &mut out);
        // Without a group key (and, with protected management frames, its
        // companion) the network would half work.
        if self.group.iter().all(|g| g.is_none())
            || self.mfp && self.group_mgmt.iter().all(|g| g.is_none())
        {
            return Err(ignored);
        }
        out.reply = Some(self.reply(&ptk, PAIRWISE | SECURE, k, &[0; 32], &[]));
        // Installing the key in use again would restart its packet
        // numbers.
        if self.ptk.as_ref().is_none_or(|p| p.tk != ptk.tk) {
            out.pairwise = Some(ptk.tk);
        }
        self.candidate = None;
        self.ptk = Some(ptk);
        Ok(out)
    }

    fn group_message(&mut self, k: &KeyFrame, whole: &[u8]) -> Result<Outcome, HandshakeError> {
        let ignored = HandshakeError::Ignored;
        let ptk = self.ptk.clone().ok_or(ignored)?;
        if k.info & ENCRYPTED == 0 || !check_mic(self.akm, &ptk.kck, whole) {
            return Err(ignored);
        }
        let data = open_data(&ptk.kek, k.data).ok_or(ignored)?;
        self.replay = Some(k.replay);
        let mut out = Outcome::default();
        self.take_group_keys(&data, &k.rsc, &mut out);
        out.reply = Some(self.reply(&ptk, SECURE, k, &[0; 32], &[]));
        Ok(out)
    }

    /// Takes the group keys out of decrypted key data; only new ones go to
    /// the outcome.
    fn take_group_keys(&mut self, data: &[u8], rsc: &[u8; 8], out: &mut Outcome) {
        let mut rsc = *rsc;
        rsc[6..].fill(0);
        for (_, body) in elements(data).filter(|e| e.0 == 221 && e.1.len() >= 4) {
            let (kind, body) = body.split_at(4);
            if kind == KDE_GTK && body.len() == 2 + 16 {
                let id = body[0] & 3;
                let key = body[2..].try_into().unwrap();
                let new = GroupKey { id, key, pn: u64::from_le_bytes(rsc) };
                let slot = &mut self.group[id as usize];
                if slot.as_ref().is_none_or(|g| g.key != new.key) {
                    out.group = Some(new.clone());
                    *slot = Some(new);
                }
            } else if kind == KDE_IGTK && body.len() == 2 + 6 + 16 {
                let id = u16::from_le_bytes([body[0], body[1]]);
                let mut pn = [0u8; 8];
                pn[..6].copy_from_slice(&body[2..8]);
                if !(4..=5).contains(&id) || !self.mfp {
                    continue;
                }
                let key = body[8..].try_into().unwrap();
                let new = GroupKey { id: id as u8, key, pn: u64::from_le_bytes(pn) };
                let slot = &mut self.group_mgmt[id as usize - 4];
                if slot.as_ref().is_none_or(|g| g.key != new.key) {
                    out.group_mgmt = Some(new.clone());
                    *slot = Some(new);
                }
            } else if kind == KDE_TRANSITION_DISABLE && body.first().is_some_and(|b| b & 1 != 0) {
                out.wpa3_only = true;
            }
        }
    }
}

/// Decrypts key data (AES key wrap); the result starts with the first
/// element.
fn open_data(kek: &[u8; 16], data: &[u8]) -> Option<Secret> {
    let mut b = Eapol::from(data);
    if b.full() || !unwrap(kek, &mut b) {
        return None;
    }
    Some(Secret(b))
}

/// Key data in the clear: wiped when dropped.
struct Secret(Eapol);

impl core::ops::Deref for Secret {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0[8..]
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.clear();
    }
}
