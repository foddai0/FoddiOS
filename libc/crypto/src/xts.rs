//! XTS-AES-256 (IEEE 1619, NIST SP 800-38E) for data on a disk: a sector is
//! encrypted in place, under a key and the sector's number.
//!
//! AES runs on eight blocks at a time, bit-sliced: bit `b` of the 128 bytes
//! is kept in one `u128` (a plane), so that the S-box is a circuit of
//! logic gates and nothing depends on a table index or a branch chosen by
//! the data. The circuit is the one of Boyar and Peralta, "A new
//! combinational logic minimization technique with applications to
//! cryptology" (SEA 2010; https://eprint.iacr.org/2009/191, CC BY),
//! rewritten in Rust with some gates merged. The tests compare it with the S-box of [`crate::aes`],
//! which is computed from its definition.
//!
//! XTS hides what a sector holds. It does not detect that somebody changed
//! it, and it shows that a sector was written again with the same data.

use crate::aes::Aes;
use crate::wipe;

/// The size of a data unit, a sector of the disk.
pub const SECTOR: usize = 512;
/// The size of the key: one half for the data, one for the sector numbers.
pub const KEY: usize = 64;

const ROUNDS: usize = 14;
/// Bytes worked on together.
const WIDE: usize = 128;

type Planes = [u128; 8];

/// `v` in each of the eight 16-bit lanes, one for each block.
const fn lanes(v: u16) -> u128 {
    v as u128 * 0x0001_0001_0001_0001_0001_0001_0001_0001
}

/// Transposes an 8 by 8 matrix of bits: bit `b` of byte `i` becomes bit
/// `i` of byte `b`. Doing it twice changes nothing. The two corner blocks
/// off the diagonal change places, for blocks of 1, 2 and 4 bits.
fn transpose(mut x: u64) -> u64 {
    for (apart, corner) in
        [(7, 0x00aa_00aa_00aa_00aa), (14, 0x0000_cccc_0000_cccc), (28, 0x0000_0000_f0f0_f0f0)]
    {
        let differ = (x ^ (x >> apart)) & corner;
        x ^= differ | (differ << apart);
    }
    x
}

fn slice(data: &[u8; WIDE]) -> Planes {
    let mut p = [0; 8];
    for (i, w) in data.as_chunks::<8>().0.iter().enumerate() {
        for (plane, bits) in p.iter_mut().zip(transpose(u64::from_le_bytes(*w)).to_le_bytes()) {
            *plane |= (bits as u128) << (8 * i);
        }
    }
    p
}

fn unslice(p: &Planes, data: &mut [u8; WIDE]) {
    for (i, w) in data.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        let bits = core::array::from_fn(|b| (p[b] >> (8 * i)) as u8);
        *w = transpose(u64::from_le_bytes(bits)).to_le_bytes();
    }
}

