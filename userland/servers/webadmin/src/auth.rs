//! The administrator password and sign-in sessions.
//!
//! The password is stored as PBKDF2-HMAC-SHA256 with a random salt in
//! `FoddiOS/admin` on the disk (`pbkdf2-sha256$<iterations>$<salt>$<key>`,
//! hex). Until a password exists, anyone who knows the setup code (random,
//! printed on the server's console at every start) can set it. Sessions
//! are random 128-bit tokens kept in memory, valid for 12 hours.

use foddi_crypto::hash::{Sha256, pbkdf2};
use libfoddi::fs::Mount;
use libfoddi::syscall::{random, uptime_ms};

pub const ADMIN_FILE: &str = "FoddiOS/admin";
/// The NT hash of the password, for the SMB file server's NTLMv2 sign-in.
pub const SMB_FILE: &str = "FoddiOS/smb";
const ITERATIONS: u32 = 50_000;
const SESSION_MS: u64 = 12 * 3600 * 1000;
const MAX_SESSIONS: usize = 16;
/// Wrong passwords allowed before sign-in pauses for `LOCK_MS`.
const MAX_FAILURES: u32 = 5;
const LOCK_MS: u64 = 60_000;

#[derive(Clone, Copy)]
struct Stored {
    iterations: u32,
    salt: [u8; 16],
    key: [u8; 32],
}

#[derive(Clone, Copy)]
struct Session {
    token: [u8; 32],
    expires: u64,
}

pub struct Auth {
    stored: Option<Stored>,
    sessions: [Option<Session>; MAX_SESSIONS],
    pub setup_code: [u8; 8],
    failures: u32,
    locked_until: u64,
}

