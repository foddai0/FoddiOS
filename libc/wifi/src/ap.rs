//! A small stand-in access point, for the host tests and the boot test:
//! one station at a time, open, WPA2 or WPA3, frames encrypted for real.
//! It is not meant for the air: it keeps no limits on guesses and serves
//! one client.

use crate::eapol::{
    ACK, ENCRYPTED, Eapol, GroupKey, HAS_MIC, INSTALL, KDE_GTK, KDE_IGTK, KDE_TRANSITION_DISABLE,
    KeyFrame, PAIRWISE, Ptk, SECURE, check_mic, descriptor_version,
};
use crate::frame::{
    ASSOC_REQ, ASSOC_RESP, AUTH, BEACON, DEAUTH, DISASSOC, Data, ETHERTYPE_EAPOL, Frame, Mgmt,
    PROBE_REQ, PROBE_RESP, auth, from_ethernet, goodbye, mgmt,
};
use crate::ie::{Akm, DS_CHANNEL, RATES, RSN, RSNX, Rsn, SSID, Security, find};
use crate::protect::{Session, bip_seal, ccmp_seal};
use crate::sae::{self, Sae};
use crate::{BROADCAST, Buf, Mac, kdf, le16};

/// What the access point does with its results.
pub trait Air {
    /// Sends a frame on the air.
    fn transmit(&mut self, frame: &[u8]);
    /// Hands an Ethernet frame of the station to the wired side.
    fn deliver(&mut self, ether: &[u8]);
    fn random(&mut self, out: &mut [u8]);
}

struct Client {
    mac: Mac,
    sae: Option<Sae>,
    pmk: Option<[u8; 32]>,
    akm: Akm,
    associated: bool,
    /// The station's RSN and RSN extension elements.
    elements: Buf<64>,
    anonce: [u8; 32],
    ptk: Option<Ptk>,
    /// The session key is agreed but not in use yet.
    fresh: bool,
    session: Session,
}

pub struct Ap {
    pub mac: Mac,
    pub ssid: Buf<32>,
    pub channel: u8,
    password: Buf<64>,
    pub security: Security,
    /// Accept hash-to-element (and announce it).
    pub h2e: bool,
    /// Ask for an anti-clogging token first.
    pub token: bool,
    /// Tell the station that WPA3 is enough from now on.
    pub transition_disable: bool,
    /// Repeat in the handshake other security than the beacon's, as a
    /// station would see it if somebody had changed the beacon.
    pub mismatch: bool,
    group: GroupKey,
    group_mgmt: GroupKey,
    replay: u64,
    client: Option<Client>,
    /// How many times a station signed in completely.
    pub joined: u32,
}

const TOKEN: &[u8] = b"stand-in token";

impl Ap {
    pub fn new(
        mac: Mac,
        ssid: &[u8],
        password: &[u8],
        security: Security,
        channel: u8,
        air: &mut dyn Air,
    ) -> Ap {
        let mut a = Ap {
            mac,
            ssid: Buf::from(ssid),
            channel,
            password: Buf::from(password),
            security,
            h2e: true,
            token: false,
            transition_disable: false,
            mismatch: false,
            group: GroupKey { id: 1, key: [0; 16], pn: 0 },
            group_mgmt: GroupKey { id: 4, key: [0; 16], pn: 0 },
            replay: 0,
            client: None,
            joined: 0,
        };
        air.random(&mut a.group.key);
        air.random(&mut a.group_mgmt.key);
        a
    }

    fn mfp(&self) -> bool {
        matches!(self.security, Security::Wpa3 | Security::Wpa2Wpa3)
    }

    /// Our RSN and RSN extension elements.
    fn security_elements(&self) -> Buf<64> {
        let akms: &[Akm] = match self.security {
            Security::Wpa2 => &[Akm::Psk],
            Security::Wpa2Wpa3 => &[Akm::Psk, Akm::Sae],
            Security::Wpa3 => &[Akm::Sae],
            _ => return Buf::new(),
        };
        let required = self.security == Security::Wpa3;
        let mut e = Buf::from(&Rsn::element(akms, self.mfp(), required));
        if self.mfp() && self.h2e {
            e.put(&[RSNX, 1, 1 << 5]);
        }
        e
    }

