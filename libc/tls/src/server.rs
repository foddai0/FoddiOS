//! A TLS 1.3 server (RFC 8446) without I/O of its own: the caller moves
//! bytes between the socket and the connection (`input_space`/`received`,
//! `output`/`sent`) and between the connection and the application
//! (`read`, `write`), so one thread can serve many connections.
//!
//! What it does: full handshakes with X25519 or P-256 key exchange, the
//! TLS_CHACHA20_POLY1305_SHA256 and TLS_AES_128_GCM_SHA256 suites, one
//! ECDSA P-256 certificate (ecdsa_secp256r1_sha256 signatures), ALPN
//! "http/1.1", key updates and close_notify. What it does not: TLS 1.2,
//! HelloRetryRequest (every current client sends an X25519 or P-256
//! share first), client certificates, session tickets and 0-RTT.

use crate::Error;
use crate::cert::{self, Writer as DerWriter};
use crate::tls::{
    ALERT, APPLICATION_DATA, CERTIFICATE, CERTIFICATE_VERIFY, CHANGE_CIPHER_SPEC, CLIENT_HELLO,
    Direction, ENCRYPTED_EXTENSIONS, FINISHED, HANDSHAKE, KEY_UPDATE, MAX_CIPHER, MAX_PLAIN,
    Reader, SECP256R1, SERVER_HELLO, Suite, TLS_AES_128_GCM_SHA256, TLS_CHACHA20_POLY1305_SHA256,
    Writer, X25519,
};
use foddi_crypto::hash::{Hash, Hmac, Sha256, hkdf_extract};
use foddi_crypto::{p256, x25519};

/// Both suites the server offers use SHA-256.
fn expand(secret: &[u8], label: &[u8], context: &[u8], out: &mut [u8]) {
    crate::tls::expand_label(false, secret, label, context, out)
}

fn derive(secret: &[u8], label: &[u8], transcript: &[u8; 32]) -> [u8; 32] {
    let full = crate::tls::derive_secret(false, secret, label, transcript);
    let mut out = [0u8; 32];
    out.copy_from_slice(&full[..32]);
    out
}

fn transcript_hash(t: &Sha256) -> [u8; 32] {
    let mut out = [0u8; 32];
    t.clone().finish(&mut out);
    out
}

const RX_SIZE: usize = 5 + MAX_CIPHER;
/// Client hellos with post-quantum key shares are about 2 KiB.
const HS_SIZE: usize = 4096;
/// One full record, or the server's first flight.
const OUT_SIZE: usize = 5 + MAX_PLAIN + 1 + 16 + 256;
/// ecdsa_secp256r1_sha256.
const ECDSA_P256_SHA256: u16 = 0x0403;
const HTTP11: &[u8] = b"http/1.1";

/// The server's certificate (DER) and its P-256 secret key.
pub struct Identity<'a> {
    pub cert: &'a [u8],
    pub key: [u8; 32],
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    /// Waiting for the ClientHello.
    Hello,
    /// Our flight is out; waiting for the client's Finished.
    Finished,
    /// Application data flows.
    Open,
    /// The client said close_notify, or the connection failed.
    Closed,
}

/// One connection (about 38 KiB: keep it in a static).
pub struct Server {
    state: State,
    rx: [u8; RX_SIZE],
    rx_len: usize,
    /// End of the record whose contents are being read (dropped once
    /// they are).
    rec_end: usize,
    /// Decrypted application data not read yet, in `rx`.
    plain: (usize, usize),
    hs: [u8; HS_SIZE],
    hs_len: usize,
    out: [u8; OUT_SIZE],
    out_pos: usize,
    out_len: usize,
    read: Option<Direction>,
    write: Option<Direction>,
    aes: bool,
    /// What the client's Finished must hold, and the traffic secrets to
    /// switch to after it.
    expect_finished: [u8; 32],
    client_ap: [u8; 32],
    alpn: bool,
}

impl Server {
    fn suite(&self) -> Suite {
        if self.aes { Suite::AES128 } else { Suite::CHACHA }
    }

