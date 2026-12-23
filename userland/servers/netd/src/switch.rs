//! The virtual switch (ADR-0015): virtual machines' network cards are
//! ports of an Ethernet switch whose other ports are FoddiOS's own IP
//! stack and the physical network card ("external" switch, like Hyper-V's).
//!
//! Each port has its own MAC address, so every virtual machine is a
//! separate station on the real network and gets its own IP address from
//! the network's DHCP server. Frames are switched by destination MAC
//! (IEEE 802.1D without learning: every port's address is known when it
//! opens): unicast to the port that owns the address, broadcast and
//! multicast to every port; frames for unknown addresses go to the wire.
//! The physical card must therefore receive frames for every address
//! (`NIC_ALL_FRAMES`).
//!
//! A port joins one of three switches, as in Hyper-V (ADR-0015):
//! - external: the network above, bridged to the physical card;
//! - internal: virtual machines and FoddiOS only, never the physical
//!   card; FoddiOS takes part through a gateway of its own on that
//!   segment (`nat.rs`), which gives addresses and answers pings;
//! - NAT (the "default switch"): like internal, and the gateway also
//!   translates the machines' traffic to FoddiOS's own address.
//!
//! Frames never cross from one switch to another: only the NAT gateway
//! carries packets out, after translation.

use libfoddi::ipc::{self, Handle};

/// Ports a switch can have (virtual machines).
pub const MAX_PORTS: usize = 8;
/// Frames that can wait for one port before new ones are dropped.
const QUEUE: usize = 32;
const FRAME: usize = 1536;

/// The switch a port is on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    External,
    Internal,
    Nat,
}

impl Kind {
    pub fn from_code(code: u64) -> Option<Kind> {
        match code {
            0 => Some(Kind::External),
            1 => Some(Kind::Internal),
            2 => Some(Kind::Nat),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::External => "external",
            Kind::Internal => "internal",
            Kind::Nat => "NAT",
        }
    }
}

pub struct Port {
    pub badge: u64,
    pub kind: Kind,
    pub mac: [u8; 6],
    notify: Handle,
    frames: [[u8; FRAME]; QUEUE],
    lengths: [u16; QUEUE],
    head: usize,
    count: usize,
    pub dropped: u64,
}

pub struct Switch {
    ports: [Option<Port>; MAX_PORTS],
}

/// Where a frame goes.
pub struct Route {
    /// To FoddiOS's own stack.
    pub local: bool,
    /// To the physical network card.
    pub wire: bool,
    /// To the gateway of the internal or NAT segment the frame came from.
    pub gateway: Option<Kind>,
}

const NOWHERE: Route = Route { local: false, wire: false, gateway: None };

impl Switch {
    pub const fn new() -> Switch {
        Switch { ports: [const { None }; MAX_PORTS] }
    }

    /// Opens the port of `badge`. A badge stands for one machine slot,
    /// whose owner (vmmd, containersd, init) runs one monitor in it at a
    /// time, so a new open from the same badge comes from the slot's next
    /// monitor: it replaces the port the earlier one left behind.
    pub fn open(&mut self, badge: u64, kind: Kind, mac: [u8; 6], notify: Handle) -> bool {
        let taken = |p: &Option<Port>| p.as_ref().is_some_and(|p| p.mac == mac && p.badge != badge);
        if mac[0] & 1 != 0 || self.ports.iter().any(taken) {
            return false;
        }
        let same = self.ports.iter_mut().find(|p| p.as_ref().is_some_and(|p| p.badge == badge));
        if let Some(old) = same.and_then(Option::take) {
            let _ = ipc::cap_close(old.notify);
        }
        let Some(slot) = self.ports.iter_mut().find(|p| p.is_none()) else { return false };
        *slot = Some(Port {
            badge,
            kind,
            mac,
            notify,
            frames: [[0; FRAME]; QUEUE],
            lengths: [0; QUEUE],
            head: 0,
            count: 0,
            dropped: 0,
        });
        true
    }

