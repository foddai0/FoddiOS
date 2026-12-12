//! The TLS 1.3 client (RFC 8446).

use crate::{Error, x509};
use foddi_crypto::hash::{Hash, Hmac, Sha256, hkdf_expand, hkdf_extract};
use foddi_crypto::sig::{self, Curve, HashAlg};
use foddi_crypto::{aes, chacha};
use foddi_crypto::{p256, x25519};

/// A reliable byte stream (a TCP connection).
pub trait Transport {
    fn send(&mut self, data: &[u8]) -> Result<(), i64>;
    /// Receives into `buf`; returns 0 at the end of the stream.
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, i64>;
}

const MAX_PLAIN: usize = 16384;
const MAX_CIPHER: usize = MAX_PLAIN + 256;
const RX_SIZE: usize = 5 + MAX_CIPHER;
/// Room for handshake messages; certificate chains are the largest.
const HS_SIZE: usize = 48 * 1024;
const TX_SIZE: usize = 5 + MAX_PLAIN + 1 + 16;

// Record content types.
const CHANGE_CIPHER_SPEC: u8 = 20;
const ALERT: u8 = 21;
const HANDSHAKE: u8 = 22;
const APPLICATION_DATA: u8 = 23;

// Handshake message types.
const CLIENT_HELLO: u8 = 1;
const SERVER_HELLO: u8 = 2;
const NEW_SESSION_TICKET: u8 = 4;
const ENCRYPTED_EXTENSIONS: u8 = 8;
const CERTIFICATE: u8 = 11;
const CERTIFICATE_REQUEST: u8 = 13;
const CERTIFICATE_VERIFY: u8 = 15;
const FINISHED: u8 = 20;
const KEY_UPDATE: u8 = 24;

const TLS_AES_128_GCM_SHA256: u16 = 0x1301;
const TLS_CHACHA20_POLY1305_SHA256: u16 = 0x1303;
const X25519: u16 = 0x001d;
const SECP256R1: u16 = 0x0017;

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
}

/// HKDF-Expand-Label (RFC 8446 section 7.1).
fn expand_label(secret: &[u8], label: &[u8], context: &[u8], out: &mut [u8]) {
    let len = (out.len() as u16).to_be_bytes();
    let label_len = [(6 + label.len()) as u8];
    let context_len = [context.len() as u8];
    hkdf_expand::<Sha256>(
        secret,
        &[&len, &label_len, b"tls13 ", label, &context_len, context],
        out,
    );
}

fn derive_secret(secret: &[u8], label: &[u8], transcript: &[u8; 32]) -> [u8; 32] {
    let mut out = [0u8; 32];
    expand_label(secret, label, transcript, &mut out);
    out
}

fn transcript_hash(t: &Sha256) -> [u8; 32] {
    let mut out = [0u8; 32];
    t.clone().finish(&mut out);
    out
}

/// Keys and sequence number for one direction.
struct Direction {
    secret: [u8; 32],
    /// 32 bytes for ChaCha20-Poly1305, the first 16 for AES-128-GCM.
    key: [u8; 32],
    /// The suite is TLS_AES_128_GCM_SHA256.
    aes: bool,
    iv: [u8; 12],
    seq: u64,
}

impl Direction {
    fn new(secret: [u8; 32], aes: bool) -> Self {
        let mut key = [0u8; 32];
        let mut iv = [0u8; 12];
        let key_len = if aes { 16 } else { 32 };
        expand_label(&secret, b"key", b"", &mut key[..key_len]);
        expand_label(&secret, b"iv", b"", &mut iv);
        Direction { secret, key, aes, iv, seq: 0 }
    }

    /// Encrypts a record body in place and returns its tag.
    fn seal(&mut self, header: &[u8], data: &mut [u8]) -> [u8; 16] {
        let nonce = self.nonce();
        if self.aes {
            aes::seal(&self.key[..16], &nonce, header, data)
        } else {
            chacha::seal(&self.key, &nonce, header, data)
        }
    }

