//! NEGOTIATE, SESSION_SETUP (NTLMv2 inside SPNEGO), message signing,
//! TREE_CONNECT and IOCTL.

use crate::{Conn, Header, MAX_IO, MAX_TREES, Reply, Server, status};
use foddi_accounts::Access;
use foddi_crypto::aes::{self, Aes, Cmac};
use foddi_crypto::hash::{Hash, Hmac, Sha256, Sha512};
use foddi_smb::{le, ntlm, smb3, spnego, util};
use libfoddi::println;
use libfoddi::syscall::{random, time_now_ms};

/// The server's NetBIOS name, also its NTLM domain.
const NAME: &str = "FODDIOS";

/// SMB2_NEGOTIATE_SIGNING_ENABLED | SMB2_NEGOTIATE_SIGNING_REQUIRED.
const SECURITY_MODE: u16 = 0x0003;

#[derive(Clone, Copy)]
enum Phase {
    Start,
    Challenged {
        challenge: [u8; 8],
        flags: u32,
        /// The client's first token was SPNEGO (answers are wrapped too).
        spnego: bool,
        mech_list: [u8; 64],
        mech_len: usize,
        /// A mechListMIC must accompany the final answer.
        mic: bool,
    },
    Done,
}

/// The (single) session of a connection.
#[derive(Clone, Copy)]
pub struct Session {
    pub id: u64,
    phase: Phase,
    /// The signing key, once authenticated. Kept after LOGOFF so that
    /// its response is still signed.
    key: Option<[u8; 16]>,
    /// SMB 3 signs with AES-CMAC, SMB 2 with HMAC-SHA256.
    cmac: bool,
    /// SMB 3.1.1: the hash over the negotiate and session setup
    /// messages so far, which the signing key is derived from.
    preauth: [u8; 64],
    /// SMB 3 encryption: the keys the client and the server encrypt
    /// with, and the count of messages sent (the nonce).
    cipher: Option<([u8; 16], [u8; 16])>,
    /// The cipher is AES-128-GCM (12-byte nonce) instead of AES-128-CCM
    /// (11-byte nonce).
    gcm: bool,
    sent: u64,
    logged_off: bool,
    /// The user who signed in.
    pub who: crate::shares::Who,
}

impl Session {
    pub const fn new() -> Session {
        Session {
            id: 0,
            phase: Phase::Start,
            key: None,
            cmac: false,
            preauth: [0; 64],
            cipher: None,
            gcm: false,
            sent: 0,
            logged_off: false,
            who: crate::shares::Who::NOBODY,
        }
    }

    /// A signed-in session that accepts requests.
    pub fn ready(&self) -> bool {
        matches!(self.phase, Phase::Done) && !self.logged_off
    }

    pub fn logoff(&mut self) {
        self.logged_off = true;
    }

    /// Whether a response is signed: every response once the session
    /// has a key (signing is required by this server).
    pub fn signs(&self, _request_signed: bool) -> bool {
        self.key.is_some()
    }

    /// The session's requests and responses are encrypted.
    pub fn encrypts(&self) -> bool {
        self.cipher.is_some()
    }

    /// Decrypts a request in place: `head` is its transform header.
    pub fn open(&self, head: &[u8], data: &mut [u8]) -> bool {
        let Some((key, _)) = self.cipher.as_ref() else { return false };
        if self.gcm {
            let nonce: &[u8; 12] = head[20..32].try_into().unwrap();
            return aes::open(key, nonce, &head[20..52], data, &head[4..20]);
        }
        aes::ccm_open(&Aes::new(key), &head[20..31], &head[20..52], data, &head[4..20])
    }