    pub fn port(&mut self, badge: u64) -> Option<&mut Port> {
        self.ports.iter_mut().flatten().find(|p| p.badge == badge)
    }

    fn owner(&self, mac: &[u8]) -> Option<usize> {
        self.ports.iter().position(|p| p.as_ref().is_some_and(|p| p.mac == mac[..6]))
    }

    pub fn has_ports(&self) -> bool {
        self.ports.iter().any(Option::is_some)
    }

    /// Switches `frame` coming from port `from` (None: from the local stack
    /// or the wire, given by `from_wire`). Delivers it to the virtual ports
    /// it is for and says where else it goes. `gateways` are the MAC
    /// addresses of the internal and NAT gateways.
    pub fn forward(
        &mut self,
        frame: &[u8],
        from: Option<u64>,
        from_wire: bool,
        own_mac: [u8; 6],
        gateways: [[u8; 6]; 2],
    ) -> Route {
        if frame.len() < 14 {
            return NOWHERE;
        }
        let kind = match from {
            Some(b) => match self.port(b) {
                Some(p) => p.kind,
                None => return NOWHERE,
            },
            None => Kind::External,
        };
        let dst = &frame[..6];
        let from_local = from.is_none() && !from_wire;
        let gateway_mac = match kind {
            Kind::External => None,
            Kind::Internal => Some(gateways[0]),
            Kind::Nat => Some(gateways[1]),
        };
        if dst[0] & 1 != 0 {
            // Broadcast or multicast: everyone on the same switch but the
            // sender.
            for p in self.ports.iter_mut().flatten() {
                if Some(p.badge) != from && p.kind == kind {
                    p.push(frame);
                }
            }
            return match gateway_mac {
                Some(_) => Route { gateway: Some(kind), ..NOWHERE },
                None => Route { local: !from_local, wire: !from_wire, gateway: None },
            };
        }
        if gateway_mac.is_some_and(|g| dst == g) {
            return Route { gateway: Some(kind), ..NOWHERE };
        }
        if kind == Kind::External && dst == own_mac {
            return Route { local: !from_local, ..NOWHERE };
        }
        if let Some(i) = self.owner(dst) {
            let p = self.ports[i].as_mut().unwrap();
            if Some(p.badge) != from && p.kind == kind {
                p.push(frame);
            }
            return NOWHERE;
        }
        // Unknown unicast: another station on the real network, which only
        // the external switch reaches.
        Route { wire: kind == Kind::External && !from_wire, ..NOWHERE }
    }

    /// Hands `frame` from a gateway to the port with address `mac` on
    /// switch `kind`, or to all of that switch's ports for a broadcast.
    pub fn deliver(&mut self, kind: Kind, frame: &[u8]) {
        let dst = &frame[..6];
        for p in self.ports.iter_mut().flatten() {
            if p.kind == kind && (dst[0] & 1 != 0 || p.mac == dst[..6]) {
                p.push(frame);
            }
        }
    }
}

impl Port {
    fn push(&mut self, frame: &[u8]) {
        if self.count == QUEUE || frame.len() > FRAME {
            self.dropped += 1;
            return;
        }
        let i = (self.head + self.count) % QUEUE;
        self.frames[i][..frame.len()].copy_from_slice(frame);
        self.lengths[i] = frame.len() as u16;
        self.count += 1;
        let _ = ipc::notify_signal(self.notify, 1);
    }

    /// Copies the oldest waiting frame into `out`; returns its length.
    pub fn pop(&mut self, out: &mut [u8]) -> usize {
        if self.count == 0 {
            return 0;
        }
        let n = (self.lengths[self.head] as usize).min(out.len());
        out[..n].copy_from_slice(&self.frames[self.head][..n]);
        self.head = (self.head + 1) % QUEUE;
        self.count -= 1;
        n
    }
}