/// The S-box on all 128 bytes. The paper counts bits from the highest.
fn sub_bytes(p: &mut Planes) {
    let [x7, x6, x5, x4, x3, x2, x1, x0] = *p;
    // The linear layer in front.
    let y14 = x3 ^ x5;
    let y13 = x0 ^ x6;
    let y9 = x0 ^ x3;
    let y8 = x0 ^ x5;
    let t0 = x1 ^ x2;
    let y1 = t0 ^ x7;
    let y4 = y1 ^ x3;
    let y12 = y13 ^ y14;
    let y2 = y1 ^ x0;
    let y5 = y1 ^ x6;
    let y3 = y5 ^ y8;
    let t1 = x4 ^ y12;
    let y15 = t1 ^ x5;
    let y20 = t1 ^ x1;
    let y6 = y15 ^ x7;
    let y10 = y15 ^ t0;
    let y11 = y20 ^ y9;
    let y7 = x7 ^ y11;
    let y17 = y10 ^ y11;
    let y19 = y10 ^ y8;
    let y16 = t0 ^ y11;
    let y21 = y13 ^ y16;
    let y18 = x0 ^ y16;
    // The inverse in GF(2^8), through GF(2^4).
    let t2 = y12 & y15;
    let t4 = (y3 & y6) ^ t2;
    let t6 = (y4 & x7) ^ t2;
    let t7 = y13 & y16;
    let t9 = (y5 & y1) ^ t7;
    let t11 = (y2 & y7) ^ t7;
    let t12 = y9 & y11;
    let t14 = (y14 & y17) ^ t12;
    let t16 = (y8 & y10) ^ t12;
    let t21 = t4 ^ t14 ^ y20;
    let t22 = t6 ^ t16 ^ y19;
    let t23 = t9 ^ t14 ^ y21;
    let t24 = t11 ^ t16 ^ y18;
    let t25 = t21 ^ t22;
    let t26 = t21 & t23;
    let t27 = t24 ^ t26;
    let t29 = (t25 & t27) ^ t22;
    let t30 = t23 ^ t24;
    let t31 = t22 ^ t26;
    let t33 = (t31 & t30) ^ t24;
    let t34 = t23 ^ t33;
    let t35 = t27 ^ t33;
    let t36 = t24 & t35;
    let t37 = t36 ^ t34;
    let t38 = t27 ^ t36;
    let t40 = t25 ^ (t29 & t38);
    let t41 = t40 ^ t37;
    let t42 = t29 ^ t33;
    let t43 = t29 ^ t40;
    let t44 = t33 ^ t37;
    let t45 = t42 ^ t41;
    let z0 = t44 & y15;
    let z1 = t37 & y6;
    let z2 = t33 & x7;
    let z3 = t43 & y16;
    let z4 = t40 & y1;
    let z5 = t29 & y7;
    let z6 = t42 & y11;
    let z7 = t45 & y17;
    let z8 = t41 & y10;
    let z9 = t44 & y12;
    let z10 = t37 & y3;
    let z11 = t33 & y4;
    let z12 = t43 & y13;
    let z13 = t40 & y5;
    let z14 = t29 & y2;
    let z15 = t42 & y9;
    let z16 = t45 & y14;
    let z17 = t41 & y8;
    // The linear layer behind, with the affine map.
    let t46 = z15 ^ z16;
    let t47 = z10 ^ z11;
    let t48 = z5 ^ z13;
    let t49 = z9 ^ z10;
    let t50 = z2 ^ z12;
    let t51 = z2 ^ z5;
    let t52 = z7 ^ z8;
    let t53 = z0 ^ z3;
    let t54 = z6 ^ z7;
    let t55 = z16 ^ z17;
    let t56 = z12 ^ t48;
    let t57 = t50 ^ t53;
    let t58 = z4 ^ t46;
    let t59 = z3 ^ t54;
    let t60 = t46 ^ t57;
    let t61 = z14 ^ t57;
    let t62 = t52 ^ t58;
    let t63 = t49 ^ t58;
    let t64 = z4 ^ t59;
    let t65 = t61 ^ t62;
    let t66 = z1 ^ t63;
    let t67 = t64 ^ t65;
    let s3 = t53 ^ t66;
    *p = [
        !(t48 ^ t60),
        !(t56 ^ t62),
        t47 ^ t65,
        t51 ^ t66,
        s3,
        !(t55 ^ t67),
        !(t64 ^ s3),
        t59 ^ t63,
    ];
}

/// Undoes the affine map of the S-box (FIPS 197, 5.1.1 and 5.3.2): adds
/// 0x63, then each bit is the sum of the bits 2, 5 and 7 places above it.
fn undo_affine(p: &mut Planes) {
    for (b, plane) in p.iter_mut().enumerate() {
        if 0x63 >> b & 1 == 1 {
            *plane = !*plane;
        }
    }
    *p = core::array::from_fn(|b| p[(b + 2) % 8] ^ p[(b + 5) % 8] ^ p[(b + 7) % 8]);
}

/// The inverse S-box as FIPS 197 defines it: the affine map undone, then
/// the inverse in GF(2^8). The S-box is that inverse and then the affine
/// map, so running it and undoing the map leaves the inverse alone.
fn inv_sub_bytes(p: &mut Planes) {
    undo_affine(p);
    sub_bytes(p);
    undo_affine(p);
}

/// Row r of each block rotates left by r columns, or right for `back`.
fn shift_rows(p: &mut Planes, back: bool) {
    for x in p {
        let mut out = *x & lanes(0x1111);
        for r in 1..4u32 {
            let row = *x & (lanes(0x1111) << r);
            let by = if back { 16 - 4 * r } else { 4 * r };
            // The columns that stay in their block, and those that wrap.
            let low = lanes(((1u32 << by) - 1) as u16);
            out |= ((row & !low) >> by) | ((row & low) << (16 - by));
        }
        *x = out;
    }
}

