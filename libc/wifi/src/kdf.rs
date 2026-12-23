//! Key derivation of WPA2 and WPA3 personal: the passphrase to the
//! pairwise master key (PBKDF2, IEEE 802.11-2020 annex J.4), the PRF of
//! section 12.7.1.2, the SHA-256 KDF of section 12.7.1.7.2, and AES key
//! wrap (RFC 3394).

use foddi_crypto::aes::Aes;
use foddi_crypto::hash::{Hmac, Sha256, pbkdf2};
use foddi_crypto::legacy::Sha1;
use foddi_crypto::{ct_eq, wipe};

/// The WPA2 master key of a network name and its password: a passphrase
/// of 8 to 63 characters, or 64 hexadecimal digits that are the key
/// itself. `None` when the password is neither.
pub fn psk(password: &[u8], ssid: &[u8]) -> Option<[u8; 32]> {
    let mut key = [0u8; 32];
    match password.len() {
        8..=63 => pbkdf2::<Sha1>(password, ssid, 4096, &mut key),
        64 => {
            for (k, p) in key.iter_mut().zip(password.chunks_exact(2)) {
                let d = |c: u8| (c as char).to_digit(16);
                *k = (d(p[0])? << 4 | d(p[1])?) as u8;
            }
        }
        _ => return None,
    }
    Some(key)
}

/// PRF: HMAC-SHA-1(key, label || 0 || data || counter), concatenated.
pub fn prf_sha1(key: &[u8], label: &[u8], data: &[&[u8]], out: &mut [u8]) {
    for (i, chunk) in out.chunks_mut(20).enumerate() {
        let mut h = Hmac::<Sha1>::new(key);
        h.update(label);
        h.update(&[0]);
        for d in data {
            h.update(d);
        }
        h.update(&[i as u8]);
        let mut t = [0u8; 64];
        h.finish(&mut t);
        chunk.copy_from_slice(&t[..chunk.len()]);
        wipe(&mut t);
    }
}

/// KDF: HMAC-SHA-256(key, counter || label || data || length in bits),
/// concatenated; counter (from 1) and length are little-endian.
pub fn kdf_sha256(key: &[u8], label: &[u8], data: &[&[u8]], out: &mut [u8]) {
    let bits = (out.len() * 8) as u16;
    for (i, chunk) in (1u16..).zip(out.chunks_mut(32)) {
        let mut h = Hmac::<Sha256>::new(key);
        h.update(&i.to_le_bytes());
        h.update(label);
        for d in data {
            h.update(d);
        }
        h.update(&bits.to_le_bytes());
        let mut t = [0u8; 64];
        h.finish(&mut t);
        chunk.copy_from_slice(&t[..chunk.len()]);
        wipe(&mut t);
    }
}

const WRAP_IV: [u8; 8] = [0xa6; 8];

/// AES key wrap in place: `buf` holds eight free bytes, then the key data
/// (a multiple of eight bytes, at least sixteen).
pub fn wrap(kek: &[u8; 16], buf: &mut [u8]) {
    let n = buf.len() / 8 - 1;
    let aes = Aes::new(kek);
    let mut a = WRAP_IV;
    for j in 0..6 {
        for i in 1..=n {
            let mut b = [0u8; 16];
            b[..8].copy_from_slice(&a);
            b[8..].copy_from_slice(&buf[8 * i..8 * i + 8]);
            aes.encrypt_block(&mut b);
            let t =
                (u64::from_be_bytes(b[..8].try_into().unwrap()) ^ (n * j + i) as u64).to_be_bytes();
            a = t;
            buf[8 * i..8 * i + 8].copy_from_slice(&b[8..]);
        }
    }
    buf[..8].copy_from_slice(&a);
}

/// Undoes [`wrap`] in place; the key data is then `buf[8..]`. False (and
/// `buf` wiped) when the integrity check fails.
pub fn unwrap(kek: &[u8; 16], buf: &mut [u8]) -> bool {
    if buf.len() < 24 || !buf.len().is_multiple_of(8) {
        return false;
    }
    let n = buf.len() / 8 - 1;
    let aes = Aes::new(kek);
    let mut a: [u8; 8] = buf[..8].try_into().unwrap();
    for j in (0..6).rev() {
        for i in (1..=n).rev() {
            let mut b = [0u8; 16];
            b[..8].copy_from_slice(&(u64::from_be_bytes(a) ^ (n * j + i) as u64).to_be_bytes());
            b[8..].copy_from_slice(&buf[8 * i..8 * i + 8]);
            aes.decrypt_block(&mut b);
            a.copy_from_slice(&b[..8]);
            buf[8 * i..8 * i + 8].copy_from_slice(&b[8..]);
            wipe(&mut b);
        }
    }
    let ok = ct_eq(&a, &WRAP_IV);
    if !ok {
        wipe(buf);
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::hex;

    /// IEEE 802.11-2020 annex J.4.2.
    #[test]
    fn passphrase_to_key() {
        let k = psk(b"password", b"IEEE").unwrap();
        assert_eq!(
            k.to_vec(),
            hex("f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e")
        );
        let k = psk(b"ThisIsAPassword", b"ThisIsASSID").unwrap();
        assert_eq!(
            k.to_vec(),
            hex("0dc0d6eb90555ed6419756b9a15ec3e3209b63df707dd508d14581f8982721af")
        );
        assert!(psk(b"short", b"IEEE").is_none());
        // 64 hexadecimal digits are the key itself.
        assert_eq!(psk(&[b'a'; 64], b"IEEE").unwrap(), [0xaa; 32]);
        assert!(psk(&[b'x'; 64], b"IEEE").is_none());
    }

    /// IEEE 802.11-2020 annex J.3 (the PRF's test cases 1 and 2).
    #[test]
    fn prf_vectors() {
        let mut out = [0u8; 64];
        prf_sha1(&[0x0b; 20], b"prefix", &[b"Hi There"], &mut out);
        assert_eq!(
            out.to_vec(),
            hex("bcd4c650b30b9684951829e0d75f9d54b862175ed9f00606e17d8da35402ffee\
                 75df78c3d31e0f889f012120c0862beb67753e7439ae242edb8373698356cf5a")
        );
        prf_sha1(b"Jefe", b"prefix", &[b"what do ya want for nothing?"], &mut out);
        assert_eq!(
            out.to_vec(),
            hex("51f4de5b33f249adf81aeb713a3c20f4fe631446fabdfa58244759ae58ef9009\
                 a99abf4eac2ca5fa87e692c440eb40023e7babb206d61de7b92f41529092b8fc")
        );
    }

    /// RFC 3394 section 4.1.
    #[test]
    fn key_wrap() {
        let kek: [u8; 16] = hex("000102030405060708090a0b0c0d0e0f").try_into().unwrap();
        let mut buf = [0u8; 24];
        buf[8..].copy_from_slice(&hex("00112233445566778899aabbccddeeff"));
        wrap(&kek, &mut buf);
        assert_eq!(buf.to_vec(), hex("1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5"));
        assert!(unwrap(&kek, &mut buf));
        assert_eq!(buf[8..].to_vec(), hex("00112233445566778899aabbccddeeff"));
        wrap(&kek, &mut buf);
        buf[3] ^= 1;
        assert!(!unwrap(&kek, &mut buf));
        assert_eq!(buf, [0; 24]);
    }
}
