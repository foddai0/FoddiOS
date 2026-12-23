//! The cards: one for the cable and one for Wi-Fi, either of which may be
//! missing. One is in use at a time: the cable while it is plugged in,
//! otherwise Wi-Fi while a network is joined.
//!
//! Moving to another card or another Wi-Fi network is moving to another
//! place: the addresses are asked for again and connections end. A link
//! that comes back soon to the same network goes on as if nothing had
//! happened.
//!
//! **Wi-Fi counts as a public network** (ADR-0097): there "from the local
//! network" in a firewall rule lets nobody in, and the home network map
//! does not look around, because the other computers may be strangers'.

use crate::*;
use libfoddi::ipc::rights;

const CABLE: usize = 0;
const WIFI: usize = 1;
const HANDLES: [Handle; 2] = [NIC, WIFI_NIC];
/// A link away for longer starts over, even on the same network.
const GRACE_MS: u64 = 10_000;

#[derive(Clone, Copy)]
struct Card {
    mac: [u8; 6],
    up: bool,
    /// Which Wi-Fi network (0 for the cable).
    network: u64,
}

pub struct Links {
    cards: [Option<Card>; 2],
    used: usize,
    /// The network the addresses belong to.
    network: u64,
    /// Since when the used card has no link.
    down_since: Option<u64>,
}

/// What the driver says about card `i`.
fn info(i: usize) -> Result<Card, i64> {
    let mut msg = Message::new(proto::NIC_INFO);
    ipc::call(HANDLES[i], &mut msg)?;
    libfoddi::fs::check(&msg)?;
    let d = &msg.data;
    // A driver that does not watch the link always has one.
    let up = d[1] & proto::LINK_KNOWN == 0 || d[1] & proto::LINK_UP != 0;
    Ok(Card { mac: libfoddi::wifi::mac_from(d[0]), up, network: d[2] })
}

impl Links {
    /// Shares one buffer with both drivers: only the used card's is ever
    /// read, and netd waits for each answer. Fails without any card.
    pub fn connect() -> Result<Links, i64> {
        let mem = ipc::mem_create(BUF_SIZE as u64)?;
        ipc::mem_map(mem, NIC_BUF_ADDR)?;
        let attach = |i: usize| {
            let mut msg = Message::new(proto::NIC_ATTACH);
            msg.cap = ipc::cap_dup(mem, rights::READ | rights::WRITE | rights::GRANT)? as u64;
            ipc::call(HANDLES[i], &mut msg)?;
            libfoddi::fs::check(&msg)?;
            info(i)
        };
        let (cable, wifi) = (attach(CABLE), attach(WIFI).ok());
        if let (Err(e), None) = (&cable, &wifi) {
            return Err(*e);
        }
        let cards = [cable.ok(), wifi];
        let is_up = |i: usize| cards[i].is_some_and(|c| c.up);
        let used =
            if cards[CABLE].is_none() || (!is_up(CABLE) && is_up(WIFI)) { WIFI } else { CABLE };
        let mut l = Links { cards, used, network: 0, down_since: None };
        l.network = l.current().network;
        if !l.is_up() {
            l.down_since = Some(uptime_ms());
        }
        Ok(l)
    }

    fn current(&self) -> Card {
        self.cards[self.used].unwrap_or(Card { mac: [0; 6], up: false, network: 0 })
    }

    pub fn mac(&self) -> [u8; 6] {
        self.current().mac
    }

    pub fn is_up(&self) -> bool {
        self.current().up
    }

    pub fn on_wifi(&self) -> bool {
        self.used == WIFI
    }

    /// The endpoint of the card in use.
    pub fn card(&self) -> Handle {
        HANDLES[self.used]
    }

    /// Asks the drivers again. True when the computer is on another
    /// network now, or back after a while.
    fn refresh(&mut self, now: u64, has_address: bool) -> bool {
        for i in [CABLE, WIFI] {
            if let Some(c) = &mut self.cards[i] {
                match info(i) {
                    Ok(new) => *c = new,
                    Err(_) => c.up = false,
                }
            }
        }
        let was = self.used;
        if let Some(i) = [CABLE, WIFI].into_iter().find(|&i| self.cards[i].is_some_and(|c| c.up)) {
            self.used = i;
        }
        let c = self.current();
        if !c.up {
            self.down_since.get_or_insert(now);
            return false;
        }
        let away = self.down_since.take();
        let moved = self.used != was
            || c.network != self.network
            || away.is_some_and(|at| now - at > GRACE_MS || !has_address);
        self.network = c.network;
        moved
    }
}

impl Stack {
    /// The network part of our address, for the firewall's rules about
    /// the local network: on Wi-Fi nobody is local.
    pub fn trusted_mask(&self) -> u32 {
        if self.links.on_wifi() { u32::MAX } else { self.mask }
    }

    /// Frames of the card that is not in use are thrown away.
    pub fn drain_unused(&self) {
        let other = 1 - self.links.used;
        if !self.links.cards[other].is_some_and(|c| c.up) {
            return;
        }
        // Not for ever, if they come faster than this.
        for _ in 0..256 {
            let mut msg = Message::new(proto::NIC_RECV);
            if ipc::call(HANDLES[other], &mut msg).is_err() || msg.label != 0 || msg.data[0] == 0 {
                return;
            }
        }
    }

    /// `NIC_LINK_EVENT`: a link came or went.
    pub fn links_changed(&mut self) {
        let has_address = self.has_v4_lease();
        if !self.links.refresh(uptime_ms(), has_address) {
            return;
        }
        println!("netd: now on {}", if self.links.on_wifi() { "Wi-Fi" } else { "the cable" });
        tcp::drop_connections(self);
        self.lan.moved();
        self.mac = self.links.mac();
        self.arp = [(0, [0; 6]); 16];
        self.v6 = ipv6::State::new(self.mac);
        self.dhcp6 = dhcp6::Client::new();
        match self.ipv4_load() {
            Some(c) => self.set_manual(c),
            None => self.dhcp_restart(),
        }
        self.ipv6_start();
    }
}
