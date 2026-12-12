//! USB hubs (USB 2.0 chapter 11, USB 3.2 chapter 10): power the ports,
//! watch the status change endpoint, reset ports with new devices and
//! attach them with their route string; remove what is unplugged.

use crate::usb::{EpKind, Place, SPEED_FULL, SPEED_HIGH, SPEED_LOW, SPEED_SUPER, Usb};
use libfoddi::println;
use libfoddi::syscall;

// Port features (USB 2.0 table 11-17, USB 3.2 table 10-9).
const PORT_RESET: u16 = 4;
const PORT_POWER: u16 = 8;
/// C_PORT_CONNECTION; the other change features follow in the order of
/// the change bits (enable, suspend, over-current, reset).
const C_PORT_CONNECTION: u16 = 16;
const C_BH_PORT_RESET: u16 = 29;
const C_PORT_LINK_STATE: u16 = 25;
const C_PORT_CONFIG_ERROR: u16 = 26;

/// Hubs nest at most five deep (route strings have five nibbles).
const MAX_TIER: u32 = 5;

impl Usb {
    /// Reads the hub descriptor, records the ports in the slot context,
    /// powers the ports and starts watching for changes.
    pub fn hub_start(&mut self, slot: usize) {
        let ss = self.dev[slot].speed >= SPEED_SUPER;
        let kind = if ss { 0x2a00 } else { 0x2900 };
        let Ok(n) = self.control(slot, 0xa0, 6, kind, 0, 12, None) else {
            println!("usb: cannot read the hub descriptor");
            return;
        };
        let d = self.ctrl_buf(slot);
        if n < 7 {
            return;
        }
        let ports = (d[2] as usize).min(15);
        let characteristics = u16::from_le_bytes([d[3], d[4]]);
        let power_ms = d[5] as u64 * 2;
        let dev = &mut self.dev[slot];
        dev.hub_ports = ports;
        dev.hub_super = ss;
        dev.hub_ttt = if dev.speed == SPEED_HIGH { (characteristics >> 5 & 3) as u32 } else { 0 };
        let tier = dev.tier;
        if self.update_hub_slot(slot).is_err() {
            println!("usb: cannot mark the device as a hub");
        }
        if ss {
            // SET_HUB_DEPTH: how far from the root this hub is.
            let _ = self.control(slot, 0x20, 12, tier as u16, 0, 0, None);
        }
        for port in 1..=ports {
            let _ = self.control(slot, 0x23, 3, PORT_POWER, port as u16, 0, None);
        }
        syscall::sleep_ms(power_ms.max(20));
        println!("usb: hub with {ports} ports");
        // Look at every port once; later only at those that change.
        self.dev[slot].hub_pending = ((1u32 << (ports + 1)) - 1) & !1;
        if let Some(i) = self.dev[slot].eps.iter().position(|e| e.kind == EpKind::HubStatus) {
            self.queue_interrupt(slot, i);
        }
    }

    /// Handles the ports of a hub whose status changed, then asks for the
    /// next change report.
    pub fn hub_service(&mut self, slot: usize) {
        let pending = core::mem::take(&mut self.dev[slot].hub_pending);
        for port in 1..=self.dev[slot].hub_ports {
            if pending & 1 << port != 0 && self.dev[slot].used {
                self.hub_port_changed(slot, port);
            }
        }
        if self.dev[slot].used
            && let Some(i) = self.dev[slot].eps.iter().position(|e| e.kind == EpKind::HubStatus)
            && core::mem::take(&mut self.dev[slot].eps[i].seen)
        {
            self.queue_interrupt(slot, i);
        }
    }

    /// GET_STATUS of a hub port: (status, change).
    fn hub_port_status(&mut self, slot: usize, port: usize) -> Option<(u16, u16)> {
        let n = self.control(slot, 0xa3, 0, 0, port as u16, 4, None).ok()?;
        let d = self.ctrl_buf(slot);
        (n == 4).then(|| (u16::from_le_bytes([d[0], d[1]]), u16::from_le_bytes([d[2], d[3]])))
    }

    fn clear_port_feature(&mut self, slot: usize, port: usize, feature: u16) {
        let _ = self.control(slot, 0x23, 1, feature, port as u16, 0, None);
    }

    fn hub_port_changed(&mut self, slot: usize, port: usize) {
        let Some((status, change)) = self.hub_port_status(slot, port) else { return };
        for bit in 0..5 {
            if change & 1 << bit != 0 {
                self.clear_port_feature(slot, port, C_PORT_CONNECTION + bit);
            }
        }
        if self.dev[slot].hub_super {
            for (bit, feature) in
                [(5, C_BH_PORT_RESET), (6, C_PORT_LINK_STATE), (7, C_PORT_CONFIG_ERROR)]
            {
                if change & 1 << bit != 0 {
                    self.clear_port_feature(slot, port, feature);
                }
            }
        }
        let child = (1..self.dev.len()).find(|&s| {
            self.dev[s].used && self.dev[s].parent == slot && self.dev[s].parent_port == port
        });
        if let Some(c) = child {
            if status & 1 != 0 && change & 1 == 0 {
                return;
            }
            self.detach(c);
        }
        if status & 1 == 0 {
            return;
        }
        let hub = self.dev[slot];
        if hub.tier + 1 > MAX_TIER {
            println!("usb: hubs nested too deep");
            return;
        }
        syscall::sleep_ms(100);
        let _ = self.control(slot, 0x23, 3, PORT_RESET, port as u16, 0, None);
        let start = syscall::uptime_ms();
        let status = loop {
            syscall::sleep_ms(10);
            match self.hub_port_status(slot, port) {
                Some((s, c)) if c & 1 << 4 != 0 => {
                    self.clear_port_feature(slot, port, C_PORT_CONNECTION + 4);
                    break s;
                }
                _ if syscall::uptime_ms() - start > 500 => {
                    println!("usb: hub port {port} did not finish its reset");
                    return;
                }
                _ => {}
            }
        };
        if status & 2 == 0 {
            return;
        }
        syscall::sleep_ms(10);
        let speed = if hub.hub_super {
            SPEED_SUPER
        } else if status & 1 << 9 != 0 {
            SPEED_LOW
        } else if status & 1 << 10 != 0 {
            SPEED_HIGH
        } else {
            SPEED_FULL
        };
        // Low and full speed devices behind a high-speed hub go through
        // that hub's transaction translator.
        let tt = match (speed, hub.speed) {
            (SPEED_LOW | SPEED_FULL, SPEED_HIGH) => (slot, port),
            (SPEED_LOW | SPEED_FULL, _) => hub.tt,
            _ => (0, 0),
        };
        let place = Place {
            root_port: hub.root_port,
            route: hub.route | (port as u32) << (4 * hub.tier),
            tier: hub.tier + 1,
            parent: slot,
            parent_port: port,
            tt,
        };
        let _ = self.attach(speed, place);
    }
}