    /// Encrypts a response in place and fills in its transform header
    /// (52 bytes before the message).
    pub fn seal(&mut self, head: &mut [u8], data: &mut [u8]) {
        let Some((_, key)) = self.cipher.as_ref() else { return };
        head.fill(0);
        head[..4].copy_from_slice(b"\xfdSMB");
        // The nonce must never repeat under a key: a message counter.
        self.sent += 1;
        head[20..28].copy_from_slice(&self.sent.to_le_bytes());
        le::put32(head, 36, data.len() as u32);
        // SMB 3.0: the algorithm (1, AES-128-CCM); SMB 3.1.1: the
        // "encrypted" flag (1), the cipher being the negotiated one.
        le::put16(head, 42, 1);
        le::put64(head, 44, self.id);
        let (tag, aad) = head[4..].split_at_mut(16);
        if self.gcm {
            let nonce: &[u8; 12] = aad[..12].try_into().unwrap();
            tag.copy_from_slice(&aes::seal(key, nonce, &aad[..32], data));
        } else {
            aes::ccm_seal(&Aes::new(key), &aad[..11], &aad[..32], data, tag);
        }
    }

    /// Adds a session setup message to the SMB 3.1.1 integrity hash.
    pub fn hash(&mut self, msg: &[u8]) {
        self.preauth = chain(&self.preauth, msg);
    }

    fn mac(&self, key: &[u8; 16], msg: &[u8]) -> [u8; 16] {
        if self.cmac {
            let mut m = Cmac::new(key);
            m.update(&msg[..48]);
            m.update(&[0u8; 16]);
            m.update(&msg[64..]);
            return m.finish();
        }
        let mut m = Hmac::<Sha256>::new(key);
        m.update(&msg[..48]);
        m.update(&[0u8; 16]);
        m.update(&msg[64..]);
        let mut full = [0u8; 32];
        m.finish(&mut full);
        let mut out = [0u8; 16];
        out.copy_from_slice(&full[..16]);
        out
    }

    /// Checks a signed request.
    pub fn verify(&self, msg: &[u8]) -> bool {
        let Some(key) = self.key.as_ref() else { return false };
        msg.len() >= 64 && foddi_crypto::ct_eq(&self.mac(key, msg), &msg[48..64])
    }

    /// Signs a response in place.
    pub fn sign(&self, msg: &mut [u8]) {
        if let Some(key) = self.key.as_ref() {
            let sig = self.mac(key, msg);
            msg[48..64].copy_from_slice(&sig);
        }
    }
}

/// One step of the SMB 3.1.1 integrity hash: SHA-512(previous || message).
pub fn chain(previous: &[u8; 64], msg: &[u8]) -> [u8; 64] {
    let mut h = Sha512::new();
    h.update(previous);
    h.update(msg);
    let mut out = [0u8; 64];
    h.finish(&mut out);
    out
}

/// What the client's SMB 3.1.1 negotiate contexts offer.
#[derive(Default)]
struct Contexts {
    /// Pre-authentication integrity with SHA-512.
    sha512: bool,
    /// Signing algorithms were listed, AES-CMAC among them.
    cmac: bool,
    /// AES-128-CCM is among the ciphers.
    ccm: bool,
    /// AES-128-GCM is among the ciphers.
    gcm: bool,
}

fn contexts(msg: &[u8], body: &[u8]) -> Contexts {
    let mut out = Contexts::default();
    let mut at = le::u32(body, 28) as usize;
    for _ in 0..le::u16(body, 32) {
        at = at.div_ceil(8) * 8;
        let Some(head) = msg.get(at..at + 8) else { break };
        let len = le::u16(head, 2) as usize;
        let Some(data) = msg.get(at + 8..at + 8 + len) else { break };
        let list = |from: usize| {
            let n = if data.len() >= 2 { le::u16(data, 0) as usize } else { 0 };
            (0..n)
                .filter_map(move |i| data.get(from + i * 2..from + i * 2 + 2))
                .map(|b| le::u16(b, 0))
        };
        match le::u16(head, 0) {
            1 => out.sha512 = list(4).any(|a| a == 1),
            2 => {
                out.ccm = list(2).any(|a| a == 1);
                out.gcm = list(2).any(|a| a == 2);
            }
            8 => out.cmac = list(2).any(|a| a == 1),
            _ => {}
        }
        at += 8 + len;
    }
    out
}

