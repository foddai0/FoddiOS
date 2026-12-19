//! The TLS client: TLS 1.3 (RFC 8446), and TLS 1.2 (RFC 5246) for
//! servers that do not speak 1.3 yet, limited to what modern servers
//! offer: ECDHE key exchange (X25519 or P-256, RFC 8422) with RSA or
//! ECDSA signatures, AES-128-GCM, AES-256-GCM (RFC 5288, RFC 5289) or
//! ChaCha20-Poly1305 (RFC 7905), and the extended master secret (RFC 7627). No
//! renegotiation, no resumption.

use crate::{Error, x509};
use foddi_crypto::hash::{Hash, Hmac, Sha256, Sha384, hkdf_expand, hkdf_extract};
use foddi_crypto::sig::{self, Curve, HashAlg};
use foddi_crypto::{aes, chacha};
use foddi_crypto::{p256, x25519};

/// A reliable byte stream (a TCP connection).
pub trait Transport {
    fn send(&mut self, data: &[u8]) -> Result<(), i64>;
    /// Receives into `buf`; returns 0 at the end of the stream.
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, i64>;
}

pub(crate) const MAX_PLAIN: usize = 16384;
pub(crate) const MAX_CIPHER: usize = MAX_PLAIN + 256;
const RX_SIZE: usize = 5 + MAX_CIPHER;
/// Room for handshake messages; certificate chains are the largest.
const HS_SIZE: usize = 48 * 1024;
/// Room for a TLS 1.3 record (type byte and tag) or a TLS 1.2 one
/// (explicit nonce and tag).
const TX_SIZE: usize = 5 + 8 + MAX_PLAIN + 16;

// Record content types.
pub(crate) const CHANGE_CIPHER_SPEC: u8 = 20;
const SERVER_KEY_EXCHANGE: u8 = 12;
const SERVER_HELLO_DONE: u8 = 14;
const CLIENT_KEY_EXCHANGE: u8 = 16;
pub(crate) const ALERT: u8 = 21;
pub(crate) const HANDSHAKE: u8 = 22;
pub(crate) const APPLICATION_DATA: u8 = 23;

// Handshake message types.
const HELLO_REQUEST: u8 = 0;
pub(crate) const CLIENT_HELLO: u8 = 1;
pub(crate) const SERVER_HELLO: u8 = 2;
const NEW_SESSION_TICKET: u8 = 4;
pub(crate) const ENCRYPTED_EXTENSIONS: u8 = 8;
pub(crate) const CERTIFICATE: u8 = 11;
const CERTIFICATE_REQUEST: u8 = 13;
pub(crate) const CERTIFICATE_VERIFY: u8 = 15;
pub(crate) const FINISHED: u8 = 20;
pub(crate) const KEY_UPDATE: u8 = 24;

pub(crate) const TLS_AES_128_GCM_SHA256: u16 = 0x1301;
const TLS_AES_256_GCM_SHA384: u16 = 0x1302;
pub(crate) const TLS_CHACHA20_POLY1305_SHA256: u16 = 0x1303;
const TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256: u16 = 0xcca9;
const TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256: u16 = 0xcca8;
const TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256: u16 = 0xc02b;
const TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256: u16 = 0xc02f;
const TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384: u16 = 0xc02c;
const TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384: u16 = 0xc030;
/// The last 8 bytes of a TLS 1.3 server's random when it answers with an
/// older version (RFC 8446 section 4.1.3): a sign of a downgrade attack.
const DOWNGRADE_12: [u8; 8] = *b"DOWNGRD\x01";
pub(crate) const X25519: u16 = 0x001d;
pub(crate) const SECP256R1: u16 = 0x0017;

/// Signature schemes offered, in order of preference.
const SCHEMES: [u16; 8] = [
    0x0403, // ecdsa_secp256r1_sha256
    0x0503, // ecdsa_secp384r1_sha384
    0x0804, // rsa_pss_rsae_sha256
    0x0805, // rsa_pss_rsae_sha384
    0x0806, // rsa_pss_rsae_sha512
    0x0401, // rsa_pkcs1_sha256 (certificates only)
    0x0501, // rsa_pkcs1_sha384 (certificates only)
    0x0601, // rsa_pkcs1_sha512 (certificates only)
];

/// SHA-256("HelloRetryRequest"): the ServerHello random of a retry request.
const HRR_RANDOM: [u8; 32] = [
    0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91,
    0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07, 0x9e, 0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c,
];

/// The memory a connection works in (about 82 KiB): keep it in a static,
/// not on the stack.
pub struct Buffers {
    rx: [u8; RX_SIZE],
    hs: [u8; HS_SIZE],
    tx: [u8; TX_SIZE],
}

impl Buffers {
    pub const fn new() -> Self {
        Buffers { rx: [0; RX_SIZE], hs: [0; HS_SIZE], tx: [0; TX_SIZE] }
    }
}

impl Default for Buffers {
    fn default() -> Self {
        Self::new()
    }
}

/// Decides whether the certificate with this SHA-256 is the trusted one.
pub type Pin<'a> = &'a dyn Fn(&[u8; 32]) -> bool;

/// What the client needs from its environment.
pub struct Config<'a> {
    /// Host name: sent to the server and checked against its certificate.
    pub host: &'a str,
    /// Current time, seconds since 1970 (certificate validity).
    pub now: i64,
    /// Source of random bytes.
    pub random: fn(&mut [u8]),
    /// Trusted roots, concatenated DER (`x509::ROOTS`).
    pub roots: &'a [u8],
    /// Application protocol to ask for (ALPN), e.g. `b"http/1.1"`.
    pub alpn: Option<&'a [u8]>,
    /// Trust by fingerprint instead of by chain, as SSH does: when set,
    /// the server's certificate is not checked against `roots`, `host` or
    /// `now`; the function gets its SHA-256 and says whether this is the
    /// server the user trusts (or agrees to trust now). The handshake
    /// still proves that the server holds the certificate's key.
    pub pin: Option<Pin<'a>>,
}

/// What a cipher suite needs from the record layer and key schedule.
#[derive(Clone, Copy)]
pub(crate) struct Suite {
    /// AES-GCM (else ChaCha20-Poly1305).
    aes: bool,
    /// Key length: 16 for AES-128-GCM, 32 otherwise.
    key_len: usize,
    /// The suite hash is SHA-384 (else SHA-256).
    wide: bool,
}

impl Suite {
    pub(crate) const CHACHA: Suite = Suite { aes: false, key_len: 32, wide: false };
    pub(crate) const AES128: Suite = Suite { aes: true, key_len: 16, wide: false };
    const AES256: Suite = Suite { aes: true, key_len: 32, wide: true };

    /// Length of the suite hash, its secrets and Finished values (TLS 1.3).
    fn hash_len(self) -> usize {
        if self.wide { 48 } else { 32 }
    }
}

/// The largest secret: a SHA-384 output.
const MAX_SECRET: usize = 48;

