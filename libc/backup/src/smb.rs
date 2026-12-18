//! An SMB destination ([MS-SMB2], dialects 3.0.2 and 3.1.1): a shared
//! folder on a NAS, a Windows PC or another FoddiOS. Objects map to files
//! under a base folder of the share, `data/3f/...` to nested folders.
//!
//! The client signs in with NTLMv2 (the user name and password of an
//! account on the server), signs every message with AES-CMAC and, when
//! the server agrees (SMB 3.1.1 with AES-GCM or AES-CCM), encrypts them.
//! SMB 1 and SMB 2.x are not offered. The TCP connection (netd on FoddiOS,
//! a fake server in the tests) is behind [`Link`].

use crate::store::Store;
use crate::{Error, Rng};
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use foddi_crypto::aes::{self, Aes, Cmac};
use foddi_crypto::hash::{Hash, Sha512};
use foddi_smb::{le, ntlm, smb3, spnego, util};

/// A byte stream to the server (TCP port 445).
pub trait Link {
    fn send(&mut self, data: &[u8]) -> Result<(), Error>;
    /// Reads at least one byte (an error when the connection is closed).
    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, Error>;
}

/// The parts of an `smb://host[:port]/share/folder` address.
#[derive(Debug, PartialEq)]
pub struct Address<'a> {
    pub host: &'a str,
    pub port: u16,
    pub share: &'a str,
    /// The folder inside the share, `/`-separated, without slashes at
    /// either end (empty for the share itself).
    pub folder: &'a str,
}

pub fn split_url(url: &str) -> Result<Address<'_>, Error> {
    let rest = url
        .strip_prefix("smb://")
        .ok_or(Error::Unsupported("an SMB address starts with smb://"))?;
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    if authority.is_empty() || authority.contains('@') {
        return Err(Error::Unsupported("the address has no host"));
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().map_err(|_| Error::Unsupported("bad port"))?),
        None => (authority, 445),
    };
    let path = path.trim_matches('/');
    let (share, folder) = path.split_once('/').unwrap_or((path, ""));
    if share.is_empty() || host.is_empty() {
        return Err(Error::Unsupported("the address names no shared folder"));
    }
    Ok(Address { host, port, share, folder: folder.trim_matches('/') })
}

// Commands.
const NEGOTIATE: u16 = 0;
const SESSION_SETUP: u16 = 1;
const TREE_CONNECT: u16 = 3;
const CREATE: u16 = 5;
const CLOSE: u16 = 6;
const READ: u16 = 8;
const WRITE: u16 = 9;
const QUERY_DIRECTORY: u16 = 14;
const SET_INFO: u16 = 17;

// Header flags.
const FLAG_RESPONSE: u32 = 0x1;
const FLAG_ASYNC: u32 = 0x2;
const FLAG_SIGNED: u32 = 0x8;

// Status codes ([MS-ERREF]).
const SUCCESS: u32 = 0;
const PENDING: u32 = 0x0000_0103;
const NO_MORE_FILES: u32 = 0x8000_0006;
const MORE_PROCESSING_REQUIRED: u32 = 0xC000_0016;
const OBJECT_NAME_NOT_FOUND: u32 = 0xC000_0034;
const OBJECT_NAME_COLLISION: u32 = 0xC000_0035;
const OBJECT_PATH_NOT_FOUND: u32 = 0xC000_003A;
const NO_SUCH_FILE: u32 = 0xC000_000F;
const LOGON_FAILURE: u32 = 0xC000_006D;
const ACCESS_DENIED: u32 = 0xC000_0022;
const BAD_NETWORK_NAME: u32 = 0xC000_00CC;

// Access masks, dispositions and options of CREATE.
const READ_ACCESS: u32 = 0x0012_0089; // read data, attributes, EAs, sync
const WRITE_ACCESS: u32 = 0x0012_019f; // read and write data, attributes
const DELETE: u32 = 0x0001_0000;
const LIST_ACCESS: u32 = 0x0010_0081; // list, read attributes, sync
const SHARE_ALL: u32 = 7;
const OPEN: u32 = 1;
const OPEN_IF: u32 = 3;
const OVERWRITE_IF: u32 = 5;
const DIRECTORY_FILE: u32 = 0x1;
const NON_DIRECTORY_FILE: u32 = 0x40;
const DELETE_ON_CLOSE: u32 = 0x1000;

/// The largest read or write in one request (one credit).
const MAX_IO: usize = 65536;
/// The largest message accepted from the server.
const MAX_MESSAGE: usize = MAX_IO + 4096;

const SESSION_FLAG_ENCRYPT: u16 = 0x0004;
const SHARE_FLAG_ENCRYPT: u32 = 0x0008;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Cipher {
    Ccm,
    Gcm,
}