/// NEGOTIATE: picks the newest dialect both sides know, from SMB 2.0.2 to
/// 3.1.1.
pub fn negotiate(server: &mut Server, c: &mut Conn, msg: &[u8], body: &[u8], r: &mut Reply) {
    if body.len() < 36 {
        return r.error(status::INVALID_PARAMETER);
    }
    let count = le::u16(body, 2) as usize;
    let mut best = 0;
    for i in 0..count {
        let at = 36 + i * 2;
        if at + 2 > body.len() {
            break;
        }
        let d = le::u16(body, at);
        if matches!(d, 0x0202 | 0x0210 | 0x0300 | 0x0302 | 0x0311) && d > best {
            best = d;
        }
    }
    if best == 0 {
        println!("smbd: client offers no dialect from SMB 2.0.2 to 3.1.1");
        return r.error(status::NOT_SUPPORTED);
    }
    c.dialect = best;
    negotiate_response(server, best, r);
    // SMB 3.0 clients announce encryption with a capability, and the
    // cipher is always AES-128-CCM.
    const CAP_ENCRYPTION: u32 = 0x40;
    c.cipher = matches!(best, 0x0300 | 0x0302) && le::u32(body, 8) & CAP_ENCRYPTION != 0;
    if c.cipher {
        le::put32(r.body(), 24, CAP_ENCRYPTION);
    }
    if best == 0x0311 {
        let offered = contexts(msg, body);
        if !offered.sha512 {
            return r.error(status::INVALID_PARAMETER);
        }
        // Negotiate contexts follow the security buffer, each aligned
        // to 8 bytes from the start of the message.
        let mut at = (64 + r.len).div_ceil(8) * 8 - 64;
        let (first, end) = (at, r.len);
        let b = r.body();
        b[end..at].fill(0);
        // Pre-authentication integrity: SHA-512 and a random salt.
        b[at..at + 48].fill(0);
        le::put16(b, at, 1);
        le::put16(b, at + 2, 38);
        le::put16(b, at + 8, 1);
        le::put16(b, at + 10, 32);
        le::put16(b, at + 12, 1);
        random(&mut b[at + 14..at + 46]);
        at += 48;
        let mut count = 1;
        if offered.cmac {
            // Signing: AES-CMAC.
            b[at..at + 16].fill(0);
            le::put16(b, at, 8);
            le::put16(b, at + 2, 4);
            le::put16(b, at + 8, 1);
            le::put16(b, at + 10, 1);
            at += 12;
            count += 1;
        }
        if offered.ccm || offered.gcm {
            // Encryption: AES-128-GCM when offered (Windows 10 and later
            // prefer it), otherwise AES-128-CCM.
            at = at.div_ceil(8) * 8;
            b[at..at + 16].fill(0);
            le::put16(b, at, 2);
            le::put16(b, at + 2, 4);
            le::put16(b, at + 8, 1);
            le::put16(b, at + 10, if offered.gcm { 2 } else { 1 });
            at += 12;
            count += 1;
        }
        c.cipher = offered.ccm || offered.gcm;
        c.gcm = offered.gcm;
        let b = r.body();
        le::put16(b, 6, count);
        le::put32(b, 60, (64 + first) as u32);
        r.len = at;
    }
}

/// Writes a NEGOTIATE response for `dialect`.
pub fn negotiate_response(server: &Server, dialect: u16, r: &mut Reply) {
    let b = r.body();
    b[..64].fill(0);
    le::put16(b, 0, 65);
    le::put16(b, 2, SECURITY_MODE);
    le::put16(b, 4, dialect);
    b[8..24].copy_from_slice(&server.guid);
    le::put32(b, 24, 0); // no DFS, leasing or large MTU
    le::put32(b, 28, MAX_IO as u32);
    le::put32(b, 32, MAX_IO as u32);
    le::put32(b, 36, MAX_IO as u32);
    le::put64(b, 40, util::unix_ms_to_filetime(time_now_ms()));
    let n = spnego::init_hint(&mut b[64..]).unwrap_or(0);
    le::put16(b, 56, 128);
    le::put16(b, 58, n as u16);
    r.len = 64 + n;
}

