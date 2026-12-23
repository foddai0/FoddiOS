//! SAE (simultaneous authentication of equals, IEEE 802.11-2020 section
//! 12.4): the password sign-in of WPA3, over the P-256 group (group 19,
//! the one every device must support). Both ways of turning the password
//! into a point are here: "hunting and pecking" and hash-to-element.
//!
//! Someone who listens, or who guesses once per attempt, learns nothing
//! that helps to guess offline. For the same reason the work here does
//! not depend on the password: hunting and pecking always runs all its
//! rounds and picks the result with masks.

use crate::Mac;
use crate::kdf::kdf_sha256;
use foddi_crypto::hash::{Hmac, Sha256, hkdf_expand, hkdf_extract};
use foddi_crypto::p256::group::{Element, on_curve_x, scalar_add, scalar_from};
use foddi_crypto::p256::valid_secret;
use foddi_crypto::{ct_eq, wipe};

/// The only group offered: 19, P-256.
pub const GROUP: u16 = 19;
/// Status codes of the authentication frame (table 9-50).
pub const STATUS_OK: u16 = 0;
pub const STATUS_TOKEN_REQUIRED: u16 = 76;
pub const STATUS_GROUP_UNSUPPORTED: u16 = 77;
/// A commit made with hash-to-element.
pub const STATUS_H2E: u16 = 126;

/// Rounds of hunting and pecking: the standard asks for at least 40, so
/// that the chance to need more is below 2^-40.
const ROUNDS: u8 = 40;
const HALF: usize = 32;

/// The two addresses, larger first.
fn ordered(a: &Mac, b: &Mac) -> [u8; 12] {
    let (hi, lo) = if a > b { (a, b) } else { (b, a) };
    let mut out = [0u8; 12];
    out[..6].copy_from_slice(hi);
    out[6..].copy_from_slice(lo);
    out
}

/// The password element by hunting and pecking (section 12.4.4.2.2).
fn pwe_hunting(password: &[u8], a: &Mac, b: &Mac) -> Element {
    let macs = ordered(a, b);
    // The curve's prime, the "context" of the derivation.
    let mut prime = [0u8; 32];
    prime[..4].fill(0xff);
    prime[7] = 1;
    prime[20..].fill(0xff);
    let mut x = [0u8; 32];
    let mut odd = 0u8;
    let mut found = 0u8;
    for counter in 1..=ROUNDS {
        let mut h = Hmac::<Sha256>::new(&macs);
        h.update(password);
        h.update(&[counter]);
        let mut seed = [0u8; 64];
        h.finish(&mut seed);
        let mut value = [0u8; 32];
        kdf_sha256(&seed[..32], b"SAE Hunting and Pecking", &[&prime], &mut value);
        // Keep the first candidate that is an x coordinate.
        let take = on_curve_x(&value) & (found ^ 1);
        let mask = take.wrapping_neg();
        for (o, v) in x.iter_mut().zip(&value) {
            *o = (*o & !mask) | (v & mask);
        }
        odd = (odd & !mask) | (seed[31] & 1 & mask);
        found |= take;
        wipe(&mut seed);
        wipe(&mut value);
    }
    let e = Element::lift_x(&x, odd);
    wipe(&mut x);
    e
}

/// The network's password token PT by hash-to-element (section
/// 12.4.4.2.3): it depends on the network name and the password only.
pub fn password_token(ssid: &[u8], password: &[u8]) -> Element {
    let mut seed = [0u8; 64];
    hkdf_extract::<Sha256>(ssid, password, &mut seed);
    let mut u = [0u8; 48];
    hkdf_expand::<Sha256>(&seed[..32], &[b"SAE Hash to Element u1 P1"], &mut u);
    let mut p1 = Element::map(&u);
    hkdf_expand::<Sha256>(&seed[..32], &[b"SAE Hash to Element u2 P2"], &mut u);
    let mut p2 = Element::map(&u);
    wipe(&mut seed);
    wipe(&mut u);
    let pt = p1.add(&p2);
    p1.wipe();
    p2.wipe();
    pt
}

/// The password element of two devices, from the token (section
/// 12.4.5.2).
fn pwe_from_token(pt: &Element, a: &Mac, b: &Mac) -> Element {
    let mut v = [0u8; 64];
    Hmac::<Sha256>::mac(&[0u8; 32], &ordered(a, b), &mut v);
    pt.times(&scalar_from(v[..32].try_into().unwrap()))
}

/// Why a peer's message was refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SaeError {
    /// Damaged, or values the standard forbids.
    Malformed,
    /// Our own commit sent back to us.
    Reflected,
    /// The confirm does not match: the two passwords differ.
    WrongPassword,
}

