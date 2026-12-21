//! The home network manager (A5, ADR-0036): what netd needs to map the
//! user's own network, kept free of I/O so it is tested on the host.
//!
//! - [`private`]: only private networks are ever swept (RFC 1918 and
//!   link-local), never a public one;
//! - [`sweep_range`]: the addresses to ask about, at most one /24 around
//!   this computer's address;
//! - [`vendor`]: the maker of a network card from the first three bytes of
//!   its MAC address (a short list of common makers, IEEE OUI assignments);
//! - [`Devices`]: the devices seen, by IPv4 address and MAC.
//! - [`probe`]: the ports tried on each device, banners and risks.
//! - [`announce`]: the names devices give themselves (mDNS, UPnP, NetBIOS).

#![no_std]

pub mod announce;
pub mod names;
pub mod probe;

/// Whether an IPv4 address (host order) is on a private network: 10/8,
/// 172.16/12, 192.168/16 or link-local 169.254/16.
pub fn private(ip: u32) -> bool {
    let [a, b, _, _] = ip.to_be_bytes();
    a == 10
        || (a == 172 && (16..32).contains(&b))
        || (a == 192 && b == 168)
        || (a == 169 && b == 254)
}

/// The addresses to sweep, first and last (host order, inclusive): this
/// computer's network, narrowed to the /24 around it when larger. `None`
/// when the network is not private or there is no address.
pub fn sweep_range(ip: u32, mask: u32) -> Option<(u32, u32)> {
    if ip == 0 || !private(ip) {
        return None;
    }
    let mask = mask.max(0xffff_ff00);
    let net = ip & mask;
    let broadcast = net | !mask;
    (broadcast > net + 1).then_some((net + 1, broadcast - 1))
}

/// Makers of network cards by OUI (the MAC's first three bytes). A short
/// list of makers common in homes; unknown ones are shown by their OUI.
const VENDORS: [([u8; 3], &str); 24] = [
    ([0x52, 0x54, 0x00], "QEMU virtual card"),
    ([0x52, 0x55, 0x0a], "QEMU user network"),
    ([0x08, 0x00, 0x27], "VirtualBox virtual card"),
    ([0x00, 0x0c, 0x29], "VMware virtual card"),
    ([0x00, 0x50, 0x56], "VMware virtual card"),
    ([0xb8, 0x27, 0xeb], "Raspberry Pi"),
    ([0xdc, 0xa6, 0x32], "Raspberry Pi"),
    ([0xe4, 0x5f, 0x01], "Raspberry Pi"),
    ([0x00, 0x11, 0x32], "Synology"),
    ([0x24, 0x5e, 0xbe], "QNAP"),
    ([0x00, 0x17, 0x88], "Philips Hue"),
    ([0x18, 0xb4, 0x30], "Nest"),
    ([0xf0, 0x9f, 0xc2], "Ubiquiti"),
    ([0x44, 0xd9, 0xe7], "Ubiquiti"),
    ([0xc0, 0x56, 0x27], "Belkin"),
    ([0x50, 0xc7, 0xbf], "TP-Link"),
    ([0x98, 0xda, 0xc4], "TP-Link"),
    ([0x00, 0x1d, 0x0f], "TP-Link"),
    ([0x3c, 0x84, 0x6a], "TP-Link"),
    ([0xc8, 0x3a, 0x35], "Tenda"),
    ([0x44, 0x19, 0xb6], "Hikvision"),
    ([0xbc, 0xad, 0x28], "Hikvision"),
    ([0x3c, 0xef, 0x8c], "Dahua"),
    ([0xe0, 0x50, 0x8b], "Dahua"),
];

/// The maker of a network card, if known. A MAC with the "locally
/// administered" bit set was made up by software (phones hide their real
/// one this way), so it names no maker.
pub fn vendor(mac: [u8; 6]) -> Option<&'static str> {
    let oui = [mac[0], mac[1], mac[2]];
    if let Some((_, v)) = VENDORS.iter().find(|(o, _)| *o == oui) {
        return Some(v);
    }
    (mac[0] & 2 != 0).then_some("private address (randomised by the device)")
}

/// Devices remembered at once.
pub const MAX_DEVICES: usize = 64;

/// One device seen on the network.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Device {
    pub ip: u32,
    pub mac: [u8; 6],
    /// Uptime when first and last seen, in milliseconds.
    pub first_ms: u64,
    pub last_ms: u64,
}

/// The devices seen, newest knowledge wins.
pub struct Devices {
    list: [Option<Device>; MAX_DEVICES],
}

impl Default for Devices {
    fn default() -> Self {
        Self::new()
    }
}

impl Devices {
    pub const fn new() -> Devices {
        Devices { list: [None; MAX_DEVICES] }
    }

    /// Notes that `ip` answered with `mac`. Returns true for a device not
    /// seen before (a new MAC, or a known MAC at a new address).
    pub fn seen(&mut self, now_ms: u64, ip: u32, mac: [u8; 6]) -> bool {
        if let Some(d) = self.list.iter_mut().flatten().find(|d| d.mac == mac) {
            let moved = d.ip != ip;
            d.ip = ip;
            d.last_ms = now_ms;
            return moved;
        }
        // Another card took over this address: the old entry goes.
        if let Some(slot) = self.list.iter_mut().find(|d| d.is_some_and(|d| d.ip == ip)) {
            *slot = None;
        }
        let slot = match self.list.iter().position(Option::is_none) {
            Some(i) => i,
            None => {
                // Full: forget the device not seen for the longest time.
                let mut oldest = 0;
                for (i, d) in self.list.iter().enumerate() {
                    if let (Some(d), Some(o)) = (d, &self.list[oldest])
                        && d.last_ms < o.last_ms
                    {
                        oldest = i;
                    }
                }
                oldest
            }
        };
        self.list[slot] = Some(Device { ip, mac, first_ms: now_ms, last_ms: now_ms });
        true
    }

