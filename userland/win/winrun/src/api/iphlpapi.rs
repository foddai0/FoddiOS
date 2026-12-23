//! iphlpapi.dll: what a program may learn about the network adapter,
//! from netd's status. FoddiOS has one network card; it is interface 1,
//! named "Ethernet". The loopback interface is not listed yet.
//!
//! Structure layouts are those of the 64-bit Windows SDK headers, as
//! documented by Microsoft (iptypes.h, ipmib.h, netioapi.h).

#![allow(non_snake_case)]

use super::exports;
use crate::memory::HEAP;
use alloc::string::String;
use alloc::vec::Vec;
use libfoddi::net::{IpAddr, Ipv4, Status};

exports! {
    FreeMibTable, GetAdaptersAddresses, GetAdaptersInfo, GetBestInterface, GetBestRoute,
    GetIfTable2, GetNetworkParams, GetNumberOfInterfaces,
}

const ERROR_SUCCESS: u32 = 0;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_BUFFER_OVERFLOW: u32 = 111;
const ERROR_NO_DATA: u32 = 232;
const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;

const AF_UNSPEC: u32 = 0;
const AF_INET: u32 = 2;
const AF_INET6: u32 = 23;

const GAA_FLAG_SKIP_UNICAST: u32 = 0x1;
const GAA_FLAG_SKIP_DNS_SERVER: u32 = 0x8;
const GAA_FLAG_SKIP_FRIENDLY_NAME: u32 = 0x20;
const GAA_FLAG_INCLUDE_GATEWAYS: u32 = 0x80;

/// The one interface.
const IF_INDEX: u32 = 1;
/// `IF_TYPE_ETHERNET_CSMACD`.
const IF_TYPE_ETHERNET: u32 = 6;
/// NET_LUID: interface type in bits 48..63, index in bits 24..47.
const IF_LUID: u64 = (IF_TYPE_ETHERNET as u64) << 48 | 1 << 24;
const ADAPTER_NAME: &str = "{F0DD1050-0000-4000-8000-000000000001}";
const FRIENDLY_NAME: &str = "Ethernet";
const DESCRIPTION: &str = "FoddiOS network adapter";
const LINK_SPEED: u64 = 1_000_000_000;
const MTU: u32 = 1500;

fn status() -> Option<Status> {
    super::winsock::net().ok()?.status().ok()
}

// ---- A buffer filled from its start ------------------------------------------------

/// Lays out structures in the program's buffer: `at` is the next free
/// byte; nothing is written past `cap`, but `at` keeps counting so the
/// size needed is known.
struct Out {
    base: u64,
    cap: u64,
    at: u64,
}

impl Out {
    fn fits(&self) -> bool {
        self.base != 0 && self.at <= self.cap
    }

    /// Room for `n` bytes, 8-aligned and zeroed; the address once it fits.
    fn take(&mut self, n: u64) -> u64 {
        self.at = self.at.next_multiple_of(8);
        let p = self.base + self.at;
        self.at += n;
        if self.fits() {
            // SAFETY: within the `cap` bytes the program gave.
            unsafe { core::ptr::write_bytes(p as *mut u8, 0, n as usize) };
        }
        p
    }

    fn wide(&mut self, s: &str) -> u64 {
        let units: Vec<u16> = s.encode_utf16().chain(Some(0)).collect();
        let p = self.take(2 * units.len() as u64);
        if self.fits() {
            for (i, u) in units.iter().enumerate() {
                wr16(p, 2 * i as u64, *u);
            }
        }
        p
    }

    fn narrow(&mut self, s: &str) -> u64 {
        let p = self.take(s.len() as u64 + 1);
        if self.fits() {
            put(p, s.len() + 1, s);
        }
        p
    }

