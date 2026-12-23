//! foddi-frd: the FoddiOS Remote Desktop protocol (ADR-0063), as
//! described in `docs/abi/frd.md`. The crate reads and writes messages
//! and works out screen layouts; it does no I/O, so the server and every
//! client share it and it is tested on the host.
//!
//! Everything a peer sends is untrusted: readers check bounds, lengths
//! are capped per message type, and listed values are checked.

#![no_std]

pub mod clipboard;
pub mod control;
pub mod flate;
pub mod input;
pub mod layout;
pub mod lossy;
pub mod screen;
pub mod tile;
pub mod wire;

/// The provisional TCP port (see the protocol document).
pub const PORT: u16 = 5791;
/// The protocol version this crate speaks.
pub const VERSION: u16 = 0;
/// What starts a `HELLO`.
pub const MAGIC: [u8; 4] = *b"FRD0";
/// Size of a message header.
pub const HEADER: usize = 6;
/// The most monitors a client may list. Our own limit: it keeps the
/// `MONITORS` message under 400 bytes.
pub const MAX_MONITORS: usize = 16;
/// The most screens a session has.
pub const MAX_SCREENS: usize = 16;

/// Channels.
pub mod channel {
    pub const CONTROL: u8 = 0;
    pub const INPUT: u8 = 1;
    pub const POINTER: u8 = 2;
    pub const CLIPBOARD: u8 = 3;
    /// The pictures of screen n travel on `SCREEN + n`.
    pub const SCREEN: u8 = 16;
}

/// Feature bits of `HELLO` and `WELCOME`.
pub mod feature {
    pub const PALETTE: u32 = 1 << 0;
    pub const COMPRESSED: u32 = 1 << 1;
    pub const COPY: u32 = 1 << 2;
    pub const CLIENT_POINTER: u32 = 1 << 3;
    pub const LOSSY: u32 = 1 << 4;
    pub const CLIPBOARD_TEXT: u32 = 1 << 5;
}

/// Why a message was refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// The body ends before a field it announces.
    Truncated,
    /// A field has a value the protocol does not allow.
    Invalid,
    /// The length is above the cap of the message type.
    TooLong,
    /// The output buffer is too small.
    NoSpace,
}

/// A message header.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Header {
    pub kind: u8,
    pub channel: u8,
    pub length: u32,
}

impl Header {
    /// Reads a header from the start of a stream; `None` while fewer than
    /// six bytes are there.
    pub fn parse(data: &[u8]) -> Option<Header> {
        let h = data.get(..HEADER)?;
        Some(Header {
            kind: h[0],
            channel: h[1],
            length: u32::from_le_bytes([h[2], h[3], h[4], h[5]]),
        })
    }

    pub fn write(&self, out: &mut [u8]) -> Result<usize, Error> {
        let o = out.get_mut(..HEADER).ok_or(Error::NoSpace)?;
        o[0] = self.kind;
        o[1] = self.channel;
        o[2..6].copy_from_slice(&self.length.to_le_bytes());
        Ok(HEADER)
    }
}

/// Writes a whole message, header and body; returns its size.
pub fn message(out: &mut [u8], channel: u8, kind: u8, body: &[u8]) -> Result<usize, Error> {
    let total = HEADER + body.len();
    if out.len() < total {
        return Err(Error::NoSpace);
    }
    Header { kind, channel, length: body.len() as u32 }.write(out)?;
    out[HEADER..total].copy_from_slice(body);
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers() {
        let mut out = [0u8; 16];
        let n = message(&mut out, channel::INPUT, 1, &[9, 8, 7]).unwrap();
        assert_eq!(&out[..n], &[1, 1, 3, 0, 0, 0, 9, 8, 7]);
        assert_eq!(Header::parse(&out), Some(Header { kind: 1, channel: 1, length: 3 }));
        assert_eq!(Header::parse(&out[..5]), None);
        assert_eq!(message(&mut out[..8], 0, 1, &[9, 8, 7]), Err(Error::NoSpace));
    }
}