    fn announce(&self, subtype: u8, to: &Mac) -> Frame {
        let mut f = mgmt(subtype, to, &self.mac, &self.mac);
        f.put(&[0; 8]);
        f.put(&100u16.to_le_bytes());
        let privacy = if self.security == Security::Open { 0 } else { 1 << 4 };
        f.put(&[1 | privacy, 0]);
        f.put(&[SSID, self.ssid.len() as u8]);
        f.put(&self.ssid);
        f.put(&[RATES, 8, 0x8c, 18, 0x98, 36, 0xb0, 72, 96, 108]);
        f.put(&[DS_CHANNEL, 1, self.channel]);
        f.put(&self.security_elements());
        f
    }

    pub fn beacon(&self) -> Frame {
        self.announce(BEACON, &BROADCAST)
    }

    /// A frame from the air.
    pub fn input(&mut self, frame: &[u8], air: &mut dyn Air) {
        if let Some(m) = Mgmt::parse(frame) {
            if m.subtype == PROBE_REQ {
                let wanted = find(m.body, SSID).unwrap_or(&[]);
                if wanted.is_empty() || *wanted == *self.ssid {
                    air.transmit(&self.announce(PROBE_RESP, &m.from));
                }
            } else if m.to == self.mac {
                self.management(frame, &m, air);
            }
            return;
        }
        let Some(d) = Data::parse(frame) else { return };
        let Some(c) = self.client.as_mut().filter(|c| c.associated && c.mac == d.transmitter)
        else {
            return;
        };
        let opened;
        let d = if d.protected {
            let Some(f) = c.session.open(frame) else { return };
            opened = f;
            let Some(d) = Data::parse(&opened) else { return };
            d
        } else {
            d
        };
        let secured = self.security == Security::Open || c.session.has_pairwise();
        let clear = !d.protected && c.session.has_pairwise();
        let mut key = None;
        d.ethernet(&mut |e| {
            if e[12..14] == ETHERTYPE_EAPOL.to_be_bytes() {
                key = Some(Eapol::from(&e[14..]));
            } else if secured && !clear {
                air.deliver(e);
            }
        });
        if let Some(k) = key {
            self.eapol(&k, air);
        }
    }

    fn management(&mut self, frame: &[u8], m: &Mgmt, air: &mut dyn Air) {
        let to = m.from;
        match m.subtype {
            AUTH => self.on_auth(&to, m.body, air),
            ASSOC_REQ => self.on_associate(&to, m.body, air),
            DEAUTH | DISASSOC => {
                let mfp = self.mfp();
                let Some(c) = self.client.as_mut().filter(|c| c.mac == to) else { return };
                if mfp && c.session.has_pairwise() && c.session.open(frame).is_none() {
                    return;
                }
                self.client = None;
            }
            _ => {}
        }
    }

    fn on_auth(&mut self, to: &Mac, body: &[u8], air: &mut dyn Air) {
        let (Some(alg), Some(step), Some(status)) = (le16(body, 0), le16(body, 2), le16(body, 4))
        else {
            return;
        };
        let rest = &body[6..];
        let me = self.mac;
        let say = |air: &mut dyn Air, step, status, body: &[u8]| {
            air.transmit(&auth(to, &me, &me, [alg, step, status], body))
        };
        let fresh = |sae, pmk, akm| Client {
            mac: *to,
            sae,
            pmk,
            akm,
            associated: false,
            elements: Buf::new(),
            anonce: [0; 32],
            ptk: None,
            fresh: false,
            session: Session::default(),
        };
        match (alg, step) {
            (0, 1) if self.security != Security::Wpa3 => {
                let pmk = kdf::psk(&self.password, &self.ssid);
                self.client = Some(fresh(None, pmk, Akm::Psk));
                say(air, 2, 0, &[]);
            }
            (3, 1) if self.mfp() => {
                let h2e = status == sae::STATUS_H2E;
                if h2e && !self.h2e {
                    return say(air, 1, 1, &[]);
                }
                if self.token && !rest.windows(TOKEN.len()).any(|w| w == TOKEN) {
                    let mut b = Buf::<64>::from(&sae::GROUP.to_le_bytes());
                    if h2e {
                        b.put(&[255, TOKEN.len() as u8 + 1, 93]);
                    }
                    b.put(TOKEN);
                    return say(air, 1, sae::STATUS_TOKEN_REQUIRED, &b);
                }
                // Take the token out of the way (it follows the group).
                let mut commit = Buf::<400>::from(&rest[..2.min(rest.len())]);
                let skip = if self.token && !h2e { 2 + TOKEN.len() } else { 2 };
                commit.put(rest.get(skip..).unwrap_or(&[]));
                let mut s =
                    Sae::new(&self.password, &self.ssid, &me, to, h2e, &mut |b| air.random(b));
                if s.read_commit(&commit).is_err() {
                    return say(air, 1, 1, &[]);
                }
                let mut own = [0u8; 98];
                s.write_commit(&[], &mut own);
                say(air, 1, status, &own);
                self.client = Some(fresh(Some(s), None, Akm::Sae));
            }
            (3, 2) => {
                let Some(c) = self.client.as_mut().filter(|c| c.mac == *to) else { return };
                let Some(s) = &mut c.sae else { return };
                if s.read_confirm(rest).is_err() {
                    self.client = None;
                    // 15: challenge failure.
                    return say(air, 2, 15, &[]);
                }
                let confirm = s.write_confirm();
                c.pmk = Some(*s.pmk());
                say(air, 2, 0, &confirm);
            }
            _ => say(air, step + 1, 13, &[]),
        }
    }