    pub const fn new() -> Self {
        Server {
            state: State::Hello,
            rx: [0; RX_SIZE],
            rx_len: 0,
            rec_end: 0,
            plain: (0, 0),
            hs: [0; HS_SIZE],
            hs_len: 0,
            out: [0; OUT_SIZE],
            out_pos: 0,
            out_len: 0,
            read: None,
            write: None,
            aes: false,
            expect_finished: [0; 32],
            client_ap: [0; 32],
            alpn: false,
        }
    }

    /// Makes the connection ready for a new client.
    pub fn reset(&mut self) {
        self.state = State::Hello;
        self.rx_len = 0;
        self.rec_end = 0;
        self.plain = (0, 0);
        self.hs_len = 0;
        self.out_pos = 0;
        self.out_len = 0;
        self.read = None;
        self.write = None;
        foddi_crypto::wipe(&mut self.client_ap);
        self.alpn = false;
    }

    /// The handshake is done and application data can flow.
    pub fn is_open(&self) -> bool {
        self.state == State::Open
    }

    /// The client closed the connection (close_notify) and every byte it
    /// sent has been read.
    pub fn is_closed(&self) -> bool {
        self.state == State::Closed && self.plain.0 == self.plain.1
    }

    /// Bytes received and not handed over yet: decrypted data, or more
    /// records than the one being read.
    pub fn has_input(&self) -> bool {
        self.plain.0 < self.plain.1 || self.rx_len > self.rec_end.max(5)
    }

    /// Where to put bytes from the socket (may be empty while decrypted
    /// data waits to be read).
    pub fn input_space(&mut self) -> &mut [u8] {
        self.compact();
        &mut self.rx[self.rx_len..]
    }

    pub fn received(&mut self, n: usize) {
        self.rx_len = (self.rx_len + n).min(RX_SIZE);
    }

    /// Bytes to send to the socket.
    pub fn output(&self) -> &[u8] {
        &self.out[self.out_pos..self.out_len]
    }

    pub fn sent(&mut self, n: usize) {
        self.out_pos = (self.out_pos + n).min(self.out_len);
        if self.out_pos == self.out_len {
            self.out_pos = 0;
            self.out_len = 0;
        }
    }

    /// Takes decrypted application data.
    pub fn read(&mut self, out: &mut [u8]) -> usize {
        let (s, e) = self.plain;
        let n = out.len().min(e - s);
        out[..n].copy_from_slice(&self.rx[s..s + n]);
        self.plain.0 += n;
        n
    }

    /// Encrypts as much of `data` as fits in the output; returns how many
    /// bytes it took (0 before the handshake is done or while the output
    /// is full).
    pub fn write(&mut self, data: &[u8]) -> usize {
        if self.state != State::Open {
            return 0;
        }
        let mut done = 0;
        while done < data.len() {
            let room = (OUT_SIZE - self.out_len).saturating_sub(5 + 1 + 16);
            let n = (data.len() - done).min(MAX_PLAIN).min(room);
            if n == 0 {
                break;
            }
            if self.record(APPLICATION_DATA, &data[done..done + n]).is_err() {
                break;
            }
            done += n;
        }
        done
    }

    /// Queues close_notify.
    pub fn close(&mut self) {
        if self.write.is_some() {
            let _ = self.record(ALERT, &[1, 0]);
        }
    }

    /// Drops the record whose contents were all read.
    fn compact(&mut self) {
        if self.rec_end > 0 && self.plain.0 == self.plain.1 {
            self.rx.copy_within(self.rec_end..self.rx_len, 0);
            self.rx_len -= self.rec_end;
            self.rec_end = 0;
            self.plain = (0, 0);
        }
    }

