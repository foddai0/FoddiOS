//! Joining a network: the station's state machine. It has no I/O of its
//! own. The driver gives it every management frame and EAPOL frame that
//! arrives, and a clock; the machine calls the driver back through
//! [`Radio`] to send frames and install keys, and reports what happened.
//!
//! Open authentication or SAE, association, four-way handshake; then it
//! stays to answer key renewals and to notice when the access point ends
//! the connection. With protected management frames, a goodbye that is
//! not protected is checked with an SA query before it is believed.

use crate::eapol::{GroupKey, HandshakeError, Supplicant};
use crate::frame::{
    ACTION, ASSOC_REQ, ASSOC_RESP, AUTH, DEAUTH, DISASSOC, Frame, Mgmt, auth, goodbye, mgmt,
};
use crate::ie::{Akm, Bss, EXT_RATES, EXTENSION, RATES, RSNX, Rsn, SSID, Security, choose, find};
use crate::protect::{bip_check, is_group};
use crate::sae::{self, Sae, SaeError};
use crate::{Buf, Mac, kdf, le16};
use foddi_crypto::wipe;

/// What the state machine asks of the card.
pub trait Radio {
    /// Sends a management frame to the access point. `protect`: encrypt it
    /// with the pairwise key.
    fn send_mgmt(&mut self, frame: &[u8], protect: bool);
    /// Sends an EAPOL frame to the access point (encrypted once a pairwise
    /// key is installed). It must leave before a key installed right after
    /// it takes effect.
    fn send_eapol(&mut self, payload: &[u8]);
    fn install(&mut self, key: Key);
    fn random(&mut self, out: &mut [u8]);
}

/// A key to install in the card.
pub enum Key<'a> {
    Pairwise(&'a [u8; 16]),
    Group(&'a GroupKey),
    /// For group management frames (BIP).
    GroupManagement(&'a GroupKey),
}

/// Why joining failed or the connection ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Failure {
    /// The password is not this network's (or the access point gave up on
    /// us in the middle of the handshake, which is how WPA2 says it).
    WrongPassword = 1,
    /// No answer.
    Timeout = 2,
    /// The access point said no; the code says why.
    Refused = 3,
    /// The network's protection is one FoddiOS does not have, or weaker
    /// than the user asked for.
    Security = 4,
    /// The access point's answer does not match what it announced.
    Downgrade = 5,
    /// The access point ended a working connection.
    Disconnected = 6,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Idle,
    Authenticating,
    Associating,
    /// The four-way handshake.
    Handshake,
    Connected,
    Failed(Failure),
}

/// The password of the network to join.
pub struct Credentials<'a> {
    /// Empty for an open network.
    pub password: &'a [u8],
    /// Use WPA3 only: set for a network joined with it before, so that a
    /// copy of the network with a weaker sign-in is not trusted.
    pub wpa3_only: bool,
}

/// Milliseconds before a frame without an answer is sent again, how many
/// times, and how long the handshake may take.
const RETRY_MS: u64 = 500;
const TRIES: u8 = 4;
const HANDSHAKE_MS: u64 = 5_000;
/// SA query (section 11.13): one question every 200 ms, for one second.
const QUERY_MS: u64 = 200;
const QUERY_TRIES: u8 = 5;

const ALG_OPEN: u16 = 0;
const ALG_SAE: u16 = 3;
/// Status 30: refused now, come back later (a timeout element says when).
const STATUS_COMEBACK: u16 = 30;
const REASON_LEAVING: u16 = 3;
const REASON_MISMATCH: u16 = 17;

/// Room for the capability elements of the card (HT, VHT, HE).
pub type CardElements = Buf<256>;

pub struct Station {
    own: Mac,
    bss: Option<Bss>,
    state: State,
    akm: Option<Akm>,
    mfp: bool,
    sae: Option<Sae>,
    /// The step of SAE: false until the peer's commit arrived.
    committed: bool,
    token: Buf<255>,
    pmk: [u8; 32],
    supplicant: Option<Supplicant>,
    has_pairwise: bool,
    group_mgmt: [Option<GroupKey>; 2],
    /// Capability elements for the association request.
    card: CardElements,
    /// Rates the card can send, in units of 500 kb/s.
    card_rates: Buf<24>,
    /// The last frame, to send it again.
    last: Frame,
    deadline: u64,
    tries: u8,
    query: Option<(u16, u8, u64)>,
    /// The association id, once associated.
    pub aid: u16,
    /// The reason or status code of the last refusal.
    pub code: u16,
    /// The access point asked not to use anything but WPA3 again.
    pub wpa3_only: bool,
}

