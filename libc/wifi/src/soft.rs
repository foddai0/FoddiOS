//! A Wi-Fi card in software, for the tests: it encrypts, decrypts and
//! queues frames the way a real card and its driver do, so that a
//! [`Station`] can talk to an access point over anything that carries
//! frames.

use crate::Mac;
use crate::frame::{Data, ETHERTYPE_EAPOL, Frame, Mgmt, from_ethernet};
use crate::protect::Session;
use crate::station::{Key, Radio, State, Station};

const QUEUE: usize = 8;

pub struct SoftCard {
    own: Mac,
    ap: Mac,
    session: Session,
    out: [Frame; QUEUE],
    queued: usize,
    random: fn(&mut [u8]),
    /// How many times each kind of key was installed: pairwise, group,
    /// group management.
    pub installed: [u32; 3],
}

impl SoftCard {
    pub fn new(own: Mac, random: fn(&mut [u8])) -> SoftCard {
        SoftCard {
            own,
            ap: [0; 6],
            session: Session::default(),
            out: [const { Frame::new() }; QUEUE],
            queued: 0,
            random,
            installed: [0; 3],
        }
    }

    /// Forgets the keys and tunes to another access point.
    pub fn tune(&mut self, ap: &Mac) {
        self.ap = *ap;
        self.session.clear();
        self.queued = 0;
    }

    fn queue(&mut self, f: &[u8]) {
        if self.queued < QUEUE {
            self.out[self.queued] = Frame::from(f);
            self.queued += 1;
        }
    }

    /// The next frame for the air.
    pub fn next_frame(&mut self) -> Option<Frame> {
        if self.queued == 0 {
            return None;
        }
        let f = self.out[0].clone();
        self.out[..self.queued].rotate_left(1);
        self.queued -= 1;
        Some(f)
    }

    /// Sends an Ethernet frame of the system.
    pub fn send_ethernet(&mut self, ether: &[u8]) {
        let Some(f) = from_ethernet(ether, &self.ap, true, false) else { return };
        if self.session.has_pairwise() {
            if let Some(f) = self.session.seal(&f) {
                self.queue(&f);
            }
        } else {
            self.queue(&f);
        }
    }

    /// A frame from the air, decrypted when it was encrypted. `None` when
    /// it is damaged, a repetition, or not from our access point.
    pub fn hear(&mut self, frame: &[u8]) -> Option<Heard> {
        if let Some(m) = Mgmt::parse(frame) {
            let decrypted = m.protected;
            let frame = if decrypted { self.session.open(frame)? } else { Frame::from(frame) };
            return Some(Heard { management: true, decrypted, frame });
        }
        let d = Data::parse(frame)?;
        // Our own group frames come back from the access point.
        if d.transmitter != self.ap || d.from == self.own {
            return None;
        }
        let decrypted = d.protected;
        let frame = if decrypted { self.session.open(frame)? } else { Frame::from(frame) };
        Some(Heard { management: false, decrypted, frame })
    }

    /// Gives a frame from the air to the station: management and EAPOL
    /// frames. Data goes to `deliver` as Ethernet frames.
    pub fn receive(
        &mut self,
        frame: &[u8],
        station: &mut Station,
        now: u64,
        deliver: &mut dyn FnMut(&[u8]),
    ) {
        let Some(h) = self.hear(frame) else { return };
        if h.management {
            return station.management(&h.frame, h.decrypted, now, self);
        }
        let ap = self.ap;
        let secured = h.decrypted || station.sign_in().is_none();
        h.ethernet(&ap, &mut |part| match part {
            Part::Eapol(p) => station.eapol(p, h.decrypted, now, self),
            Part::Ethernet(e) => {
                if secured && station.state() == State::Connected {
                    deliver(e);
                }
            }
        });
    }
}

/// A frame the card received.
pub struct Heard {
    pub management: bool,
    pub decrypted: bool,
    /// The 802.11 frame, decrypted.
    pub frame: Frame,
}

/// What a data frame holds.
pub enum Part<'a> {
    /// The payload of an EAPOL frame of the access point.
    Eapol(&'a [u8]),
    Ethernet(&'a [u8]),
}

impl Heard {
    /// The Ethernet frames inside a data frame. Only the access point
    /// `ap` signs us in: EAPOL frames of others are dropped.
    pub fn ethernet(&self, ap: &Mac, each: &mut dyn FnMut(Part)) {
        let Some(d) = Data::parse(&self.frame) else { return };
        d.ethernet(&mut |e| {
            if e[12..14] != ETHERTYPE_EAPOL.to_be_bytes() {
                each(Part::Ethernet(e));
            } else if d.from == *ap {
                each(Part::Eapol(&e[14..]));
            }
        });
    }
}

impl Radio for SoftCard {
    fn send_mgmt(&mut self, frame: &[u8], protect: bool) {
        if !protect {
            self.queue(frame);
        } else if let Some(f) = self.session.seal(frame) {
            self.queue(&f);
        }
    }

    fn send_eapol(&mut self, payload: &[u8]) {
        let mut e = Frame::from(&self.ap);
        e.put(&self.own);
        e.put(&ETHERTYPE_EAPOL.to_be_bytes());
        e.put(payload);
        self.send_ethernet(&e);
    }

    fn install(&mut self, key: Key) {
        match key {
            Key::Pairwise(k) => {
                self.session.set_pairwise(k);
                self.installed[0] += 1;
            }
            Key::Group(k) => {
                self.session.set_group(k);
                self.installed[1] += 1;
            }
            // The station checks group goodbyes itself.
            Key::GroupManagement(_) => self.installed[2] += 1,
        }
    }

    fn random(&mut self, out: &mut [u8]) {
        (self.random)(out)
    }
}
