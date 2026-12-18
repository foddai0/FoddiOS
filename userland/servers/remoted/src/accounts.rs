//! Who may sign in, and the pause after wrong passwords.
//!
//! The account is the machine's administrator: the name `admin` and the
//! password set in the web administration panel, which keeps it as
//! PBKDF2-HMAC-SHA256 in `FoddiOS/admin`. The boot tests add an account
//! `test` with a password made up for each run (see `main.rs`).
//!
//! Wrong passwords are counted over all connections. After
//! `MAX_FAILURES` of them sign-in pauses for a minute, then for twice as
//! long after each further round, up to an hour, until someone signs in.

use foddi_crypto::ct_eq;
use foddi_crypto::password::Stored;
use libfoddi::fs::Mount;

const ADMIN_FILE: &str = "FoddiOS/admin";
const ADMIN: &str = "admin";
const TEST: &str = "test";
const MAX_FAILURES: u32 = 5;
const PAUSE_MS: u64 = 60_000;
const MAX_PAUSE_MS: u64 = 3_600_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SignIn {
    /// Signed in as this account.
    Ok(&'static str),
    Wrong,
    /// Paused: try again after this many seconds.
    Wait(u16),
    /// Nobody can sign in: the administrator has no password yet.
    Off,
}

pub struct Accounts {
    test_password: [u8; 64],
    test_len: usize,
    failures: u32,
    /// Pauses since the last good sign-in.
    rounds: u32,
    paused_until: u64,
}

fn admin(disk: &mut Mount) -> Option<Stored> {
    let f = disk.open(ADMIN_FILE).ok()?;
    let mut text = [0u8; 256];
    let n = disk.read(&f, 0, &mut text).unwrap_or(0);
    disk.close(f);
    core::str::from_utf8(&text[..n]).ok().and_then(Stored::parse)
}

impl Accounts {
    /// `test_password` is empty outside the boot tests.
    pub fn new(test_password: &[u8]) -> Accounts {
        let mut a = Accounts {
            test_password: [0; 64],
            test_len: test_password.len().min(64),
            failures: 0,
            rounds: 0,
            paused_until: 0,
        };
        a.test_password[..a.test_len].copy_from_slice(&test_password[..a.test_len]);
        a
    }

    pub fn has_test_account(&self) -> bool {
        self.test_len > 0
    }

    /// Seconds of pause left at `now`, if any.
    fn waiting(&self, now: u64) -> Option<u16> {
        let left = self.paused_until.checked_sub(now).filter(|&ms| ms > 0)?;
        Some(left.div_ceil(1000).min(u16::MAX as u64) as u16)
    }

    /// Checks a name and password at time `now` (milliseconds since the
    /// start). The stored password is read each time, so a change in the
    /// panel counts at once.
    pub fn sign_in(&mut self, disk: &mut Mount, user: &str, password: &[u8], now: u64) -> SignIn {
        if let Some(seconds) = self.waiting(now) {
            return SignIn::Wait(seconds);
        }
        let stored = admin(disk);
        if stored.is_none() && self.test_len == 0 {
            return SignIn::Off;
        }
        // Every check runs whatever the name, so the time an answer takes
        // does not tell which names exist.
        let admin_ok = stored.is_some_and(|s| s.verify(password)) & (user == ADMIN);
        let test_ok = self.test_len > 0
            && ct_eq(password, &self.test_password[..self.test_len]) & (user == TEST);
        if admin_ok || test_ok {
            self.failures = 0;
            self.rounds = 0;
            return SignIn::Ok(if admin_ok { ADMIN } else { TEST });
        }
        self.failures += 1;
        if self.failures >= MAX_FAILURES {
            self.failures = 0;
            let pause = (PAUSE_MS << self.rounds.min(6)).min(MAX_PAUSE_MS);
            self.rounds += 1;
            self.paused_until = now + pause;
            return SignIn::Wait((pause / 1000) as u16);
        }
        SignIn::Wrong
    }
}
