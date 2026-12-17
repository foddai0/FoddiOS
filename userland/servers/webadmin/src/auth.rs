//! Accounts and sign-in sessions.
//!
//! Users, groups and shared folders live in `FoddiOS/accounts`
//! (`foddi-accounts`), which the SMB and NFS servers read too. Passwords
//! are stored as PBKDF2-HMAC-SHA256 with a random salt, plus the NT hash
//! that NTLM sign-in needs. Until an administrator exists, anyone who
//! knows the setup code (random, shown on the server's console at every
//! start) can create the `admin` account. Sessions are random 128-bit
//! tokens kept in memory, valid for 12 hours, each bound to a user.
//!
//! Machines set up before accounts existed have `FoddiOS/admin` (the
//! PBKDF2 line) and `FoddiOS/smb` (the NT hash): they become the `admin`
//! user and the two files are removed.

use foddi_accounts::{Accounts, FILE_MAX, Hash};
use foddi_crypto::hash::{Sha256, pbkdf2};
use libfoddi::fs::Mount;
use libfoddi::println;
use libfoddi::syscall::{ENOENT, random, uptime_ms};

pub const ACCOUNTS_FILE: &str = "FoddiOS/accounts";
const OLD_ADMIN_FILE: &str = "FoddiOS/admin";
const OLD_SMB_FILE: &str = "FoddiOS/smb";
pub const ADMIN: &str = "admin";
const ITERATIONS: u32 = 50_000;
const SESSION_MS: u64 = 12 * 3600 * 1000;
const MAX_SESSIONS: usize = 16;
/// Wrong passwords allowed before sign-in pauses for `LOCK_MS`.
const MAX_FAILURES: u32 = 5;
const LOCK_MS: u64 = 60_000;

#[derive(Clone, Copy)]
struct Session {
    token: [u8; 32],
    user: usize,
    expires: u64,
}

pub struct Auth {
    pub accounts: Accounts,
    sessions: [Option<Session>; MAX_SESSIONS],
    pub setup_code: [u8; 8],
    failures: u32,
    locked_until: u64,
}

/// The file buffer: one at a time, the server has one thread.
static mut FILE: [u8; FILE_MAX] = [0; FILE_MAX];

fn file_buf() -> &'static mut [u8; FILE_MAX] {
    // SAFETY: webadmin is single-threaded and no caller keeps the
    // reference past its use.
    unsafe { &mut *core::ptr::addr_of_mut!(FILE) }
}