/// Writes a SESSION_SETUP response carrying `token`.
fn setup_reply(r: &mut Reply, st: u32, token: &[u8]) {
    let b = r.body();
    b[..8].fill(0);
    le::put16(b, 0, 9);
    le::put16(b, 4, 64 + 8);
    le::put16(b, 6, token.len() as u16);
    b[8..8 + token.len()].copy_from_slice(token);
    r.status = st;
    r.len = 8 + token.len().max(1);
}

/// SESSION_SETUP: NTLM NEGOTIATE → CHALLENGE, then AUTHENTICATE.
pub fn setup(
    server: &mut Server,
    c: &mut Conn,
    h: &Header,
    msg: &[u8],
    body: &[u8],
    r: &mut Reply,
) {
    if body.len() < 24 {
        return r.error(status::INVALID_PARAMETER);
    }
    let off = (le::u16(body, 12) as usize).saturating_sub(64);
    let len = le::u16(body, 14) as usize;
    let Some(blob) = body.get(off..off + len) else {
        return r.error(status::INVALID_PARAMETER);
    };
    match c.session.phase {
        Phase::Challenged { challenge, flags, spnego, mech_list, mech_len, mic }
            if h.session_id == c.session.id =>
        {
            c.session.hash(msg);
            authenticate(server, c, blob, r, challenge, flags, spnego, &mech_list[..mech_len], mic)
        }
        _ => start(c, msg, blob, r),
    }
}

fn start(c: &mut Conn, request: &[u8], blob: &[u8], r: &mut Reply) {
    let Some(init) = spnego::parse_init(blob) else {
        return r.error(status::INVALID_PARAMETER);
    };
    let Some(client_flags) = ntlm::negotiate_flags(init.token) else {
        return r.error(status::INVALID_PARAMETER);
    };
    let spnego = !blob.starts_with(ntlm::SIGNATURE);
    let flags = ntlm::server_flags(client_flags);
    let mut challenge = [0u8; 8];
    random(&mut challenge);
    let mut msg = [0u8; 512];
    let time = util::unix_ms_to_filetime(time_now_ms());
    let Some(n) = ntlm::challenge(&mut msg, flags, &challenge, NAME, time) else {
        return r.error(status::UNSUCCESSFUL);
    };
    let mut mech_list = [0u8; 64];
    let mech_len = init.mech_list.len().min(64);
    mech_list[..mech_len].copy_from_slice(&init.mech_list[..mech_len]);
    let mut id = [0u8; 8];
    random(&mut id);
    let id = u64::from_le_bytes(id) | 1;
    c.session = Session {
        id,
        phase: Phase::Challenged {
            challenge,
            flags,
            spnego,
            mech_list,
            mech_len,
            mic: spnego && !init.ntlm_first,
        },
        key: None,
        cmac: false,
        preauth: chain(&c.preauth, request),
        cipher: None,
        gcm: false,
        sent: 0,
        logged_off: false,
        who: crate::shares::Who::NOBODY,
    };
    r.session_id = Some(id);
    if spnego {
        let mut wrapped = [0u8; 600];
        let Some(w) = spnego::resp(&mut wrapped, spnego::ACCEPT_INCOMPLETE, true, &msg[..n], &[])
        else {
            return r.error(status::UNSUCCESSFUL);
        };
        setup_reply(r, status::MORE_PROCESSING_REQUIRED, &wrapped[..w]);
    } else {
        setup_reply(r, status::MORE_PROCESSING_REQUIRED, &msg[..n]);
    }
}

