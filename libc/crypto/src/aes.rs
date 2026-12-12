//! AES-128 encryption (FIPS 197) and AES-CMAC (RFC 4493, NIST SP 800-38B).
//!
//! Only the forward cipher is here: CMAC (and the counter modes that may
//! follow) never decrypt blocks. The S-box is a 256-byte table, with no
//! larger lookup tables, which keeps what timing can reveal small; it is
//! not a constant-time implementation. Used for SMB 3 message signing.

const fn xtime(x: u8) -> u8 {
    (x << 1) ^ if x & 0x80 != 0 { 0x1b } else { 0 }
}

/// Multiplication in GF(2^8) modulo x^8 + x^4 + x^3 + x + 1.
const fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0;
    while b != 0 {
        if b & 1 != 0 {
            p ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    p
}

/// The S-box, computed from its definition: the multiplicative inverse
/// followed by the affine transformation.
const fn sbox() -> [u8; 256] {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        // The inverse is x^254.
        let x = i as u8;
        let mut inv = 1u8;
        let mut k = 0;
        while k < 254 {
            inv = gmul(inv, x);
            k += 1;
        }
        let b = inv;
        t[i] = b ^ b.rotate_left(1) ^ b.rotate_left(2) ^ b.rotate_left(3) ^ b.rotate_left(4) ^ 0x63;
        i += 1;
    }
    t
}

static SBOX: [u8; 256] = sbox();

/// An AES-128 key, expanded.
#[derive(Clone)]
pub struct Aes128 {
    round_keys: [[u8; 16]; 11],
}

impl Aes128 {
    pub fn new(key: &[u8; 16]) -> Aes128 {
        let mut w = [[0u8; 4]; 44];
        for (i, word) in w.iter_mut().take(4).enumerate() {
            word.copy_from_slice(&key[i * 4..i * 4 + 4]);
        }
        let mut rcon = 1u8;
        for i in 4..44 {
            let mut t = w[i - 1];
            if i % 4 == 0 {
                t = [
                    SBOX[t[1] as usize] ^ rcon,
                    SBOX[t[2] as usize],
                    SBOX[t[3] as usize],
                    SBOX[t[0] as usize],
                ];
                rcon = xtime(rcon);
            }
            for k in 0..4 {
                w[i][k] = w[i - 4][k] ^ t[k];
            }
        }
        let mut round_keys = [[0u8; 16]; 11];
        for (r, rk) in round_keys.iter_mut().enumerate() {
            for c in 0..4 {
                rk[c * 4..c * 4 + 4].copy_from_slice(&w[r * 4 + c]);
            }
        }
        Aes128 { round_keys }
    }

    /// Encrypts one block in place.
    pub fn encrypt(&self, block: &mut [u8; 16]) {
        let add = |b: &mut [u8; 16], k: &[u8; 16]| {
            for (x, y) in b.iter_mut().zip(k) {
                *x ^= y;
            }
        };
        add(block, &self.round_keys[0]);
        for round in 1..=10 {
            // SubBytes and ShiftRows: byte (row r, column c) is at index
            // 4c + r and comes from column c + r.
            let mut s = [0u8; 16];
            for c in 0..4 {
                for r in 0..4 {
                    s[4 * c + r] = SBOX[block[4 * ((c + r) % 4) + r] as usize];
                }
            }
            if round < 10 {
                // MixColumns.
                for c in 0..4 {
                    let col = [s[4 * c], s[4 * c + 1], s[4 * c + 2], s[4 * c + 3]];
                    let all = col[0] ^ col[1] ^ col[2] ^ col[3];
                    for r in 0..4 {
                        s[4 * c + r] = col[r] ^ all ^ xtime(col[r] ^ col[(r + 1) % 4]);
                    }
                }
            }
            *block = s;
            add(block, &self.round_keys[round]);
        }
    }
}

impl Drop for Aes128 {
    fn drop(&mut self) {
        for rk in self.round_keys.iter_mut() {
            crate::wipe(rk);
        }
    }
}

