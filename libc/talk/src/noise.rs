//! The `Noise_XX_25519_ChaChaPoly_SHA256` handshake and transport, written
//! from the Noise Protocol Framework specification, revision 34
//! (<https://noiseprotocol.org/noise.html>, public domain).
//!
//! XX is the pattern where neither side knows the other's long-term
//! ("static") key in advance; both send it encrypted during the handshake
//! and prove they hold its private half:
//!
//! ```text
//! -> e
//! <- e, ee, s, es
//! -> s, se
//! ```
//!
//! After the third message both sides hold two cipher states, one per
//! direction, and the other side's static key, which the contact list
//! (and the safety code) ties to a person.
//!
//! The caller supplies the ephemeral private key (from the kernel's random
//! number generator) so this module does no I/O and the tests can replay
//! the published vectors.

use foddi_crypto::chacha;
use foddi_crypto::hash::{Hash, Hmac, Sha256};
use foddi_crypto::{ct_eq, wipe, x25519};

/// Length of a public key and of a Diffie-Hellman output.
pub const DHLEN: usize = 32;
/// Length of a hash.
pub const HASHLEN: usize = 32;
/// Length of an authentication tag.
pub const TAGLEN: usize = 16;
/// Largest Noise message (section 3).
pub const MAX_MESSAGE: usize = 65_535;
/// Largest payload that fits in a transport message.
pub const MAX_PAYLOAD: usize = MAX_MESSAGE - TAGLEN;

/// The protocol name. It is exactly `HASHLEN` bytes long, so it is used as
/// the initial hash as it is (section 5.2, `InitializeSymmetric`).
const NAME: &[u8; HASHLEN] = b"Noise_XX_25519_ChaChaPoly_SHA256";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The output buffer cannot hold the result.
    BufferTooSmall,
    /// The message would be longer than `MAX_MESSAGE`.
    TooLong,
    /// The message is shorter than its pattern requires.
    Short,
    /// A tag did not match: the message was changed or is not for us.
    Decrypt,
    /// It is the other side's turn, or the handshake is over.
    WrongTurn,
    /// A Diffie-Hellman result was all zeroes (a low-order public key).
    BadKey,
    /// The nonce counter ran out (2^64 - 1 messages).
    Exhausted,
    /// An earlier step failed: the handshake must be started again.
    Failed,
}

/// A key and a nonce counter (section 5.1).
pub struct CipherState {
    k: [u8; 32],
    has_key: bool,
    n: u64,
}

impl CipherState {
    const fn empty() -> Self {
        CipherState { k: [0; 32], has_key: false, n: 0 }
    }

    fn with_key(k: [u8; 32]) -> Self {
        CipherState { k, has_key: true, n: 0 }
    }

    fn nonce(n: u64) -> [u8; 12] {
        let mut nonce = [0u8; 12];
        nonce[4..].copy_from_slice(&n.to_le_bytes());
        nonce
    }

    /// Encrypts `plaintext` with `ad` into `out` and returns the length
    /// written (`plaintext.len() + TAGLEN`, or `plaintext.len()` before a
    /// key is set).
    pub fn encrypt(&mut self, ad: &[u8], plaintext: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        if !self.has_key {
            let dst = out.get_mut(..plaintext.len()).ok_or(Error::BufferTooSmall)?;
            dst.copy_from_slice(plaintext);
            return Ok(plaintext.len());
        }
        // The nonce 2^64 - 1 is reserved (section 5.1).
        if self.n == u64::MAX {
            return Err(Error::Exhausted);
        }
        let len = plaintext.len();
        if out.len() < len + TAGLEN {
            return Err(Error::BufferTooSmall);
        }
        out[..len].copy_from_slice(plaintext);
        let tag = chacha::seal(&self.k, &Self::nonce(self.n), ad, &mut out[..len]);
        out[len..len + TAGLEN].copy_from_slice(&tag);
        self.n += 1;
        Ok(len + TAGLEN)
    }