#[allow(clippy::too_many_arguments)]
fn authenticate(
    server: &mut Server,
    c: &mut Conn,
    blob: &[u8],
    r: &mut Reply,
    challenge: [u8; 8],
    flags: u32,
    spnego: bool,
    mech_list: &[u8],
    mut mic: bool,
) {
    let fail = |c: &mut Conn, r: &mut Reply| {
        c.session = Session::new();
        if spnego {
            let mut wrapped = [0u8; 32];
            let n = spnego::resp(&mut wrapped, spnego::REJECT, false, &[], &[]).unwrap_or(0);
            setup_reply(r, status::LOGON_FAILURE, &wrapped[..n]);
        } else {
            r.error(status::LOGON_FAILURE);
        }
    };
    let Some((token, client_mic)) = spnego::parse_resp(blob) else {
        return fail(c, r);
    };
    mic |= !client_mic.is_empty();
    let Some(auth) = ntlm::Authenticate::parse(token) else {
        return fail(c, r);
    };
    let (mut ub, mut db) = ([0u8; 128], [0u8; 128]);
    let user = util::utf16_decode(auth.user, &mut ub).unwrap_or("");
    let domain = util::utf16_decode(auth.domain, &mut db).unwrap_or("");
    let Some(name) = foddi_accounts::Name::new(user) else {
        println!("smbd: sign-in refused for a user name that cannot exist");
        return fail(c, r);
    };
    let Some(hash) = server.shares.nt_hash(user) else {
        println!("smbd: sign-in refused for an unknown user (or one with no password yet)");
        return fail(c, r);
    };
    let Some(base) = ntlm::verify_v2(&hash, user, domain, &challenge, auth.nt_response) else {
        println!("smbd: wrong password for '{user}'");
        return fail(c, r);
    };
    let key = ntlm::exported_key(&base, flags, auth.encrypted_session_key);
    c.session.phase = Phase::Done;
    c.session.who = server.shares.who(name);
    // The signing key: the session key itself for SMB 2, derived from it
    // for SMB 3.
    c.session.cmac = c.dialect >= 0x0300;
    c.session.key = Some(match c.dialect {
        0x0300 | 0x0302 => smb3::kdf(&key, smb3::SIGN_LABEL_30, smb3::SIGN_CONTEXT_30),
        0x0311 => smb3::kdf(&key, smb3::SIGN_LABEL_311, &c.session.preauth),
        _ => key,
    });
    if c.cipher {
        c.session.gcm = c.gcm;
        c.session.cipher = Some(if c.dialect == 0x0311 {
            let h = &c.session.preauth;
            (
                smb3::kdf(&key, smb3::CIPHER_IN_LABEL_311, h),
                smb3::kdf(&key, smb3::CIPHER_OUT_LABEL_311, h),
            )
        } else {
            (
                smb3::kdf(&key, smb3::CIPHER_LABEL_30, smb3::CIPHER_IN_CONTEXT_30),
                smb3::kdf(&key, smb3::CIPHER_LABEL_30, smb3::CIPHER_OUT_CONTEXT_30),
            )
        });
    }
    println!(
        "smbd: '{user}' signed in (SMB {}.{}.{}{})",
        c.dialect >> 8,
        (c.dialect >> 4) & 15,
        c.dialect & 15,
        match (c.cipher, c.gcm) {
            (false, _) => "",
            (true, false) => ", encrypted",
            (true, true) => ", encrypted with AES-GCM",
        }
    );
    if spnego {
        let sig = if mic { ntlm::server_signature(&key, flags, 0, mech_list) } else { [0; 16] };
        let mut wrapped = [0u8; 64];
        let n = spnego::resp(
            &mut wrapped,
            spnego::ACCEPT_COMPLETED,
            false,
            &[],
            if mic { &sig } else { &[] },
        )
        .unwrap_or(0);
        setup_reply(r, status::SUCCESS, &wrapped[..n]);
    } else {
        setup_reply(r, status::SUCCESS, &[]);
    }
    if c.cipher {
        // SMB2_SESSION_FLAG_ENCRYPT_DATA: the client must encrypt.
        le::put16(r.body(), 2, 0x0004);
    }
}