fn hex_into(bytes: &[u8], out: &mut [u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for (i, b) in bytes.iter().enumerate() {
        out[2 * i] = HEX[(b >> 4) as usize];
        out[2 * i + 1] = HEX[(b & 15) as usize];
    }
}

fn unhex(text: &str, out: &mut [u8]) -> Option<()> {
    let b = text.as_bytes();
    if b.len() != out.len() * 2 {
        return None;
    }
    for (i, o) in out.iter_mut().enumerate() {
        let d = |c: u8| (c as char).to_digit(16).map(|v| v as u8);
        *o = d(b[2 * i])? << 4 | d(b[2 * i + 1])?;
    }
    Some(())
}

fn parse_stored(text: &str) -> Option<Stored> {
    let mut parts = text.trim().split('$');
    if parts.next()? != "pbkdf2-sha256" {
        return None;
    }
    let iterations = parts.next()?.parse().ok()?;
    let mut stored = Stored { iterations, salt: [0; 16], key: [0; 32] };
    unhex(parts.next()?, &mut stored.salt)?;
    unhex(parts.next()?, &mut stored.key)?;
    Some(stored)
}

pub enum Login {
    Ok,
    Wrong,
    Locked,
}

impl Auth {
    /// Loads the stored password, if any, and draws a new setup code.
    pub fn load(disk: Option<&mut Mount>) -> Auth {
        let mut stored = None;
        if let Some(m) = disk
            && let Ok(f) = m.open(ADMIN_FILE)
        {
            let mut text = [0u8; 256];
            let n = m.read(&f, 0, &mut text).unwrap_or(0);
            m.close(f);
            stored = core::str::from_utf8(&text[..n]).ok().and_then(parse_stored);
        }
        let mut raw = [0u8; 8];
        random(&mut raw);
        let mut setup_code = [0u8; 8];
        for (c, r) in setup_code.iter_mut().zip(raw) {
            *c = b'0' + r % 10;
        }
        Auth { stored, sessions: [None; MAX_SESSIONS], setup_code, failures: 0, locked_until: 0 }
    }

    pub fn has_password(&self) -> bool {
        self.stored.is_some()
    }

    pub fn setup_code(&self) -> &str {
        core::str::from_utf8(&self.setup_code).unwrap_or("")
    }

    /// Checks the setup code in constant time.
    pub fn setup_code_ok(&self, code: &str) -> bool {
        foddi_crypto::ct_eq(code.trim().as_bytes(), &self.setup_code)
    }

    /// Sets the password and saves it on the disk (when there is one).
    /// Returns false if saving failed; the password still works until
    /// the server restarts.
    pub fn set_password(&mut self, password: &str, disk: Option<&mut Mount>) -> bool {
        let mut stored = Stored { iterations: ITERATIONS, salt: [0; 16], key: [0; 32] };
        random(&mut stored.salt);
        pbkdf2::<Sha256>(password.as_bytes(), &stored.salt, stored.iterations, &mut stored.key);
        self.stored = Some(stored);
        // A new password ends every older session.
        self.sessions = [None; MAX_SESSIONS];
        let Some(m) = disk else { return false };
        let mut line = [0u8; 160];
        let mut n = 0;
        let mut put = |s: &[u8]| {
            line[n..n + s.len()].copy_from_slice(s);
            n += s.len();
        };
        put(b"pbkdf2-sha256$");
        let mut digits = [0u8; 10];
        let mut v = stored.iterations;
        let mut d = digits.len();
        loop {
            d -= 1;
            digits[d] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        put(&digits[d..]);
        put(b"$");
        let mut hex = [0u8; 64];
        hex_into(&stored.salt, &mut hex);
        put(&hex[..32]);
        put(b"$");
        hex_into(&stored.key, &mut hex);
        put(&hex);
        put(b"\n");
        let _ = m.create("FoddiOS", true).map(|f| m.close(f));
        let saved = m.save(ADMIN_FILE, &line[..n]).is_ok();
        // NTLM needs the NT hash (MD4 of the UTF-16 password) itself, so
        // it is stored too, in the same folder that is never shared.
        let mut nt = foddi_smb::ntlm::nt_hash(password);
        let mut smb = *b"user=admin\nnt=0123456789abcdef0123456789abcdef\n";
        hex_into(&nt, &mut smb[14..46]);
        foddi_crypto::wipe(&mut nt);
        let smb_saved = m.save(SMB_FILE, &smb).is_ok();
        foddi_crypto::wipe(&mut smb);
        saved && smb_saved
    }

    /// Checks a password, with a pause after repeated failures.
    pub fn login(&mut self, password: &str) -> Login {
        let now = uptime_ms();
        if now < self.locked_until {
            return Login::Locked;
        }
        let Some(stored) = self.stored else { return Login::Wrong };
        let mut key = [0u8; 32];
        pbkdf2::<Sha256>(password.as_bytes(), &stored.salt, stored.iterations, &mut key);
        if foddi_crypto::ct_eq(&key, &stored.key) {
            self.failures = 0;
            return Login::Ok;
        }
        self.failures += 1;
        if self.failures >= MAX_FAILURES {
            self.failures = 0;
            self.locked_until = now + LOCK_MS;
            return Login::Locked;
        }
        Login::Wrong
    }

    /// Starts a session; returns its token (32 hex digits).
    pub fn new_session(&mut self) -> [u8; 32] {
        let now = uptime_ms();
        let mut raw = [0u8; 16];
        random(&mut raw);
        let mut token = [0u8; 32];
        hex_into(&raw, &mut token);
        // Reuse an expired slot, or the one closest to expiring.
        let slot = (0..MAX_SESSIONS)
            .min_by_key(|&i| match self.sessions[i] {
                Some(s) if s.expires > now => s.expires,
                _ => 0,
            })
            .unwrap_or(0);
        self.sessions[slot] = Some(Session { token, expires: now + SESSION_MS });
        token
    }

    pub fn session_ok(&self, token: Option<&str>) -> bool {
        let Some(token) = token else { return false };
        let now = uptime_ms();
        self.sessions
            .iter()
            .flatten()
            .any(|s| s.expires > now && foddi_crypto::ct_eq(token.as_bytes(), &s.token))
    }

    pub fn end_session(&mut self, token: Option<&str>) {
        let Some(token) = token else { return };
        for slot in self.sessions.iter_mut() {
            if slot.is_some_and(|s| foddi_crypto::ct_eq(token.as_bytes(), &s.token)) {
                *slot = None;
            }
        }
    }
}