    /// Checks and decrypts `ciphertext` into `out`; returns the plaintext
    /// length. On a bad tag nothing usable is left in `out` and the nonce
    /// does not move.
    pub fn decrypt(
        &mut self,
        ad: &[u8],
        ciphertext: &[u8],
        out: &mut [u8],
    ) -> Result<usize, Error> {
        if !self.has_key {
            let dst = out.get_mut(..ciphertext.len()).ok_or(Error::BufferTooSmall)?;
            dst.copy_from_slice(ciphertext);
            return Ok(ciphertext.len());
        }
        if self.n == u64::MAX {
            return Err(Error::Exhausted);
        }
        let len = ciphertext.len().checked_sub(TAGLEN).ok_or(Error::Short)?;
        let dst = out.get_mut(..len).ok_or(Error::BufferTooSmall)?;
        dst.copy_from_slice(&ciphertext[..len]);
        if !chacha::open(&self.k, &Self::nonce(self.n), ad, dst, &ciphertext[len..]) {
            wipe(dst);
            return Err(Error::Decrypt);
        }
        self.n += 1;
        Ok(len)
    }
}

impl Drop for CipherState {
    fn drop(&mut self) {
        wipe(&mut self.k);
    }
}

/// HKDF as Noise defines it (section 4.3), for two outputs.
fn hkdf2(ck: &[u8; HASHLEN], ikm: &[u8]) -> ([u8; HASHLEN], [u8; HASHLEN]) {
    let mut temp = [0u8; HASHLEN];
    Hmac::<Sha256>::mac(ck, ikm, &mut temp);
    let mut o1 = [0u8; HASHLEN];
    Hmac::<Sha256>::mac(&temp, &[1], &mut o1);
    let mut o2 = [0u8; HASHLEN];
    let mut h = Hmac::<Sha256>::new(&temp);
    h.update(&o1);
    h.update(&[2]);
    h.finish(&mut o2);
    wipe(&mut temp);
    (o1, o2)
}

/// The chaining key, the handshake hash and the current cipher state
/// (section 5.2).
struct SymmetricState {
    ck: [u8; HASHLEN],
    h: [u8; HASHLEN],
    cs: CipherState,
}

impl SymmetricState {
    fn new() -> Self {
        SymmetricState { ck: *NAME, h: *NAME, cs: CipherState::empty() }
    }

    fn mix_hash(&mut self, data: &[u8]) {
        let mut sha = Sha256::new();
        sha.update(&self.h);
        sha.update(data);
        sha.finish(&mut self.h);
    }

    fn mix_key(&mut self, ikm: &[u8]) {
        let (ck, k) = hkdf2(&self.ck, ikm);
        self.ck = ck;
        self.cs = CipherState::with_key(k);
    }

    fn encrypt_and_hash(&mut self, plaintext: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        let n = self.cs.encrypt(&self.h, plaintext, out)?;
        self.mix_hash(&out[..n]);
        Ok(n)
    }

    fn decrypt_and_hash(&mut self, ciphertext: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        let n = self.cs.decrypt(&self.h, ciphertext, out)?;
        self.mix_hash(ciphertext);
        Ok(n)
    }

    fn split(&self) -> (CipherState, CipherState) {
        let (k1, k2) = hkdf2(&self.ck, &[]);
        (CipherState::with_key(k1), CipherState::with_key(k2))
    }
}

impl Drop for SymmetricState {
    fn drop(&mut self) {
        wipe(&mut self.ck);
    }
}

/// X25519, refusing an all-zero result: that only comes from a low-order
/// public key, which no honest peer sends.
fn dh(private: &[u8; 32], public: &[u8; 32]) -> Result<[u8; 32], Error> {
    let out = x25519::x25519(private, public);
    if ct_eq(&out, &[0u8; 32]) {
        return Err(Error::BadKey);
    }
    Ok(out)
}

/// A keypair. The private half is wiped when it is dropped.
pub struct Keypair {
    private: [u8; 32],
    public: [u8; 32],
}

impl Keypair {
    /// The keypair of a 32-byte private key (clamped by X25519).
    pub fn from_private(private: [u8; 32]) -> Self {
        let public = x25519::public_key(&private);
        Keypair { private, public }
    }