/// HMAC with the suite hash.
fn hmac(wide: bool, key: &[u8], data: &[&[u8]], out: &mut [u8]) {
    if wide {
        let mut m = Hmac::<Sha384>::new(key);
        for d in data {
            m.update(d);
        }
        m.finish(out);
    } else {
        let mut m = Hmac::<Sha256>::new(key);
        for d in data {
            m.update(d);
        }
        m.finish(out);
    }
}

/// HKDF-Extract with the suite hash.
fn extract(wide: bool, salt: &[u8], ikm: &[u8], prk: &mut [u8]) {
    if wide {
        hkdf_extract::<Sha384>(salt, ikm, prk)
    } else {
        hkdf_extract::<Sha256>(salt, ikm, prk)
    }
}

/// HKDF-Expand-Label (RFC 8446 section 7.1).
pub(crate) fn expand_label(
    wide: bool,
    secret: &[u8],
    label: &[u8],
    context: &[u8],
    out: &mut [u8],
) {
    let len = (out.len() as u16).to_be_bytes();
    let label_len = [(6 + label.len()) as u8];
    let context_len = [context.len() as u8];
    let info: [&[u8]; 6] = [&len, &label_len, b"tls13 ", label, &context_len, context];
    if wide {
        hkdf_expand::<Sha384>(secret, &info, out)
    } else {
        hkdf_expand::<Sha256>(secret, &info, out)
    }
}

/// Derive-Secret: a secret of the suite hash's length, at the start of
/// the returned array.
pub(crate) fn derive_secret(
    wide: bool,
    secret: &[u8],
    label: &[u8],
    transcript: &[u8],
) -> [u8; MAX_SECRET] {
    let mut out = [0u8; MAX_SECRET];
    let n = if wide { 48 } else { 32 };
    expand_label(wide, secret, label, transcript, &mut out[..n]);
    out
}

/// The running hash of the handshake messages. The suite, and so the
/// hash, is known only from the ServerHello, so both hashes run until
/// then.
#[derive(Clone)]
struct Transcript {
    s256: Sha256,
    s384: Sha384,
    wide: bool,
}

impl Transcript {
    fn new() -> Self {
        Transcript { s256: Sha256::new(), s384: Sha384::new(), wide: false }
    }

    fn update(&mut self, data: &[u8]) {
        self.s256.update(data);
        self.s384.update(data);
    }

    /// The current hash, at the start of the returned array.
    fn hash(&self) -> [u8; MAX_SECRET] {
        let mut out = [0u8; MAX_SECRET];
        if self.wide {
            self.s384.clone().finish(&mut out);
        } else {
            self.s256.clone().finish(&mut out);
        }
        out
    }

    fn len(&self) -> usize {
        if self.wide { 48 } else { 32 }
    }
}

/// P_hash(secret, label + seed) of RFC 5246 section 5.
fn p_hash<H: Hash>(secret: &[u8], label: &[u8], seeds: &[&[u8]], out: &mut [u8]) {
    let mut a = [0u8; 64];
    let mut m = Hmac::<H>::new(secret);
    m.update(label);
    for s in seeds {
        m.update(s);
    }
    m.finish(&mut a);
    let mut pos = 0;
    while pos < out.len() {
        let mut m = Hmac::<H>::new(secret);
        m.update(&a[..H::OUT]);
        m.update(label);
        for s in seeds {
            m.update(s);
        }
        let mut block = [0u8; 64];
        m.finish(&mut block);
        let n = (out.len() - pos).min(H::OUT);
        out[pos..pos + n].copy_from_slice(&block[..n]);
        pos += n;
        let mut m = Hmac::<H>::new(secret);
        m.update(&a[..H::OUT]);
        m.finish(&mut a);
    }
}

/// The TLS 1.2 pseudorandom function: P_SHA256, or P_SHA384 for the
/// SHA-384 suites.
fn prf(wide: bool, secret: &[u8], label: &[u8], seeds: &[&[u8]], out: &mut [u8]) {
    if wide {
        p_hash::<Sha384>(secret, label, seeds, out)
    } else {
        p_hash::<Sha256>(secret, label, seeds, out)
    }
}

/// Our key shares, kept for TLS 1.2, where the server names its group
/// only in the ServerKeyExchange.
struct Shares {
    x_secret: [u8; 32],
    x_public: [u8; 32],
    p_secret: [u8; 32],
    p_public: [u8; 65],
}

impl Drop for Shares {
    fn drop(&mut self) {
        foddi_crypto::wipe(&mut self.x_secret);
        foddi_crypto::wipe(&mut self.p_secret);
    }
}

/// What the TLS 1.2 handshake keeps from the hellos.
struct Hello12 {
    client_random: [u8; 32],
    server_random: [u8; 32],
    suite: Suite,
    /// The server agreed to the extended master secret.
    ems: bool,
}

/// Keys and sequence number for one direction.
pub(crate) struct Direction {
    /// The traffic secret (TLS 1.3), `suite.hash_len()` bytes.
    secret: [u8; MAX_SECRET],
    /// The first `suite.key_len` bytes are the key.
    key: [u8; 32],
    suite: Suite,
    /// TLS 1.3 nonce base; for TLS 1.2 AES-GCM only the first 4 bytes
    /// (the implicit part) are used.
    iv: [u8; 12],
    seq: u64,
    /// TLS 1.2 record protection: the record type is in the header, the
    /// additional data carries the sequence number, and AES-GCM nonces
    /// have an explicit part sent with each record.
    v12: bool,
}

impl Direction {
    pub(crate) fn new(secret: &[u8], suite: Suite) -> Self {
        let mut s = [0u8; MAX_SECRET];
        s[..secret.len()].copy_from_slice(secret);
        let mut key = [0u8; 32];
        let mut iv = [0u8; 12];
        expand_label(suite.wide, secret, b"key", b"", &mut key[..suite.key_len]);
        expand_label(suite.wide, secret, b"iv", b"", &mut iv);
        Direction { secret: s, key, suite, iv, seq: 0, v12: false }
    }

    /// TLS 1.2 keys from the key block: the write key and the IV (4
    /// implicit bytes for AES-GCM, 12 for ChaCha20-Poly1305).
    fn new12(k: &[u8], v: &[u8], suite: Suite) -> Self {
        let mut key = [0u8; 32];
        key[..k.len()].copy_from_slice(k);
        let mut iv = [0u8; 12];
        iv[..v.len()].copy_from_slice(v);
        Direction { secret: [0; MAX_SECRET], key, suite, iv, seq: 0, v12: true }
    }

    /// The TLS 1.2 nonce for sequence number `seq`: the AES-GCM explicit
    /// part is the sequence number itself (RFC 5288 allows it).
    fn nonce12(&self, seq: u64, explicit: &[u8; 8]) -> [u8; 12] {
        let mut n = self.iv;
        if self.suite.aes {
            n[4..].copy_from_slice(explicit);
        } else {
            for (i, b) in seq.to_be_bytes().iter().enumerate() {
                n[4 + i] ^= b;
            }
        }
        n
    }