    /// Works through the input: runs the handshake, decrypts application
    /// data (one record at a time, kept until read). An error means the
    /// connection must be closed; an alert for the client may be in the
    /// output.
    pub fn process(&mut self, id: &Identity, random: fn(&mut [u8])) -> Result<(), Error> {
        let r = self.process_inner(id, random);
        if let Err(e) = r {
            let description = match e {
                Error::BadRecord => 20,    // bad_record_mac
                Error::Unsupported => 40,  // handshake_failure
                Error::BadSignature => 51, // decrypt_error
                Error::TooBig => 22,       // record_overflow
                _ => 10,                   // unexpected_message
            };
            if self.state != State::Closed {
                let _ = self.record(ALERT, &[2, description]);
            }
            self.state = State::Closed;
        }
        r
    }

    fn process_inner(&mut self, id: &Identity, random: fn(&mut [u8])) -> Result<(), Error> {
        loop {
            if self.plain.0 < self.plain.1 || self.state == State::Closed {
                return Ok(());
            }
            self.compact();
            if self.rx_len < 5 {
                return Ok(());
            }
            let typ = self.rx[0];
            let len = u16::from_be_bytes([self.rx[3], self.rx[4]]) as usize;
            if len > MAX_CIPHER {
                return Err(Error::TooBig);
            }
            if self.rx_len < 5 + len {
                return Ok(());
            }
            self.rec_end = 5 + len;
            if typ == CHANGE_CIPHER_SPEC {
                // Middlebox compatibility; meaningless.
                if self.state == State::Open || len != 1 || self.rx[5] != 1 {
                    return Err(Error::Protocol);
                }
                continue;
            }
            let (typ, s, e) = match self.read.as_mut() {
                None => (typ, 5, 5 + len),
                Some(dir) => {
                    if typ != APPLICATION_DATA || len < 17 {
                        return Err(Error::Protocol);
                    }
                    let mut header = [0u8; 5];
                    header.copy_from_slice(&self.rx[..5]);
                    let (body, tag) = self.rx[5..5 + len].split_at_mut(len - 16);
                    if !dir.open(&header, body, tag) {
                        return Err(Error::BadRecord);
                    }
                    let mut end = 5 + len - 16;
                    while end > 5 && self.rx[end - 1] == 0 {
                        end -= 1;
                    }
                    if end == 5 {
                        return Err(Error::Protocol);
                    }
                    (self.rx[end - 1], 5, end - 1)
                }
            };
            match typ {
                APPLICATION_DATA if self.state == State::Open => self.plain = (s, e),
                ALERT => {
                    // close_notify ends the stream; anything else is fatal.
                    if e - s == 2 && self.rx[s + 1] == 0 {
                        self.state = State::Closed;
                        return Ok(());
                    }
                    let d = self.rx.get(s + 1).copied().unwrap_or(0);
                    self.state = State::Closed;
                    return Err(Error::Alert(d));
                }
                HANDSHAKE => {
                    let n = e - s;
                    if self.hs_len + n > HS_SIZE {
                        return Err(Error::TooBig);
                    }
                    self.hs[self.hs_len..self.hs_len + n].copy_from_slice(&self.rx[s..e]);
                    self.hs_len += n;
                    self.handshake(id, random)?;
                }
                _ => return Err(Error::Protocol),
            }
        }
    }

    /// Handles the complete handshake messages received.
    fn handshake(&mut self, id: &Identity, random: fn(&mut [u8])) -> Result<(), Error> {
        while self.hs_len >= 4 {
            let len = 4
                + ((self.hs[1] as usize) << 16 | (self.hs[2] as usize) << 8 | self.hs[3] as usize);
            if len > HS_SIZE {
                return Err(Error::TooBig);
            }
            if self.hs_len < len {
                return Ok(());
            }
            match (self.hs[0], self.state) {
                (CLIENT_HELLO, State::Hello) => self.client_hello(len, id, random)?,
                (FINISHED, State::Finished) => {
                    if len != 4 + 32
                        || !foddi_crypto::ct_eq(&self.hs[4..len], &self.expect_finished)
                    {
                        return Err(Error::BadSignature);
                    }
                    self.read = Some(Direction::new(&self.client_ap, self.suite()));
                    foddi_crypto::wipe(&mut self.client_ap);
                    self.state = State::Open;
                }
                (KEY_UPDATE, State::Open) if len == 5 => {
                    let requested = self.hs[4] == 1;
                    if let Some(r) = self.read.as_mut() {
                        r.update();
                    }
                    if requested {
                        self.record(HANDSHAKE, &[KEY_UPDATE, 0, 0, 1, 0])?;
                        if let Some(w) = self.write.as_mut() {
                            w.update();
                        }
                    }
                }
                _ => return Err(Error::Protocol),
            }
            self.hs.copy_within(len..self.hs_len, 0);
            self.hs_len -= len;
        }
        Ok(())
    }