    pub fn public(&self) -> &[u8; 32] {
        &self.public
    }
}

impl Drop for Keypair {
    fn drop(&mut self) {
        wipe(&mut self.private);
    }
}

/// One side of an XX handshake.
pub struct Handshake {
    sym: SymmetricState,
    s: Keypair,
    e: Keypair,
    re: [u8; 32],
    rs: [u8; 32],
    initiator: bool,
    /// Messages done so far (0 to 3).
    step: u8,
    failed: bool,
}

impl Handshake {
    /// The side that connects. `static_private` is the device's long-term
    /// key, `ephemeral_private` 32 fresh random bytes.
    pub fn initiator(
        static_private: [u8; 32],
        ephemeral_private: [u8; 32],
        prologue: &[u8],
    ) -> Self {
        Self::new(true, static_private, ephemeral_private, prologue)
    }

    /// The side that accepts the connection.
    pub fn responder(
        static_private: [u8; 32],
        ephemeral_private: [u8; 32],
        prologue: &[u8],
    ) -> Self {
        Self::new(false, static_private, ephemeral_private, prologue)
    }

    fn new(initiator: bool, s: [u8; 32], e: [u8; 32], prologue: &[u8]) -> Self {
        let mut sym = SymmetricState::new();
        sym.mix_hash(prologue);
        Handshake {
            sym,
            s: Keypair::from_private(s),
            e: Keypair::from_private(e),
            re: [0; 32],
            rs: [0; 32],
            initiator,
            step: 0,
            failed: false,
        }
    }

    /// Whether this side writes the next message.
    pub fn my_turn(&self) -> bool {
        self.step < 3 && self.step.is_multiple_of(2) == self.initiator
    }

    /// Whether all three messages have been exchanged.
    pub fn finished(&self) -> bool {
        self.step == 3
    }

    /// Writes the next handshake message, carrying `payload`, into `out`;
    /// returns its length.
    pub fn write_message(&mut self, payload: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        if self.failed {
            return Err(Error::Failed);
        }
        if !self.my_turn() {
            return Err(Error::WrongTurn);
        }
        let r = self.write_inner(payload, out);
        match r {
            Ok(n) if n > MAX_MESSAGE => {
                self.failed = true;
                Err(Error::TooLong)
            }
            Ok(n) => {
                self.step += 1;
                Ok(n)
            }
            Err(e) => {
                self.failed = true;
                Err(e)
            }
        }
    }

    fn write_inner(&mut self, payload: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        let mut at = 0;
        match self.step {
            // -> e
            0 => {
                at += self.write_e(out)?;
            }
            // <- e, ee, s, es
            1 => {
                at += self.write_e(out)?;
                let ee = dh(&self.e.private, &self.re)?;
                self.sym.mix_key(&ee);
                at += self.write_s(&mut out[at..])?;
                let es = dh(&self.s.private, &self.re)?;
                self.sym.mix_key(&es);
            }
            // -> s, se
            _ => {
                at += self.write_s(out)?;
                let se = dh(&self.s.private, &self.re)?;
                self.sym.mix_key(&se);
            }
        }
        at += self.sym.encrypt_and_hash(payload, &mut out[at..])?;
        Ok(at)
    }

    fn write_e(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        let e = *self.e.public();
        out.get_mut(..DHLEN).ok_or(Error::BufferTooSmall)?.copy_from_slice(&e);
        self.sym.mix_hash(&e);
        Ok(DHLEN)
    }

    fn write_s(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        let s = *self.s.public();
        self.sym.encrypt_and_hash(&s, out)
    }

    /// Reads the other side's next handshake message and writes its
    /// payload into `payload_out`; returns the payload length.
    pub fn read_message(&mut self, msg: &[u8], payload_out: &mut [u8]) -> Result<usize, Error> {
        if self.failed {
            return Err(Error::Failed);
        }
        if self.step >= 3 || self.my_turn() {
            return Err(Error::WrongTurn);
        }
        if msg.len() > MAX_MESSAGE {
            self.failed = true;
            return Err(Error::TooLong);
        }
        match self.read_inner(msg, payload_out) {
            Ok(n) => {
                self.step += 1;
                Ok(n)
            }
            Err(e) => {
                self.failed = true;
                Err(e)
            }
        }
    }