    /// The devices, in address order.
    pub fn sorted(&self, out: &mut [Device; MAX_DEVICES]) -> usize {
        let mut n = 0;
        for d in self.list.iter().flatten() {
            out[n] = *d;
            n += 1;
        }
        out[..n].sort_unstable_by_key(|d| d.ip);
        n
    }

    pub fn len(&self) -> usize {
        self.list.iter().flatten().count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Bytes of one device in the `NET_DEVICES` reply buffer: address (4, big
/// endian), MAC (6), 2 bytes padding, seconds since last seen (4).
pub const RECORD_SIZE: usize = 16;

impl Device {
    pub fn encode(&self, now_ms: u64, out: &mut [u8]) {
        out[..4].copy_from_slice(&self.ip.to_be_bytes());
        out[4..10].copy_from_slice(&self.mac);
        out[10..12].fill(0);
        let ago = (now_ms.saturating_sub(self.last_ms) / 1000).min(u32::MAX as u64) as u32;
        out[12..16].copy_from_slice(&ago.to_le_bytes());
    }

    /// Decodes a record: the device and the seconds since it was seen.
    pub fn decode(b: &[u8]) -> Option<(Device, u32)> {
        if b.len() < RECORD_SIZE {
            return None;
        }
        let ip = u32::from_be_bytes(b[..4].try_into().ok()?);
        let mut mac = [0u8; 6];
        mac.copy_from_slice(&b[4..10]);
        let ago = u32::from_le_bytes(b[12..16].try_into().ok()?);
        Some((Device { ip, mac, first_ms: 0, last_ms: 0 }, ago))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn ip(a: u8, b: u8, c: u8, d: u8) -> u32 {
        u32::from_be_bytes([a, b, c, d])
    }

    #[test]
    fn only_private_networks() {
        assert!(private(ip(192, 168, 1, 7)));
        assert!(private(ip(10, 0, 2, 15)));
        assert!(private(ip(172, 20, 0, 1)));
        assert!(!private(ip(172, 32, 0, 1)));
        assert!(!private(ip(8, 8, 8, 8)));
        assert_eq!(sweep_range(ip(8, 8, 8, 8), 0xffff_ff00), None);
        assert_eq!(sweep_range(0, 0), None);
    }

    #[test]
    fn ranges() {
        let r = sweep_range(ip(192, 168, 1, 50), 0xffff_ff00);
        assert_eq!(r, Some((ip(192, 168, 1, 1), ip(192, 168, 1, 254))));
        // A /16 is narrowed to the /24 around this computer.
        let r = sweep_range(ip(10, 1, 7, 9), 0xffff_0000);
        assert_eq!(r, Some((ip(10, 1, 7, 1), ip(10, 1, 7, 254))));
        // A /30 has two hosts.
        let r = sweep_range(ip(10, 0, 0, 1), 0xffff_fffc);
        assert_eq!(r, Some((ip(10, 0, 0, 1), ip(10, 0, 0, 2))));
    }

    #[test]
    fn vendors() {
        assert_eq!(vendor([0x52, 0x55, 0x0a, 0, 2, 2]), Some("QEMU user network"));
        assert_eq!(vendor([0x44, 0x19, 0xb6, 1, 2, 3]), Some("Hikvision"));
        assert!(vendor([0x02, 0, 0, 0, 0, 1]).unwrap().starts_with("private"));
        assert_eq!(vendor([0x00, 0x01, 0x02, 3, 4, 5]), None);
    }

    #[test]
    fn devices() {
        let mut d = Devices::new();
        let a = [1, 2, 3, 4, 5, 6];
        let b = [1, 2, 3, 4, 5, 7];
        assert!(d.seen(0, ip(10, 0, 0, 9), a));
        assert!(!d.seen(10, ip(10, 0, 0, 9), a));
        assert!(d.seen(20, ip(10, 0, 0, 3), b));
        // The same card at a new address is news.
        assert!(d.seen(30, ip(10, 0, 0, 4), b));
        assert_eq!(d.len(), 2);
        let mut out = [Device { ip: 0, mac: [0; 6], first_ms: 0, last_ms: 0 }; MAX_DEVICES];
        let n = d.sorted(&mut out);
        assert_eq!((n, out[0].ip, out[1].ip), (2, ip(10, 0, 0, 4), ip(10, 0, 0, 9)));
        let mut rec = [0u8; RECORD_SIZE];
        out[0].encode(5030, &mut rec);
        let (back, ago) = Device::decode(&rec).unwrap();
        assert_eq!((back.ip, back.mac, ago), (ip(10, 0, 0, 4), b, 5));
        // A full table forgets the stalest device.
        for k in 0..MAX_DEVICES as u8 {
            d.seen(100 + k as u64, ip(10, 0, 1, k), [9, 9, 9, 9, 9, k]);
        }
        assert_eq!(d.len(), MAX_DEVICES);
    }
}