/// A response: header fields and the body after the 64-byte header.
struct Reply {
    status: u32,
    session_id: u64,
    tree_id: u32,
    /// The whole message (header included), for offsets that count from
    /// its start.
    msg: Vec<u8>,
}

impl Reply {
    fn body(&self) -> &[u8] {
        &self.msg[64..]
    }

    /// `len` bytes at an offset counted from the start of the message.
    fn at(&self, offset: usize, len: usize) -> Result<&[u8], Error> {
        self.msg.get(offset..offset + len).ok_or(Error::Io(String::from("SMB: short response")))
    }
}

/// An open connection with a signed-in session and a connected share.
pub struct Smb<L: Link, R: Rng> {
    link: L,
    rng: R,
    dialect: u16,
    message_id: u64,
    session_id: u64,
    tree_id: u32,
    sign_key: Option<[u8; 16]>,
    /// (client-to-server key, server-to-client key, algorithm).
    cipher: Option<([u8; 16], [u8; 16], Cipher)>,
    /// Encrypt every request (the server or the share asks for it, or
    /// a cipher was agreed).
    encrypt: bool,
    nonce: u64,
    /// The base folder inside the share, `\`-separated, ending in `\`
    /// unless empty.
    base: String,
    /// Folders known to exist (relative, `/`-separated, ending in `/`).
    made: BTreeSet<String>,
    uploads: u64,
    max_read: usize,
    max_write: usize,
}

fn io(what: &str) -> Error {
    Error::Io(String::from(what))
}

fn status_error(what: &str, status: u32) -> Error {
    let why = match status {
        LOGON_FAILURE => "wrong user name or password",
        ACCESS_DENIED => "access denied",
        BAD_NETWORK_NAME => "no such shared folder",
        OBJECT_PATH_NOT_FOUND | OBJECT_NAME_NOT_FOUND => "not found",
        _ => "",
    };
    if why.is_empty() {
        Error::Io(format!("SMB {what}: status {status:#010x}"))
    } else {
        Error::Io(format!("SMB {what}: {why}"))
    }
}

/// UTF-16LE of a string, for names on the wire.
fn utf16(s: &str) -> Result<Vec<u8>, Error> {
    let mut out = vec![0u8; s.len() * 4 + 2];
    let n = util::utf16_encode(s, &mut out).ok_or(io("SMB: name too long"))?;
    out.truncate(n);
    Ok(out)
}

/// One SHA-512 step of the SMB 3.1.1 pre-authentication integrity hash.
fn chain(previous: &[u8; 64], msg: &[u8]) -> [u8; 64] {
    let mut h = Sha512::new();
    h.update(previous);
    h.update(msg);
    let mut out = [0u8; 64];
    h.finish(&mut out);
    out
}

/// AES-CMAC signature of a message with its signature field zero.
fn cmac(key: &[u8; 16], msg: &[u8]) -> [u8; 16] {
    let mut m = Cmac::new(key);
    m.update(&msg[..48]);
    m.update(&[0u8; 16]);
    m.update(&msg[64..]);
    m.finish()
}

impl<L: Link, R: Rng> Smb<L, R> {
    /// Connects to `\\host\share`, signs in as `user` (an empty `domain`
    /// is the server's own accounts) and makes `folder` if it is missing.
    pub fn connect(
        link: L,
        rng: R,
        addr: &Address,
        user: &str,
        domain: &str,
        password: &str,
    ) -> Result<Self, Error> {
        let mut base = String::new();
        for part in addr.folder.split('/').filter(|p| !p.is_empty()) {
            check_name(part)?;
            base.push_str(part);
            base.push('\\');
        }
        let mut s = Smb {
            link,
            rng,
            dialect: 0,
            message_id: 0,
            session_id: 0,
            tree_id: 0,
            sign_key: None,
            cipher: None,
            encrypt: false,
            nonce: 0,
            base,
            made: BTreeSet::new(),
            uploads: 0,
            max_read: MAX_IO,
            max_write: MAX_IO,
        };
        let mut preauth = [0u8; 64];
        s.negotiate(&mut preauth)?;
        s.session_setup(&mut preauth, user, domain, password)?;
        s.tree_connect(addr.host, addr.share)?;
        // The base folder, one level at a time.
        let mut dir = String::new();
        for part in addr.folder.split('/').filter(|p| !p.is_empty()) {
            let parent = dir.clone();
            dir.push_str(part);
            dir.push('\\');
            s.make_dir_abs(&dir[..dir.len() - 1], &parent)?;
        }
        Ok(s)
    }

    /// The connection, for tests that look at the server.
    pub fn link(&mut self) -> &mut L {
        &mut self.link
    }

    fn header(&mut self, command: u16, msg: &mut [u8]) {
        msg[..64].fill(0);
        msg[..4].copy_from_slice(b"\xfeSMB");
        le::put16(msg, 4, 64);
        le::put16(msg, 6, 1); // credit charge
        le::put16(msg, 12, command);
        le::put16(msg, 14, 64); // credits asked for
        le::put64(msg, 24, self.message_id);
        le::put32(msg, 36, self.tree_id);
        le::put64(msg, 40, self.session_id);
        self.message_id += 1;
    }