    fn read_inner(&mut self, msg: &[u8], payload_out: &mut [u8]) -> Result<usize, Error> {
        let mut at = 0;
        match self.step {
            // -> e
            0 => {
                at += self.read_e(msg)?;
            }
            // <- e, ee, s, es
            1 => {
                at += self.read_e(msg)?;
                let ee = dh(&self.e.private, &self.re)?;
                self.sym.mix_key(&ee);
                at += self.read_s(&msg[at..])?;
                let es = dh(&self.e.private, &self.rs)?;
                self.sym.mix_key(&es);
            }
            // -> s, se
            _ => {
                at += self.read_s(msg)?;
                let se = dh(&self.e.private, &self.rs)?;
                self.sym.mix_key(&se);
            }
        }
        self.sym.decrypt_and_hash(&msg[at..], payload_out)
    }

    fn read_e(&mut self, msg: &[u8]) -> Result<usize, Error> {
        let re = msg.get(..DHLEN).ok_or(Error::Short)?;
        self.re.copy_from_slice(re);
        self.sym.mix_hash(re);
        Ok(DHLEN)
    }

    fn read_s(&mut self, msg: &[u8]) -> Result<usize, Error> {
        // The static key is encrypted by now, so it carries a tag.
        let len = DHLEN + TAGLEN;
        let ct = msg.get(..len).ok_or(Error::Short)?;
        let mut rs = [0u8; DHLEN];
        let n = self.sym.decrypt_and_hash(ct, &mut rs)?;
        debug_assert_eq!(n, DHLEN);
        self.rs = rs;
        Ok(len)
    }

    /// The other side's static key, once it has been received (after the
    /// second message for the initiator, the third for the responder).
    pub fn remote_static(&self) -> Option<&[u8; 32]> {
        let known = if self.initiator { self.step >= 2 } else { self.step >= 3 };
        known.then_some(&self.rs)
    }

    /// Turns a finished handshake into the transport.
    pub fn into_transport(self) -> Result<Transport, Error> {
        if self.failed {
            return Err(Error::Failed);
        }
        if !self.finished() {
            return Err(Error::WrongTurn);
        }
        let (c1, c2) = self.sym.split();
        let (send, recv) = if self.initiator { (c1, c2) } else { (c2, c1) };
        Ok(Transport { send, recv, hash: self.sym.h, remote: self.rs })
    }
}

/// An established session: one cipher state per direction.
pub struct Transport {
    send: CipherState,
    recv: CipherState,
    hash: [u8; HASHLEN],
    remote: [u8; 32],
}

impl Transport {
    /// Encrypts one message into `out`; returns its length.
    pub fn send(&mut self, payload: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        if payload.len() > MAX_PAYLOAD {
            return Err(Error::TooLong);
        }
        self.send.encrypt(&[], payload, out)
    }

    /// Checks and decrypts one message into `out`; returns its length.
    pub fn recv(&mut self, msg: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        if msg.len() > MAX_MESSAGE {
            return Err(Error::TooLong);
        }
        self.recv.decrypt(&[], msg, out)
    }

    /// The handshake hash: the same on both sides, unique to this session.
    pub fn handshake_hash(&self) -> &[u8; HASHLEN] {
        &self.hash
    }

