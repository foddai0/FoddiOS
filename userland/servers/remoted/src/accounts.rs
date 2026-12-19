//! Who may sign in, and the pause after wrong passwords.
//!
//! The administrators of the machine sign in: the users marked as
//! administrators in `FoddiOS/accounts` (`foddi-accounts`), which the web
//! administration panel manages, with the passwords it keeps there as
//! PBKDF2-HMAC-SHA256. A remote desktop is the whole machine, so other
//! users are refused. The boot tests add an account `test` with a
//! password made up for each run (see `main.rs`).
//!
//! The parsed accounts (names and salted hashes, never passwords) stay
//! in memory until the next attempt replaces them.
//!
//! Wrong passwords are counted over all connections. After
//! `MAX_FAILURES` of them sign-in pauses for a minute, then for twice as
//! long after each further round, up to an hour, until someone signs in.

use foddi_accounts::{Accounts as Users, FILE_MAX};
use foddi_crypto::ct_eq;
use foddi_crypto::password::Stored;
use libfoddi::fs::Mount;

const ACCOUNTS_FILE: &str = "FoddiOS/accounts";
/// Used for names that are not administrators, so that the answer takes
/// as long as for one while stored passwords use this count (the web
/// panel's `ITERATIONS`; keep the two equal).
const ITERATIONS: u32 = 50_000;
const TEST: &str = "test";
const MAX_FAILURES: u32 = 5;
const PAUSE_MS: u64 = 60_000;
const MAX_PAUSE_MS: u64 = 3_600_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SignIn {
    Ok,
    Wrong,
    /// Paused: try again after this many seconds.
    Wait(u16),
    /// Nobody can sign in: no administrator has a password yet.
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

/// The accounts file as text; too large for the stack.
static mut FILE: [u8; FILE_MAX] = [0; FILE_MAX];
static mut USERS: Users = Users::new();

/// Reads the machine's accounts. `None`: there are none.
fn users(disk: &mut Mount) -> Option<&'static Users> {
    // SAFETY: single-threaded, and the references end with the sign-in
    // attempt that asked for them: nothing else uses these statics.
    let (file, users) =
        unsafe { (&mut *core::ptr::addr_of_mut!(FILE), &mut *core::ptr::addr_of_mut!(USERS)) };
    let f = disk.open(ACCOUNTS_FILE).ok()?;
    let mut n = 0;
    while n < file.len() {
        match disk.read(&f, n as u64, &mut file[n..]) {
            Ok(0) | Err(_) => break,
            Ok(got) => n += got,
        }
    }
    disk.close(f);
    let parsed = core::str::from_utf8(&file[..n]).ok().and_then(Users::parse);
    foddi_crypto::wipe(file);
    *users = parsed?;
    Some(users)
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
        let users = users(disk);
        let can = users.is_some_and(|u| {
            (0..foddi_accounts::MAX_USERS)
                .filter_map(|i| u.user(i))
                .any(|x| x.admin && x.password.is_some())
        });
        if !can && self.test_len == 0 {
            return SignIn::Off;
        }
        // Every check runs whatever the name, so the time an answer takes
        // does not tell which names exist (while the stored passwords use
        // `ITERATIONS`, see there).
        let hash = users
            .and_then(|u| u.user(u.find_user(user)?))
            .filter(|x| x.admin)
            .and_then(|x| x.password);
        let stored = match hash {
            Some(h) => Stored { iterations: h.iterations, salt: h.salt, key: h.key },
            None => Stored { iterations: ITERATIONS, salt: [0; 16], key: [0; 32] },
        };
        let admin_ok = stored.verify(password) & hash.is_some();
        let test_ok = self.test_len > 0
            && ct_eq(password, &self.test_password[..self.test_len]) & (user == TEST);
        if admin_ok || test_ok {
            self.failures = 0;
            self.rounds = 0;
            return SignIn::Ok;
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