    fn send_frame(&mut self, msg: &[u8]) -> Result<(), Error> {
        let n = msg.len();
        let mut frame = Vec::with_capacity(n + 4);
        frame.extend_from_slice(&[0, (n >> 16) as u8, (n >> 8) as u8, n as u8]);
        frame.extend_from_slice(msg);
        self.link.send(&frame)
    }

    fn recv_exact(&mut self, buf: &mut [u8]) -> Result<(), Error> {
        let mut got = 0;
        while got < buf.len() {
            let n = self.link.recv(&mut buf[got..])?;
            if n == 0 {
                return Err(io("SMB: the server closed the connection"));
            }
            got += n;
        }
        Ok(())
    }

    fn recv_frame(&mut self) -> Result<Vec<u8>, Error> {
        let mut head = [0u8; 4];
        self.recv_exact(&mut head)?;
        let n = (head[1] as usize) << 16 | (head[2] as usize) << 8 | head[3] as usize;
        if head[0] != 0 || !(64..=MAX_MESSAGE + 52).contains(&n) {
            return Err(io("SMB: bad message from the server"));
        }
        let mut msg = vec![0u8; n];
        self.recv_exact(&mut msg)?;
        Ok(msg)
    }

    /// Sends one request (`msg` with its header written by [`header`])
    /// and returns its final response, checked and decrypted.
    fn exchange(&mut self, mut msg: Vec<u8>) -> Result<Reply, Error> {
        let id = le::u64(&msg, 24);
        if let (true, Some((key, _, alg))) = (self.encrypt, self.cipher) {
            let sealed = self.seal(&key, alg, &msg);
            self.send_frame(&sealed)?;
        } else {
            if let Some(key) = self.sign_key {
                let flags = le::u32(&msg, 16) | FLAG_SIGNED;
                le::put32(&mut msg, 16, flags);
                let sig = cmac(&key, &msg);
                msg[48..64].copy_from_slice(&sig);
            }
            self.send_frame(&msg)?;
        }
        foddi_crypto::wipe(&mut msg);
        loop {
            let mut m = self.recv_frame()?;
            let was_encrypted = m.starts_with(b"\xfdSMB");
            if was_encrypted {
                m = self.open(&m)?;
            } else if self.encrypt {
                return Err(io("SMB: the server sent an unencrypted message"));
            }
            if m.len() < 64 || &m[..4] != b"\xfeSMB" {
                return Err(io("SMB: bad message from the server"));
            }
            let flags = le::u32(&m, 16);
            let status = le::u32(&m, 8);
            if flags & FLAG_RESPONSE == 0 || le::u64(&m, 24) != id {
                return Err(io("SMB: unexpected message from the server"));
            }
            if status == PENDING && flags & FLAG_ASYNC != 0 {
                continue; // an interim answer; the real one follows
            }
            if !was_encrypted
                && let Some(key) = self.sign_key
                && (flags & FLAG_SIGNED == 0 || !foddi_crypto::ct_eq(&cmac(&key, &m), &m[48..64]))
            {
                return Err(io("SMB: a response's signature does not match"));
            }
            return Ok(Reply {
                status,
                session_id: le::u64(&m, 40),
                tree_id: le::u32(&m, 36),
                msg: m,
            });
        }
    }

    fn next_nonce(&mut self) -> [u8; 16] {
        self.nonce += 1;
        let mut n = [0u8; 16];
        n[..8].copy_from_slice(&self.nonce.to_le_bytes());
        self.rng.fill(&mut n[8..11]);
        n
    }

    /// Wraps a message in a transform header and encrypts it.
    fn seal(&mut self, key: &[u8; 16], alg: Cipher, msg: &[u8]) -> Vec<u8> {
        let mut out = vec![0u8; 52 + msg.len()];
        out[..4].copy_from_slice(b"\xfdSMB");
        let nonce = self.next_nonce();
        let nonce_len = if alg == Cipher::Gcm { 12 } else { 11 };
        out[20..20 + nonce_len].copy_from_slice(&nonce[..nonce_len]);
        le::put32(&mut out, 36, msg.len() as u32);
        le::put16(&mut out, 42, 1); // encrypted
        le::put64(&mut out, 44, self.session_id);
        let (head, data) = out.split_at_mut(52);
        data.copy_from_slice(msg);
        match alg {
            Cipher::Gcm => {
                let mut n = [0u8; 12];
                n.copy_from_slice(&head[20..32]);
                let tag = aes::seal(key, &n, &head[20..52], data);
                head[4..20].copy_from_slice(&tag);
            }
            Cipher::Ccm => {
                let mut tag = [0u8; 16];
                aes::ccm_seal(&Aes::new(key), &head[20..31], &head[20..52], data, &mut tag);
                head[4..20].copy_from_slice(&tag);
            }
        }
        out
    }

