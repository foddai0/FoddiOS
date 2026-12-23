//! Mail without I/O of its own, host-tested: the protocols speak through a
//! [`Stream`] (or [`foddi_online::Web`] for Microsoft Graph) that the
//! program provides.
//!
//! - [`imap`]: reading a mailbox (IMAP4rev1, RFC 3501, with special-use
//!   folders and MOVE);
//! - [`smtp`]: sending (RFC 5321, AUTH, STARTTLS);
//! - [`graph`]: both, for Microsoft accounts;
//! - [`mime`]: what a message says (RFC 5322, 2045–2047, 2231);
//! - [`compose`]: making one;
//! - [`html`]: the text of an HTML message.
//!
//! Everything a server or a message says is untrusted: sizes, counts and
//! nesting are limited, and nothing of it reaches a command unchecked.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod charset;
pub mod compose;
pub mod editor;
pub mod event;
pub mod graph;
pub mod html;
pub mod imap;
pub mod mime;
pub mod notices;
pub mod setup;
pub mod smtp;
#[cfg(test)]
mod tests;

use alloc::string::String;
use alloc::vec::Vec;

pub use foddi_online::Error;

/// A connection, already encrypted.
pub trait Stream {
    fn send(&mut self, data: &[u8]) -> Result<(), Error>;
    /// Waits for data; 0 when the other side closed.
    fn recv(&mut self, out: &mut [u8]) -> Result<usize, Error>;
}

/// What a folder is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Inbox,
    Flagged,
    Drafts,
    Sent,
    Archive,
    Junk,
    Trash,
    /// One of the user's own.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    /// Its name or id at the server.
    pub id: String,
    pub name: String,
    pub role: Role,
}

/// A person or a list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Address {
    pub name: String,
    pub email: String,
}

impl Address {
    /// The name, or the address when there is none.
    pub fn show(&self) -> &str {
        if self.name.is_empty() { &self.email } else { &self.name }
    }
}

/// A message in a list.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub id: String,
    pub from: Address,
    pub to: Vec<Address>,
    pub subject: String,
    /// UTC seconds.
    pub date: i64,
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub attachments: bool,
}

/// A page of a folder, newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Page {
    pub messages: Vec<Summary>,
    /// How many the folder has.
    pub total: usize,
}

/// A change to messages of a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Seen(bool),
    Flagged(bool),
}

/// A connection with whole lines and counted bytes.
pub struct Lines<S> {
    pub stream: S,
    buf: Vec<u8>,
    at: usize,
}

const CHUNK: usize = 16 * 1024;
/// The longest line taken.
const MAX_LINE: usize = 1 << 20;

impl<S: Stream> Lines<S> {
    pub fn new(stream: S) -> Lines<S> {
        Lines { stream, buf: Vec::new(), at: 0 }
    }

    /// Whether bytes were received and not read yet.
    pub fn pending(&self) -> bool {
        self.at < self.buf.len()
    }

    fn fill(&mut self) -> Result<(), Error> {
        if self.at > 0 {
            self.buf.drain(..self.at);
            self.at = 0;
        }
        let old = self.buf.len();
        self.buf.resize(old + CHUNK, 0);
        let n = self.stream.recv(&mut self.buf[old..]);
        self.buf.truncate(old + *n.as_ref().unwrap_or(&0));
        if n? == 0 { Err(Error::Connect) } else { Ok(()) }
    }

    /// The next line, without its end.
    pub fn line(&mut self) -> Result<Vec<u8>, Error> {
        let mut looked = 0;
        loop {
            let new = &self.buf[self.at..];
            if let Some(n) = new[looked..].iter().position(|&b| b == b'\n') {
                let line = &new[..looked + n];
                let line = line.strip_suffix(b"\r").unwrap_or(line).to_vec();
                self.at += looked + n + 1;
                return Ok(line);
            }
            looked = new.len();
            if looked > MAX_LINE {
                return Err(Error::TooBig);
            }
            self.fill()?;
        }
    }

    /// Exactly `n` bytes onto `out`.
    pub fn exact(&mut self, mut n: usize, out: &mut Vec<u8>) -> Result<(), Error> {
        while n > 0 {
            if !self.pending() {
                self.fill()?;
            }
            let take = n.min(self.buf.len() - self.at);
            out.extend_from_slice(&self.buf[self.at..self.at + take]);
            self.at += take;
            n -= take;
        }
        Ok(())
    }

    pub fn send(&mut self, data: &[u8]) -> Result<(), Error> {
        self.stream.send(data)
    }
}