/// Doubling in GF(2^128) for the CMAC subkeys.
fn double(b: &[u8; 16]) -> [u8; 16] {
    let mut out = [0u8; 16];
    let mut carry = 0;
    for i in (0..16).rev() {
        out[i] = b[i] << 1 | carry;
        carry = b[i] >> 7;
    }
    if carry != 0 {
        out[15] ^= 0x87;
    }
    out
}

/// AES-CMAC with incremental input.
pub struct Cmac {
    aes: Aes128,
    state: [u8; 16],
    /// The last block seen, kept back until more data or the end.
    buf: [u8; 16],
    len: usize,
}

impl Cmac {
    pub fn new(key: &[u8; 16]) -> Cmac {
        Cmac { aes: Aes128::new(key), state: [0; 16], buf: [0; 16], len: 0 }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            if self.len == 16 {
                // More data follows, so the kept block is not the last.
                for (s, b) in self.state.iter_mut().zip(&self.buf) {
                    *s ^= b;
                }
                self.aes.encrypt(&mut self.state);
                self.len = 0;
            }
            let n = (16 - self.len).min(data.len());
            self.buf[self.len..self.len + n].copy_from_slice(&data[..n]);
            self.len += n;
            data = &data[n..];
        }
    }

    pub fn finish(mut self) -> [u8; 16] {
        let mut l = [0u8; 16];
        self.aes.encrypt(&mut l);
        let k1 = double(&l);
        let last = if self.len == 16 {
            k1
        } else {
            self.buf[self.len] = 0x80;
            self.buf[self.len + 1..].fill(0);
            double(&k1)
        };
        for (s, (b, l)) in self.state.iter_mut().zip(self.buf.iter().zip(&last)) {
            *s ^= b ^ l;
        }
        self.aes.encrypt(&mut self.state);
        self.state
    }

    /// The MAC of `data` in one call.
    pub fn mac(key: &[u8; 16], data: &[u8]) -> [u8; 16] {
        let mut c = Cmac::new(key);
        c.update(data);
        c.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::hex;

    fn arr(s: &str) -> [u8; 16] {
        hex(s).try_into().unwrap()
    }

    #[test]
    fn sbox_values() {
        // FIPS 197, figure 7.
        assert_eq!(SBOX[0x00], 0x63);
        assert_eq!(SBOX[0x01], 0x7c);
        assert_eq!(SBOX[0x53], 0xed);
        assert_eq!(SBOX[0xff], 0x16);
    }

    #[test]
    fn fips197_appendix_c1() {
        let aes = Aes128::new(&arr("000102030405060708090a0b0c0d0e0f"));
        let mut block = arr("00112233445566778899aabbccddeeff");
        aes.encrypt(&mut block);
        assert_eq!(block, arr("69c4e0d86a7b0430d8cdb78070b4c55a"));
    }

    #[test]
    fn fips197_appendix_b() {
        let aes = Aes128::new(&arr("2b7e151628aed2a6abf7158809cf4f3c"));
        let mut block = arr("3243f6a8885a308d313198a2e0370734");
        aes.encrypt(&mut block);
        assert_eq!(block, arr("3925841d02dc09fbdc118597196a0b32"));
    }

    #[test]
    fn rfc4493_cmac() {
        let key = arr("2b7e151628aed2a6abf7158809cf4f3c");
        let msg = hex("6bc1bee22e409f96e93d7e117393172a ae2d8a571e03ac9c9eb76fac45af8e51
             30c81c46a35ce411e5fbc1191a0a52ef f69f2445df4f9b17ad2b417be66c3710");
        assert_eq!(Cmac::mac(&key, &[]), arr("bb1d6929e95937287fa37d129b756746"));
        assert_eq!(Cmac::mac(&key, &msg[..16]), arr("070a16b46b4d4144f79bdd9dd04a287c"));
        assert_eq!(Cmac::mac(&key, &msg[..40]), arr("dfa66747de9ae63030ca32611497c827"));
        assert_eq!(Cmac::mac(&key, &msg), arr("51f0bebf7e3b9d92fc49741779363cfe"));
        // Fed in pieces.
        let mut c = Cmac::new(&key);
        for part in msg[..40].chunks(7) {
            c.update(part);
        }
        assert_eq!(c.finish(), arr("dfa66747de9ae63030ca32611497c827"));
    }
}