    /// Opens an encrypted message from the server.
    fn open(&self, m: &[u8]) -> Result<Vec<u8>, Error> {
        let (_, key, alg) = self.cipher.ok_or(io("SMB: an encrypted message out of turn"))?;
        if m.len() < 52 || le::u64(m, 44) != self.session_id {
            return Err(io("SMB: bad encrypted message"));
        }
        let size = le::u32(m, 36) as usize;
        let (head, data) = m.split_at(52);
        if size != data.len() {
            return Err(io("SMB: bad encrypted message"));
        }
        let mut data = data.to_vec();
        let ok = match alg {
            Cipher::Gcm => {
                let mut n = [0u8; 12];
                n.copy_from_slice(&head[20..32]);
                aes::open(&key, &n, &head[20..52], &mut data, &head[4..20])
            }
            Cipher::Ccm => aes::ccm_open(
                &Aes::new(&key),
                &head[20..31],
                &head[20..52],
                &mut data,
                &head[4..20],
            ),
        };
        if !ok {
            return Err(io("SMB: an encrypted message does not check out"));
        }
        Ok(data)
    }

    fn negotiate(&mut self, preauth: &mut [u8; 64]) -> Result<(), Error> {
        let mut msg = vec![0u8; 64 + 36 + 4];
        self.header(NEGOTIATE, &mut msg);
        let b = &mut msg[64..];
        le::put16(b, 0, 36);
        le::put16(b, 2, 2); // dialect count
        le::put16(b, 4, 1); // signing enabled
        let mut guid = [0u8; 16];
        self.rng.fill(&mut guid);
        b[12..28].copy_from_slice(&guid);
        le::put16(b, 36, 0x0302);
        le::put16(b, 38, 0x0311);
        // Negotiate contexts (3.1.1), each aligned to 8 bytes.
        let first = msg.len().div_ceil(8) * 8;
        msg.resize(first, 0);
        let mut salt = [0u8; 32];
        self.rng.fill(&mut salt);
        let ctx = |msg: &mut Vec<u8>, kind: u16, data: &[u8]| {
            let at = msg.len().div_ceil(8) * 8;
            msg.resize(at, 0);
            let mut h = [0u8; 8];
            le::put16(&mut h, 0, kind);
            le::put16(&mut h, 2, data.len() as u16);
            msg.extend_from_slice(&h);
            msg.extend_from_slice(data);
        };
        let mut pre = vec![1, 0, 32, 0, 1, 0];
        pre.extend_from_slice(&salt);
        ctx(&mut msg, 1, &pre); // SHA-512 and a salt
        ctx(&mut msg, 2, &[2, 0, 2, 0, 1, 0]); // AES-128-GCM, AES-128-CCM
        ctx(&mut msg, 8, &[1, 0, 1, 0]); // AES-CMAC signing
        le::put32(&mut msg, 64 + 28, first as u32);
        le::put16(&mut msg, 64 + 32, 3);
        *preauth = chain(&[0; 64], &msg);
        let r = self.exchange(msg)?;
        if r.status != SUCCESS {
            return Err(status_error("negotiate", r.status));
        }
        let b = r.body();
        if b.len() < 64 {
            return Err(io("SMB: short negotiate response"));
        }
        self.dialect = le::u16(b, 4);
        self.max_read = (le::u32(b, 32) as usize).clamp(4096, MAX_IO);
        self.max_write = (le::u32(b, 36) as usize).clamp(4096, MAX_IO);
        match self.dialect {
            0x0302 => {}
            0x0311 => {
                *preauth = chain(preauth, &r.msg);
                let mut at = le::u32(b, 60) as usize;
                for _ in 0..le::u16(b, 6) {
                    at = at.div_ceil(8) * 8;
                    let head = r.at(at, 8)?;
                    let (kind, len) = (le::u16(head, 0), le::u16(head, 2) as usize);
                    let data = r.at(at + 8, len)?;
                    if kind == 2 && len >= 4 && le::u16(data, 0) == 1 {
                        self.cipher = match le::u16(data, 2) {
                            1 => Some(([0; 16], [0; 16], Cipher::Ccm)),
                            2 => Some(([0; 16], [0; 16], Cipher::Gcm)),
                            _ => None,
                        };
                    }
                    if kind == 8 && len >= 4 && le::u16(data, 2) != 1 {
                        return Err(io("SMB: the server signs with an algorithm we do not know"));
                    }
                    at += 8 + len;
                }
            }
            _ => {
                return Err(Error::Unsupported(
                    "the server does not speak SMB 3 (turn on SMB 3 on the NAS)",
                ));
            }
        }
        Ok(())
    }