    /// The additional data of a TLS 1.2 record.
    fn aad12(seq: u64, typ: u8, len: usize) -> [u8; 13] {
        let mut a = [0u8; 13];
        a[..8].copy_from_slice(&seq.to_be_bytes());
        a[8] = typ;
        a[9] = 3;
        a[10] = 3;
        a[11..].copy_from_slice(&(len as u16).to_be_bytes());
        a
    }

    fn seal_with(&self, nonce: &[u8; 12], aad: &[u8], data: &mut [u8]) -> [u8; 16] {
        if self.suite.aes {
            aes::seal(&self.key[..self.suite.key_len], nonce, aad, data)
        } else {
            chacha::seal(&self.key, nonce, aad, data)
        }
    }

    fn open_with(&self, nonce: &[u8; 12], aad: &[u8], data: &mut [u8], tag: &[u8]) -> bool {
        if self.suite.aes {
            aes::open(&self.key[..self.suite.key_len], nonce, aad, data, tag)
        } else {
            chacha::open(&self.key, nonce, aad, data, tag)
        }
    }

    /// Encrypts a record body in place and returns its tag.
    pub(crate) fn seal(&mut self, header: &[u8], data: &mut [u8]) -> [u8; 16] {
        let nonce = self.nonce();
        self.seal_with(&nonce, header, data)
    }

    /// Checks and decrypts a record body in place.
    pub(crate) fn open(&mut self, header: &[u8], data: &mut [u8], tag: &[u8]) -> bool {
        let nonce = self.nonce();
        self.open_with(&nonce, header, data, tag)
    }

    fn nonce(&mut self) -> [u8; 12] {
        let mut n = self.iv;
        for (i, b) in self.seq.to_be_bytes().iter().enumerate() {
            n[4 + i] ^= b;
        }
        self.seq += 1;
        n
    }

    /// The next generation of keys (KeyUpdate).
    pub(crate) fn update(&mut self) {
        let n = self.suite.hash_len();
        let mut next = [0u8; MAX_SECRET];
        expand_label(self.suite.wide, &self.secret[..n], b"traffic upd", b"", &mut next[..n]);
        *self = Direction::new(&next[..n], self.suite);
        foddi_crypto::wipe(&mut next);
    }
}

impl Drop for Direction {
    fn drop(&mut self) {
        foddi_crypto::wipe(&mut self.secret);
        foddi_crypto::wipe(&mut self.key);
    }
}

/// Builds a message with length prefixes.
pub(crate) struct Writer<'a> {
    pub(crate) buf: &'a mut [u8],
    pub(crate) len: usize,
}

impl Writer<'_> {
    pub(crate) fn put(&mut self, data: &[u8]) {
        self.buf[self.len..self.len + data.len()].copy_from_slice(data);
        self.len += data.len();
    }

    pub(crate) fn u8(&mut self, v: u8) {
        self.put(&[v]);
    }

    pub(crate) fn u16(&mut self, v: u16) {
        self.put(&v.to_be_bytes());
    }

    /// Starts a length-prefixed block of `size` bytes (1, 2 or 3).
    pub(crate) fn open(&mut self, size: usize) -> (usize, usize) {
        let at = self.len;
        self.put(&[0, 0, 0][..size]);
        (at, size)
    }

    pub(crate) fn close(&mut self, (at, size): (usize, usize)) {
        let len = (self.len - at - size) as u32;
        let bytes = len.to_be_bytes();
        self.buf[at..at + size].copy_from_slice(&bytes[4 - size..]);
    }
}

/// Reads a handshake message body.
pub(crate) struct Reader<'a> {
    pub(crate) data: &'a [u8],
}

impl<'a> Reader<'a> {
    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if self.data.len() < n {
            return Err(Error::Protocol);
        }
        let (a, b) = self.data.split_at(n);
        self.data = b;
        Ok(a)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    pub(crate) fn u16(&mut self) -> Result<u16, Error> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u24(&mut self) -> Result<usize, Error> {
        let b = self.take(3)?;
        Ok((b[0] as usize) << 16 | (b[1] as usize) << 8 | b[2] as usize)
    }

    pub(crate) fn vec8(&mut self) -> Result<&'a [u8], Error> {
        let n = self.u8()? as usize;
        self.take(n)
    }

    pub(crate) fn vec16(&mut self) -> Result<&'a [u8], Error> {
        let n = self.u16()? as usize;
        self.take(n)
    }

    pub(crate) fn vec24(&mut self) -> Result<&'a [u8], Error> {
        let n = self.u24()?;
        self.take(n)
    }
}

/// The server's public key, copied out of its certificate.
struct ServerKey {
    rsa_n: [u8; 512],
    n_len: usize,
    rsa_e: [u8; 8],
    e_len: usize,
    point: [u8; 97],
    point_len: usize,
    curve: Option<Curve>,
}

impl ServerKey {
    fn from(key: &x509::PublicKey) -> Result<Self, Error> {
        let mut k = ServerKey {
            rsa_n: [0; 512],
            n_len: 0,
            rsa_e: [0; 8],
            e_len: 0,
            point: [0; 97],
            point_len: 0,
            curve: None,
        };
        match *key {
            x509::PublicKey::Rsa { n, e } => {
                if n.len() > 512 || e.len() > 8 {
                    return Err(Error::UnsupportedAlgorithm);
                }
                k.rsa_n[..n.len()].copy_from_slice(n);
                k.n_len = n.len();
                k.rsa_e[..e.len()].copy_from_slice(e);
                k.e_len = e.len();
            }
            x509::PublicKey::Ec { curve, point } => {
                if point.len() > 97 {
                    return Err(Error::UnsupportedAlgorithm);
                }
                k.point[..point.len()].copy_from_slice(point);
                k.point_len = point.len();
                k.curve = Some(curve);
            }
        }
        Ok(k)
    }

