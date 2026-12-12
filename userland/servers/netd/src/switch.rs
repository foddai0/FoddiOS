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
//! (promiscuous mode; QEMU's virtio-net does by default).

use libfoddi::ipc::{self, Handle};

/// Ports a switch can have (virtual machines).
pub const MAX_PORTS: usize = 8;
/// Frames that can wait for one port before new ones are dropped.
const QUEUE: usize = 32;
const FRAME: usize = 1536;

pub struct Port {
    pub badge: u64,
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
}

impl Switch {
    pub const fn new() -> Switch {
        Switch { ports: [const { None }; MAX_PORTS] }
    }

    pub fn open(&mut self, badge: u64, mac: [u8; 6], notify: Handle) -> bool {
        if self.port(badge).is_some() || mac[0] & 1 != 0 || self.owner(&mac).is_some() {
            return false;
        }
        let Some(slot) = self.ports.iter_mut().find(|p| p.is_none()) else { return false };
        *slot = Some(Port {
            badge,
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
    /// it is for and says whether the stack and the wire should get it too.
    pub fn forward(
        &mut self,
        frame: &[u8],
        from: Option<u64>,
        from_wire: bool,
        own_mac: [u8; 6],
    ) -> Route {
        if frame.len() < 14 {
            return Route { local: false, wire: false };
        }
        let dst = &frame[..6];
        let from_local = from.is_none() && !from_wire;
        if dst[0] & 1 != 0 {
            // Broadcast or multicast: everyone but the sender.
            for p in self.ports.iter_mut().flatten() {
                if Some(p.badge) != from {
                    p.push(frame);
                }
            }
            return Route { local: !from_local, wire: !from_wire };
        }
        if dst == own_mac {
            return Route { local: !from_local, wire: false };
        }
        if let Some(i) = self.owner(dst) {
            let p = self.ports[i].as_mut().unwrap();
            if Some(p.badge) != from {
                p.push(frame);
            }
            return Route { local: false, wire: false };
        }
        // Unknown unicast: another station on the real network.
        Route { local: false, wire: !from_wire }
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