/// One side of an SAE exchange.
pub struct Sae {
    rand: [u8; 32],
    pwe: Element,
    /// Whether the password element came from hash-to-element.
    pub h2e: bool,
    own_scalar: [u8; 32],
    own_element: [u8; 64],
    peer_scalar: [u8; 32],
    peer_element: [u8; 64],
    kck: [u8; 32],
    pmk: [u8; 32],
    pmkid: [u8; 16],
    committed: bool,
    send_confirm: u16,
}

impl Drop for Sae {
    fn drop(&mut self) {
        self.pwe.wipe();
        wipe(&mut self.rand);
        wipe(&mut self.kck);
        wipe(&mut self.pmk);
    }
}

impl Sae {
    /// Starts an exchange between `own` and `peer`. `random` fills a
    /// buffer with random bytes.
    pub fn new(
        password: &[u8],
        ssid: &[u8],
        own: &Mac,
        peer: &Mac,
        h2e: bool,
        random: &mut dyn FnMut(&mut [u8]),
    ) -> Sae {
        let pwe = if h2e {
            let mut pt = password_token(ssid, password);
            let pwe = pwe_from_token(&pt, own, peer);
            pt.wipe();
            pwe
        } else {
            pwe_hunting(password, own, peer)
        };
        loop {
            let (mut rand, mut mask) = ([0u8; 32], [0u8; 32]);
            random(&mut rand);
            random(&mut mask);
            if let Some(s) = Self::with(pwe, h2e, rand, mask) {
                wipe(&mut mask);
                return s;
            }
        }
    }

    /// The commit made from two chosen numbers; `None` when they are out
    /// of range (then the caller draws again).
    fn with(pwe: Element, h2e: bool, rand: [u8; 32], mask: [u8; 32]) -> Option<Sae> {
        let mut one = [0u8; 32];
        one[31] = 1;
        let good = |k: &[u8; 32]| valid_secret(k) && *k != one;
        if !good(&rand) || !good(&mask) {
            return None;
        }
        let own_scalar = scalar_add(&rand, &mask);
        if !good(&own_scalar) {
            return None;
        }
        let own_element = pwe.times(&mask).negate().to_xy()?;
        Some(Sae {
            rand,
            pwe,
            h2e,
            own_scalar,
            own_element,
            peer_scalar: [0; 32],
            peer_element: [0; 64],
            kck: [0; 32],
            pmk: [0; 32],
            pmkid: [0; 16],
            committed: false,
            send_confirm: 0,
        })
    }

    /// The body of our commit message after the status code: group,
    /// scalar and element, with the anti-clogging token the access point
    /// asked for (after the group, or in its own element with
    /// hash-to-element). Returns its length.
    pub fn write_commit(&self, token: &[u8], out: &mut [u8]) -> Option<usize> {
        let mut o = crate::Buf::<{ 2 + 96 + 3 + 255 }>::new();
        o.put(&GROUP.to_le_bytes());
        if !self.h2e {
            o.put(token);
        }
        o.put(&self.own_scalar);
        o.put(&self.own_element);
        if self.h2e && !token.is_empty() {
            // Anti-clogging token container: element 255, extension 93.
            o.put(&[255, u8::try_from(token.len() + 1).ok()?, 93]);
            o.put(token);
        }
        if o.full() {
            return None;
        }
        out.get_mut(..o.len())?.copy_from_slice(&o);
        Some(o.len())
    }

    /// Takes the peer's commit (from the group on) and derives the keys.
    pub fn read_commit(&mut self, body: &[u8]) -> Result<(), SaeError> {
        let bad = SaeError::Malformed;
        if body.len() < 98 || crate::le16(body, 0) != Some(GROUP) {
            return Err(bad);
        }
        // Without hash-to-element a token may stand between the group and
        // the scalar; only an access point receives those.
        let body = &body[2..];
        let scalar: [u8; 32] = body[..HALF].try_into().unwrap();
        let element: [u8; 64] = body[HALF..96].try_into().unwrap();
        let mut one = [0u8; 32];
        one[31] = 1;
        if !valid_secret(&scalar) || scalar == one {
            return Err(bad);
        }
        if scalar == self.own_scalar && element == self.own_element {
            return Err(SaeError::Reflected);
        }
        let peer = Element::from_xy(&element).ok_or(bad)?;
        // K = rand * (peer scalar * PWE + peer element); k is its x.
        let k = self.pwe.times(&scalar).add(&peer).times(&self.rand);
        let mut k = k.to_xy().ok_or(bad)?;
        let mut keyseed = [0u8; 64];
        Hmac::<Sha256>::mac(&[0u8; 32], &k[..32], &mut keyseed);
        wipe(&mut k);
        let sum = scalar_add(&self.own_scalar, &scalar);
        let mut keys = [0u8; 64];
        kdf_sha256(&keyseed[..32], b"SAE KCK and PMK", &[&sum], &mut keys);
        self.kck.copy_from_slice(&keys[..32]);
        self.pmk.copy_from_slice(&keys[32..]);
        self.pmkid.copy_from_slice(&sum[..16]);
        wipe(&mut keyseed);
        wipe(&mut keys);
        self.peer_scalar = scalar;
        self.peer_element = element;
        self.committed = true;
        Ok(())
    }