    /// Verifies a CertificateVerify (TLS 1.3) or ServerKeyExchange (TLS
    /// 1.2) signature. TLS 1.2 also allows PKCS#1 v1.5 signatures and
    /// ECDSA with any hash on any curve.
    fn verify(&self, scheme: u16, msg: &[u8], signature: &[u8], v12: bool) -> bool {
        let n = &self.rsa_n[..self.n_len];
        let e = &self.rsa_e[..self.e_len];
        let point = &self.point[..self.point_len];
        match (scheme, self.curve) {
            (0x0403, Some(Curve::P256)) => {
                sig::ecdsa_verify(Curve::P256, point, HashAlg::Sha256, msg, signature)
            }
            (0x0503, Some(Curve::P384)) => {
                sig::ecdsa_verify(Curve::P384, point, HashAlg::Sha384, msg, signature)
            }
            (0x0403 | 0x0503 | 0x0603, Some(curve)) if v12 => {
                let hash = match scheme {
                    0x0403 => HashAlg::Sha256,
                    0x0503 => HashAlg::Sha384,
                    _ => HashAlg::Sha512,
                };
                sig::ecdsa_verify(curve, point, hash, msg, signature)
            }
            (0x0401 | 0x0501 | 0x0601, None) if v12 && self.n_len > 0 => {
                let hash = match scheme {
                    0x0401 => HashAlg::Sha256,
                    0x0501 => HashAlg::Sha384,
                    _ => HashAlg::Sha512,
                };
                sig::rsa_pkcs1_verify(n, e, hash, msg, signature)
            }
            (0x0804, None) if self.n_len > 0 => {
                sig::rsa_pss_verify(n, e, HashAlg::Sha256, msg, signature)
            }
            (0x0805, None) if self.n_len > 0 => {
                sig::rsa_pss_verify(n, e, HashAlg::Sha384, msg, signature)
            }
            (0x0806, None) if self.n_len > 0 => {
                sig::rsa_pss_verify(n, e, HashAlg::Sha512, msg, signature)
            }
            _ => false,
        }
    }
}

/// Checks the Certificate message body and returns the server's key.
/// TLS 1.2 bodies have no request context and no per-certificate
/// extensions.
fn check_certificate(body: &[u8], cfg: &Config, v12: bool) -> Result<ServerKey, Error> {
    let mut r = Reader { data: body };
    if !v12 && !r.vec8()?.is_empty() {
        return Err(Error::Protocol);
    }
    let mut list = Reader { data: r.vec24()? };
    let mut certs: [&[u8]; x509::MAX_CHAIN] = [&[]; x509::MAX_CHAIN];
    let mut count = 0;
    while !list.data.is_empty() {
        let cert = list.vec24()?;
        if !v12 {
            list.vec16()?; // per-certificate extensions (OCSP, SCT): ignored
        }
        if count == x509::MAX_CHAIN {
            return Err(Error::TooBig);
        }
        certs[count] = cert;
        count += 1;
    }
    if let Some(pin) = cfg.pin {
        let leaf = certs[..count].first().ok_or(Error::BadCertificate)?;
        if !pin(&crate::cert::fingerprint(leaf)) {
            return Err(Error::UnknownIssuer);
        }
        return ServerKey::from(&x509::Certificate::parse(leaf)?.key);
    }
    let leaf = x509::verify_chain(&certs[..count], cfg.host, cfg.now, cfg.roots)?;
    ServerKey::from(&leaf.key)
}

/// A TLS 1.3 or 1.2 connection.
pub struct Client<'b, T: Transport> {
    t: T,
    b: &'b mut Buffers,
    /// Raw bytes received and not yet consumed.
    rx_len: usize,
    /// End of the record being processed, dropped by the next read.
    rec_end: usize,
    /// Application data not yet delivered (range in `rx`).
    plain: (usize, usize),
    hs_len: usize,
    read: Option<Direction>,
    write: Option<Direction>,
    handshaking: bool,
    eof: bool,
}

impl<'b, T: Transport> Client<'b, T> {
    /// Runs the handshake over `t`.
    pub fn connect(t: T, b: &'b mut Buffers, cfg: &Config) -> Result<Self, Error> {
        let mut c = Client {
            t,
            b,
            rx_len: 0,
            rec_end: 0,
            plain: (0, 0),
            hs_len: 0,
            read: None,
            write: None,
            handshaking: true,
            eof: false,
        };
        c.handshake(cfg)?;
        c.handshaking = false;
        Ok(c)
    }

    /// True when application data that already arrived can be read
    /// without waiting for the transport.
    pub fn buffered(&self) -> bool {
        self.plain.0 < self.plain.1 || self.rx_len > self.rec_end
    }

    /// The protocol version in use: 0x0304 (TLS 1.3) or 0x0303 (TLS 1.2).
    pub fn version(&self) -> u16 {
        if self.read.as_ref().is_some_and(|d| d.v12) { 0x0303 } else { 0x0304 }
    }

    /// The underlying transport.
    pub fn transport(&mut self) -> &mut T {
        &mut self.t
    }

    /// Discards the record processed last and reads the next whole one
    /// into `rx[..5 + len]`. Returns its type and length.
    fn next_record(&mut self) -> Result<(u8, usize), Error> {
        if self.rec_end > 0 {
            self.b.rx.copy_within(self.rec_end..self.rx_len, 0);
            self.rx_len -= self.rec_end;
            self.rec_end = 0;
        }
        loop {
            if self.rx_len >= 5 {
                let len = u16::from_be_bytes([self.b.rx[3], self.b.rx[4]]) as usize;
                if len > MAX_CIPHER {
                    return Err(Error::Protocol);
                }
                if self.rx_len >= 5 + len {
                    self.rec_end = 5 + len;
                    return Ok((self.b.rx[0], len));
                }
            }
            let n = self.t.recv(&mut self.b.rx[self.rx_len..]).map_err(Error::Io)?;
            if n == 0 {
                return Err(Error::Closed);
            }
            self.rx_len += n;
        }
    }

    /// The next record, decrypted when keys are in place. Returns its
    /// content type and the range of its contents in `rx`.
    fn read_plain(&mut self) -> Result<(u8, usize, usize), Error> {
        loop {
            let (typ, len) = self.next_record()?;
            if typ == CHANGE_CIPHER_SPEC {
                // Sent by servers for middlebox compatibility; meaningless.
                if self.handshaking && len == 1 && self.b.rx[5] == 1 {
                    continue;
                }
                return Err(Error::Protocol);
            }
            let Some(dir) = self.read.as_mut() else {
                return Ok((typ, 5, 5 + len));
            };
            if dir.v12 {
                let explicit = if dir.suite.aes { 8 } else { 0 };
                if len < explicit + 16 {
                    return Err(Error::Protocol);
                }
                let plain = len - explicit - 16;
                let seq = dir.seq;
                dir.seq += 1;
                let mut ex = [0u8; 8];
                ex[..explicit].copy_from_slice(&self.b.rx[5..5 + explicit]);
                let nonce = dir.nonce12(seq, &ex);
                let aad = Direction::aad12(seq, typ, plain);
                let start = 5 + explicit;
                let (body, tag) = self.b.rx[start..5 + len].split_at_mut(plain);
                if !dir.open_with(&nonce, &aad, body, tag) {
                    return Err(Error::BadRecord);
                }
                return Ok((typ, start, start + plain));
            }
            if typ != APPLICATION_DATA || len < 17 {
                return Err(Error::Protocol);
            }
            let mut header = [0u8; 5];
            header.copy_from_slice(&self.b.rx[..5]);
            let (body, tag) = self.b.rx[5..5 + len].split_at_mut(len - 16);
            if !dir.open(&header, body, tag) {
                return Err(Error::BadRecord);
            }
            // Strip the zero padding; the last non-zero byte is the type.
            let mut end = 5 + len - 16;
            while end > 5 && self.b.rx[end - 1] == 0 {
                end -= 1;
            }
            if end == 5 {
                return Err(Error::Protocol);
            }
            return Ok((self.b.rx[end - 1], 5, end - 1));
        }
    }