fn hex_into(bytes: &[u8], out: &mut [u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for (i, b) in bytes.iter().enumerate() {
        out[2 * i] = HEX[(b >> 4) as usize];
        out[2 * i + 1] = HEX[(b & 15) as usize];
    }
}

pub enum Login {
    Ok(usize),
    Wrong,
    Locked,
}

/// Reads the accounts of an older machine: the administrator's two files.
fn migrate(m: &mut Mount) -> Option<Accounts> {
    let buf = file_buf();
    let n = m.read_file(OLD_ADMIN_FILE, &mut buf[..256]).ok()?;
    let hash = core::str::from_utf8(&buf[..n]).ok().and_then(Hash::parse)?;
    let mut nt = [0u8; 16];
    let n = m.read_file(OLD_SMB_FILE, &mut buf[..256]).unwrap_or(0);
    let text = core::str::from_utf8(&buf[..n]).unwrap_or("");
    let nt_ok = text
        .lines()
        .find_map(|l| l.strip_prefix("nt="))
        .and_then(|h| foddi_accounts::unhex(h.trim(), &mut nt))
        .is_some();
    buf[..256].fill(0);
    let mut a = Accounts::new();
    let i = a.add_user(ADMIN, true).ok()?;
    let user = a.users[i].as_mut()?;
    user.password = Some(hash);
    // Without the NT hash the administrator signs in to the panel but
    // not over SMB until the password is set again.
    user.nt = nt_ok.then_some(nt);
    Some(a)
}

impl Auth {
    /// Loads the accounts, if any, and draws a new setup code.
    pub fn load(disk: Option<&mut Mount>) -> Auth {
        let mut accounts = Accounts::new();
        let mut migrated = false;
        if let Some(m) = disk {
            let buf = file_buf();
            match m.read_file(ACCOUNTS_FILE, buf) {
                Ok(n) => {
                    if let Some(a) = core::str::from_utf8(&buf[..n]).ok().and_then(Accounts::parse)
                    {
                        accounts = a;
                    } else {
                        println!("webadmin: {ACCOUNTS_FILE} is damaged");
                    }
                }
                Err(ENOENT) => {
                    if let Some(a) = migrate(m) {
                        accounts = a;
                        migrated = true;
                    }
                }
                // No disk: nothing can be stored, the setup code still works.
                Err(libfoddi::syscall::ENODEV) => {}
                Err(e) => println!("webadmin: cannot read {ACCOUNTS_FILE}: error {e}"),
            }
            if migrated {
                let mut auth = Auth::with(accounts);
                if auth.save(Some(&mut *m)) {
                    let _ = m.remove(OLD_ADMIN_FILE);
                    let _ = m.remove(OLD_SMB_FILE);
                    println!("webadmin: administrator moved to {ACCOUNTS_FILE}");
                }
                return auth;
            }
        }
        Auth::with(accounts)
    }

    fn with(accounts: Accounts) -> Auth {
        let mut raw = [0u8; 8];
        random(&mut raw);
        let mut setup_code = [0u8; 8];
        for (c, r) in setup_code.iter_mut().zip(raw) {
            *c = b'0' + r % 10;
        }
        Auth { accounts, sessions: [None; MAX_SESSIONS], setup_code, failures: 0, locked_until: 0 }
    }

    /// An administrator with a password exists.
    pub fn has_password(&self) -> bool {
        self.accounts.has_admin()
    }

    pub fn setup_code(&self) -> &str {
        core::str::from_utf8(&self.setup_code).unwrap_or("")
    }

    /// Checks the setup code in constant time.
    pub fn setup_code_ok(&self, code: &str) -> bool {
        foddi_crypto::ct_eq(code.trim().as_bytes(), &self.setup_code)
    }

    /// Writes `FoddiOS/accounts`. Returns false if it failed.
    pub fn save(&mut self, disk: Option<&mut Mount>) -> bool {
        let Some(m) = disk else { return false };
        let buf = file_buf();
        let Some(n) = self.accounts.write(buf) else { return false };
        let _ = m.create("FoddiOS", true).map(|f| m.close(f));
        let ok = m.save(ACCOUNTS_FILE, &buf[..n]).is_ok();
        buf[..n].fill(0);
        ok
    }

    /// Sets user `i`'s password (both hashes) in memory.
    pub fn set_password(&mut self, i: usize, password: &str) -> bool {
        let mut hash = Hash { iterations: ITERATIONS, salt: [0; 16], key: [0; 32] };
        random(&mut hash.salt);
        pbkdf2::<Sha256>(password.as_bytes(), &hash.salt, hash.iterations, &mut hash.key);
        let mut nt = foddi_smb::ntlm::nt_hash(password);
        let ok = self.accounts.set_password(i, hash, nt).is_ok();
        foddi_crypto::wipe(&mut nt);
        // A new password ends the user's older sessions.
        self.end_sessions_of(i);
        ok
    }

    /// The first administrator: `admin` with this password.
    pub fn create_admin(&mut self, password: &str, disk: Option<&mut Mount>) -> Option<usize> {
        let i = match self.accounts.find_user(ADMIN) {
            Some(i) => {
                let _ = self.accounts.set_admin(i, true);
                i
            }
            None => self.accounts.add_user(ADMIN, true).ok()?,
        };
        self.set_password(i, password);
        self.save(disk);
        Some(i)
    }

    /// Checks a user name and password, with a pause after repeated
    /// failures (of any user).
    pub fn login(&mut self, user: &str, password: &str) -> Login {
        let now = uptime_ms();
        if now < self.locked_until {
            return Login::Locked;
        }
        // An empty name is the administrator: the sign-in page of older
        // panels had no name field.
        let user = if user.trim().is_empty() { ADMIN } else { user.trim() };
        let found = self.accounts.find_user(user).and_then(|i| Some((i, self.accounts.user(i)?)));
        // The key is derived even for an unknown user, so the answer
        // takes as long either way.
        let fallback = Hash { iterations: ITERATIONS, salt: [0; 16], key: [0; 32] };
        let stored = found.and_then(|(_, u)| u.password).unwrap_or(fallback);
        let mut key = [0u8; 32];
        pbkdf2::<Sha256>(password.as_bytes(), &stored.salt, stored.iterations, &mut key);
        let good = foddi_crypto::ct_eq(&key, &stored.key);
        if let (true, Some((i, u))) = (good, found)
            && u.password.is_some()
        {
            self.failures = 0;
            return Login::Ok(i);
        }
        self.failures += 1;
        if self.failures >= MAX_FAILURES {
            self.failures = 0;
            self.locked_until = now + LOCK_MS;
            return Login::Locked;
        }
        Login::Wrong
    }

    /// Starts a session for user `user`; returns its token (32 hex
    /// digits).
    pub fn new_session(&mut self, user: usize) -> [u8; 32] {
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
        self.sessions[slot] = Some(Session { token, user, expires: now + SESSION_MS });
        token
    }

    /// The user signed in with this token, if the session is valid and
    /// the user still exists.
    pub fn session_user(&self, token: Option<&str>) -> Option<usize> {
        let token = token?;
        let now = uptime_ms();
        self.sessions
            .iter()
            .flatten()
            .find(|s| s.expires > now && foddi_crypto::ct_eq(token.as_bytes(), &s.token))
            .map(|s| s.user)
            .filter(|&u| self.accounts.user(u).is_some_and(|u| u.password.is_some()))
    }

    pub fn end_session(&mut self, token: Option<&str>) {
        let Some(token) = token else { return };
        for slot in self.sessions.iter_mut() {
            if slot.is_some_and(|s| foddi_crypto::ct_eq(token.as_bytes(), &s.token)) {
                *slot = None;
            }
        }
    }

    /// Ends every session of user `user` (removed, or a new password).
    pub fn end_sessions_of(&mut self, user: usize) {
        for slot in self.sessions.iter_mut() {
            if slot.is_some_and(|s| s.user == user) {
                *slot = None;
            }
        }
    }

    pub fn is_admin(&self, user: usize) -> bool {
        self.accounts.user(user).is_some_and(|u| u.admin)
    }
}