    fn setup_request(&mut self, token: &[u8]) -> Vec<u8> {
        let mut msg = vec![0u8; 64 + 24 + token.len()];
        self.header(SESSION_SETUP, &mut msg);
        let b = &mut msg[64..];
        le::put16(b, 0, 25);
        b[3] = 1; // signing enabled
        le::put16(b, 12, 64 + 24);
        le::put16(b, 14, token.len() as u16);
        b[24..].copy_from_slice(token);
        msg
    }

    fn security_buffer(r: &Reply) -> Result<&[u8], Error> {
        let b = r.body();
        if b.len() < 8 {
            return Err(io("SMB: short session setup response"));
        }
        r.at(le::u16(b, 4) as usize, le::u16(b, 6) as usize)
    }

    fn session_setup(
        &mut self,
        preauth: &mut [u8; 64],
        user: &str,
        domain: &str,
        password: &str,
    ) -> Result<(), Error> {
        let mut neg = [0u8; 64];
        let nn = ntlm::negotiate(&mut neg).ok_or(io("NTLM"))?;
        let mut tok = [0u8; 256];
        let tn = spnego::client_init(&mut tok, &neg[..nn]).ok_or(io("SPNEGO"))?;
        let msg = self.setup_request(&tok[..tn]);
        let mut hash = chain(preauth, &msg);
        let r = self.exchange(msg)?;
        if r.status != MORE_PROCESSING_REQUIRED {
            return Err(status_error("sign-in", r.status));
        }
        hash = chain(&hash, &r.msg);
        self.session_id = r.session_id;
        let (challenge, _) =
            spnego::parse_resp(Self::security_buffer(&r)?).ok_or(io("SMB: bad sign-in answer"))?;
        let challenge = challenge.to_vec();
        let mut random = ntlm::ClientRandom { client_challenge: [0; 8], session_key: [0; 16] };
        self.rng.fill(&mut random.client_challenge);
        self.rng.fill(&mut random.session_key);
        let mut nt = ntlm::nt_hash(password);
        let mut auth = vec![0u8; 2048];
        let a =
            ntlm::authenticate(&mut auth, &neg[..nn], &challenge, &nt, user, domain, &random, 0)
                .ok_or(io("SMB: the server's sign-in challenge is not usable"))?;
        foddi_crypto::wipe(&mut nt);
        foddi_crypto::wipe(&mut random.session_key);
        let mic = ntlm::client_signature(&a.exported, a.flags, 0, spnego::CLIENT_MECH_LIST);
        let mut wrapped = vec![0u8; 2200];
        let wn = spnego::client_resp(&mut wrapped, &auth[..a.len], &mic)
            .ok_or(io("SMB: sign-in message too long"))?;
        let msg = self.setup_request(&wrapped[..wn]);
        hash = chain(&hash, &msg);
        // The signing and cipher keys; the final response is signed.
        let key = a.exported;
        let (sign, c2s, s2c) = if self.dialect == 0x0311 {
            (
                smb3::kdf(&key, smb3::SIGN_LABEL_311, &hash),
                smb3::kdf(&key, smb3::CIPHER_IN_LABEL_311, &hash),
                smb3::kdf(&key, smb3::CIPHER_OUT_LABEL_311, &hash),
            )
        } else {
            (
                smb3::kdf(&key, smb3::SIGN_LABEL_30, smb3::SIGN_CONTEXT_30),
                smb3::kdf(&key, smb3::CIPHER_LABEL_30, smb3::CIPHER_IN_CONTEXT_30),
                smb3::kdf(&key, smb3::CIPHER_LABEL_30, smb3::CIPHER_OUT_CONTEXT_30),
            )
        };
        *preauth = hash;
        let r = self.exchange(msg)?;
        if r.status != SUCCESS {
            return Err(status_error("sign-in", r.status));
        }
        // The final response must be signed with the new key (encrypted
        // ones are checked by their tag instead).
        let flags = le::u32(&r.msg, 16);
        if flags & FLAG_SIGNED == 0 || !foddi_crypto::ct_eq(&cmac(&sign, &r.msg), &r.msg[48..64]) {
            return Err(io("SMB: the server did not prove it knows the password"));
        }
        self.sign_key = Some(sign);
        let session_flags = le::u16(r.body(), 2);
        if session_flags & 0x3 != 0 {
            // Guest or anonymous: the server did not check the password.
            return Err(io("SMB: the server signed us in as a guest"));
        }
        if let Some((_, _, alg)) = self.cipher {
            self.cipher = Some((c2s, s2c, alg));
            self.encrypt = true;
        } else if session_flags & SESSION_FLAG_ENCRYPT != 0 {
            return Err(io("SMB: the server wants encryption we cannot do"));
        }
        Ok(())
    }