    /// The other device's long-term public key.
    pub fn remote_static(&self) -> &[u8; 32] {
        &self.remote
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::testutil::{hex, key};
    use std::vec;
    use std::vec::Vec;

    // The Noise_XX_25519_ChaChaPoly_SHA256 vector from the Cacophony test
    // vectors (public domain, github.com/haskell-cryptography/cacophony).
    const PROLOGUE: &str = "4a6f686e2047616c74";
    const INIT_STATIC: &str = "e61ef9919cde45dd5f82166404bd08e38bceb5dfdfded0a34c8df7ed542214d1";
    const INIT_EPHEMERAL: &str = "893e28b9dc6ca8d611ab664754b8ceb7bac5117349a4439a6b0569da977c464a";
    const RESP_STATIC: &str = "4a3acbfdb163dec651dfa3194dece676d437029c62a408b4c5ea9114246e4893";
    const RESP_EPHEMERAL: &str = "bbdb4cdbd309f1a1f2e1456967fe288cadd6f712d65dc7b7793d5e63da6b375b";
    const HANDSHAKE_HASH: &str = "c8e5f64e846193be2a834104c2a009868d6c9f3bd3c186299888b488b2f1f58e";
    const MESSAGES: [(&str, &str); 6] = [
        (
            "4c756477696720766f6e204d69736573",
            "ca35def5ae56cec33dc2036731ab14896bc4c75dbb07a61f879f8e3afa4c79444c756477696720766f6e204d69736573",
        ),
        (
            "4d757272617920526f746862617264",
            "95ebc60d2b1fa672c1f46a8aa265ef51bfe38e7ccb39ec5be34069f14480884381cbad1f276e038c48378ffce2b65285e08d6b68aaa3629a5a8639392490e5b9bd5269c2f1e4f488ed8831161f19b7815528f8982ffe09be9b5c412f8a0db50f8814c7194e83f23dbd8d162c9326ad",
        ),
        (
            "462e20412e20486179656b",
            "c7195ffacac1307ff99046f219750fc47693e23c3cb08b89c2af808b444850a80ae475b9df0f169ae80a89be0865b57f58c9fea0d4ec82a286427402f113e4b6ae769a1d95941d49b25030",
        ),
        ("4361726c204d656e676572", "96763ed773f8e47bb3712f0e29b3060ffc956ffc146cee53d5e1df"),
        (
            "4a65616e2d426170746973746520536179",
            "3e40f15f6f3a46ae446b253bf8b1d9ffb6ed9b174d272328ff91a7e2e5c79c07f5",
        ),
        (
            "457567656e2042f6686d20766f6e2042617765726b",
            "eb3f3515110702e047a6c9da4478b6ead94873c11c0f2d710ddb3f09fce024b3a58502ae3f",
        ),
    ];

    fn pair() -> (Handshake, Handshake) {
        let p = hex(PROLOGUE);
        (
            Handshake::initiator(key(INIT_STATIC), key(INIT_EPHEMERAL), &p),
            Handshake::responder(key(RESP_STATIC), key(RESP_EPHEMERAL), &p),
        )
    }

    #[test]
    fn cacophony_vector() {
        let (mut init, mut resp) = pair();
        let mut buf = vec![0u8; MAX_MESSAGE];
        let mut got = vec![0u8; MAX_MESSAGE];
        for (i, (payload, ct)) in MESSAGES[..3].iter().enumerate() {
            let (w, r) = if i % 2 == 0 { (&mut init, &mut resp) } else { (&mut resp, &mut init) };
            let n = w.write_message(&hex(payload), &mut buf).unwrap();
            assert_eq!(hex(ct), &buf[..n], "handshake message {i}");
            let m = r.read_message(&buf[..n], &mut got).unwrap();
            assert_eq!(hex(payload), &got[..m]);
        }
        assert_eq!(init.remote_static(), Some(&Keypair::from_private(key(RESP_STATIC)).public));
        assert_eq!(resp.remote_static(), Some(&Keypair::from_private(key(INIT_STATIC)).public));
        let mut ti = init.into_transport().unwrap();
        let mut tr = resp.into_transport().unwrap();
        assert_eq!(&hex(HANDSHAKE_HASH)[..], ti.handshake_hash());
        assert_eq!(ti.handshake_hash(), tr.handshake_hash());
        // Transport messages keep alternating, the responder first.
        for (i, (payload, ct)) in MESSAGES[3..].iter().enumerate() {
            let (w, r) = if i % 2 == 0 { (&mut tr, &mut ti) } else { (&mut ti, &mut tr) };
            let n = w.send(&hex(payload), &mut buf).unwrap();
            assert_eq!(hex(ct), &buf[..n], "transport message {i}");
            let m = r.recv(&buf[..n], &mut got).unwrap();
            assert_eq!(hex(payload), &got[..m]);
        }
    }

    #[test]
    fn turns_are_enforced() {
        let (mut init, mut resp) = pair();
        let mut buf = [0u8; 256];
        let mut got = [0u8; 256];
        assert_eq!(resp.write_message(&[], &mut buf), Err(Error::WrongTurn));
        assert_eq!(init.read_message(&[0; 32], &mut got), Err(Error::WrongTurn));
        assert!(init.my_turn() && !resp.my_turn());
        let n = init.write_message(&[], &mut buf).unwrap();
        assert_eq!(n, 32);
        resp.read_message(&buf[..n], &mut got).unwrap();
        assert!(resp.into_transport().is_err());
    }

    #[test]
    fn tampering_is_detected() {
        let (mut init, mut resp) = pair();
        let mut buf = [0u8; 256];
        let mut got = [0u8; 256];
        let n = init.write_message(&[], &mut buf).unwrap();
        resp.read_message(&buf[..n], &mut got).unwrap();
        let n = resp.write_message(b"hi", &mut buf).unwrap();
        // Flip one bit of the encrypted static key.
        buf[40] ^= 1;
        assert_eq!(init.read_message(&buf[..n], &mut got), Err(Error::Decrypt));
        // Once failed, the handshake stays failed.
        buf[40] ^= 1;
        assert_eq!(init.read_message(&buf[..n], &mut got), Err(Error::Failed));
    }

    #[test]
    fn wrong_prologue_fails() {
        let mut init =
            Handshake::initiator(key(INIT_STATIC), key(INIT_EPHEMERAL), b"FoddiOS talk 1");
        let mut resp =
            Handshake::responder(key(RESP_STATIC), key(RESP_EPHEMERAL), b"FoddiOS talk 2");
        let mut buf = [0u8; 256];
        let mut got = [0u8; 256];
        let n = init.write_message(&[], &mut buf).unwrap();
        resp.read_message(&buf[..n], &mut got).unwrap();
        let n = resp.write_message(&[], &mut buf).unwrap();
        assert_eq!(init.read_message(&buf[..n], &mut got), Err(Error::Decrypt));
    }

    #[test]
    fn low_order_key_is_refused() {
        let (_, mut resp) = pair();
        let mut got = [0u8; 64];
        // u = 0 is a point of small order: X25519 gives all zeroes.
        let mut resp2 = Handshake::responder(key(RESP_STATIC), key(RESP_EPHEMERAL), &[]);
        resp2.read_message(&[0u8; 32], &mut got).unwrap();
        let mut buf = [0u8; 256];
        assert_eq!(resp2.write_message(&[], &mut buf), Err(Error::BadKey));
        // A short first message is refused too.
        assert_eq!(resp.read_message(&[0u8; 31], &mut got), Err(Error::Short));
    }

    #[test]
    fn replayed_transport_message_fails() {
        let (mut init, mut resp) = pair();
        let mut buf = vec![0u8; 512];
        let mut got = vec![0u8; 512];
        for i in 0..3 {
            let (w, r) = if i % 2 == 0 { (&mut init, &mut resp) } else { (&mut resp, &mut init) };
            let n = w.write_message(&[], &mut buf).unwrap();
            r.read_message(&buf[..n], &mut got).unwrap();
        }
        let mut ti = init.into_transport().unwrap();
        let mut tr = resp.into_transport().unwrap();
        let n = ti.send(b"ciao", &mut buf).unwrap();
        let first: Vec<u8> = buf[..n].to_vec();
        assert_eq!(tr.recv(&first, &mut got).unwrap(), 4);
        assert_eq!(tr.recv(&first, &mut got), Err(Error::Decrypt));
        // A message encrypted for the other direction does not open.
        let n = ti.send(b"x", &mut buf).unwrap();
        assert_eq!(ti.recv(&buf[..n], &mut got), Err(Error::Decrypt));
    }
}