    /// A SOCKADDR_IN or SOCKADDR_IN6 for `ip`; (address, length).
    fn sockaddr(&mut self, ip: IpAddr) -> (u64, u32) {
        match ip {
            IpAddr::V4(v4) => {
                let p = self.take(16);
                if self.fits() {
                    wr16(p, 0, AF_INET as u16);
                    wr32(p, 4, v4.0.to_be());
                }
                (p, 16)
            }
            IpAddr::V6(v6) => {
                let p = self.take(28);
                if self.fits() {
                    wr16(p, 0, AF_INET6 as u16);
                    // SAFETY: the 28 bytes were just reserved.
                    unsafe {
                        core::ptr::copy_nonoverlapping(v6.0.as_ptr(), (p + 8) as *mut u8, 16)
                    };
                    // Scope id of a link-local address: the interface.
                    if v6.0[0] == 0xfe && v6.0[1] & 0xc0 == 0x80 {
                        wr32(p, 24, IF_INDEX);
                    }
                }
                (p, 28)
            }
        }
    }
}

fn wr16(p: u64, off: u64, v: u16) {
    // SAFETY: a structure in the program's buffer, checked to fit.
    unsafe { ((p + off) as *mut u16).write_unaligned(v) }
}

fn wr32(p: u64, off: u64, v: u32) {
    // SAFETY: as for `wr16`.
    unsafe { ((p + off) as *mut u32).write_unaligned(v) }
}

fn wr64(p: u64, off: u64, v: u64) {
    // SAFETY: as for `wr16`.
    unsafe { ((p + off) as *mut u64).write_unaligned(v) }
}

/// Writes `s` and a terminating zero into `size` bytes at `p` (cut).
fn put(p: u64, size: usize, s: &str) {
    let n = s.len().min(size - 1);
    // SAFETY: the caller reserved `size` bytes at `p`.
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), p as *mut u8, n);
        ((p + n as u64) as *mut u8).write(0);
    }
}

fn prefix_len(mask: Ipv4) -> u8 {
    mask.0.leading_ones() as u8
}

fn size_in(size: *mut u32) -> Option<u64> {
    if size.is_null() {
        return None;
    }
    // SAFETY: the program passes its buffer's size.
    Some(unsafe { size.read_unaligned() } as u64)
}

fn size_out(size: *mut u32, v: u64) {
    // SAFETY: checked non-null by `size_in`.
    unsafe { size.write_unaligned(v as u32) };
}

/// The addresses of the interface, IPv4 first, for `family`.
fn addresses(st: &Status, family: u32) -> Vec<(IpAddr, u8)> {
    let mut list = Vec::new();
    if family != AF_INET6
        && let Some(c) = st.ipv4
    {
        list.push((IpAddr::V4(c.address), prefix_len(c.netmask)));
    }
    if family != AF_INET {
        for a in st.ipv6.iter().flatten() {
            list.push((IpAddr::V6(a.address), a.prefix_len));
        }
        if let Some(ll) = st.link_local {
            list.push((IpAddr::V6(ll), 64));
        }
    }
    list
}

fn family_ok(ip: &IpAddr, family: u32) -> bool {
    match ip {
        IpAddr::V4(_) => family != AF_INET6,
        IpAddr::V6(_) => family != AF_INET,
    }
}

/// Writes a list of address entries (`entry` bytes each, linked by Next
/// at offset 8, SOCKET_ADDRESS at 16) and links it from `head`.
fn link(o: &mut Out, head: u64, items: &[(IpAddr, u8)], entry: u64, unicast: bool) {
    let mut prev = head;
    for &(ip, prefix) in items {
        let e = o.take(entry);
        let (sa, sa_len) = o.sockaddr(ip);
        if o.fits() {
            wr32(e, 0, entry as u32);
            wr64(e, 16, sa);
            wr32(e, 24, sa_len);
            if unicast {
                // PrefixOrigin and SuffixOrigin: DHCP (3); DadState:
                // preferred (4); lifetimes: for ever.
                wr32(e, 32, 3);
                wr32(e, 36, 3);
                wr32(e, 40, 4);
                wr32(e, 44, u32::MAX);
                wr32(e, 48, u32::MAX);
                wr32(e, 52, u32::MAX);
                // SAFETY: inside the entry just reserved.
                unsafe { ((e + 56) as *mut u8).write(prefix) };
            }
            wr64(prev, 0, e);
        }
        prev = e + 8;
    }
}