    fn tree_connect(&mut self, host: &str, share: &str) -> Result<(), Error> {
        let path = utf16(&format!("\\\\{host}\\{share}"))?;
        let mut msg = vec![0u8; 64 + 8 + path.len()];
        self.header(TREE_CONNECT, &mut msg);
        let b = &mut msg[64..];
        le::put16(b, 0, 9);
        le::put16(b, 4, 64 + 8);
        le::put16(b, 6, path.len() as u16);
        b[8..].copy_from_slice(&path);
        let r = self.exchange(msg)?;
        if r.status != SUCCESS {
            return Err(status_error("open the shared folder", r.status));
        }
        let b = r.body();
        if b.len() < 16 || b[2] != 1 {
            return Err(io("SMB: that is not a shared folder of files"));
        }
        if le::u32(b, 4) & SHARE_FLAG_ENCRYPT != 0 && self.cipher.is_none() {
            return Err(io("SMB: the shared folder wants encryption we cannot do"));
        }
        self.tree_id = r.tree_id;
        Ok(())
    }

    /// CREATE: opens `path` (share-relative, `\`-separated); returns the
    /// file id and the file's size, or the status.
    fn create(
        &mut self,
        path: &str,
        access: u32,
        disposition: u32,
        options: u32,
    ) -> Result<Result<([u8; 16], u64), u32>, Error> {
        let name = utf16(path)?;
        let mut msg = vec![0u8; 64 + 56 + name.len().max(1)];
        self.header(CREATE, &mut msg);
        let b = &mut msg[64..];
        le::put16(b, 0, 57);
        le::put32(b, 4, 2); // impersonation
        le::put32(b, 24, access);
        le::put32(b, 28, if options & DIRECTORY_FILE != 0 { 0x10 } else { 0x80 });
        le::put32(b, 32, SHARE_ALL);
        le::put32(b, 36, disposition);
        le::put32(b, 40, options);
        le::put16(b, 44, 64 + 56);
        le::put16(b, 46, name.len() as u16);
        b[56..56 + name.len()].copy_from_slice(&name);
        let r = self.exchange(msg)?;
        if r.status != SUCCESS {
            return Ok(Err(r.status));
        }
        let b = r.body();
        if b.len() < 80 {
            return Err(io("SMB: short create response"));
        }
        let mut id = [0u8; 16];
        id.copy_from_slice(&b[64..80]);
        Ok(Ok((id, le::u64(b, 48))))
    }

    fn close(&mut self, id: &[u8; 16]) -> Result<(), Error> {
        let mut msg = vec![0u8; 64 + 24];
        self.header(CLOSE, &mut msg);
        let b = &mut msg[64..];
        le::put16(b, 0, 24);
        b[8..24].copy_from_slice(id);
        let r = self.exchange(msg)?;
        if r.status != SUCCESS {
            return Err(status_error("close", r.status));
        }
        Ok(())
    }

    fn read(&mut self, id: &[u8; 16], offset: u64, len: usize) -> Result<Vec<u8>, Error> {
        let mut msg = vec![0u8; 64 + 49];
        self.header(READ, &mut msg);
        let b = &mut msg[64..];
        le::put16(b, 0, 49);
        b[2] = 0x50;
        le::put32(b, 4, len as u32);
        le::put64(b, 8, offset);
        b[16..32].copy_from_slice(id);
        let r = self.exchange(msg)?;
        if r.status != SUCCESS {
            return Err(status_error("read", r.status));
        }
        let b = r.body();
        if b.len() < 16 {
            return Err(io("SMB: short read response"));
        }
        Ok(r.at(b[2] as usize, le::u32(b, 4) as usize)?.to_vec())
    }

    fn write(&mut self, id: &[u8; 16], offset: u64, data: &[u8]) -> Result<(), Error> {
        let mut msg = vec![0u8; 64 + 48 + data.len()];
        self.header(WRITE, &mut msg);
        let b = &mut msg[64..];
        le::put16(b, 0, 49);
        le::put16(b, 2, 64 + 48);
        le::put32(b, 4, data.len() as u32);
        le::put64(b, 8, offset);
        b[16..32].copy_from_slice(id);
        b[48..].copy_from_slice(data);
        let r = self.exchange(msg)?;
        if r.status != SUCCESS {
            return Err(status_error("write", r.status));
        }
        if r.body().len() < 8 || le::u32(r.body(), 4) as usize != data.len() {
            return Err(io("SMB: short write"));
        }
        Ok(())
    }

    fn set_info(&mut self, id: &[u8; 16], class: u8, data: &[u8]) -> Result<u32, Error> {
        let mut msg = vec![0u8; 64 + 32 + data.len()];
        self.header(SET_INFO, &mut msg);
        let b = &mut msg[64..];
        le::put16(b, 0, 33);
        b[2] = 1; // file information
        b[3] = class;
        le::put32(b, 4, data.len() as u32);
        le::put16(b, 8, 64 + 32);
        b[16..32].copy_from_slice(id);
        b[32..].copy_from_slice(data);
        Ok(self.exchange(msg)?.status)
    }