    /// Checks and decrypts a record body in place.
    fn open(&mut self, header: &[u8], data: &mut [u8], tag: &[u8]) -> bool {
        let nonce = self.nonce();
        if self.aes {
            aes::open(&self.key[..16], &nonce, header, data, tag)
        } else {
            chacha::open(&self.key, &nonce, header, data, tag)
        }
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
    fn update(&mut self) {
        let mut next = [0u8; 32];
        expand_label(&self.secret, b"traffic upd", b"", &mut next);
        *self = Direction::new(next, self.aes);
    }
}

impl Drop for Direction {
    fn drop(&mut self) {
        foddi_crypto::wipe(&mut self.secret);
        foddi_crypto::wipe(&mut self.key);
    }
}

/// Builds a message with length prefixes.
struct Writer<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl Writer<'_> {
    fn put(&mut self, data: &[u8]) {
        self.buf[self.len..self.len + data.len()].copy_from_slice(data);
        self.len += data.len();
    }

    fn u8(&mut self, v: u8) {
        self.put(&[v]);
    }

    fn u16(&mut self, v: u16) {
        self.put(&v.to_be_bytes());
    }

    /// Starts a length-prefixed block of `size` bytes (1, 2 or 3).
    fn open(&mut self, size: usize) -> (usize, usize) {
        let at = self.len;
        self.put(&[0, 0, 0][..size]);
        (at, size)
    }

    fn close(&mut self, (at, size): (usize, usize)) {
        let len = (self.len - at - size) as u32;
        let bytes = len.to_be_bytes();
        self.buf[at..at + size].copy_from_slice(&bytes[4 - size..]);
    }
}

