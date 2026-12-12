//! NEGOTIATE, SESSION_SETUP (NTLMv2 inside SPNEGO), message signing,
//! TREE_CONNECT and IOCTL.

use crate::{Conn, Header, MAX_IO, MAX_TREES, Reply, Server, status};
use foddi_crypto::hash::{Hmac, Sha256};
use foddi_smb::{le, ntlm, spnego, util};
use libfoddi::println;
use libfoddi::syscall::{random, time_now_ms};

/// Where the web panel stores the NT hash of the administrator password.
const SMB_FILE: &str = "FoddiOS/smb";
/// The only user name accepted.
const USER: &str = "admin";
/// The server's NetBIOS name, also its NTLM domain.
const NAME: &str = "FODDIOS";
const SHARE: &str = "Disk";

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
    logged_off: bool,
}

impl Session {
    pub const fn new() -> Session {
        Session { id: 0, phase: Phase::Start, key: None, logged_off: false }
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

    fn mac(key: &[u8; 16], msg: &[u8]) -> [u8; 16] {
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
        msg.len() >= 64 && foddi_crypto::ct_eq(&Self::mac(key, msg), &msg[48..64])
    }

    /// Signs a response in place (SMB 2.x: HMAC-SHA256, 16 bytes).
    pub fn sign(&self, msg: &mut [u8]) {
        if let Some(key) = self.key.as_ref() {
            let sig = Self::mac(key, msg);
            msg[48..64].copy_from_slice(&sig);
        }
    }
}

/// NEGOTIATE: picks SMB 2.1, or 2.0.2.
pub fn negotiate(server: &mut Server, c: &mut Conn, body: &[u8], r: &mut Reply) {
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
        if (d == 0x0202 || d == 0x0210) && d > best {
            best = d;
        }
    }
    if best == 0 {
        println!("smbd: client offers no SMB 2.0.2 or 2.1 dialect");
        return r.error(status::NOT_SUPPORTED);
    }
    c.dialect = best;
    negotiate_response(server, best, r);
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

/// Reads the administrator's NT hash from the disk.
fn stored_hash(server: &mut Server) -> Option<[u8; 16]> {
    let disk = server.disk.as_mut()?;
    let f = disk.open(SMB_FILE).ok()?;
    let mut buf = [0u8; 256];
    let n = disk.read(&f, 0, &mut buf);
    disk.close(f);
    let text = core::str::from_utf8(&buf[..n.ok()?]).ok()?;
    let hex = text.lines().find_map(|l| l.strip_prefix("nt="))?.trim();
    if hex.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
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
pub fn setup(server: &mut Server, c: &mut Conn, h: &Header, body: &[u8], r: &mut Reply) {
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
            authenticate(server, c, blob, r, challenge, flags, spnego, &mech_list[..mech_len], mic)
        }
        _ => start(c, blob, r),
    }
}

fn start(c: &mut Conn, blob: &[u8], r: &mut Reply) {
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
        logged_off: false,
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
    if !user.eq_ignore_ascii_case(USER) {
        println!("smbd: sign-in refused for user '{user}'");
        return fail(c, r);
    }
    let Some(hash) = stored_hash(server) else {
        println!("smbd: no password set yet (set one in the web panel)");
        return fail(c, r);
    };
    let Some(base) = ntlm::verify_v2(&hash, user, domain, &challenge, auth.nt_response) else {
        println!("smbd: wrong password for '{user}'");
        return fail(c, r);
    };
    let key = ntlm::exported_key(&base, flags, auth.encrypted_session_key);
    c.session.phase = Phase::Done;
    c.session.key = Some(key);
    println!("smbd: '{user}' signed in");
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
}

/// TREE_CONNECT: `\\server\Disk` or `\\server\IPC$`.
pub fn tree_connect(c: &mut Conn, body: &[u8], r: &mut Reply) {
    if body.len() < 8 {
        return r.error(status::INVALID_PARAMETER);
    }
    let off = (le::u16(body, 4) as usize).saturating_sub(64);
    let len = le::u16(body, 6) as usize;
    let mut pb = [0u8; 512];
    let path = body.get(off..off + len).and_then(|p| util::utf16_decode(p, &mut pb)).unwrap_or("");
    let share = path.rsplit('\\').next().unwrap_or("");
    let ipc = share.eq_ignore_ascii_case("IPC$");
    if !ipc && !share.eq_ignore_ascii_case(SHARE) {
        return r.error(status::BAD_NETWORK_NAME);
    }
    let Some(slot) = c.trees.iter().position(|t| t.is_none()) else {
        return r.error(status::INSUFFICIENT_RESOURCES);
    };
    let id = (slot as u32) + 1 + (c.next_id as u32 & 0xff) * MAX_TREES as u32;
    c.next_id += 1;
    c.trees[slot] = Some((id, ipc));
    r.tree_id = Some(id);
    let b = r.body();
    b[..16].fill(0);
    le::put16(b, 0, 16);
    b[2] = if ipc { 2 } else { 1 };
    // Full access for the administrator.
    le::put32(b, 12, 0x001f_01ff);
    r.len = 16;
}

/// IOCTL: only the requests clients make while connecting are answered.
pub fn ioctl(r: &mut Reply, body: &[u8]) {
    const FSCTL_DFS_GET_REFERRALS: u32 = 0x0006_0194;
    const FSCTL_DFS_GET_REFERRALS_EX: u32 = 0x0006_01b0;
    if body.len() < 8 {
        return r.error(status::INVALID_PARAMETER);
    }
    match le::u32(body, 4) {
        FSCTL_DFS_GET_REFERRALS | FSCTL_DFS_GET_REFERRALS_EX => r.error(status::FS_DRIVER_REQUIRED),
        _ => r.error(status::NOT_SUPPORTED),
    }
}