    fn on_associate(&mut self, to: &Mac, body: &[u8], air: &mut dyn Air) {
        let open = self.security == Security::Open;
        let Some(c) = self.client.as_mut().filter(|c| c.mac == *to) else { return };
        let ies = body.get(4..).unwrap_or(&[]);
        let mut ok = find(ies, SSID).is_some_and(|s| *s == *self.ssid);
        c.elements.clear();
        for id in [RSN, RSNX] {
            if let Some(e) = find(ies, id) {
                c.elements.put(&[id, e.len() as u8]);
                c.elements.put(e);
            }
        }
        if !open {
            let rsn = find(ies, RSN).and_then(Rsn::parse);
            ok &= rsn.is_some_and(|r| r.has(c.akm)) && c.pmk.is_some();
        }
        c.associated = ok;
        let mut f = mgmt(ASSOC_RESP, to, &self.mac, &self.mac);
        f.put(&[1, 0, if ok { 0 } else { 40 }, 0, 1, 0xc0]);
        f.put(&[RATES, 8, 0x8c, 18, 0x98, 36, 0xb0, 72, 96, 108]);
        air.transmit(&f);
        if ok && open {
            self.joined += 1;
        } else if ok {
            self.message_1(air);
        }
    }

    /// Starts the four-way handshake, or a new one.
    pub fn message_1(&mut self, air: &mut dyn Air) {
        let Some(c) = &mut self.client else { return };
        air.random(&mut c.anonce);
        self.replay += 1;
        let k = KeyFrame {
            info: PAIRWISE | ACK | descriptor_version(c.akm),
            replay: self.replay,
            nonce: &c.anonce,
            rsc: [0; 8],
            data: &[],
        };
        let f = k.write(c.akm, None);
        self.send_eapol(&f, air);
    }

    fn send_eapol(&mut self, payload: &[u8], air: &mut dyn Air) {
        let Some(c) = &self.client else { return };
        let mut e = Frame::from(&c.mac);
        e.put(&self.mac);
        e.put(&ETHERTYPE_EAPOL.to_be_bytes());
        e.put(payload);
        self.send_ethernet(&e, air);
    }

    /// Sends an Ethernet frame of the wired side to the station.
    pub fn send_ethernet(&mut self, ether: &[u8], air: &mut dyn Air) {
        let Some(f) = from_ethernet(ether, &self.mac, false, false) else { return };
        let Some(c) = self.client.as_mut().filter(|c| c.associated) else { return };
        if ether[0] & 1 != 0 && self.security != Security::Open {
            self.group.pn += 1;
            if let Some(f) = ccmp_seal(&self.group.key, &f, self.group.pn, self.group.id) {
                air.transmit(&f);
            }
        } else if c.session.has_pairwise() {
            if let Some(f) = c.session.seal(&f) {
                air.transmit(&f);
            }
        } else {
            air.transmit(&f);
        }
    }

