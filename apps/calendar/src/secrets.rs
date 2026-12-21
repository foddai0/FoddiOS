//! The passwords, tokens and private addresses of the online accounts.
//!
//! For now they are kept in memory only: nothing secret is written to the
//! disk, and an account asks to sign in again at the next start. The
//! system's store for secrets (`authd`, roadmap SEC5) goes behind these
//! three functions.

use alloc::string::String;
use alloc::vec::Vec;
use foddi_online::wipe;

#[derive(Default)]
pub struct Secrets(Vec<(u32, String)>);

impl Secrets {
    pub fn get(&self, account: u32) -> Option<&str> {
        self.0.iter().find(|s| s.0 == account).map(|s| s.1.as_str())
    }

    pub fn put(&mut self, account: u32, secret: String) {
        self.remove(account);
        self.0.push((account, secret));
    }

    pub fn remove(&mut self, account: u32) {
        self.0.iter_mut().filter(|s| s.0 == account).for_each(|s| wipe(&mut s.1));
        self.0.retain(|s| s.0 != account);
    }
}

impl Drop for Secrets {
    fn drop(&mut self) {
        self.0.iter_mut().for_each(|s| wipe(&mut s.1));
    }
}
