//! foddi-wifi: the Wi-Fi client of FoddiOS (M38), kept free of I/O so it
//! is tested on the host. Written from IEEE 802.11-2020 and the public
//! WPA3 specification.
//!
//! - [`frame`]: 802.11 frame headers, and data frames to and from
//!   Ethernet frames;
//! - [`ie`]: information elements, the security a network asks for, and
//!   what a beacon says about its network;
//! - [`kdf`]: the key derivations of WPA2 and WPA3, and AES key wrap;
//! - [`sae`]: the password sign-in of WPA3 (SAE), in both forms
//!   (hunting-and-pecking and hash-to-element);
//! - [`eapol`]: the four-way and group key handshakes, client side;
//! - [`protect`]: CCMP encryption and BIP checks in software, for cards
//!   and tests that need them;
//! - [`station`]: the state machine that joins a network: a driver gives
//!   it the frames it receives and a clock, and does what it asks (send a
//!   frame, install a key);
//! - `ap` and `soft` (feature `ap`): a small stand-in access point and a
//!   card in software, for the tests.
//!
//! Supported: open networks, WPA2 and WPA3 personal with AES (CCMP).
//! Left out on purpose: WEP and TKIP, which are broken. Not there yet:
//! enterprise sign-in (802.1X) and enhanced open (OWE).
//!
//! Passwords and keys never appear in a `Debug` output or a log line of
//! this crate. Keys and what is derived from a password are wiped when
//! dropped (as far as the compiler leaves no other copy). No heap.

#![no_std]

#[cfg(any(test, feature = "ap"))]
pub mod ap;
pub mod eapol;
pub mod frame;
pub mod ie;
pub mod kdf;
pub mod networks;
pub mod protect;
pub mod sae;
#[cfg(any(test, feature = "ap"))]
pub mod soft;
pub mod station;

pub use foddi_crypto::wipe;

/// A MAC address.
pub type Mac = [u8; 6];

pub const BROADCAST: Mac = [0xff; 6];

/// A byte buffer of fixed capacity. Bytes that do not fit are dropped and
/// remembered: [`Buf::full`] then answers true, and the frame is not used.
#[derive(Clone)]
pub struct Buf<const N: usize> {
    data: [u8; N],
    len: usize,
    full: bool,
}

impl<const N: usize> Buf<N> {
    pub const fn new() -> Self {
        Buf { data: [0; N], len: 0, full: false }
    }

    pub fn from(bytes: &[u8]) -> Self {
        let mut b = Self::new();
        b.put(bytes);
        b
    }

    pub fn put(&mut self, bytes: &[u8]) {
        if bytes.len() > N - self.len {
            self.full = true;
            return;
        }
        self.data[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
    }

    pub fn full(&self) -> bool {
        self.full
    }

    pub fn clear(&mut self) {
        foddi_crypto::wipe(&mut self.data[..self.len]);
        self.len = 0;
        self.full = false;
    }
}

impl<const N: usize> Default for Buf<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> core::ops::Deref for Buf<N> {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.data[..self.len]
    }
}

impl<const N: usize> core::ops::DerefMut for Buf<N> {
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.data[..self.len]
    }
}

pub(crate) fn le16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(at)?, *b.get(at + 1)?]))
}

pub(crate) fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?]))
}

#[cfg(test)]
pub(crate) mod testutil {
    extern crate std;
    use std::vec::Vec;

    pub fn hex(s: &str) -> Vec<u8> {
        let s: Vec<u8> = s.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
        s.chunks(2)
            .map(|p| u8::from_str_radix(core::str::from_utf8(p).unwrap(), 16).unwrap())
            .collect()
    }

    /// A password made up now: none is kept in the repository.
    pub fn password() -> Vec<u8> {
        use std::hash::{BuildHasher, Hasher, RandomState};
        std::format!("{:016x}", RandomState::new().build_hasher().finish()).into_bytes()
    }
}