    /// The key data of the third message or of a group key message:
    /// encrypted, with the group keys.
    fn key_data(&self, first: bool) -> Eapol {
        let mut d = Eapol::from(&[0; 8]);
        if first {
            if self.mismatch {
                d.put(&Rsn::element(&[Akm::Sae], true, true));
            } else {
                d.put(&self.security_elements());
            }
        }
        d.put(&[221, 4 + 2 + 16]);
        d.put(&KDE_GTK);
        d.put(&[self.group.id, 0]);
        d.put(&self.group.key);
        if self.mfp() {
            d.put(&[221, 4 + 2 + 6 + 16]);
            d.put(&KDE_IGTK);
            d.put(&[self.group_mgmt.id, 0]);
            d.put(&self.group_mgmt.pn.to_le_bytes()[..6]);
            d.put(&self.group_mgmt.key);
        }
        if first && self.transition_disable {
            d.put(&[221, 5]);
            d.put(&KDE_TRANSITION_DISABLE);
            d.put(&[1]);
        }
        // Padding: 0xdd, then zeroes.
        if !d.len().is_multiple_of(8) {
            d.put(&[0xdd]);
            while !d.len().is_multiple_of(8) {
                d.put(&[0]);
            }
        }
        d
    }

    fn keyed(&mut self, info: u16, air: &mut dyn Air) {
        let mut data = self.key_data(info & PAIRWISE != 0);
        let Some(c) = &self.client else { return };
        let Some(ptk) = &c.ptk else { return };
        kdf::wrap(&ptk.kek, &mut data);
        self.replay += 1;
        let zero = [0; 32];
        let k = KeyFrame {
            info: info | ACK | HAS_MIC | SECURE | ENCRYPTED | descriptor_version(c.akm),
            replay: self.replay,
            nonce: if info & PAIRWISE != 0 { &c.anonce } else { &zero },
            rsc: self.group.pn.to_le_bytes(),
            data: &data,
        };
        let f = k.write(c.akm, Some(&ptk.kck));
        self.send_eapol(&f, air);
    }

    /// Sends the third message (again).
    pub fn message_3(&mut self, air: &mut dyn Air) {
        self.keyed(PAIRWISE | INSTALL, air);
    }

    /// Makes new group keys and hands them over.
    pub fn renew_group(&mut self, air: &mut dyn Air) {
        self.group = GroupKey { id: 3 - self.group.id, key: [0; 16], pn: 0 };
        self.group_mgmt = GroupKey { id: 9 - self.group_mgmt.id, key: [0; 16], pn: 0 };
        air.random(&mut self.group.key);
        air.random(&mut self.group_mgmt.key);
        self.keyed(0, air);
    }

    fn eapol(&mut self, payload: &[u8], air: &mut dyn Air) {
        let Some((k, whole)) = KeyFrame::parse(payload) else { return };
        let Some(c) = &mut self.client else { return };
        if k.info & PAIRWISE == 0 || k.replay != self.replay {
            return;
        }
        if k.info & SECURE == 0 {
            // The second message.
            let Some(pmk) = &c.pmk else { return };
            let ptk = Ptk::derive(c.akm, pmk, &self.mac, &c.mac, &c.anonce, k.nonce);
            if !check_mic(c.akm, &ptk.kck, whole) || *k.data != *c.elements {
                let f = goodbye(DEAUTH, &c.mac, &self.mac, &self.mac, 2);
                air.transmit(&f);
                self.client = None;
                return;
            }
            c.ptk = Some(ptk);
            c.fresh = true;
            self.message_3(air);
        } else if let Some(ptk) = &c.ptk
            && c.fresh
            && check_mic(c.akm, &ptk.kck, whole)
        {
            c.fresh = false;
            c.session.set_pairwise(&ptk.tk);
            self.joined += 1;
        }
    }

    /// Ends the connection. `protect` as a real access point does it;
    /// without, as somebody else on the air could.
    pub fn kick(&mut self, to: Mac, reason: u16, protect: bool, air: &mut dyn Air) {
        let mut f = goodbye(DEAUTH, &to, &self.mac, &self.mac, reason);
        if protect && self.mfp() {
            if to == BROADCAST {
                self.group_mgmt.pn += 1;
                bip_seal(
                    &self.group_mgmt.key,
                    self.group_mgmt.id as u16,
                    self.group_mgmt.pn,
                    &mut f,
                );
            } else if let Some(c) = &mut self.client
                && let Some(s) = c.session.seal(&f)
            {
                f = s;
            }
        }
        air.transmit(&f);
        if protect {
            self.client = None;
        }
    }
}