/// TREE_CONNECT: `\\server\Disk`, a volume or `\\server\IPC$`.
pub fn tree_connect(server: &mut Server, c: &mut Conn, body: &[u8], r: &mut Reply) {
    if body.len() < 8 {
        return r.error(status::INVALID_PARAMETER);
    }
    let off = (le::u16(body, 4) as usize).saturating_sub(64);
    let len = le::u16(body, 6) as usize;
    let mut pb = [0u8; 512];
    let path = body.get(off..off + len).and_then(|p| util::utf16_decode(p, &mut pb)).unwrap_or("");
    let share = path.rsplit('\\').next().unwrap_or("");
    let ipc = share.eq_ignore_ascii_case("IPC$");
    server.shares.reload(false);
    let index = if ipc { Some(crate::shares::IPC) } else { server.shares.find(share) };
    let Some(index) = index else {
        return r.error(status::BAD_NETWORK_NAME);
    };
    let access = if ipc { Access::Read } else { server.shares.access(&c.session.who, index) };
    if access == Access::None {
        println!("smbd: '{}' may not open share '{share}'", c.session.who.name.as_str());
        return r.error(status::ACCESS_DENIED);
    }
    let Some(slot) = c.trees.iter().position(|t| t.is_none()) else {
        return r.error(status::INSUFFICIENT_RESOURCES);
    };
    let id = (slot as u32) + 1 + (c.next_id as u32 & 0xff) * MAX_TREES as u32;
    c.next_id += 1;
    c.trees[slot] = Some(crate::Tree {
        id,
        share: index,
        at: server.shares.at(index),
        writable: access == Access::Write,
    });
    r.tree_id = Some(id);
    let b = r.body();
    b[..16].fill(0);
    le::put16(b, 0, 16);
    b[2] = if ipc { 2 } else { 1 };
    // MaximalAccess: everything, or reading (FILE_GENERIC_READ and
    // FILE_GENERIC_EXECUTE).
    le::put32(b, 12, if access == Access::Write { 0x001f_01ff } else { 0x0012_00a9 });
    r.len = 16;
}

/// IOCTL: only the requests clients make while connecting are answered.
pub fn ioctl(server: &Server, c: &Conn, r: &mut Reply, body: &[u8]) {
    const FSCTL_DFS_GET_REFERRALS: u32 = 0x0006_0194;
    const FSCTL_DFS_GET_REFERRALS_EX: u32 = 0x0006_01b0;
    const FSCTL_VALIDATE_NEGOTIATE_INFO: u32 = 0x0014_0204;
    if body.len() < 8 {
        return r.error(status::INVALID_PARAMETER);
    }
    match le::u32(body, 4) {
        // SMB 3.0 clients check, signed, that nobody changed the
        // negotiation: the answer repeats what NEGOTIATE said.
        FSCTL_VALIDATE_NEGOTIATE_INFO if matches!(c.dialect, 0x0300 | 0x0302) => {
            let b = r.body();
            b[..72].fill(0);
            le::put16(b, 0, 49);
            le::put32(b, 4, FSCTL_VALIDATE_NEGOTIATE_INFO);
            b[8..24].fill(0xff);
            le::put32(b, 24, 64 + 48);
            le::put32(b, 32, 64 + 48);
            le::put32(b, 36, 24);
            // The same capabilities as in the NEGOTIATE response.
            le::put32(b, 48, if c.cipher { 0x40 } else { 0 });
            b[52..68].copy_from_slice(&server.guid);
            le::put16(b, 68, SECURITY_MODE);
            le::put16(b, 70, c.dialect);
            r.len = 72;
        }
        FSCTL_DFS_GET_REFERRALS | FSCTL_DFS_GET_REFERRALS_EX => r.error(status::FS_DRIVER_REQUIRED),
        _ => r.error(status::NOT_SUPPORTED),
    }
}