    /// The entries of an open directory: (name, is a folder).
    fn list_dir(&mut self, id: &[u8; 16]) -> Result<Vec<(String, bool)>, Error> {
        let pattern = utf16("*")?;
        let mut out = Vec::new();
        let mut first = true;
        loop {
            let mut msg = vec![0u8; 64 + 32 + pattern.len()];
            self.header(QUERY_DIRECTORY, &mut msg);
            let b = &mut msg[64..];
            le::put16(b, 0, 33);
            b[2] = 0x01; // FileDirectoryInformation
            b[3] = if first { 1 } else { 0 }; // restart scans
            b[8..24].copy_from_slice(id);
            le::put16(b, 24, 64 + 32);
            le::put16(b, 26, pattern.len() as u16);
            le::put32(b, 28, MAX_IO as u32 - 1024);
            b[32..].copy_from_slice(&pattern);
            first = false;
            let r = self.exchange(msg)?;
            if r.status == NO_MORE_FILES {
                return Ok(out);
            }
            if r.status != SUCCESS {
                return Err(status_error("list", r.status));
            }
            let b = r.body();
            if b.len() < 8 {
                return Err(io("SMB: short directory listing"));
            }
            let mut entries = r.at(le::u16(b, 2) as usize, le::u32(b, 4) as usize)?;
            loop {
                if entries.len() < 64 {
                    break;
                }
                let next = le::u32(entries, 0) as usize;
                let attrs = le::u32(entries, 56);
                let nl = le::u32(entries, 60) as usize;
                let raw = entries.get(64..64 + nl).ok_or(io("SMB: bad directory entry"))?;
                let mut nb = vec![0u8; nl * 2 + 4];
                let name = util::utf16_decode(raw, &mut nb).ok_or(io("SMB: bad file name"))?;
                if name != "." && name != ".." {
                    out.push((String::from(name), attrs & 0x10 != 0));
                }
                if next == 0 || next > entries.len() {
                    break;
                }
                entries = &entries[next..];
            }
        }
    }

    /// Makes a folder (share-relative path); an existing one is fine.
    fn make_dir_abs(&mut self, path: &str, _parent: &str) -> Result<(), Error> {
        match self.create(path, LIST_ACCESS, OPEN_IF, DIRECTORY_FILE)? {
            Ok((id, _)) => self.close(&id),
            Err(st) => Err(status_error("make a folder", st)),
        }
    }

    /// The share-relative path of an object.
    fn path(&self, name: &str) -> Result<String, Error> {
        let mut p = self.base.clone();
        for (i, part) in name.split('/').enumerate() {
            check_name(part)?;
            if i > 0 {
                p.push('\\');
            }
            p.push_str(part);
        }
        Ok(p)
    }

    /// Makes the folders an object needs (`data/3f/` for `data/3f/x`).
    fn make_parents(&mut self, name: &str) -> Result<(), Error> {
        let mut dir = String::new();
        let parts: Vec<&str> = name.split('/').collect();
        for part in &parts[..parts.len().saturating_sub(1)] {
            dir.push_str(part);
            dir.push('/');
            if self.made.contains(&dir) {
                continue;
            }
            let p = self.path(dir.trim_end_matches('/'))?;
            self.make_dir_abs(&p, "")?;
            self.made.insert(dir.clone());
        }
        Ok(())
    }

    fn open_file(&mut self, name: &str) -> Result<([u8; 16], u64), Error> {
        let p = self.path(name)?;
        match self.create(&p, READ_ACCESS, OPEN, NON_DIRECTORY_FILE)? {
            Ok(x) => Ok(x),
            Err(OBJECT_NAME_NOT_FOUND | OBJECT_PATH_NOT_FOUND | NO_SUCH_FILE) => {
                Err(Error::NotFound(String::from(name)))
            }
            Err(st) => Err(status_error("open", st)),
        }
    }

    fn read_range(&mut self, id: &[u8; 16], offset: u64, len: usize) -> Result<Vec<u8>, Error> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let want = (len - out.len()).min(self.max_read);
            let part = self.read(id, offset + out.len() as u64, want)?;
            if part.is_empty() {
                break;
            }
            out.extend_from_slice(&part);
        }
        Ok(out)
    }

    fn walk(&mut self, dir: &str, out: &mut Vec<String>) -> Result<(), Error> {
        let p = if dir.is_empty() {
            String::from(self.base.trim_end_matches('\\'))
        } else {
            self.path(dir.trim_end_matches('/'))?
        };
        let id = match self.create(&p, LIST_ACCESS, OPEN, DIRECTORY_FILE)? {
            Ok((id, _)) => id,
            Err(OBJECT_NAME_NOT_FOUND | OBJECT_PATH_NOT_FOUND | NO_SUCH_FILE) => return Ok(()),
            Err(st) => return Err(status_error("open a folder", st)),
        };
        let entries = self.list_dir(&id);
        self.close(&id)?;
        for (name, is_dir) in entries? {
            if is_dir {
                let sub = format!("{dir}{name}/");
                self.made.insert(sub.clone());
                self.walk(&sub, out)?;
            } else if !name.starts_with(".tmp-") {
                out.push(format!("{dir}{name}"));
            }
        }
        Ok(())
    }
}