// ---- GetAdaptersAddresses ----------------------------------------------------------

/// `IP_ADAPTER_ADDRESSES_LH` (448 bytes): one entry for the network card,
/// with its unicast (64-byte entries), DNS server and gateway (32-byte
/// entries) lists after it.
extern "win64" fn GetAdaptersAddresses(
    family: u32,
    flags: u32,
    _reserved: u64,
    out: u64,
    size: *mut u32,
) -> u32 {
    let Some(cap) = size_in(size) else { return ERROR_INVALID_PARAMETER };
    if !matches!(family, AF_UNSPEC | AF_INET | AF_INET6) {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(st) = status() else { return ERROR_NO_DATA };
    let mut o = Out { base: out, cap, at: 0 };
    let a = o.take(448);
    let name = o.narrow(ADAPTER_NAME);
    let dns_suffix = o.wide("");
    let description = o.wide(DESCRIPTION);
    let friendly =
        o.wide(if flags & GAA_FLAG_SKIP_FRIENDLY_NAME != 0 { "" } else { FRIENDLY_NAME });
    let unicast =
        if flags & GAA_FLAG_SKIP_UNICAST != 0 { Vec::new() } else { addresses(&st, family) };
    link(&mut o, a + 24, &unicast, 64, true);
    if flags & GAA_FLAG_SKIP_DNS_SERVER == 0 {
        let dns: Vec<(IpAddr, u8)> =
            st.dns.iter().flatten().filter(|d| family_ok(d, family)).map(|d| (*d, 0)).collect();
        link(&mut o, a + 48, &dns, 32, false);
    }
    if flags & GAA_FLAG_INCLUDE_GATEWAYS != 0 {
        let mut gw = Vec::new();
        if let Some(c) = st.ipv4.filter(|c| c.gateway.0 != 0 && family != AF_INET6) {
            gw.push((IpAddr::V4(c.gateway), 0));
        }
        if let Some(r) = st.router6.filter(|_| family != AF_INET) {
            gw.push((IpAddr::V6(r), 0));
        }
        link(&mut o, a + 208, &gw, 32, false);
    }
    let needed = o.at;
    if !o.fits() {
        size_out(size, needed);
        return ERROR_BUFFER_OVERFLOW;
    }
    wr32(a, 0, 448);
    wr32(a, 4, IF_INDEX);
    wr64(a, 16, name);
    wr64(a, 56, dns_suffix);
    wr64(a, 64, description);
    wr64(a, 72, friendly);
    // SAFETY: inside the adapter entry.
    unsafe { core::ptr::copy_nonoverlapping(st.mac.as_ptr(), (a + 80) as *mut u8, 6) };
    wr32(a, 88, 6);
    // Flags: DDNS enabled, DHCPv4 enabled (unless set by hand), IPv4 and
    // IPv6 enabled.
    let dhcp = if st.dhcp_state == libfoddi::net::DHCP_MANUAL { 0 } else { 0x4 };
    wr32(a, 92, 0x1 | dhcp | 0x80 | 0x100);
    wr32(a, 96, MTU);
    wr32(a, 100, IF_TYPE_ETHERNET);
    // OperStatus: up (1) or down (2).
    wr32(a, 104, if st.online() { 1 } else { 2 });
    wr32(a, 108, IF_INDEX);
    wr64(a, 184, LINK_SPEED);
    wr64(a, 192, LINK_SPEED);
    wr32(a, 216, 25);
    wr32(a, 220, 25);
    wr64(a, 224, IF_LUID);
    // CompartmentId 1; ConnectionType dedicated (1); TunnelType none.
    wr32(a, 248, 1);
    wr32(a, 268, 1);
    ERROR_SUCCESS
}

// ---- GetAdaptersInfo ---------------------------------------------------------------

/// `IP_ADDR_STRING` (48 bytes): Next, IpAddress[16], IpMask[16], Context.
fn addr_string(p: u64, ip: &str, mask: &str) {
    put(p + 8, 16, ip);
    put(p + 24, 16, mask);
}

/// `IP_ADAPTER_INFO` (704 bytes), IPv4 only.
extern "win64" fn GetAdaptersInfo(out: u64, size: *mut u32) -> u32 {
    let Some(cap) = size_in(size) else { return ERROR_INVALID_PARAMETER };
    let Some(st) = status() else { return ERROR_NO_DATA };
    if cap < 704 || out == 0 {
        size_out(size, 704);
        return ERROR_BUFFER_OVERFLOW;
    }
    // SAFETY: the program gave at least 704 bytes.
    unsafe { core::ptr::write_bytes(out as *mut u8, 0, 704) };
    wr32(out, 8, IF_INDEX);
    put(out + 12, 260, ADAPTER_NAME);
    put(out + 272, 132, DESCRIPTION);
    wr32(out, 404, 6);
    // SAFETY: inside the 704 bytes.
    unsafe { core::ptr::copy_nonoverlapping(st.mac.as_ptr(), (out + 408) as *mut u8, 6) };
    wr32(out, 416, IF_INDEX);
    wr32(out, 420, IF_TYPE_ETHERNET);
    wr32(out, 424, (st.dhcp_state != libfoddi::net::DHCP_MANUAL) as u32);
    let (ip, mask, gw) = match st.ipv4 {
        Some(c) => (
            alloc::format!("{}", c.address),
            alloc::format!("{}", c.netmask),
            alloc::format!("{}", c.gateway),
        ),
        None => ("0.0.0.0".into(), "0.0.0.0".into(), "0.0.0.0".into()),
    };
    wr64(out, 432, out + 440);
    addr_string(out + 440, &ip, &mask);
    addr_string(out + 488, &gw, "255.255.255.255");
    addr_string(out + 536, "", "");
    ERROR_SUCCESS
}

// ---- Routes and interfaces ---------------------------------------------------------

/// `GetBestRoute`: a `MIB_IPFORWARDROW` (14 DWORDs) for IPv4 `dest`
/// (network order): on the local network directly, else via the gateway.
extern "win64" fn GetBestRoute(dest: u32, _source: u32, row: u64) -> u32 {
    if row == 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(c) = status().and_then(|s| s.ipv4) else { return ERROR_NO_DATA };
    let d = u32::from_be(dest);
    let local = d & c.netmask.0 == c.address.0 & c.netmask.0;
    let (net, mask, hop, kind) = if local {
        (c.address.0 & c.netmask.0, c.netmask.0, d, 3)
    } else if c.gateway.0 != 0 {
        (0, 0, c.gateway.0, 4)
    } else {
        return ERROR_NO_DATA;
    };
    // SAFETY: the program passes a 56-byte row.
    unsafe { core::ptr::write_bytes(row as *mut u8, 0, 56) };
    wr32(row, 0, net.to_be());
    wr32(row, 4, mask.to_be());
    wr32(row, 12, hop.to_be());
    wr32(row, 16, IF_INDEX);
    // Type direct (3) or indirect (4); protocol: from the network (3).
    wr32(row, 20, kind);
    wr32(row, 24, 3);
    wr32(row, 36, 25);
    ERROR_SUCCESS
}

extern "win64" fn GetBestInterface(dest: u32, index: *mut u32) -> u32 {
    if index.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut row = [0u32; 14];
    let r = GetBestRoute(dest, 0, row.as_mut_ptr() as u64);
    if r == ERROR_SUCCESS {
        // SAFETY: checked non-null.
        unsafe { index.write_unaligned(row[4]) };
    }
    r
}

extern "win64" fn GetNumberOfInterfaces(count: *mut u32) -> u32 {
    if count.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    // SAFETY: checked non-null.
    unsafe { count.write_unaligned(1) };
    ERROR_SUCCESS
}

/// `GetIfTable2`: a `MIB_IF_TABLE2` (NumEntries, then `MIB_IF_ROW2`
/// entries of 1352 bytes at offset 8) that `FreeMibTable` frees.
extern "win64" fn GetIfTable2(table: *mut u64) -> u32 {
    if table.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(net) = super::winsock::net() else { return ERROR_NOT_SUPPORTED };
    let (Ok(st), Ok(c)) = (net.status(), net.counters()) else { return ERROR_NOT_SUPPORTED };
    let t = HEAP.alloc(8 + 1352) as u64;
    if t == 0 {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    // SAFETY: just allocated.
    unsafe { core::ptr::write_bytes(t as *mut u8, 0, 8 + 1352) };
    wr32(t, 0, 1);
    let r = t + 8;
    wr64(r, 0, IF_LUID);
    wr32(r, 8, IF_INDEX);
    for (i, u) in FRIENDLY_NAME.encode_utf16().enumerate() {
        wr16(r + 28, 2 * i as u64, u);
    }
    for (i, u) in DESCRIPTION.encode_utf16().enumerate() {
        wr16(r + 542, 2 * i as u64, u);
    }
    wr32(r, 1056, 6);
    // SAFETY: inside the row.
    unsafe {
        core::ptr::copy_nonoverlapping(st.mac.as_ptr(), (r + 1060) as *mut u8, 6);
        core::ptr::copy_nonoverlapping(st.mac.as_ptr(), (r + 1092) as *mut u8, 6);
    }
    wr32(r, 1124, MTU);
    wr32(r, 1128, IF_TYPE_ETHERNET);
    // MediaType 802.3 (0), PhysicalMediumType 802.3 (14), AccessType
    // broadcast (2); InterfaceAndOperStatusFlags: HardwareInterface,
    // ConnectorPresent.
    wr32(r, 1140, 14);
    wr32(r, 1144, 2);
    // SAFETY: inside the row.
    unsafe { ((r + 1152) as *mut u8).write(0x1 | 0x8) };
    let up = c.online;
    wr32(r, 1156, if up { 1 } else { 2 });
    wr32(r, 1160, 1);
    // MediaConnectState: connected (1) or disconnected (2).
    wr32(r, 1164, if up { 1 } else { 2 });
    wr32(r, 1184, 1);
    wr64(r, 1192, LINK_SPEED);
    wr64(r, 1200, LINK_SPEED);
    wr64(r, 1208, c.rx_bytes);
    wr64(r, 1216, c.rx_frames);
    wr64(r, 1256, c.rx_bytes);
    wr64(r, 1280, c.tx_bytes);
    wr64(r, 1288, c.tx_frames);
    wr64(r, 1320, c.tx_bytes);
    // SAFETY: checked non-null.
    unsafe { table.write_unaligned(t) };
    ERROR_SUCCESS
}

extern "win64" fn FreeMibTable(table: u64) {
    if table != 0 {
        HEAP.free(table as *mut u8);
    }
}

/// `GetNetworkParams`: a `FIXED_INFO` (600 bytes) with the computer's
/// name and the first DNS server.
extern "win64" fn GetNetworkParams(out: u64, size: *mut u32) -> u32 {
    let Some(cap) = size_in(size) else { return ERROR_INVALID_PARAMETER };
    if cap < 600 || out == 0 {
        size_out(size, 600);
        return ERROR_BUFFER_OVERFLOW;
    }
    // SAFETY: the program gave at least 600 bytes.
    unsafe { core::ptr::write_bytes(out as *mut u8, 0, 600) };
    let host: String = crate::env::COMPUTER_NAME.to_ascii_lowercase();
    put(out, 132, &host);
    let dns = status()
        .and_then(|s| s.dns.iter().flatten().find(|d| matches!(d, IpAddr::V4(_))).copied())
        .map(|d| alloc::format!("{d}"))
        .unwrap_or_default();
    wr64(out, 264, out + 272);
    addr_string(out + 272, &dns, "");
    // NodeType: hybrid (8); EnableDns.
    wr32(out, 320, 8);
    wr32(out, 592, 1);
    ERROR_SUCCESS
}