/// Byte i + 1 (or i + 2) of its column, in the place of byte i.
fn next1(x: u128) -> u128 {
    ((x >> 1) & lanes(0x7777)) | ((x & lanes(0x1111)) << 3)
}
fn next2(x: u128) -> u128 {
    ((x >> 2) & lanes(0x3333)) | ((x & lanes(0x3333)) << 2)
}

/// Every byte times x in GF(2^8).
fn xtime(p: &Planes) -> Planes {
    [p[7], p[0] ^ p[7], p[1], p[2] ^ p[7], p[3] ^ p[7], p[4], p[5], p[6]]
}

fn mix_columns(p: &mut Planes) {
    // 2a + 3b + c + d = 2(a + b) + b + (c + d).
    let ab: Planes = core::array::from_fn(|b| p[b] ^ next1(p[b]));
    let twice = xtime(&ab);
    for b in 0..8 {
        p[b] = twice[b] ^ next1(p[b]) ^ next2(ab[b]);
    }
}

fn inv_mix_columns(p: &mut Planes) {
    // The inverse matrix is the forward one times {04}x^2 + {05}: add
    // 4(a + c) to both a and c, 4(b + d) to both b and d, then mix.
    let ac: Planes = core::array::from_fn(|b| p[b] ^ next2(p[b]));
    let four = xtime(&xtime(&ac));
    for b in 0..8 {
        p[b] ^= four[b];
    }
    mix_columns(p);
}

fn add_key(p: &mut Planes, k: &Planes) {
    for (x, k) in p.iter_mut().zip(k) {
        *x ^= k;
    }
}

/// An expanded AES-256 key, sliced.
struct Wide([Planes; ROUNDS + 1]);

impl Drop for Wide {
    fn drop(&mut self) {
        for p in self.0.iter_mut().flatten() {
            // SAFETY: a valid, exclusive reference; volatile, so that the
            // compiler keeps the write.
            unsafe { core::ptr::write_volatile(p, 0) };
        }
    }
}

impl Wide {
    fn new(key: &[u8]) -> Wide {
        let aes = Aes::new(key);
        let mut wide = [0u8; WIDE];
        let keys = core::array::from_fn(|r| {
            for block in wide.chunks_exact_mut(16) {
                block.copy_from_slice(&aes.round_key(r));
            }
            slice(&wide)
        });
        wipe(&mut wide);
        Wide(keys)
    }

    fn encrypt(&self, data: &mut [u8; WIDE]) {
        let mut p = slice(data);
        add_key(&mut p, &self.0[0]);
        for r in 1..=ROUNDS {
            sub_bytes(&mut p);
            shift_rows(&mut p, false);
            if r != ROUNDS {
                mix_columns(&mut p);
            }
            add_key(&mut p, &self.0[r]);
        }
        unslice(&p, data);
    }

    fn decrypt(&self, data: &mut [u8; WIDE]) {
        let mut p = slice(data);
        add_key(&mut p, &self.0[ROUNDS]);
        for r in (0..ROUNDS).rev() {
            shift_rows(&mut p, true);
            inv_sub_bytes(&mut p);
            add_key(&mut p, &self.0[r]);
            if r != 0 {
                inv_mix_columns(&mut p);
            }
        }
        unslice(&p, data);
    }
}

/// The key of encrypted sectors, expanded.
pub struct Xts {
    data: Wide,
    numbers: Wide,
}

impl Xts {
    /// `None` when both halves of the key are the same, which the standard
    /// forbids.
    pub fn new(key: &[u8; KEY]) -> Option<Xts> {
        let (data, numbers) = key.split_at(KEY / 2);
        if crate::ct_eq(data, numbers) {
            return None;
        }
        Some(Xts { data: Wide::new(data), numbers: Wide::new(numbers) })
    }