    fn alert(&self, start: usize, end: usize) -> Error {
        if end - start != 2 {
            return Error::Protocol;
        }
        Error::Alert(self.b.rx[start + 1])
    }

    /// The next whole handshake message, at `hs[..len]` (with its 4-byte
    /// header). Returns its type and length.
    fn next_handshake(&mut self) -> Result<(u8, usize), Error> {
        loop {
            if self.hs_len >= 4 {
                let len = 4
                    + ((self.b.hs[1] as usize) << 16
                        | (self.b.hs[2] as usize) << 8
                        | self.b.hs[3] as usize);
                if len > HS_SIZE {
                    return Err(Error::TooBig);
                }
                if self.hs_len >= len {
                    return Ok((self.b.hs[0], len));
                }
            }
            let (typ, s, e) = self.read_plain()?;
            match typ {
                HANDSHAKE => {
                    let n = e - s;
                    if self.hs_len + n > HS_SIZE {
                        return Err(Error::TooBig);
                    }
                    self.b.hs[self.hs_len..self.hs_len + n].copy_from_slice(&self.b.rx[s..e]);
                    self.hs_len += n;
                }
                ALERT => return Err(self.alert(s, e)),
                _ => return Err(Error::Protocol),
            }
        }
    }

    fn consume_handshake(&mut self, n: usize) {
        self.b.hs.copy_within(n..self.hs_len, 0);
        self.hs_len -= n;
    }

    /// Sends `data` as records of type `typ`, encrypted when keys are in
    /// place.
    fn write_record(&mut self, typ: u8, data: &[u8]) -> Result<(), Error> {
        for chunk in data.chunks(MAX_PLAIN) {
            let n = chunk.len();
            let tx = &mut self.b.tx;
            let total = match self.write.as_mut() {
                None => {
                    let version = if typ == HANDSHAKE && chunk.first() == Some(&CLIENT_HELLO) {
                        0x0301u16
                    } else {
                        0x0303
                    };
                    tx[0] = typ;
                    tx[1..3].copy_from_slice(&version.to_be_bytes());
                    tx[3..5].copy_from_slice(&(n as u16).to_be_bytes());
                    tx[5..5 + n].copy_from_slice(chunk);
                    5 + n
                }
                Some(dir) if dir.v12 => {
                    let explicit = if dir.suite.aes { 8 } else { 0 };
                    let seq = dir.seq;
                    dir.seq += 1;
                    let ex = seq.to_be_bytes();
                    let len = explicit + n + 16;
                    tx[..5].copy_from_slice(&[typ, 3, 3, (len >> 8) as u8, len as u8]);
                    tx[5..5 + explicit].copy_from_slice(&ex[..explicit]);
                    let body = 5 + explicit;
                    tx[body..body + n].copy_from_slice(chunk);
                    let nonce = dir.nonce12(seq, &ex);
                    let aad = Direction::aad12(seq, typ, n);
                    let tag = dir.seal_with(&nonce, &aad, &mut tx[body..body + n]);
                    tx[body + n..body + n + 16].copy_from_slice(&tag);
                    5 + len
                }
                Some(dir) => {
                    let len = n + 1 + 16;
                    let header = [APPLICATION_DATA, 3, 3, (len >> 8) as u8, len as u8];
                    tx[..5].copy_from_slice(&header);
                    tx[5..5 + n].copy_from_slice(chunk);
                    tx[5 + n] = typ;
                    let tag = dir.seal(&header, &mut tx[5..6 + n]);
                    tx[6 + n..6 + n + 16].copy_from_slice(&tag);
                    5 + len
                }
            };
            self.t.send(&self.b.tx[..total]).map_err(Error::Io)?;
        }
        Ok(())
    }