    fn confirm_mac(&self, counter: u16, own: bool) -> [u8; 32] {
        let (s1, e1, s2, e2) = if own {
            (&self.own_scalar, &self.own_element, &self.peer_scalar, &self.peer_element)
        } else {
            (&self.peer_scalar, &self.peer_element, &self.own_scalar, &self.own_element)
        };
        let mut h = Hmac::<Sha256>::new(&self.kck);
        h.update(&counter.to_le_bytes());
        h.update(s1);
        h.update(e1);
        h.update(s2);
        h.update(e2);
        let mut t = [0u8; 64];
        h.finish(&mut t);
        t[..32].try_into().unwrap()
    }

    /// Our confirm message (after the status code). Only after
    /// [`Sae::read_commit`].
    pub fn write_confirm(&mut self) -> [u8; 34] {
        self.send_confirm = self.send_confirm.wrapping_add(1);
        let mut out = [0u8; 34];
        out[..2].copy_from_slice(&self.send_confirm.to_le_bytes());
        out[2..].copy_from_slice(&self.confirm_mac(self.send_confirm, true));
        out
    }

    /// Checks the peer's confirm; the master key is then good.
    pub fn read_confirm(&self, body: &[u8]) -> Result<(), SaeError> {
        if !self.committed || body.len() < 34 {
            return Err(SaeError::Malformed);
        }
        let counter = u16::from_le_bytes([body[0], body[1]]);
        if ct_eq(&self.confirm_mac(counter, false), &body[2..34]) {
            Ok(())
        } else {
            Err(SaeError::WrongPassword)
        }
    }

    /// The pairwise master key. Use it only after [`Sae::read_confirm`].
    pub fn pmk(&self) -> &[u8; 32] {
        &self.pmk
    }