    fn run(&self, mut sector: u64, data: &mut [u8], cipher: impl Fn(&mut [u8; WIDE])) {
        assert!(data.len().is_multiple_of(SECTOR), "XTS works on whole sectors");
        // The numbers of eight sectors are encrypted together too.
        for group in data.chunks_mut(8 * SECTOR) {
            let mut numbers = [0u8; WIDE];
            for n in numbers.as_chunks_mut::<16>().0 {
                n[..8].copy_from_slice(&sector.to_le_bytes());
                sector = sector.wrapping_add(1);
            }
            self.numbers.encrypt(&mut numbers);
            for (unit, number) in
                group.as_chunks_mut::<SECTOR>().0.iter_mut().zip(numbers.as_chunks::<16>().0)
            {
                let mut tweak = u128::from_le_bytes(*number);
                for wide in unit.as_chunks_mut::<WIDE>().0 {
                    let mut mask = [0u8; WIDE];
                    for m in mask.as_chunks_mut::<16>().0 {
                        *m = tweak.to_le_bytes();
                        // Times x in GF(2^128).
                        tweak = (tweak << 1) ^ ((tweak >> 127) * 0x87);
                    }
                    let add =
                        |d: &mut [u8; WIDE]| d.iter_mut().zip(&mask).for_each(|(d, m)| *d ^= m);
                    add(wide);
                    cipher(wide);
                    add(wide);
                }
            }
        }
    }

    /// Encrypts whole sectors in place; `sector` is the number of the first.
    pub fn encrypt(&self, sector: u64, data: &mut [u8]) {
        self.run(sector, data, |w| self.data.encrypt(w));
    }

    /// Decrypts whole sectors in place; `sector` is the number of the first.
    pub fn decrypt(&self, sector: u64, data: &mut [u8]) {
        self.run(sector, data, |w| self.data.decrypt(w));
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::hash::{Hash, Sha256};
    use crate::testutil::hex;
    use std::vec::Vec;

    /// First sector, and SHA-256 of three sectors encrypted from there.
    const EXPECTED: [(u64, &str); 3] = [
        (0, "ce5ef0783d98563e35c54349c0502a765ffa455a5aedff12b7d6297537363f08"),
        (1, "d9556819d843bc38315df9a46664eda55bb0b73518cdf4f852bc0da2374aa56b"),
        (0x12_3456_789a, "55f7cc465ab114c90119eea77c6fca36dd130059c626523409278802b12c050a"),
    ];

    /// A key counted up from `start`: made here, no key is in the sources.
    fn key(start: u8) -> [u8; KEY] {
        core::array::from_fn(|i| start.wrapping_add(i as u8))
    }

    #[test]
    fn same_as_aes_block_by_block() {
        let k = key(9);
        let wide_aes = Wide::new(&k[..32]);
        let aes = Aes::new(&k[..32]);
        // Every value of a byte goes through both S-boxes.
        for round in 0..64u8 {
            let plain: [u8; WIDE] =
                core::array::from_fn(|i| (i as u8).wrapping_mul(2).wrapping_add(round));
            let mut wide = plain;
            wide_aes.encrypt(&mut wide);
            for (i, b) in plain.as_chunks::<16>().0.iter().enumerate() {
                let mut one = *b;
                aes.encrypt_block(&mut one);
                assert_eq!(one, wide[16 * i..16 * i + 16]);
            }
            wide_aes.decrypt(&mut wide);
            assert_eq!(wide, plain);
            let mut back = plain;
            wide_aes.decrypt(&mut back);
            for (i, b) in plain.as_chunks::<16>().0.iter().enumerate() {
                let mut one = *b;
                aes.decrypt_block(&mut one);
                assert_eq!(one, back[16 * i..16 * i + 16]);
            }
        }
    }

    /// The expected values were made with OpenSSL 3.0.
    #[test]
    fn same_as_openssl() {
        let xts = Xts::new(&key(0)).unwrap();
        let plain: Vec<u8> = (0..3 * SECTOR).map(|i| (i * 7 + i / 256) as u8).collect();
        for (sector, expected) in EXPECTED {
            let mut data = plain.clone();
            xts.encrypt(sector, &mut data);
            let mut digest = [0u8; 32];
            Sha256::digest(&data, &mut digest);
            assert_eq!(digest[..], hex(expected)[..], "sector {sector}");
            xts.decrypt(sector, &mut data);
            assert_eq!(data, plain);
        }
    }

    #[test]
    fn sectors_do_not_look_alike() {
        let xts = Xts::new(&key(1)).unwrap();
        let mut data = [0u8; 2 * SECTOR];
        xts.encrypt(5, &mut data);
        assert_ne!(data[..SECTOR], data[SECTOR..]);
        assert_ne!(data[..16], data[16..32]);
        // A sector is the same wherever its run starts.
        let mut one = [0u8; SECTOR];
        xts.encrypt(6, &mut one);
        assert_eq!(one, data[SECTOR..]);
    }

    #[test]
    fn halves_must_differ() {
        assert!(Xts::new(&[7; KEY]).is_none());
    }
}