    fn handshake(&mut self, cfg: &Config) -> Result<(), Error> {
        let mut secret = [0u8; 32];
        (cfg.random)(&mut secret);
        let public = x25519::public_key(&secret);
        // A P-256 share too, for servers that do not offer X25519.
        let mut p_secret = [0u8; 32];
        loop {
            (cfg.random)(&mut p_secret);
            if p256::valid_secret(&p_secret) {
                break;
            }
        }
        let p_public = p256::public_key(&p_secret);
        let mut random = [0u8; 64];
        (cfg.random)(&mut random);
        let (client_random, session_id) = random.split_at(32);

        // ClientHello.
        let mut hello = [0u8; 640];
        let mut w = Writer { buf: &mut hello, len: 0 };
        w.u8(CLIENT_HELLO);
        let msg = w.open(3);
        w.u16(0x0303);
        w.put(client_random);
        w.u8(32);
        w.put(session_id);
        // ChaCha20 first: our AES is constant-time but slower. TLS 1.3
        // suites, then TLS 1.2 ones, then the renegotiation SCSV (RFC
        // 5746: we never renegotiate).
        let suites = [
            TLS_CHACHA20_POLY1305_SHA256,
            TLS_AES_128_GCM_SHA256,
            TLS_AES_256_GCM_SHA384,
            TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256,
            TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256,
            TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256,
            TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256,
            TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384,
            TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384,
            0x00ff,
        ];
        w.u16(2 * suites.len() as u16);
        for suite in suites {
            w.u16(suite);
        }
        w.put(&[1, 0]); // compression: null only
        let exts = w.open(2);
        // server_name
        let host = cfg.host.as_bytes();
        if host.len() > 255 {
            return Err(Error::TooBig);
        }
        w.u16(0);
        let e = w.open(2);
        let list = w.open(2);
        w.u8(0);
        w.u16(host.len() as u16);
        w.put(host);
        w.close(list);
        w.close(e);
        // supported_groups
        w.u16(10);
        w.put(&[0, 6, 0, 4]);
        w.u16(X25519);
        w.u16(SECP256R1);
        // signature_algorithms
        w.u16(13);
        let e = w.open(2);
        let list = w.open(2);
        for s in SCHEMES {
            w.u16(s);
        }
        w.close(list);
        w.close(e);
        // supported_versions: TLS 1.3, then 1.2
        w.u16(43);
        w.put(&[0, 5, 4, 3, 4, 3, 3]);
        // TLS 1.2: ec_point_formats (uncompressed only) and
        // extended_master_secret.
        w.u16(11);
        w.put(&[0, 2, 1, 0]);
        w.u16(23);
        w.put(&[0, 0]);
        // key_share
        w.u16(51);
        let e = w.open(2);
        let list = w.open(2);
        w.u16(X25519);
        w.u16(32);
        w.put(&public);
        w.u16(SECP256R1);
        w.u16(65);
        w.put(&p_public);
        w.close(list);
        w.close(e);
        // application_layer_protocol_negotiation
        if let Some(alpn) = cfg.alpn {
            w.u16(16);
            let e = w.open(2);
            let list = w.open(2);
            w.u8(alpn.len() as u8);
            w.put(alpn);
            w.close(list);
            w.close(e);
        }
        w.close(exts);
        w.close(msg);
        let hello_len = w.len;
        let mut transcript = Transcript::new();
        transcript.update(&hello[..hello_len]);
        self.write_record(HANDSHAKE, &hello[..hello_len])?;

        // ServerHello.
        let (typ, len) = self.next_handshake()?;
        if typ != SERVER_HELLO {
            return Err(Error::Protocol);
        }
        let mut server_key = [0u8; 65];
        let mut group = 0;
        let cs;
        let mut server_random = [0u8; 32];
        let (mut v13, mut ems) = (false, false);
        let suite;
        {
            let mut r = Reader { data: &self.b.hs[4..len] };
            if r.u16()? != 0x0303 {
                return Err(Error::Protocol);
            }
            server_random.copy_from_slice(r.take(32)?);
            if server_random == HRR_RANDOM {
                // A retry means the server wants a group we did not offer.
                return Err(Error::Unsupported);
            }
            let echoed = r.vec8()?;
            suite = r.u16()?;
            if r.u8()? != 0 {
                return Err(Error::Unsupported);
            }
            // A TLS 1.2 ServerHello may have no extensions at all.
            let mut exts = Reader { data: if r.data.is_empty() { &[] } else { r.vec16()? } };
            let mut key_ok = false;
            while !exts.data.is_empty() {
                let kind = exts.u16()?;
                let mut body = Reader { data: exts.vec16()? };
                match kind {
                    43 => {
                        if body.u16()? != 0x0304 {
                            return Err(Error::Unsupported);
                        }
                        v13 = true;
                    }
                    23 => ems = true,
                    51 => {
                        group = body.u16()?;
                        let key = body.vec16()?;
                        let want = match group {
                            X25519 => 32,
                            SECP256R1 => 65,
                            _ => return Err(Error::Unsupported),
                        };
                        if key.len() != want {
                            return Err(Error::Protocol);
                        }
                        server_key[..want].copy_from_slice(key);
                        key_ok = true;
                    }
                    _ => {}
                }
            }
            if v13 {
                if echoed != session_id || !key_ok {
                    return Err(Error::Protocol);
                }
                cs = match suite {
                    TLS_CHACHA20_POLY1305_SHA256 => Suite::CHACHA,
                    TLS_AES_128_GCM_SHA256 => Suite::AES128,
                    TLS_AES_256_GCM_SHA384 => Suite::AES256,
                    _ => return Err(Error::Unsupported),
                };
            } else {
                // TLS 1.2. A server that speaks 1.3 marks a forced
                // downgrade in its random.
                if server_random[24..] == DOWNGRADE_12 {
                    return Err(Error::Protocol);
                }
                cs = match suite {
                    TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256
                    | TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256 => Suite::CHACHA,
                    TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256
                    | TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256 => Suite::AES128,
                    TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384
                    | TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384 => Suite::AES256,
                    _ => return Err(Error::Unsupported),
                };
            }
        }
        transcript.wide = cs.wide;
        if !v13 {
            transcript.update(&self.b.hs[..len]);
            self.consume_handshake(len);
            let mut cr = [0u8; 32];
            cr.copy_from_slice(client_random);
            let keys = Shares { x_secret: secret, x_public: public, p_secret, p_public };
            foddi_crypto::wipe(&mut secret);
            foddi_crypto::wipe(&mut p_secret);
            let hello = Hello12 { client_random: cr, server_random, suite: cs, ems };
            return self.handshake12(cfg, transcript, hello, keys);
        }
        transcript.update(&self.b.hs[..len]);
        self.consume_handshake(len);

        let mut shared = if group == X25519 {
            let mut key = [0u8; 32];
            key.copy_from_slice(&server_key[..32]);
            let s = x25519::x25519(&secret, &key);
            if s.iter().all(|&b| b == 0) {
                return Err(Error::Protocol);
            }
            s
        } else {
            p256::shared_secret(&p_secret, &server_key).ok_or(Error::Protocol)?
        };
        foddi_crypto::wipe(&mut secret);
        foddi_crypto::wipe(&mut p_secret);

        // Key schedule up to the handshake secrets.
        let (wide, n) = (cs.wide, cs.hash_len());
        let zeros = [0u8; MAX_SECRET];
        let mut empty = [0u8; MAX_SECRET];
        if wide {
            Sha384::digest(b"", &mut empty);
        } else {
            Sha256::digest(b"", &mut empty);
        }
        let mut early = [0u8; MAX_SECRET];
        extract(wide, &zeros[..n], &zeros[..n], &mut early);
        let derived = derive_secret(wide, &early[..n], b"derived", &empty[..n]);
        let mut hs_secret = [0u8; MAX_SECRET];
        extract(wide, &derived[..n], &shared, &mut hs_secret);
        foddi_crypto::wipe(&mut shared);
        let th = transcript.hash();
        let client_hs = derive_secret(wide, &hs_secret[..n], b"c hs traffic", &th[..n]);
        let server_hs = derive_secret(wide, &hs_secret[..n], b"s hs traffic", &th[..n]);
        self.read = Some(Direction::new(&server_hs[..n], cs));

        // EncryptedExtensions, [CertificateRequest], Certificate,
        // CertificateVerify, Finished.
        let mut key: Option<ServerKey> = None;
        let mut cert_request: Option<([u8; 255], usize)> = None;
        let mut seen_ee = false;
        loop {
            let (typ, len) = self.next_handshake()?;
            let body = &self.b.hs[4..len];
            match typ {
                ENCRYPTED_EXTENSIONS if !seen_ee => seen_ee = true,
                CERTIFICATE_REQUEST if seen_ee && key.is_none() => {
                    let ctx = Reader { data: body }.vec8()?;
                    let mut c = [0u8; 255];
                    c[..ctx.len()].copy_from_slice(ctx);
                    cert_request = Some((c, ctx.len()));
                }
                CERTIFICATE if seen_ee && key.is_none() => {
                    key = Some(check_certificate(body, cfg, false)?)
                }
                CERTIFICATE_VERIFY if key.is_some() => {
                    let mut r = Reader { data: body };
                    let scheme = r.u16()?;
                    let signature = r.vec16()?;
                    let mut content = [0u8; 64 + 34 + MAX_SECRET];
                    content[..64].fill(0x20);
                    content[64..98].copy_from_slice(b"TLS 1.3, server CertificateVerify\0");
                    content[98..98 + n].copy_from_slice(&transcript.hash()[..n]);
                    let content = &content[..98 + n];
                    let ok =
                        key.as_ref().is_some_and(|k| k.verify(scheme, content, signature, false));
                    if !ok {
                        return Err(Error::BadSignature);
                    }
                    transcript.update(&self.b.hs[..len]);
                    self.consume_handshake(len);
                    break;
                }
                _ => return Err(Error::Protocol),
            }
            transcript.update(&self.b.hs[..len]);
            self.consume_handshake(len);
        }

        // Server Finished.
        let (typ, len) = self.next_handshake()?;
        if typ != FINISHED || len != 4 + n {
            return Err(Error::Protocol);
        }
        let mut finished_key = [0u8; MAX_SECRET];
        expand_label(wide, &server_hs[..n], b"finished", b"", &mut finished_key[..n]);
        let mut expect = [0u8; MAX_SECRET];
        hmac(wide, &finished_key[..n], &[&transcript.hash()[..n]], &mut expect);
        if !foddi_crypto::ct_eq(&expect[..n], &self.b.hs[4..len]) {
            return Err(Error::BadSignature);
        }
        transcript.update(&self.b.hs[..len]);
        self.consume_handshake(len);
        if self.hs_len != 0 {
            return Err(Error::Protocol);
        }
        let th_server_finished = transcript.hash();

        // Application secrets.
        let derived = derive_secret(wide, &hs_secret[..n], b"derived", &empty[..n]);
        let mut master = [0u8; MAX_SECRET];
        extract(wide, &derived[..n], &zeros[..n], &mut master);
        let client_ap =
            derive_secret(wide, &master[..n], b"c ap traffic", &th_server_finished[..n]);
        let server_ap =
            derive_secret(wide, &master[..n], b"s ap traffic", &th_server_finished[..n]);
        foddi_crypto::wipe(&mut hs_secret);
        foddi_crypto::wipe(&mut master);

        // Our flight: ChangeCipherSpec (compatibility), [empty
        // Certificate], Finished.
        self.write_record(CHANGE_CIPHER_SPEC, &[1])?;
        self.write = Some(Direction::new(&client_hs[..n], cs));
        if let Some((ctx, ctx_len)) = cert_request {
            let mut msg = [0u8; 4 + 1 + 255 + 3];
            let mut w = Writer { buf: &mut msg, len: 0 };
            w.u8(CERTIFICATE);
            let m = w.open(3);
            w.u8(ctx_len as u8);
            w.put(&ctx[..ctx_len]);
            w.put(&[0, 0, 0]);
            w.close(m);
            let n = w.len;
            transcript.update(&msg[..n]);
            self.write_record(HANDSHAKE, &msg[..n])?;
        }
        expand_label(wide, &client_hs[..n], b"finished", b"", &mut finished_key[..n]);
        let mut fin = [0u8; 4 + MAX_SECRET];
        fin[..4].copy_from_slice(&[FINISHED, 0, 0, n as u8]);
        hmac(wide, &finished_key[..n], &[&transcript.hash()[..n]], &mut fin[4..]);
        self.write_record(HANDSHAKE, &fin[..4 + n])?;
        foddi_crypto::wipe(&mut finished_key);

        self.write = Some(Direction::new(&client_ap[..n], cs));
        self.read = Some(Direction::new(&server_ap[..n], cs));
        Ok(())
    }

