//! Checksums and name hashing: CRC-32C (the Castagnoli polynomial, as in
//! RFC 3720) for every block, SipHash-2-4 (Aumasson and Bernstein) for
//! directory entries, keyed per volume so that nobody can prepare names
//! that all land on the same hash.

const POLY: u32 = 0x82f6_3b78;

/// Tables for eight bytes at a time.
static TABLES: [[u32; 256]; 8] = tables();

const fn tables() -> [[u32; 256]; 8] {
    let mut t = [[0u32; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { c >> 1 ^ POLY } else { c >> 1 };
            k += 1;
        }
        t[0][i] = c;
        i += 1;
    }
    let mut n = 1;
    while n < 8 {
        let mut i = 0;
        while i < 256 {
            t[n][i] = t[n - 1][i] >> 8 ^ t[0][(t[n - 1][i] & 0xff) as usize];
            i += 1;
        }
        n += 1;
    }
    t
}

pub fn crc32c(data: &[u8]) -> u32 {
    let mut c = !0u32;
    let mut words = data.chunks_exact(8);
    for w in &mut words {
        let lo = u32::from_le_bytes([w[0], w[1], w[2], w[3]]) ^ c;
        let at = |t: usize, v: u32| TABLES[t][(v & 0xff) as usize];
        c = at(7, lo)
            ^ at(6, lo >> 8)
            ^ at(5, lo >> 16)
            ^ at(4, lo >> 24)
            ^ at(3, w[4] as u32)
            ^ at(2, w[5] as u32)
            ^ at(1, w[6] as u32)
            ^ at(0, w[7] as u32);
    }
    for &b in words.remainder() {
        c = c >> 8 ^ TABLES[0][((c ^ b as u32) & 0xff) as usize];
    }
    !c
}

fn round(v: &mut [u64; 4]) {
    v[0] = v[0].wrapping_add(v[1]);
    v[1] = v[1].rotate_left(13) ^ v[0];
    v[0] = v[0].rotate_left(32);
    v[2] = v[2].wrapping_add(v[3]);
    v[3] = v[3].rotate_left(16) ^ v[2];
    v[0] = v[0].wrapping_add(v[3]);
    v[3] = v[3].rotate_left(21) ^ v[0];
    v[2] = v[2].wrapping_add(v[1]);
    v[1] = v[1].rotate_left(17) ^ v[2];
    v[2] = v[2].rotate_left(32);
}

/// SipHash-2-4 of the bytes `data` yields.
pub fn siphash(key: &[u8; 16], data: impl Iterator<Item = u8>) -> u64 {
    let k0 = u64::from_le_bytes(key[..8].try_into().unwrap());
    let k1 = u64::from_le_bytes(key[8..].try_into().unwrap());
    let mut v = [
        k0 ^ 0x736f_6d65_7073_6575,
        k1 ^ 0x646f_7261_6e64_6f6d,
        k0 ^ 0x6c79_6765_6e65_7261,
        k1 ^ 0x7465_6462_7974_6573,
    ];
    let mut word = 0u64;
    let mut n = 0u64;
    for b in data {
        word |= (b as u64) << (8 * (n % 8));
        n += 1;
        if n.is_multiple_of(8) {
            v[3] ^= word;
            round(&mut v);
            round(&mut v);
            v[0] ^= word;
            word = 0;
        }
    }
    word |= n << 56;
    v[3] ^= word;
    round(&mut v);
    round(&mut v);
    v[0] ^= word;
    v[2] ^= 0xff;
    for _ in 0..4 {
        round(&mut v);
    }
    v[0] ^ v[1] ^ v[2] ^ v[3]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_vectors() {
        // RFC 3720, appendix B.4, and the usual check string.
        assert_eq!(crc32c(&[0u8; 32]), 0x8a91_36aa);
        assert_eq!(crc32c(&[0xffu8; 32]), 0x62a8_ab43);
        assert_eq!(crc32c(b"123456789"), 0xe306_9283);
    }

    #[test]
    fn siphash_vectors() {
        // The reference vectors: key 00..0f, messages of 0, 1 and 15 bytes.
        let key: [u8; 16] = core::array::from_fn(|i| i as u8);
        assert_eq!(siphash(&key, 0..0), 0x726f_db47_dd0e_0e31);
        assert_eq!(siphash(&key, 0..1), 0x74f8_39c5_93dc_67fd);
        assert_eq!(siphash(&key, 0..15), 0xa129_ca61_49be_45e5);
    }
}