    /// Answers a ClientHello with our whole flight: ServerHello,
    /// EncryptedExtensions, Certificate, CertificateVerify, Finished.
    fn client_hello(
        &mut self,
        len: usize,
        id: &Identity,
        random: fn(&mut [u8]),
    ) -> Result<(), Error> {
        let mut session_id = [0u8; 32];
        let session_len;
        let (mut chacha, mut aes) = (false, false);
        let (mut v13, mut ecdsa, mut http11) = (false, false, false);
        let mut x_share = [0u8; 32];
        let mut p_share = [0u8; 65];
        let (mut have_x, mut have_p) = (false, false);
        {
            let mut r = Reader { data: &self.hs[4..len] };
            r.u16()?;
            r.take(32)?;
            let sid = r.vec8()?;
            if sid.len() > 32 {
                return Err(Error::Protocol);
            }
            session_id[..sid.len()].copy_from_slice(sid);
            session_len = sid.len();
            let mut suites = Reader { data: r.vec16()? };
            while !suites.data.is_empty() {
                match suites.u16()? {
                    TLS_CHACHA20_POLY1305_SHA256 => chacha = true,
                    TLS_AES_128_GCM_SHA256 => aes = true,
                    _ => {}
                }
            }
            r.vec8()?;
            let mut exts = Reader { data: if r.data.is_empty() { &[] } else { r.vec16()? } };
            while !exts.data.is_empty() {
                let kind = exts.u16()?;
                let mut body = Reader { data: exts.vec16()? };
                match kind {
                    43 => {
                        let mut versions = Reader { data: body.vec8()? };
                        while !versions.data.is_empty() {
                            v13 |= versions.u16()? == 0x0304;
                        }
                    }
                    13 => {
                        let mut schemes = Reader { data: body.vec16()? };
                        while !schemes.data.is_empty() {
                            ecdsa |= schemes.u16()? == ECDSA_P256_SHA256;
                        }
                    }
                    51 => {
                        let mut shares = Reader { data: body.vec16()? };
                        while !shares.data.is_empty() {
                            let group = shares.u16()?;
                            let key = shares.vec16()?;
                            match (group, key.len()) {
                                (X25519, 32) if !have_x => {
                                    x_share.copy_from_slice(key);
                                    have_x = true;
                                }
                                (SECP256R1, 65) if !have_p => {
                                    p_share.copy_from_slice(key);
                                    have_p = true;
                                }
                                _ => {}
                            }
                        }
                    }
                    16 => {
                        let mut protocols = Reader { data: body.vec16()? };
                        while !protocols.data.is_empty() {
                            http11 |= protocols.vec8()? == HTTP11;
                        }
                    }
                    _ => {}
                }
            }
        }
        if !v13 || !ecdsa || !(chacha || aes) || !(have_x || have_p) {
            return Err(Error::Unsupported);
        }
        // ChaCha20 first: our AES is constant-time but slower.
        self.aes = !chacha;
        self.alpn = http11;
        let suite = if self.aes { TLS_AES_128_GCM_SHA256 } else { TLS_CHACHA20_POLY1305_SHA256 };
        let mut transcript = Sha256::new();
        transcript.update(&self.hs[..len]);

        // Key exchange: X25519 when the client sent a share for it.
        let mut secret = [0u8; 32];
        let mut public = [0u8; 65];
        let (group, public_len, mut shared) = if have_x {
            random(&mut secret);
            public[..32].copy_from_slice(&x25519::public_key(&secret));
            let s = x25519::x25519(&secret, &x_share);
            if s.iter().all(|&b| b == 0) {
                return Err(Error::Protocol);
            }
            (X25519, 32, s)
        } else {
            loop {
                random(&mut secret);
                if p256::valid_secret(&secret) {
                    break;
                }
            }
            public = p256::public_key(&secret);
            let s = p256::shared_secret(&secret, &p_share).ok_or(Error::Protocol)?;
            (SECP256R1, 65, s)
        };
        foddi_crypto::wipe(&mut secret);

        // ServerHello.
        let mut msg = [0u8; 256];
        let mut w = Writer { buf: &mut msg, len: 0 };
        w.u8(SERVER_HELLO);
        let m = w.open(3);
        w.u16(0x0303);
        let mut server_random = [0u8; 32];
        random(&mut server_random);
        w.put(&server_random);
        w.u8(session_len as u8);
        w.put(&session_id[..session_len]);
        w.u16(suite);
        w.u8(0);
        let exts = w.open(2);
        w.u16(43);
        w.put(&[0, 2, 3, 4]);
        w.u16(51);
        let e = w.open(2);
        w.u16(group);
        w.u16(public_len as u16);
        w.put(&public[..public_len]);
        w.close(e);
        w.close(exts);
        w.close(m);
        let n = w.len;
        transcript.update(&msg[..n]);
        self.record(HANDSHAKE, &msg[..n])?;
        if session_len > 0 {
            self.record(CHANGE_CIPHER_SPEC, &[1])?;
        }

        // Handshake secrets.
        let zeros = [0u8; 32];
        let mut empty = [0u8; 32];
        Sha256::digest(b"", &mut empty);
        let mut early = [0u8; 32];
        hkdf_extract::<Sha256>(&zeros, &zeros, &mut early);
        let derived = derive(&early, b"derived", &empty);
        let mut hs_secret = [0u8; 32];
        hkdf_extract::<Sha256>(&derived, &shared, &mut hs_secret);
        foddi_crypto::wipe(&mut shared);
        let th = transcript_hash(&transcript);
        let client_hs = derive(&hs_secret, b"c hs traffic", &th);
        let server_hs = derive(&hs_secret, b"s hs traffic", &th);
        self.write = Some(Direction::new(&server_hs, self.suite()));

        // EncryptedExtensions: ALPN when the client asked for HTTP/1.1.
        let mut w = Writer { buf: &mut msg, len: 0 };
        w.u8(ENCRYPTED_EXTENSIONS);
        let m = w.open(3);
        let exts = w.open(2);
        if self.alpn {
            w.u16(16);
            let e = w.open(2);
            let list = w.open(2);
            w.u8(HTTP11.len() as u8);
            w.put(HTTP11);
            w.close(list);
            w.close(e);
        }
        w.close(exts);
        w.close(m);
        let n = w.len;
        transcript.update(&msg[..n]);
        self.record(HANDSHAKE, &msg[..n])?;

        // Certificate.
        let mut head = [0u8; 4 + 1 + 3 + 3];
        let cert_len = id.cert.len();
        let body = 1 + 3 + 3 + cert_len + 2;
        head[0] = CERTIFICATE;
        head[1..4].copy_from_slice(&(body as u32).to_be_bytes()[1..]);
        head[4] = 0;
        head[5..8].copy_from_slice(&((cert_len + 5) as u32).to_be_bytes()[1..]);
        head[8..11].copy_from_slice(&(cert_len as u32).to_be_bytes()[1..]);
        let total = head.len() + cert_len + 2;
        if total > MAX_PLAIN || self.out_len + total + 64 > OUT_SIZE {
            return Err(Error::TooBig);
        }
        transcript.update(&head);
        transcript.update(id.cert);
        transcript.update(&[0, 0]);
        let mut whole = [0u8; 2048];
        let whole = whole.get_mut(..total).ok_or(Error::TooBig)?;
        whole[..head.len()].copy_from_slice(&head);
        whole[head.len()..head.len() + cert_len].copy_from_slice(id.cert);
        whole[total - 2..].fill(0);
        self.record(HANDSHAKE, whole)?;

        // CertificateVerify.
        let mut content = [0u8; 64 + 34 + 32];
        content[..64].fill(0x20);
        content[64..98].copy_from_slice(b"TLS 1.3, server CertificateVerify\0");
        content[98..].copy_from_slice(&transcript_hash(&transcript));
        let mut digest = [0u8; 32];
        Sha256::digest(&content, &mut digest);
        let mut sig = [0u8; 80];
        let mut dw = DerWriter::new(&mut sig);
        cert::signature(&mut dw, &id.key, &digest);
        let sig_len = dw.finish().ok_or(Error::TooBig)?;
        let mut w = Writer { buf: &mut msg, len: 0 };
        w.u8(CERTIFICATE_VERIFY);
        let m = w.open(3);
        w.u16(ECDSA_P256_SHA256);
        w.u16(sig_len as u16);
        w.put(&sig[..sig_len]);
        w.close(m);
        let n = w.len;
        transcript.update(&msg[..n]);
        self.record(HANDSHAKE, &msg[..n])?;

        // Finished.
        let mut finished_key = [0u8; 32];
        expand(&server_hs, b"finished", b"", &mut finished_key);
        let mut fin = [0u8; 4 + 32];
        fin[..4].copy_from_slice(&[FINISHED, 0, 0, 32]);
        Hmac::<Sha256>::mac(&finished_key, &transcript_hash(&transcript), &mut fin[4..]);
        transcript.update(&fin);
        self.record(HANDSHAKE, &fin)?;

        // Application secrets, and what the client's Finished must be.
        let th = transcript_hash(&transcript);
        let derived = derive(&hs_secret, b"derived", &empty);
        let mut master = [0u8; 32];
        hkdf_extract::<Sha256>(&derived, &zeros, &mut master);
        self.client_ap = derive(&master, b"c ap traffic", &th);
        let server_ap = derive(&master, b"s ap traffic", &th);
        expand(&client_hs, b"finished", b"", &mut finished_key);
        Hmac::<Sha256>::mac(&finished_key, &th, &mut self.expect_finished);
        foddi_crypto::wipe(&mut finished_key);
        foddi_crypto::wipe(&mut hs_secret);
        foddi_crypto::wipe(&mut master);
        self.write = Some(Direction::new(&server_ap, self.suite()));
        self.read = Some(Direction::new(&client_hs, self.suite()));
        self.state = State::Finished;
        Ok(())
    }