    pub fn pmkid(&self) -> &[u8; 16] {
        &self.pmkid
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::hex;
    use crate::testutil::password;

    const A: Mac = [0x4d, 0x3f, 0x2f, 0xff, 0xe3, 0x87];
    const B: Mac = [0xa5, 0xd8, 0xaa, 0x95, 0x8e, 0x3c];

    fn arr(s: &str) -> [u8; 32] {
        hex(s).try_into().unwrap()
    }

    /// IEEE 802.11-2020 annex J.10: the whole exchange with group 19. The
    /// values were read from hostapd's `common_module_tests.c`, which
    /// attributes them to the annex (docs/THIRD_PARTY.md).
    #[test]
    fn standard_vector() {
        let pwe = pwe_hunting(b"mekmitasdigoat", &A, &B);
        let mut s = Sae::with(
            pwe,
            false,
            arr("992465fd3daa3c60aa6565b7f62a2a7f2e12dd12f198faf4fbed89d7ff1ace94"),
            arr("9507a90f777a044d6a0830b91ea3d5dd70bece44e1acffb86983b5e1bf9fb322"),
        )
        .unwrap();
        let mut commit = [0u8; 200];
        let n = s.write_commit(&[], &mut commit).unwrap();
        assert_eq!(
            commit[..n].to_vec(),
            hex("13002e2c0f0db52440ad146d967114ce005ce1eab0aa2c2e5c2871b774f6c257\
                 5c65d5ad9e00829707aa36ba8b859738fc961d08243505f47c035376d7ac4bc8\
                 d7b95083bf43827d0fc31ed778dd3671fd21a46d1091d64b6f9a1e1272621325\
                 dbe1")
        );
        s.read_commit(&hex("1300591b96f3397fb945100848e7b550543b6720d88337ee93fc49fd6df7e08b\
                 5223e71b9bb048d3873f20556953a96c91536fd8ee6ca9b4a68a148b056a909b\
                 e03e83ae208f60f8ef5537858074db06687032399862999b511e0a1552a5fea3\
                 17c2"))
            .unwrap();
        assert_eq!(s.kck, arr("1e733f6d9bd53256287304338831b09a39406d121017073a5c30db36f36cb81a"));
        assert_eq!(
            *s.pmk(),
            arr("4e4dfab1a2dd8ac1a91790f953faaa452ae5c6873ab75b63605ba663f8a7fe59")
        );
        assert_eq!(s.pmkid().to_vec(), hex("8747a600eea3f9f22475df58ca1e5498"));
    }

    /// The same annex, read from the same file: hash-to-element with the password identifier
    /// "psk4internet", which only extends the hashed password.
    #[test]
    fn standard_vector_h2e() {
        let pt = password_token(b"byteme", b"mekmitasdigoatpsk4internet");
        let pwe = pwe_from_token(
            &pt,
            &[0x00, 0x09, 0x5b, 0x66, 0xec, 0x1e],
            &[0x00, 0x0b, 0x6b, 0xd9, 0x02, 0x46],
        );
        assert_eq!(
            pwe.to_xy().unwrap().to_vec(),
            hex("c93049b9e64000f848201649e999f2b5c22dea69b5632c9df4d633b8aa1f6c1e\
                 73634e94b53d82e7383a8d258199d9dc1a5ee8269d060382ccbf33e614ff59a0")
        );
    }

    fn pair(h2e: bool, pw_a: &[u8], pw_b: &[u8]) -> (Sae, Sae) {
        let mut seed = 7u8;
        let mut random = |b: &mut [u8]| {
            for v in b {
                seed = seed.wrapping_mul(29).wrapping_add(41);
                *v = seed;
            }
        };
        let a = Sae::new(pw_a, b"rete", &A, &B, h2e, &mut random);
        let b = Sae::new(pw_b, b"rete", &B, &A, h2e, &mut random);
        (a, b)
    }

    #[test]
    fn both_sides_agree() {
        let pw = password();
        for h2e in [false, true] {
            let (mut a, mut b) = pair(h2e, &pw, &pw);
            let (mut ca, mut cb) = ([0u8; 98], [0u8; 98]);
            a.write_commit(&[], &mut ca).unwrap();
            b.write_commit(&[], &mut cb).unwrap();
            // Nothing can be confirmed before the commits crossed.
            assert_eq!(a.read_confirm(&[0; 34]), Err(SaeError::Malformed));
            a.read_commit(&cb).unwrap();
            b.read_commit(&ca).unwrap();
            assert_eq!(a.pmk(), b.pmk());
            assert_eq!(a.pmkid(), b.pmkid());
            let c = a.write_confirm();
            b.read_confirm(&c).unwrap();
            // Our own confirm sent back is not the peer's.
            assert!(a.read_confirm(&c).is_err());
            a.read_confirm(&b.write_confirm()).unwrap();
        }
    }

    #[test]
    fn wrong_password_and_bad_values() {
        let (mut a, mut b) = pair(true, &password(), &password());
        let (mut ca, mut cb) = ([0u8; 98], [0u8; 98]);
        a.write_commit(&[], &mut ca).unwrap();
        b.write_commit(&[], &mut cb).unwrap();
        assert_eq!(a.read_commit(&ca), Err(SaeError::Reflected));
        a.read_commit(&cb).unwrap();
        b.read_commit(&ca).unwrap();
        assert_eq!(a.read_confirm(&b.write_confirm()), Err(SaeError::WrongPassword));
        // A point off the curve, a zero scalar, another group.
        let mut bad = cb;
        bad[97] ^= 1;
        assert_eq!(a.read_commit(&bad), Err(SaeError::Malformed));
        let mut bad = cb;
        bad[2..34].fill(0);
        assert_eq!(a.read_commit(&bad), Err(SaeError::Malformed));
        let mut bad = cb;
        bad[0] = 20;
        assert_eq!(a.read_commit(&bad), Err(SaeError::Malformed));
        assert_eq!(a.read_commit(&cb[..97]), Err(SaeError::Malformed));
    }

    /// The token goes after the group, or into its own element.
    #[test]
    fn token_placement() {
        let pw = password();
        let (a, _) = pair(false, &pw, &pw);
        let mut out = [0u8; 200];
        let n = a.write_commit(b"token", &mut out).unwrap();
        assert_eq!((n, &out[2..7]), (103, &b"token"[..]));
        let (a, _) = pair(true, &pw, &pw);
        let n = a.write_commit(b"token", &mut out).unwrap();
        assert_eq!((n, &out[98..106]), (106, &b"\xff\x06\x5dtoken"[..]));
    }
}