/// Object names use only letters, digits, `-`, `_` and `.`; anything else
/// (`\`, `:`, `..`) would be a different path on the server.
fn check_name(part: &str) -> Result<(), Error> {
    let ok = !part.is_empty()
        && part != "."
        && part != ".."
        && part.bytes().all(|b| b.is_ascii_alphanumeric() || b" -_.".contains(&b) || b >= 0x80);
    if ok { Ok(()) } else { Err(Error::Unsupported("a name SMB cannot hold")) }
}

/// FILE_RENAME_INFORMATION for SMB 2 ([MS-FSCC] 2.4.37.2).
fn rename_info(target: &[u8]) -> Vec<u8> {
    let mut d = vec![0u8; 20 + target.len()];
    d[0] = 1; // replace if it exists
    le::put32(&mut d, 16, target.len() as u32);
    d[20..].copy_from_slice(target);
    d
}

impl<L: Link, R: Rng> Store for Smb<L, R> {
    fn put(&mut self, name: &str, data: &[u8]) -> Result<(), Error> {
        self.make_parents(name)?;
        self.uploads += 1;
        let mut tag = [0u8; 4];
        self.rng.fill(&mut tag);
        let (dir, leaf) = name.rsplit_once('/').map_or(("", name), |(d, l)| (d, l));
        let tmp_name = format!(
            "{}{}.tmp-{}-{:02x}{:02x}{:02x}{:02x}-{leaf}",
            dir,
            if dir.is_empty() { "" } else { "/" },
            self.uploads,
            tag[0],
            tag[1],
            tag[2],
            tag[3]
        );
        let tmp = self.path(&tmp_name)?;
        let id = match self.create(&tmp, WRITE_ACCESS | DELETE, OVERWRITE_IF, NON_DIRECTORY_FILE)? {
            Ok((id, _)) => id,
            Err(st) => return Err(status_error("create", st)),
        };
        let mut result = Ok(());
        let mut at = 0;
        while at < data.len() {
            let n = (data.len() - at).min(self.max_write);
            if let Err(e) = self.write(&id, at as u64, &data[at..at + n]) {
                result = Err(e);
                break;
            }
            at += n;
        }
        if result.is_ok() {
            let target = utf16(&self.path(name)?)?;
            let st = self.set_info(&id, 10, &rename_info(&target))?;
            if st != SUCCESS {
                result = Err(status_error("rename", st));
            }
        }
        if result.is_err() {
            // Leave nothing half-written behind.
            let _ = self.set_info(&id, 13, &[1]);
        }
        self.close(&id)?;
        result
    }

    fn get(&mut self, name: &str) -> Result<Vec<u8>, Error> {
        let (id, size) = self.open_file(name)?;
        let size = usize::try_from(size).map_err(|_| io("SMB: file too large"))?;
        let data = self.read_range(&id, 0, size);
        self.close(&id)?;
        let data = data?;
        if data.len() != size {
            return Err(io("SMB: the file ended early"));
        }
        Ok(data)
    }

    fn get_range(&mut self, name: &str, offset: u64, len: usize) -> Result<Vec<u8>, Error> {
        let (id, size) = self.open_file(name)?;
        let data = if offset.saturating_add(len as u64) > size {
            Err(Error::Corrupt("range past the end"))
        } else {
            self.read_range(&id, offset, len)
        };
        self.close(&id)?;
        let data = data?;
        if data.len() != len {
            return Err(Error::Corrupt("range past the end"));
        }
        Ok(data)
    }

    fn list(&mut self, prefix: &str) -> Result<Vec<String>, Error> {
        let dir = prefix.rfind('/').map_or("", |i| &prefix[..=i]);
        let mut out = Vec::new();
        self.walk(dir, &mut out)?;
        out.retain(|n| n.starts_with(prefix));
        Ok(out)
    }

    fn delete(&mut self, name: &str) -> Result<(), Error> {
        let p = self.path(name)?;
        match self.create(&p, DELETE | READ_ACCESS, OPEN, NON_DIRECTORY_FILE | DELETE_ON_CLOSE)? {
            Ok((id, _)) => self.close(&id),
            Err(OBJECT_NAME_NOT_FOUND | OBJECT_PATH_NOT_FOUND | NO_SUCH_FILE) => Ok(()),
            Err(OBJECT_NAME_COLLISION) => Ok(()),
            Err(st) => Err(status_error("delete", st)),
        }
    }
}