/// Reads a handshake message body.
struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if self.data.len() < n {
            return Err(Error::Protocol);
        }
        let (a, b) = self.data.split_at(n);
        self.data = b;
        Ok(a)
    }

    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, Error> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u24(&mut self) -> Result<usize, Error> {
        let b = self.take(3)?;
        Ok((b[0] as usize) << 16 | (b[1] as usize) << 8 | b[2] as usize)
    }

    fn vec8(&mut self) -> Result<&'a [u8], Error> {
        let n = self.u8()? as usize;
        self.take(n)
    }

    fn vec16(&mut self) -> Result<&'a [u8], Error> {
        let n = self.u16()? as usize;
        self.take(n)
    }

    fn vec24(&mut self) -> Result<&'a [u8], Error> {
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

    /// Verifies a CertificateVerify signature.
    fn verify(&self, scheme: u16, msg: &[u8], signature: &[u8]) -> bool {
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
fn check_certificate(body: &[u8], cfg: &Config) -> Result<ServerKey, Error> {
    let mut r = Reader { data: body };
    if !r.vec8()?.is_empty() {
        return Err(Error::Protocol);
    }
    let mut list = Reader { data: r.vec24()? };
    let mut certs: [&[u8]; x509::MAX_CHAIN] = [&[]; x509::MAX_CHAIN];
    let mut count = 0;
    while !list.data.is_empty() {
        let cert = list.vec24()?;
        list.vec16()?; // per-certificate extensions (OCSP, SCT): ignored
        if count == x509::MAX_CHAIN {
            return Err(Error::TooBig);
        }
        certs[count] = cert;
        count += 1;
    }
    let leaf = x509::verify_chain(&certs[..count], cfg.host, cfg.now, cfg.roots)?;
    ServerKey::from(&leaf.key)
}

/// A TLS 1.3 connection.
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
        // ChaCha20 first: our AES is constant-time but slower.
        w.u16(4);
        w.u16(TLS_CHACHA20_POLY1305_SHA256);
        w.u16(TLS_AES_128_GCM_SHA256);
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
        // supported_versions: TLS 1.3 only
        w.u16(43);
        w.put(&[0, 3, 2, 3, 4]);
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
        let mut transcript = Sha256::new();
        transcript.update(&hello[..hello_len]);
        self.write_record(HANDSHAKE, &hello[..hello_len])?;

        // ServerHello.
        let (typ, len) = self.next_handshake()?;
        if typ != SERVER_HELLO {
            return Err(Error::Protocol);
        }
        let mut server_key = [0u8; 65];
        let mut group = 0;
        let aes;
        {
            let mut r = Reader { data: &self.b.hs[4..len] };
            if r.u16()? != 0x0303 {
                return Err(Error::Protocol);
            }
            if r.take(32)? == HRR_RANDOM {
                // A retry means the server wants a group we did not offer.
                return Err(Error::Unsupported);
            }
            if r.vec8()? != session_id {
                return Err(Error::Protocol);
            }
            aes = match r.u16()? {
                TLS_CHACHA20_POLY1305_SHA256 => false,
                TLS_AES_128_GCM_SHA256 => true,
                _ => return Err(Error::Unsupported),
            };
            if r.u8()? != 0 {
                return Err(Error::Unsupported);
            }
            let mut exts = Reader { data: r.vec16()? };
            let (mut version_ok, mut key_ok) = (false, false);
            while !exts.data.is_empty() {
                let kind = exts.u16()?;
                let mut body = Reader { data: exts.vec16()? };
                match kind {
                    43 => version_ok = body.u16()? == 0x0304,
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
            if !version_ok || !key_ok {
                return Err(Error::Unsupported);
            }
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
        let zeros = [0u8; 32];
        let mut empty = [0u8; 32];
        Sha256::digest(b"", &mut empty);
        let mut early = [0u8; 32];
        hkdf_extract::<Sha256>(&zeros, &zeros, &mut early);
        let derived = derive_secret(&early, b"derived", &empty);
        let mut hs_secret = [0u8; 32];
        hkdf_extract::<Sha256>(&derived, &shared, &mut hs_secret);
        foddi_crypto::wipe(&mut shared);
        let th = transcript_hash(&transcript);
        let client_hs = derive_secret(&hs_secret, b"c hs traffic", &th);
        let server_hs = derive_secret(&hs_secret, b"s hs traffic", &th);
        self.read = Some(Direction::new(server_hs, aes));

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
                    key = Some(check_certificate(body, cfg)?)
                }
                CERTIFICATE_VERIFY if key.is_some() => {
                    let mut r = Reader { data: body };
                    let scheme = r.u16()?;
                    let signature = r.vec16()?;
                    let mut content = [0u8; 64 + 34 + 32];
                    content[..64].fill(0x20);
                    content[64..98].copy_from_slice(b"TLS 1.3, server CertificateVerify\0");
                    content[98..].copy_from_slice(&transcript_hash(&transcript));
                    let ok = key.as_ref().is_some_and(|k| k.verify(scheme, &content, signature));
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
        if typ != FINISHED || len != 4 + 32 {
            return Err(Error::Protocol);
        }
        let mut finished_key = [0u8; 32];
        expand_label(&server_hs, b"finished", b"", &mut finished_key);
        let mut expect = [0u8; 32];
        Hmac::<Sha256>::mac(&finished_key, &transcript_hash(&transcript), &mut expect);
        if !foddi_crypto::ct_eq(&expect, &self.b.hs[4..len]) {
            return Err(Error::BadSignature);
        }
        transcript.update(&self.b.hs[..len]);
        self.consume_handshake(len);
        if self.hs_len != 0 {
            return Err(Error::Protocol);
        }
        let th_server_finished = transcript_hash(&transcript);

        // Application secrets.
        let derived = derive_secret(&hs_secret, b"derived", &empty);
        let mut master = [0u8; 32];
        hkdf_extract::<Sha256>(&derived, &zeros, &mut master);
        let client_ap = derive_secret(&master, b"c ap traffic", &th_server_finished);
        let server_ap = derive_secret(&master, b"s ap traffic", &th_server_finished);
        foddi_crypto::wipe(&mut hs_secret);
        foddi_crypto::wipe(&mut master);

        // Our flight: ChangeCipherSpec (compatibility), [empty
        // Certificate], Finished.
        self.write_record(CHANGE_CIPHER_SPEC, &[1])?;
        self.write = Some(Direction::new(client_hs, aes));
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
        expand_label(&client_hs, b"finished", b"", &mut finished_key);
        let mut fin = [0u8; 4 + 32];
        fin[..4].copy_from_slice(&[FINISHED, 0, 0, 32]);
        Hmac::<Sha256>::mac(&finished_key, &transcript_hash(&transcript), &mut fin[4..]);
        self.write_record(HANDSHAKE, &fin)?;
        foddi_crypto::wipe(&mut finished_key);

        self.write = Some(Direction::new(client_ap, aes));
        self.read = Some(Direction::new(server_ap, aes));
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
                NEW_SESSION_TICKET => {}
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
