//! Byte-level helpers for network headers (all fields big endian).

pub fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

pub fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

pub fn put16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_be_bytes());
}

pub fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_be_bytes());
}

/// Adds bytes to a running ones'-complement sum (RFC 1071).
pub fn sum(mut acc: u32, data: &[u8]) -> u32 {
    let mut chunks = data.chunks_exact(2);
    for c in &mut chunks {
        acc += u16::from_be_bytes([c[0], c[1]]) as u32;
    }
    if let [last] = chunks.remainder() {
        acc += (*last as u32) << 8;
    }
    acc
}

/// Folds a running sum into the final Internet checksum.
pub fn finish(mut acc: u32) -> u16 {
    while acc >> 16 != 0 {
        acc = (acc & 0xffff) + (acc >> 16);
    }
    !(acc as u16)
}

pub fn checksum(data: &[u8]) -> u16 {
    finish(sum(0, data))
}

/// Sum of the IPv4 pseudo-header used by UDP and TCP checksums.
pub fn pseudo(src: u32, dst: u32, proto: u8, len: usize) -> u32 {
    let mut acc = 0;
    acc = sum(acc, &src.to_be_bytes());
    acc = sum(acc, &dst.to_be_bytes());
    acc + proto as u32 + len as u32
}

/// Sequence-number comparison with wrap-around: true if `a` is before `b`.
pub fn seq_lt(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) < 0
}

pub fn seq_le(a: u32, b: u32) -> bool {
    a == b || seq_lt(a, b)
}

/// An address of either family: IPv6, or IPv4 mapped as `::ffff:a.b.c.d`
/// (RFC 4291 section 2.5.5.2), so sockets and DNS servers need one type.
pub type Addr = [u8; 16];

pub const UNSPECIFIED: Addr = [0; 16];

pub fn v4_mapped(ip: u32) -> Addr {
    let mut a = [0u8; 16];
    a[10] = 0xff;
    a[11] = 0xff;
    a[12..].copy_from_slice(&ip.to_be_bytes());
    a
}

/// The IPv4 address inside a mapped address.
pub fn as_v4(a: &Addr) -> Option<u32> {
    (a[..10] == [0; 10] && a[10] == 0xff && a[11] == 0xff).then(|| be32(a, 12))
}

pub fn addr_at(b: &[u8], at: usize) -> Addr {
    let mut a = [0u8; 16];
    a.copy_from_slice(&b[at..at + 16]);
    a
}

pub fn is_link_local(a: &Addr) -> bool {
    a[0] == 0xfe && a[1] & 0xc0 == 0x80
}

pub fn is_multicast(a: &Addr) -> bool {
    a[0] == 0xff
}

/// The solicited-node multicast group of `a` (ff02::1:ffXX:XXXX).
pub fn solicited_node(a: &Addr) -> Addr {
    let mut m = [0u8; 16];
    m[0] = 0xff;
    m[1] = 0x02;
    m[11] = 0x01;
    m[12] = 0xff;
    m[13..].copy_from_slice(&a[13..]);
    m
}

/// The Ethernet address IPv6 multicast `a` maps to (RFC 2464): 33:33 and
/// the group's last four bytes.
pub fn multicast_mac(a: &Addr) -> [u8; 6] {
    [0x33, 0x33, a[12], a[13], a[14], a[15]]
}

/// True if the first `len` bits of `a` and `b` agree.
pub fn same_prefix(a: &Addr, b: &Addr, len: u8) -> bool {
    let len = len.min(128) as usize;
    let (bytes, bits) = (len / 8, len % 8);
    if a[..bytes] != b[..bytes] {
        return false;
    }
    bits == 0 || (a[bytes] ^ b[bytes]) >> (8 - bits) == 0
}

/// Sum of the IPv6 pseudo-header (RFC 8200 section 8.1).
pub fn pseudo6(src: &Addr, dst: &Addr, next: u8, len: usize) -> u32 {
    let mut acc = sum(0, src);
    acc = sum(acc, dst);
    acc + (len as u32 >> 16) + (len as u32 & 0xffff) + next as u32
}

pub fn put_addr(b: &mut [u8], at: usize, a: &Addr) {
    b[at..at + 16].copy_from_slice(a);
}