    /// The rest of a TLS 1.2 handshake (RFC 5246 section 7.3), after the
    /// ServerHello: Certificate, ServerKeyExchange (ECDHE, signed),
    /// [CertificateRequest], ServerHelloDone; then our ClientKeyExchange,
    /// ChangeCipherSpec and Finished, and the server's.
    fn handshake12(
        &mut self,
        cfg: &Config,
        mut transcript: Transcript,
        h: Hello12,
        keys: Shares,
    ) -> Result<(), Error> {
        let (typ, len) = self.next_handshake()?;
        if typ != CERTIFICATE {
            return Err(Error::Protocol);
        }
        let key = check_certificate(&self.b.hs[4..len], cfg, true)?;
        transcript.update(&self.b.hs[..len]);
        self.consume_handshake(len);

        // ServerKeyExchange: the server's ECDHE share, signed together
        // with both randoms.
        let (typ, len) = self.next_handshake()?;
        if typ != SERVER_KEY_EXCHANGE {
            return Err(Error::Protocol);
        }
        let mut pms: [u8; 32];
        let mut ours = [0u8; 65];
        let ours_len;
        {
            let body = &self.b.hs[4..len];
            let mut r = Reader { data: body };
            if r.u8()? != 3 {
                return Err(Error::Unsupported); // not a named curve
            }
            let group = r.u16()?;
            let point = r.vec8()?;
            let params = &body[..4 + point.len()];
            let scheme = r.u16()?;
            let signature = r.vec16()?;
            let mut signed = [0u8; 64 + 4 + 255];
            signed[..32].copy_from_slice(&h.client_random);
            signed[32..64].copy_from_slice(&h.server_random);
            signed[64..64 + params.len()].copy_from_slice(params);
            if !key.verify(scheme, &signed[..64 + params.len()], signature, true) {
                return Err(Error::BadSignature);
            }
            match group {
                X25519 if point.len() == 32 => {
                    let mut peer = [0u8; 32];
                    peer.copy_from_slice(point);
                    pms = x25519::x25519(&keys.x_secret, &peer);
                    if pms.iter().all(|&b| b == 0) {
                        return Err(Error::Protocol);
                    }
                    ours[..32].copy_from_slice(&keys.x_public);
                    ours_len = 32;
                }
                SECP256R1 => {
                    pms = p256::shared_secret(&keys.p_secret, point).ok_or(Error::Protocol)?;
                    ours = keys.p_public;
                    ours_len = 65;
                }
                _ => return Err(Error::Unsupported),
            }
        }
        drop(keys);
        transcript.update(&self.b.hs[..len]);
        self.consume_handshake(len);

        // [CertificateRequest], ServerHelloDone.
        let mut cert_requested = false;
        loop {
            let (typ, len) = self.next_handshake()?;
            transcript.update(&self.b.hs[..len]);
            self.consume_handshake(len);
            match typ {
                CERTIFICATE_REQUEST if !cert_requested => cert_requested = true,
                SERVER_HELLO_DONE if len == 4 => break,
                _ => return Err(Error::Protocol),
            }
        }
        if self.hs_len != 0 {
            return Err(Error::Protocol);
        }

        // Our flight: [empty Certificate], ClientKeyExchange.
        if cert_requested {
            let msg = [CERTIFICATE, 0, 0, 3, 0, 0, 0];
            transcript.update(&msg);
            self.write_record(HANDSHAKE, &msg)?;
        }
        let mut cke = [0u8; 4 + 1 + 65];
        cke[..5].copy_from_slice(&[CLIENT_KEY_EXCHANGE, 0, 0, 1 + ours_len as u8, ours_len as u8]);
        cke[5..5 + ours_len].copy_from_slice(&ours[..ours_len]);
        transcript.update(&cke[..5 + ours_len]);
        self.write_record(HANDSHAKE, &cke[..5 + ours_len])?;

        // Master secret and keys.
        let wide = h.suite.wide;
        let mut master = [0u8; 48];
        if h.ems {
            let th = transcript.hash();
            prf(wide, &pms, b"extended master secret", &[&th[..transcript.len()]], &mut master);
        } else {
            prf(wide, &pms, b"master secret", &[&h.client_random, &h.server_random], &mut master);
        }
        foddi_crypto::wipe(&mut pms);
        let kl = h.suite.key_len;
        let il = if h.suite.aes { 4 } else { 12 };
        let mut block = [0u8; 2 * 32 + 2 * 12];
        let kb = &mut block[..2 * (kl + il)];
        prf(wide, &master, b"key expansion", &[&h.server_random, &h.client_random], kb);
        let (client_key, rest) = kb.split_at(kl);
        let (server_key, rest) = rest.split_at(kl);
        let (client_iv, server_iv) = rest.split_at(il);
        let write = Direction::new12(client_key, client_iv, h.suite);
        let read = Direction::new12(server_key, server_iv, h.suite);
        foddi_crypto::wipe(&mut block);

        self.write_record(CHANGE_CIPHER_SPEC, &[1])?;
        self.write = Some(write);
        let mut fin = [0u8; 4 + 12];
        fin[..4].copy_from_slice(&[FINISHED, 0, 0, 12]);
        let th = transcript.hash();
        prf(wide, &master, b"client finished", &[&th[..transcript.len()]], &mut fin[4..]);
        transcript.update(&fin);
        self.write_record(HANDSHAKE, &fin)?;

        // The server's ChangeCipherSpec (skipped while handshaking) and
        // Finished, under its keys.
        self.read = Some(read);
        let (typ, len) = self.next_handshake()?;
        if typ != FINISHED || len != 4 + 12 {
            return Err(Error::Protocol);
        }
        let mut expect = [0u8; 12];
        let th = transcript.hash();
        prf(wide, &master, b"server finished", &[&th[..transcript.len()]], &mut expect);
        foddi_crypto::wipe(&mut master);
        if !foddi_crypto::ct_eq(&expect, &self.b.hs[4..len]) {
            return Err(Error::BadSignature);
        }
        self.consume_handshake(len);
        if self.hs_len != 0 {
            return Err(Error::Protocol);
        }
        Ok(())
    }