impl Drop for Station {
    fn drop(&mut self) {
        wipe(&mut self.pmk);
    }
}

impl Station {
    pub fn new(own: Mac) -> Station {
        Station {
            own,
            bss: None,
            state: State::Idle,
            akm: None,
            mfp: false,
            sae: None,
            committed: false,
            token: Buf::new(),
            pmk: [0; 32],
            supplicant: None,
            has_pairwise: false,
            group_mgmt: [const { None }; 2],
            card: Buf::new(),
            // 6 to 54 Mb/s: every network since 802.11a and g has them.
            card_rates: Buf::from(&[12, 18, 24, 36, 48, 72, 96, 108]),
            last: Frame::new(),
            deadline: 0,
            tries: 0,
            query: None,
            aid: 0,
            code: 0,
            wpa3_only: false,
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn bss(&self) -> Option<&Bss> {
        self.bss.as_ref()
    }

    /// How the running connection is protected.
    pub fn sign_in(&self) -> Option<Akm> {
        self.akm
    }

    pub fn has_protected_management(&self) -> bool {
        self.mfp
    }

    /// The rates and the capability elements the card has on the channel
    /// of the network about to be joined.
    pub fn set_card(&mut self, rates: &[u8], elements: &[u8]) {
        self.card_rates = Buf::from(rates);
        self.card = Buf::from(elements);
    }

    /// Starts to join `bss`; the card is already on its channel.
    pub fn join(&mut self, bss: &Bss, cred: &Credentials, now: u64, radio: &mut dyn Radio) {
        self.reset();
        self.bss = Some(bss.clone());
        self.aid = 0;
        self.code = 0;
        self.wpa3_only = cred.wpa3_only;
        let mut alg = ALG_OPEN;
        match (&bss.rsn, bss.security) {
            (None, Security::Open) if !cred.wpa3_only && cred.password.is_empty() => {}
            (Some(rsn), s) if s.supported() => {
                let Some((akm, mfp)) = choose(rsn, cred.wpa3_only) else {
                    return self.fail(Failure::Security);
                };
                self.akm = Some(akm);
                self.mfp = mfp;
                if akm == Akm::Sae {
                    if cred.password.is_empty() {
                        return self.fail(Failure::WrongPassword);
                    }
                    alg = ALG_SAE;
                    self.sae = Some(Sae::new(
                        cred.password,
                        &bss.ssid,
                        &self.own,
                        &bss.bssid,
                        bss.h2e(),
                        &mut |b| radio.random(b),
                    ));
                } else {
                    let Some(k) = kdf::psk(cred.password, &bss.ssid) else {
                        return self.fail(Failure::WrongPassword);
                    };
                    self.pmk = k;
                }
            }
            _ => return self.fail(Failure::Security),
        }
        self.state = State::Authenticating;
        if alg == ALG_SAE {
            self.send_commit(now, radio);
        } else {
            let f = auth(&bss.bssid, &self.own, &bss.bssid, [ALG_OPEN, 1, 0], &[]);
            self.send(f, now, radio);
        }
    }

    /// Leaves the network (or stops joining it).
    pub fn leave(&mut self, radio: &mut dyn Radio) {
        if let Some(b) = &self.bss
            && !matches!(self.state, State::Idle | State::Failed(_))
        {
            let f = goodbye(DEAUTH, &b.bssid, &self.own, &b.bssid, REASON_LEAVING);
            radio.send_mgmt(&f, self.mfp && self.has_pairwise);
        }
        self.reset();
    }

    fn reset(&mut self) {
        self.state = State::Idle;
        self.akm = None;
        self.mfp = false;
        self.sae = None;
        self.committed = false;
        self.token.clear();
        wipe(&mut self.pmk);
        self.supplicant = None;
        self.has_pairwise = false;
        self.group_mgmt = [const { None }; 2];
        self.last.clear();
        self.tries = 0;
        self.query = None;
    }

    fn fail(&mut self, why: Failure) {
        let bss = self.bss.take();
        self.reset();
        self.bss = bss;
        self.state = State::Failed(why);
    }

    /// Sends a frame that expects an answer.
    fn send(&mut self, f: Frame, now: u64, radio: &mut dyn Radio) {
        radio.send_mgmt(&f, false);
        self.last = f;
        self.tries = 1;
        self.deadline = now + RETRY_MS;
    }

    fn send_commit(&mut self, now: u64, radio: &mut dyn Radio) {
        let (Some(bss), Some(sae)) = (&self.bss, &self.sae) else { return };
        let mut body = [0u8; 2 + 96 + 3 + 255];
        let Some(n) = sae.write_commit(&self.token, &mut body) else { return };
        let status = if sae.h2e { sae::STATUS_H2E } else { sae::STATUS_OK };
        let f = auth(&bss.bssid, &self.own, &bss.bssid, [ALG_SAE, 1, status], &body[..n]);
        self.send(f, now, radio);
    }

    /// Our RSN and RSN extension elements.
    fn security_elements(&self) -> Buf<64> {
        let mut e = Buf::new();
        if let Some(akm) = self.akm {
            e.put(&Rsn::element(&[akm], self.mfp, false));
            if self.sae.as_ref().is_some_and(|s| s.h2e) {
                e.put(&[RSNX, 1, 1 << 5]);
            }
        }
        e
    }

    fn associate(&mut self, now: u64, radio: &mut dyn Radio) {
        let Some(bss) = &self.bss else { return };
        let mut f = mgmt(ASSOC_REQ, &bss.bssid, &self.own, &bss.bssid);
        // Capabilities: infrastructure, and what the network announced of
        // privacy, short preamble and short slot time.
        let caps = 1 | bss.capabilities & (1 << 4 | 1 << 5 | 1 << 10);
        f.put(&caps.to_le_bytes());
        // Listen interval, in beacons.
        f.put(&10u16.to_le_bytes());
        f.put(&[SSID, bss.ssid.len() as u8]);
        f.put(&bss.ssid);
        // The rates both sides have, up to eight in the first element.
        let mut rates = Buf::<24>::new();
        for r in bss.rates.iter() {
            if self.card_rates.contains(&(r & 0x7f)) {
                rates.put(&[*r]);
            }
        }
        if rates.is_empty() {
            rates = self.card_rates.clone();
        }
        let (first, more) = rates.split_at(rates.len().min(8));
        f.put(&[RATES, first.len() as u8]);
        f.put(first);
        if !more.is_empty() {
            f.put(&[EXT_RATES, more.len() as u8]);
            f.put(more);
        }
        let own = self.security_elements();
        // Elements go in the order of their numbers: RSN (48) before the
        // RSN extension (244), the card's in between and after. Receivers
        // accept any order; the card's follow ours.
        f.put(&own);
        f.put(&self.card);
        if let Some(akm) = self.akm {
            let mut pmk = match &self.sae {
                Some(s) => *s.pmk(),
                None => self.pmk,
            };
            self.supplicant = Some(Supplicant::new(akm, pmk, self.own, &own, bss, self.mfp));
            wipe(&mut pmk);
        }
        self.state = State::Associating;
        self.send(f, now, radio);
    }

    /// A management frame that arrived. `decrypted`: it was encrypted with
    /// the pairwise key and the card checked it.
    pub fn management(&mut self, frame: &[u8], decrypted: bool, now: u64, radio: &mut dyn Radio) {
        let Some(m) = Mgmt::parse(frame) else { return };
        let Some(bss) = &self.bss else { return };
        if m.from != bss.bssid || m.bssid != bss.bssid || (m.to != self.own && !is_group(&m.to)) {
            return;
        }
        match m.subtype {
            AUTH if self.state == State::Authenticating && m.to == self.own => {
                self.on_auth(m.body, now, radio)
            }
            ASSOC_RESP if self.state == State::Associating && m.to == self.own => {
                self.on_associated(m.body, now)
            }
            DEAUTH | DISASSOC => {
                self.on_goodbye(frame, &m, decrypted, now, radio);
            }
            // SA query (category 8): answered and believed only when
            // protected.
            ACTION if decrypted && self.mfp && m.body.len() >= 4 && m.body[0] == 8 => {
                let id = [m.body[2], m.body[3]];
                if m.body[1] == 0 {
                    let mut f = mgmt(ACTION, &m.from, &self.own, &m.bssid);
                    f.put(&[8, 1, id[0], id[1]]);
                    radio.send_mgmt(&f, true);
                } else if self.query.is_some_and(|q| q.0.to_le_bytes() == id) {
                    // The access point still knows us: the goodbye was
                    // somebody else's.
                    self.query = None;
                }
            }
            _ => {}
        }
    }

    fn on_auth(&mut self, body: &[u8], now: u64, radio: &mut dyn Radio) {
        let (Some(alg), Some(step), Some(status)) = (le16(body, 0), le16(body, 2), le16(body, 4))
        else {
            return;
        };
        let rest = &body[6..];
        let Some(sae) = &mut self.sae else {
            if alg != ALG_OPEN || step != 2 {
                return;
            }
            if status != 0 {
                self.code = status;
                return self.fail(Failure::Refused);
            }
            return self.associate(now, radio);
        };
        if alg != ALG_SAE {
            return;
        }
        match (step, status) {
            // The access point is busy and wants its token back first.
            (1, sae::STATUS_TOKEN_REQUIRED) if !self.committed && self.token.is_empty() => {
                let token = rest.get(2..).unwrap_or(&[]);
                // With hash-to-element the token is inside an element.
                let token = match (sae.h2e, token) {
                    (true, [EXTENSION, n, 93, t @ ..]) => {
                        t.get(..(*n as usize).saturating_sub(1)).unwrap_or(&[])
                    }
                    _ => token,
                };
                if token.is_empty() || token.len() > 255 {
                    return;
                }
                self.token = Buf::from(token);
                self.send_commit(now, radio);
            }
            (1, sae::STATUS_OK | sae::STATUS_H2E) if !self.committed => {
                if (status == sae::STATUS_H2E) != sae.h2e {
                    return;
                }
                // A forged or damaged commit changes nothing: a good one may
                // still come.
                if sae.read_commit(rest).is_ok() {
                    self.committed = true;
                    let confirm = sae.write_confirm();
                    let to = self.bss.as_ref().unwrap().bssid;
                    let f = auth(&to, &self.own, &to, [ALG_SAE, 2, 0], &confirm);
                    self.send(f, now, radio);
                }
            }
            (2, sae::STATUS_OK) if self.committed => match sae.read_confirm(rest) {
                Ok(()) => self.associate(now, radio),
                Err(SaeError::WrongPassword) => self.fail(Failure::WrongPassword),
                Err(_) => {}
            },
            (_, 0) => {}
            // A refused confirm is how a wrong password looks from here.
            (_, code) => {
                let committed = self.committed;
                self.code = code;
                self.fail(if committed { Failure::WrongPassword } else { Failure::Refused });
            }
        }
    }

    fn on_associated(&mut self, body: &[u8], now: u64) {
        let (Some(status), Some(aid)) = (le16(body, 2), le16(body, 4)) else { return };
        if status == STATUS_COMEBACK {
            // The access point still has an older connection of ours and
            // checks it first; the timeout element (56, type 3) says how
            // long that takes, in units of 1.024 ms.
            let wait = find(&body[6..], 56)
                .filter(|e| e.len() == 5 && e[0] == 3)
                .map_or(1000, |e| u32::from_le_bytes([e[1], e[2], e[3], e[4]]) as u64);
            self.deadline = now + wait.clamp(100, 5_000) * 1024 / 1000 + 10;
            return;
        }
        if status != 0 {
            self.code = status;
            return self.fail(Failure::Refused);
        }
        self.aid = aid & 0x3fff;
        self.last.clear();
        if self.supplicant.is_some() {
            self.state = State::Handshake;
            self.deadline = now + HANDSHAKE_MS;
        } else {
            self.state = State::Connected;
        }
    }

    fn on_goodbye(
        &mut self,
        frame: &[u8],
        m: &Mgmt,
        decrypted: bool,
        now: u64,
        radio: &mut dyn Radio,
    ) {
        if matches!(self.state, State::Idle | State::Failed(_)) {
            return;
        }
        let reason = le16(m.body, 0).unwrap_or(0);
        if self.mfp && self.has_pairwise && !decrypted {
            let good = is_group(&m.to)
                && self.group_mgmt.iter_mut().flatten().any(|k| {
                    match bip_check(&k.key, k.id as u16, frame) {
                        Some(pn) if pn > k.pn => {
                            k.pn = pn;
                            true
                        }
                        _ => false,
                    }
                });
            if !good {
                // Forged, or the access point restarted and forgot us
                // (reasons 6 and 7): ask it, protected.
                if self.query.is_none() && matches!(reason, 6 | 7) && m.to == self.own {
                    let mut id = [0u8; 2];
                    radio.random(&mut id);
                    self.query = Some((u16::from_le_bytes(id), 0, now));
                    self.ask(now, radio);
                }
                return;
            }
        }
        self.code = reason;
        let answered = self.supplicant.as_ref().is_some_and(|s| s.answered());
        self.fail(match self.state {
            State::Connected => Failure::Disconnected,
            // The access point ends the handshake when it cannot check
            // our answer: another password.
            State::Handshake if answered => Failure::WrongPassword,
            _ => Failure::Refused,
        });
    }

    /// Sends an SA query, or gives up when none was answered.
    fn ask(&mut self, now: u64, radio: &mut dyn Radio) {
        let (Some((id, tries, _)), Some(b)) = (self.query, &self.bss) else { return };
        if tries == QUERY_TRIES {
            return self.fail(Failure::Disconnected);
        }
        let mut f = mgmt(ACTION, &b.bssid, &self.own, &b.bssid);
        f.put(&[8, 0]);
        f.put(&id.to_le_bytes());
        radio.send_mgmt(&f, true);
        self.query = Some((id, tries + 1, now + QUERY_MS));
    }

    /// An EAPOL frame (the payload of a data frame with that EtherType)
    /// from the access point. `decrypted` as for [`Station::management`].
    pub fn eapol(&mut self, payload: &[u8], decrypted: bool, now: u64, radio: &mut dyn Radio) {
        // A first message that overtakes the association response is
        // dropped: the access point sends it again.
        if !matches!(self.state, State::Handshake | State::Connected)
            || self.has_pairwise && !decrypted
        {
            return;
        }
        let Some(s) = &mut self.supplicant else { return };
        match s.input(payload, &mut |b| radio.random(b)) {
            Ok(out) => {
                if let Some(r) = &out.reply {
                    radio.send_eapol(r);
                }
                if let Some(mut k) = out.pairwise {
                    radio.install(Key::Pairwise(&k));
                    wipe(&mut k);
                    self.has_pairwise = true;
                }
                if let Some(k) = &out.group {
                    radio.install(Key::Group(k));
                }
                if let Some(k) = out.group_mgmt {
                    radio.install(Key::GroupManagement(&k));
                    let slot = (k.id - 4) as usize;
                    self.group_mgmt[slot] = Some(k);
                }
                self.wpa3_only |= out.wpa3_only && self.akm == Some(Akm::Sae);
                if out.complete {
                    self.state = State::Connected;
                } else if self.state == State::Handshake {
                    self.deadline = now + HANDSHAKE_MS;
                }
            }
            Err(HandshakeError::Ignored) => {}
            Err(HandshakeError::Downgrade) => {
                if let Some(b) = &self.bss {
                    let f = goodbye(DEAUTH, &b.bssid, &self.own, &b.bssid, REASON_MISMATCH);
                    radio.send_mgmt(&f, false);
                }
                self.fail(Failure::Downgrade);
            }
        }
    }

    /// To call every 100 ms or so.
    pub fn tick(&mut self, now: u64, radio: &mut dyn Radio) {
        if let Some((_, _, at)) = self.query
            && now >= at
        {
            self.ask(now, radio);
        }
        if now < self.deadline {
            return;
        }
        match self.state {
            State::Authenticating | State::Associating => {
                if self.tries >= TRIES {
                    return self.fail(Failure::Timeout);
                }
                self.tries += 1;
                self.deadline = now + RETRY_MS;
                radio.send_mgmt(&self.last, false);
            }
            State::Handshake => {
                // Our second message was sent and nothing came back: the
                // access point could not check it.
                let answered = self.supplicant.as_ref().is_some_and(|s| s.answered());
                if let Some(b) = &self.bss {
                    let f = goodbye(DEAUTH, &b.bssid, &self.own, &b.bssid, REASON_LEAVING);
                    radio.send_mgmt(&f, false);
                }
                self.fail(if answered { Failure::WrongPassword } else { Failure::Timeout });
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::BROADCAST;
    use crate::ap::{Air, Ap};
    use crate::frame::from_ethernet;
    use crate::soft::SoftCard;
    use crate::testutil::password;
    use std::cell::Cell;
    use std::vec::Vec;

    const AP: Mac = [2, 0, 0, 0, 0, 1];
    const STA: Mac = [2, 0, 0, 0, 0, 2];

    fn random(out: &mut [u8]) {
        std::thread_local!(static SEED: Cell<u64> = const { Cell::new(0x1234_5678_9abc_def1) });
        for b in out {
            let mut x = SEED.get();
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            SEED.set(x);
            *b = (x >> 24) as u8;
        }
    }

    #[derive(Default)]
    struct Wire {
        air: Vec<Vec<u8>>,
        wired: Vec<Vec<u8>>,
    }

    impl Air for Wire {
        fn transmit(&mut self, f: &[u8]) {
            self.air.push(f.to_vec());
        }
        fn deliver(&mut self, e: &[u8]) {
            self.wired.push(e.to_vec());
        }
        fn random(&mut self, out: &mut [u8]) {
            random(out)
        }
    }

    struct World {
        ap: Ap,
        wire: Wire,
        station: Station,
        card: SoftCard,
        now: u64,
        delivered: Vec<Vec<u8>>,
        /// Frames of the access point for which this answers true are
        /// lost.
        lose: fn(&[u8]) -> bool,
    }

    impl World {
        fn new(security: Security, password: &[u8]) -> World {
            let mut wire = Wire::default();
            let ap = Ap::new(AP, b"casa", password, security, 6, &mut wire);
            World {
                ap,
                wire,
                station: Station::new(STA),
                card: SoftCard::new(STA, random),
                now: 1000,
                delivered: Vec::new(),
                lose: |_| false,
            }
        }

        fn join(&mut self, password: &[u8], wpa3_only: bool) -> State {
            let bss = Bss::parse(&self.ap.beacon(), 6, -50).unwrap();
            self.card.tune(&bss.bssid);
            let cred = Credentials { password, wpa3_only };
            self.station.join(&bss, &cred, self.now, &mut self.card);
            self.settle();
            self.station.state()
        }

        /// Carries frames both ways until nothing moves.
        fn settle(&mut self) {
            loop {
                let mut quiet = true;
                while let Some(f) = self.card.next_frame() {
                    self.ap.input(&f, &mut self.wire);
                    quiet = false;
                }
                for f in core::mem::take(&mut self.wire.air) {
                    quiet = false;
                    if (self.lose)(&f) {
                        continue;
                    }
                    let d = &mut self.delivered;
                    self.card.receive(&f, &mut self.station, self.now, &mut |e| d.push(e.to_vec()));
                }
                if quiet {
                    return;
                }
            }
        }

        fn wait(&mut self, ms: u64) {
            let end = self.now + ms;
            while self.now < end {
                self.now += 100;
                self.station.tick(self.now, &mut self.card);
                self.settle();
            }
        }

        /// A frame each way arrives.
        fn check_data(&mut self) {
            self.wire.wired.clear();
            self.delivered.clear();
            let mut e = Vec::new();
            e.extend_from_slice(&[2, 9, 9, 9, 9, 9]);
            e.extend_from_slice(&STA);
            e.extend_from_slice(&[8, 0]);
            e.extend_from_slice(b"verso la rete");
            self.card.send_ethernet(&e);
            self.settle();
            assert_eq!(self.wire.wired, [e]);
            for to in [STA, BROADCAST] {
                let mut e = to.to_vec();
                e.extend_from_slice(&[2, 9, 9, 9, 9, 9, 8, 0]);
                e.extend_from_slice(b"dalla rete");
                self.ap.send_ethernet(&e, &mut self.wire);
                self.settle();
                assert_eq!(self.delivered.pop(), Some(e));
            }
        }
    }

    #[test]
    fn joins_every_supported_network() {
        let pw = &password()[..];
        for (security, h2e, token, akm) in [
            (Security::Open, false, false, None),
            (Security::Wpa2, false, false, Some(Akm::Psk)),
            (Security::Wpa2Wpa3, true, false, Some(Akm::Sae)),
            (Security::Wpa3, false, false, Some(Akm::Sae)),
            (Security::Wpa3, false, true, Some(Akm::Sae)),
            (Security::Wpa3, true, false, Some(Akm::Sae)),
            (Security::Wpa3, true, true, Some(Akm::Sae)),
        ] {
            let pw = if security == Security::Open { &[][..] } else { pw };
            let mut w = World::new(security, pw);
            w.ap.h2e = h2e;
            w.ap.token = token;
            assert_eq!(w.join(pw, false), State::Connected, "{security:?} {h2e} {token}");
            assert_eq!(w.station.sign_in(), akm);
            assert_eq!((w.ap.joined, w.station.aid), (1, 1));
            w.check_data();
        }
    }

    #[test]
    fn wrong_password() {
        let pw = &password()[..];
        for security in [Security::Wpa2, Security::Wpa3] {
            let mut w = World::new(security, pw);
            let s = w.join(&password(), false);
            assert_eq!(s, State::Failed(Failure::WrongPassword), "{security:?}");
            assert_eq!(w.ap.joined, 0);
        }
        // Too short to be a WPA2 password at all.
        let mut w = World::new(Security::Wpa2, pw);
        assert_eq!(w.join(b"corta", false), State::Failed(Failure::WrongPassword));
    }

    #[test]
    fn no_fall_back_from_wpa3() {
        let pw = &password()[..];
        let mut w = World::new(Security::Wpa2, pw);
        assert_eq!(w.join(pw, true), State::Failed(Failure::Security));
        assert!(w.card.next_frame().is_none(), "nothing may be sent");
        let mut w = World::new(Security::Open, &[]);
        assert_eq!(w.join(&[], true), State::Failed(Failure::Security));
        // A password for a network that is suddenly open: not sent, not
        // joined.
        let mut w = World::new(Security::Open, &[]);
        assert_eq!(w.join(pw, false), State::Failed(Failure::Security));
        // The network says that WPA3 is enough from now on.
        let mut w = World::new(Security::Wpa2Wpa3, pw);
        w.ap.transition_disable = true;
        w.join(pw, false);
        assert!(w.station.wpa3_only);
    }

    #[test]
    fn a_changed_beacon_is_noticed() {
        let pw = &password()[..];
        let mut w = World::new(Security::Wpa2, pw);
        w.ap.mismatch = true;
        assert_eq!(w.join(pw, false), State::Failed(Failure::Downgrade));
        assert_eq!(w.card.installed, [0; 3]);
    }

    #[test]
    fn repeated_messages_do_not_reinstall_keys() {
        let pw = &password()[..];
        let mut w = World::new(Security::Wpa3, pw);
        assert_eq!(w.join(pw, false), State::Connected);
        assert_eq!(w.card.installed, [1, 1, 1]);
        w.ap.message_3(&mut w.wire);
        w.settle();
        assert_eq!(w.card.installed, [1, 1, 1]);
        w.check_data();
        // New group keys are installed, once.
        w.ap.renew_group(&mut w.wire);
        w.settle();
        assert_eq!(w.card.installed, [1, 2, 2]);
        w.check_data();
        // A whole new handshake changes the pairwise key too.
        w.ap.message_1(&mut w.wire);
        w.settle();
        assert_eq!(w.card.installed, [2, 2, 2]);
        w.check_data();
    }

    #[test]
    fn replayed_frames_are_dropped() {
        let pw = &password()[..];
        let mut w = World::new(Security::Wpa2, pw);
        w.join(pw, false);
        let mut e = STA.to_vec();
        e.extend_from_slice(&[2, 9, 9, 9, 9, 9, 8, 0, 1, 2, 3]);
        w.ap.send_ethernet(&e, &mut w.wire);
        let copy = w.wire.air.clone();
        w.settle();
        assert_eq!(w.delivered.len(), 1);
        w.wire.air = copy;
        w.settle();
        assert_eq!(w.delivered.len(), 1);
        // Unencrypted data does not get in once there are keys.
        w.wire.air.push(from_ethernet(&e, &AP, false, false).unwrap().to_vec());
        w.settle();
        assert_eq!(w.delivered.len(), 1);
    }

    #[test]
    fn goodbyes() {
        let pw = &password()[..];
        // WPA2 without protection: believed as it is.
        let mut w = World::new(Security::Wpa2, pw);
        w.join(pw, false);
        w.ap.kick(STA, 7, false, &mut w.wire);
        w.settle();
        assert_eq!(w.station.state(), State::Failed(Failure::Disconnected));
        assert_eq!(w.station.code, 7);
        // WPA3: forged ones change nothing.
        for to in [STA, BROADCAST] {
            let mut w = World::new(Security::Wpa3, pw);
            w.join(pw, false);
            w.ap.kick(to, 3, false, &mut w.wire);
            w.wait(3000);
            assert_eq!(w.station.state(), State::Connected);
            w.ap.kick(to, 3, true, &mut w.wire);
            w.settle();
            assert_eq!(w.station.state(), State::Failed(Failure::Disconnected));
        }
        // The access point restarted: it does not answer the question.
        let mut w = World::new(Security::Wpa3, pw);
        w.join(pw, false);
        w.ap.kick(STA, 7, false, &mut w.wire);
        w.settle();
        assert_eq!(w.station.state(), State::Connected);
        w.wait(1500);
        assert_eq!(w.station.state(), State::Failed(Failure::Disconnected));
    }

    #[test]
    fn lost_frames_are_sent_again() {
        let pw = &password()[..];
        // Everything lost: a clean timeout.
        let mut w = World::new(Security::Wpa3, pw);
        w.lose = |_| true;
        assert_eq!(w.join(pw, false), State::Authenticating);
        w.wait(3000);
        assert_eq!(w.station.state(), State::Failed(Failure::Timeout));
        // The first association response lost.
        let mut w = World::new(Security::Wpa2, pw);
        w.lose = |f| f[0] == 0x10;
        assert_eq!(w.join(pw, false), State::Associating);
        w.lose = |_| false;
        w.wait(600);
        assert_eq!(w.station.state(), State::Connected);
        w.check_data();
        // Leaving tells the access point.
        w.station.leave(&mut w.card);
        w.settle();
        assert_eq!(w.station.state(), State::Idle);
        w.wire.wired.clear();
        w.ap.send_ethernet(&[0; 20], &mut w.wire);
        assert!(w.wire.air.is_empty());
    }

    /// Damaged frames of every length and with every byte changed do not
    /// panic, and do not end in a connection with other keys.
    #[test]
    fn damaged_frames() {
        let pw = &password()[..];
        let mut w = World::new(Security::Wpa3, pw);
        w.join(pw, false);
        w.ap.message_1(&mut w.wire);
        let seen = core::mem::take(&mut w.wire.air);
        let mut frames = seen;
        frames.push(w.ap.beacon().to_vec());
        for f in frames {
            for n in 0..f.len() {
                w.card.receive(&f[..n], &mut w.station, w.now, &mut |_| {});
                let mut g = f.clone();
                g[n] ^= 0xff;
                w.card.receive(&g, &mut w.station, w.now, &mut |_| {});
                while w.card.next_frame().is_some() {}
            }
        }
        assert_eq!(w.station.state(), State::Connected);
    }
}