    /// Appends a record of type `typ` to the output, encrypted when keys
    /// are in place.
    fn record(&mut self, typ: u8, data: &[u8]) -> Result<(), Error> {
        let n = data.len();
        let at = self.out_len;
        let need = 5 + n + 1 + 16;
        if n > MAX_PLAIN || at + need > OUT_SIZE {
            return Err(Error::TooBig);
        }
        let out = &mut self.out;
        let total = match self.write.as_mut() {
            None => {
                out[at..at + 5].copy_from_slice(&[typ, 3, 3, (n >> 8) as u8, n as u8]);
                out[at + 5..at + 5 + n].copy_from_slice(data);
                5 + n
            }
            Some(dir) => {
                let len = n + 1 + 16;
                let header = [APPLICATION_DATA, 3, 3, (len >> 8) as u8, len as u8];
                out[at..at + 5].copy_from_slice(&header);
                out[at + 5..at + 5 + n].copy_from_slice(data);
                out[at + 5 + n] = typ;
                let tag = dir.seal(&header, &mut out[at + 5..at + 6 + n]);
                out[at + 6 + n..at + 6 + n + 16].copy_from_slice(&tag);
                5 + len
            }
        };
        self.out_len += total;
        Ok(())
    }
}

impl Default for Server {
    fn default() -> Self {
        Self::new()
    }
}