    /// Sends application data.
    pub fn write(&mut self, data: &[u8]) -> Result<(), Error> {
        self.write_record(APPLICATION_DATA, data)
    }

    /// Receives application data into `out`; returns 0 when the server
    /// has closed the connection.
    pub fn read(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        loop {
            let (start, end) = self.plain;
            if start < end {
                let n = out.len().min(end - start);
                out[..n].copy_from_slice(&self.b.rx[start..start + n]);
                self.plain.0 += n;
                return Ok(n);
            }
            if self.eof {
                return Ok(0);
            }
            let (typ, s, e) = match self.read_plain() {
                Err(Error::Closed) => {
                    self.eof = true;
                    return Ok(0);
                }
                r => r?,
            };
            match typ {
                APPLICATION_DATA => self.plain = (s, e),
                ALERT => match self.alert(s, e) {
                    Error::Alert(0) => self.eof = true, // close_notify
                    err => return Err(err),
                },
                HANDSHAKE => {
                    let n = e - s;
                    if self.hs_len + n > HS_SIZE {
                        return Err(Error::TooBig);
                    }
                    self.b.hs[self.hs_len..self.hs_len + n].copy_from_slice(&self.b.rx[s..e]);
                    self.hs_len += n;
                    self.post_handshake()?;
                }
                _ => return Err(Error::Protocol),
            }
        }
    }

    /// Handles complete post-handshake messages: session tickets are
    /// ignored (no resumption), key updates are followed.
    fn post_handshake(&mut self) -> Result<(), Error> {
        while self.hs_len >= 4 {
            let len = 4
                + ((self.b.hs[1] as usize) << 16
                    | (self.b.hs[2] as usize) << 8
                    | self.b.hs[3] as usize);
            if self.hs_len < len {
                break;
            }
            match self.b.hs[0] {
                // TLS 1.3 session tickets; TLS 1.2 HelloRequest (a wish to
                // renegotiate, which a client may ignore).
                NEW_SESSION_TICKET | HELLO_REQUEST => {}
                KEY_UPDATE if len == 5 => {
                    let requested = self.b.hs[4] == 1;
                    if let Some(r) = self.read.as_mut() {
                        r.update();
                    }
                    if requested {
                        self.write_record(HANDSHAKE, &[KEY_UPDATE, 0, 0, 1, 0])?;
                        if let Some(w) = self.write.as_mut() {
                            w.update();
                        }
                    }
                }
                _ => return Err(Error::Protocol),
            }
            self.consume_handshake(len);
        }
        Ok(())
    }

    /// Tells the server we are done (close_notify).
    pub fn close(&mut self) {
        let _ = self.write_record(ALERT, &[1, 0]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex<const N: usize>(s: &str) -> [u8; N] {
        let mut out = [0u8; N];
        for (i, b) in out.iter_mut().enumerate() {
            *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap();
        }
        out
    }

    /// The TLS 1.2 PRF with SHA-256: the test vector circulated on the
    /// IETF TLS list (secret, seed and label "test label", 100 bytes).
    #[test]
    fn prf_sha256() {
        let mut out = [0u8; 100];
        prf(
            false,
            &hex::<16>("9bbe436ba940f017b17652849a71db35"),
            b"test label",
            &[&hex::<16>("a0ba9f936cda311827a6f796ffd5198c")],
            &mut out,
        );
        assert_eq!(
            out,
            hex::<100>(concat!(
                "e3f229ba727be17b8d122620557cd453c2aab21d07c3d495329b52d4e61edb5a",
                "6b301791e90d35c9c9a46b4e14baf9af0fa022f7077def17abfd3797c0564bab",
                "4fbc91666e9def9b97fce34f796789baa48082d122ee42c5a72e5a5110fff701",
                "87347b66"
            ))
        );
    }

    /// The TLS 1.2 PRF with SHA-384, from the same set of vectors.
    #[test]
    fn prf_sha384() {
        let mut out = [0u8; 148];
        prf(
            true,
            &hex::<16>("b80b733d6ceefcdc71566ea48e5567df"),
            b"test label",
            &[&hex::<16>("cd665cf6a8447dd6ff8b27555edb7465")],
            &mut out,
        );
        assert_eq!(
            out,
            hex::<148>(concat!(
                "7b0c18e9ced410ed1804f2cfa34a336a1c14dffb4900bb5fd7942107e81c83cd",
                "e9ca0faa60be9fe34f82b1233c9146a0e534cb400fed2700884f9dc236f80edd",
                "8bfa961144c9e8d792eca722a7b32fc3d416d473ebc2c5fd4abfdad05d918425",
                "9b5bf8cd4d90fa0d31e2dec479e4f1a26066f2eea9a69236a3e52655c9e9aee6",
                "91c8f3a26854308d5eaa3be85e0990703d73e56f"
            ))
        );
    }
}
