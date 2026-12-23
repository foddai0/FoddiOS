//! The passwords, tokens and private addresses of the online accounts.
//!
//! They stay in memory while the app runs, and `authd` keeps them sealed on
//! the disk for the next start (ADR-0096). The list of accounts next to
//! them is a plain file that anybody holding the disk can change, so each
//! secret is stored with what it is for (the server, the user): after a
//! change to that list the app asks to sign in again instead of handing the
//! password to another server.
//!
//! Without a disk, or when `authd` refuses, they are in memory only and the
//! account asks to sign in again at the next start.

use alloc::string::String;
use alloc::vec::Vec;

use crate::wipe;

#[derive(Default)]
pub struct Secrets {
    known: Vec<(u32, String)>,
    #[cfg(feature = "system")]
    store: Option<store::Store>,
    /// The store did not answer: it may hold secrets of earlier starts.
    #[cfg(feature = "system")]
    closed: bool,
}

impl Secrets {
    /// The secrets that `authd` keeps for this app, over the capability
    /// `authd`; the page at `buf` must be free ([`libfoddi::auth::PAGE`]).
    #[cfg(feature = "system")]
    pub fn open(authd: libfoddi::ipc::Handle, buf: u64) -> Secrets {
        let (store, closed) = match store::Store::open(authd, buf) {
            Ok(s) => (Some(s), false),
            Err(e) => (None, e != libfoddi::syscall::ENODEV),
        };
        Secrets { known: Vec::new(), store, closed }
    }

    pub fn get(&self, account: u32) -> Option<&str> {
        self.known.iter().find(|s| s.0 == account).map(|s| s.1.as_str())
    }

    /// Fetches an account's secret, if it was kept for the same `target`.
    #[cfg(feature = "system")]
    pub fn load(&mut self, account: u32, target: &str) -> bool {
        let Some(secret) = self.store.as_mut().and_then(|s| s.get(account, target)) else {
            return false;
        };
        self.remember(account, secret);
        true
    }

    /// Whether secrets outlive the app.
    #[cfg(feature = "system")]
    pub fn lasting(&self) -> bool {
        self.store.is_some()
    }

    /// Remembers a secret until the app closes.
    pub fn remember(&mut self, account: u32, secret: String) {
        self.drop_known(account);
        self.known.push((account, secret));
    }

    /// Remembers a secret and keeps it for the next start; false if it
    /// could not be kept.
    #[cfg(feature = "system")]
    pub fn put(&mut self, account: u32, target: &str, secret: String) -> bool {
        let kept = self.store.as_mut().is_some_and(|s| s.put(account, target, &secret));
        self.remember(account, secret);
        kept
    }

    /// Forgets a secret, here and on the disk; false if `authd` may still
    /// have it.
    pub fn remove(&mut self, account: u32) -> bool {
        self.drop_known(account);
        #[cfg(feature = "system")]
        return self.store.as_mut().map_or(!self.closed, |s| s.delete(account));
        #[cfg(not(feature = "system"))]
        true
    }

    fn drop_known(&mut self, account: u32) {
        self.known.iter_mut().filter(|s| s.0 == account).for_each(|s| wipe(&mut s.1));
        self.known.retain(|s| s.0 != account);
    }
}

impl Drop for Secrets {
    fn drop(&mut self) {
        self.known.iter_mut().for_each(|s| wipe(&mut s.1));
    }
}

/// What `authd` keeps: the target, a line feed, the secret.
#[cfg(any(feature = "system", test))]
fn sealed_for<'a>(value: &'a str, target: &str) -> Option<&'a str> {
    let (to, secret) = value.split_once('\n')?;
    (to == target && !secret.is_empty()).then_some(secret)
}

#[cfg(feature = "system")]
mod store {
    use alloc::format;
    use alloc::string::String;

    use libfoddi::auth::Buf;
    use libfoddi::ipc::Handle;
    use libfoddi::println;
    use libfoddi::syscall::ENOENT;

    use super::sealed_for;
    use crate::wipe;

    pub struct Store {
        authd: Handle,
        buf: Buf,
    }

    fn name(account: u32) -> String {
        format!("account/{account}")
    }

    impl Store {
        /// An error when nothing can be kept: no disk (`ENODEV`), nobody
        /// signed in, no capability.
        pub fn open(authd: Handle, addr: u64) -> Result<Store, i64> {
            let mut buf = Buf::new(addr)?;
            match buf.secret_get(authd, &name(0)) {
                Ok(_) | Err(ENOENT) => {
                    buf.clear();
                    Ok(Store { authd, buf })
                }
                Err(e) => {
                    println!("accounts: no store for secrets: error {e}");
                    Err(e)
                }
            }
        }

        pub fn get(&mut self, account: u32, target: &str) -> Option<String> {
            let secret = self
                .buf
                .secret_get(self.authd, &name(account))
                .ok()
                .and_then(|v| core::str::from_utf8(v).ok())
                .and_then(|v| sealed_for(v, target))
                .map(String::from);
            self.buf.clear();
            secret
        }

        pub fn put(&mut self, account: u32, target: &str, secret: &str) -> bool {
            // One line, or the secret would not be found again.
            if target.contains('\n') {
                return false;
            }
            // With its full size from the start: a String that grows leaves
            // copies behind.
            let mut value = String::with_capacity(target.len() + 1 + secret.len());
            value.push_str(target);
            value.push('\n');
            value.push_str(secret);
            let r = self.buf.secret_put(self.authd, &name(account), value.as_bytes());
            wipe(&mut value);
            if let Err(e) = r {
                println!("accounts: secret not kept: error {e}");
                // An older one would be for a password that changed.
                self.delete(account);
            }
            r.is_ok()
        }

        pub fn delete(&mut self, account: u32) -> bool {
            matches!(self.buf.secret_delete(self.authd, &name(account)), Ok(()) | Err(ENOENT))
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::String;

    use super::*;

    #[test]
    fn remembered_until_removed() {
        let mut s = Secrets::default();
        s.remember(3, String::from("one"));
        s.remember(3, String::from("two"));
        assert_eq!((s.get(3), s.get(4)), (Some("two"), None));
        s.remove(3);
        assert_eq!(s.get(3), None);
    }

    #[test]
    fn only_for_the_same_server() {
        let v = "imap|mail.example.com|ada\nline\nfeed";
        assert_eq!(sealed_for(v, "imap|mail.example.com|ada"), Some("line\nfeed"));
        assert_eq!(sealed_for(v, "imap|other.example.com|ada"), None);
        assert_eq!(sealed_for("no line", "no line"), None);
        assert_eq!(sealed_for("target\n", "target"), None);
    }
}
