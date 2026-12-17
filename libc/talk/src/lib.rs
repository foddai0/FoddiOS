//! foddi-talk: chat (and later calls) between FoddiOS devices (A11,
//! ADR-0059), kept free of I/O so it is tested on the host.
//!
//! - [`noise`]: the `Noise_XX_25519_ChaChaPoly_SHA256` handshake and the
//!   transport that follows it, written from the Noise Protocol Framework
//!   specification (revision 34). Both devices prove their long-term key
//!   to each other and every message is end-to-end encrypted.
//! - [`frame`]: how Noise messages travel over a TCP stream (a two-byte
//!   length before each one).
//! - [`msg`]: the application messages carried inside the transport
//!   (hello, text, delivered, bye).
//! - [`safety`]: the safety code two people compare to be sure they talk
//!   to each other and nobody sits in the middle.
//! - [`contacts`]: the contact list as saved on the disk.
//!
//! No heap: every function works on caller-provided buffers.

#![no_std]

pub mod contacts;
pub mod frame;
pub mod msg;
pub mod noise;
pub mod safety;
#[cfg(test)]
mod test_vectors;

/// The TCP port FoddiOS devices listen on for chat sessions.
pub const PORT: u16 = 47_470;

/// Bound to every handshake as the Noise prologue, so a session only
/// starts between two programs speaking this exact protocol version.
pub const PROLOGUE: &[u8] = b"FoddiOS talk 1";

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

    pub fn key(s: &str) -> [u8; 32] {
        hex(s).try_into().unwrap()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::msg::Message;
    use crate::noise::{Handshake, MAX_MESSAGE};
    use std::vec;
    use std::vec::Vec;

    /// Writes a Noise message with its frame header onto a "stream".
    fn push(stream: &mut Vec<u8>, msg: &[u8]) {
        stream.extend_from_slice(&frame::header(msg.len()).unwrap());
        stream.extend_from_slice(msg);
    }

    /// Takes the next whole frame off a "stream".
    fn pop(stream: &mut Vec<u8>) -> Vec<u8> {
        let (range, used) = frame::next(stream).unwrap();
        let m = stream[range].to_vec();
        stream.drain(..used);
        m
    }

    #[test]
    fn a_whole_chat_session() {
        let mut a = Handshake::initiator([11; 32], [12; 32], PROLOGUE);
        let mut b = Handshake::responder([21; 32], [22; 32], PROLOGUE);
        let (mut ab, mut ba) = (Vec::new(), Vec::new());
        let mut buf = vec![0u8; MAX_MESSAGE];
        let mut got = vec![0u8; MAX_MESSAGE];

        let n = a.write_message(&[], &mut buf).unwrap();
        push(&mut ab, &buf[..n]);
        b.read_message(&pop(&mut ab), &mut got).unwrap();
        let n = b.write_message(&[], &mut buf).unwrap();
        push(&mut ba, &buf[..n]);
        a.read_message(&pop(&mut ba), &mut got).unwrap();
        let n = a.write_message(&[], &mut buf).unwrap();
        push(&mut ab, &buf[..n]);
        b.read_message(&pop(&mut ab), &mut got).unwrap();
        let mut ta = a.into_transport().unwrap();
        let mut tb = b.into_transport().unwrap();

        // Both see the same safety code.
        let pa = noise::Keypair::from_private([11; 32]);
        let pb = noise::Keypair::from_private([21; 32]);
        assert_eq!(tb.remote_static(), pa.public());
        assert_eq!(
            safety::code(pa.public(), ta.remote_static()),
            safety::code(tb.remote_static(), pb.public())
        );

        let mut plain = [0u8; msg::MAX_ENCODED];
        for m in [
            Message::Hello { name: "Valerio" },
            Message::Text { id: 42, sent_ms: 1, body: "Ciao Mario" },
        ] {
            let p = m.encode(&mut plain).unwrap();
            let n = ta.send(&plain[..p], &mut buf).unwrap();
            push(&mut ab, &buf[..n]);
        }
        // Both frames arrive in one read.
        let n = tb.recv(&pop(&mut ab), &mut got).unwrap();
        assert_eq!(Message::decode(&got[..n]), Ok(Message::Hello { name: "Valerio" }));
        let n = tb.recv(&pop(&mut ab), &mut got).unwrap();
        assert_eq!(
            Message::decode(&got[..n]),
            Ok(Message::Text { id: 42, sent_ms: 1, body: "Ciao Mario" })
        );
        assert!(ab.is_empty());

        let p = Message::Delivered { id: 42 }.encode(&mut plain).unwrap();
        let n = tb.send(&plain[..p], &mut buf).unwrap();
        push(&mut ba, &buf[..n]);
        let n = ta.recv(&pop(&mut ba), &mut got).unwrap();
        assert_eq!(Message::decode(&got[..n]), Ok(Message::Delivered { id: 42 }));
    }
}
