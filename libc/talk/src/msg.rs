//! The application messages carried inside an established session, one
//! per transport message:
//!
//! ```text
//! kind u8 | fields
//! 1 Hello      name: str
//! 2 Text       id: u64, sent_ms: u64, body: str
//! 3 Delivered  id: u64
//! 4 Bye
//! ```
//!
//! Integers are big-endian; a `str` is its length as a u16 and that many
//! bytes of UTF-8. Kinds from 16 on are kept for calls (ADR-0059). A
//! receiver ignores kinds it does not know, so newer devices can add
//! messages without breaking older ones.

/// Longest device or person name in a hello.
pub const MAX_NAME: usize = 64;
/// Longest text message body, in bytes.
pub const MAX_TEXT: usize = 4000;
/// Largest encoded message.
pub const MAX_ENCODED: usize = 1 + 8 + 8 + 2 + MAX_TEXT;

const HELLO: u8 = 1;
const TEXT: u8 = 2;
const DELIVERED: u8 = 3;
const BYE: u8 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message<'a> {
    /// The first message each side sends: how to show it.
    Hello { name: &'a str },
    /// A chat message. `id` is random, chosen by the sender, and names the
    /// message in its `Delivered`; `sent_ms` is the sender's clock in Unix
    /// milliseconds.
    Text { id: u64, sent_ms: u64, body: &'a str },
    /// The text with this id was received and saved.
    Delivered { id: u64 },
    /// The sender closes the session.
    Bye,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    BufferTooSmall,
    /// A name or text is empty, too long or has control characters.
    BadText,
    /// The message ends early or has bytes after its fields.
    Malformed,
    /// A kind this version does not know: skip the message.
    Unknown(u8),
}

/// Whether `s` may be shown as a name (`multiline` false) or a text body:
/// not empty, at most `max` bytes, no control characters other than line
/// breaks and tabs in a body.
pub fn valid_text(s: &str, max: usize, multiline: bool) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.chars().all(|c| !c.is_control() || (multiline && (c == '\n' || c == '\t')))
}

struct Writer<'b> {
    out: &'b mut [u8],
    at: usize,
}

impl Writer<'_> {
    fn put(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let end = self.at + bytes.len();
        self.out.get_mut(self.at..end).ok_or(Error::BufferTooSmall)?.copy_from_slice(bytes);
        self.at = end;
        Ok(())
    }

    fn str(&mut self, s: &str) -> Result<(), Error> {
        self.put(&(s.len() as u16).to_be_bytes())?;
        self.put(s.as_bytes())
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let s = self.buf.get(self.at..self.at + n).ok_or(Error::Malformed)?;
        self.at += n;
        Ok(s)
    }

    fn u64(&mut self) -> Result<u64, Error> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn str(&mut self, max: usize, multiline: bool) -> Result<&'a str, Error> {
        let len = u16::from_be_bytes(self.take(2)?.try_into().unwrap()) as usize;
        let s = core::str::from_utf8(self.take(len)?).map_err(|_| Error::BadText)?;
        if !valid_text(s, max, multiline) {
            return Err(Error::BadText);
        }
        Ok(s)
    }

    fn end(&self) -> Result<(), Error> {
        if self.at == self.buf.len() { Ok(()) } else { Err(Error::Malformed) }
    }
}

impl<'a> Message<'a> {
    /// Encodes the message into `out`; returns its length.
    pub fn encode(&self, out: &mut [u8]) -> Result<usize, Error> {
        let mut w = Writer { out, at: 0 };
        match *self {
            Message::Hello { name } => {
                if !valid_text(name, MAX_NAME, false) {
                    return Err(Error::BadText);
                }
                w.put(&[HELLO])?;
                w.str(name)?;
            }
            Message::Text { id, sent_ms, body } => {
                if !valid_text(body, MAX_TEXT, true) {
                    return Err(Error::BadText);
                }
                w.put(&[TEXT])?;
                w.put(&id.to_be_bytes())?;
                w.put(&sent_ms.to_be_bytes())?;
                w.str(body)?;
            }
            Message::Delivered { id } => {
                w.put(&[DELIVERED])?;
                w.put(&id.to_be_bytes())?;
            }
            Message::Bye => w.put(&[BYE])?,
        }
        Ok(w.at)
    }

    /// Decodes one message; borrowed strings point into `buf`.
    pub fn decode(buf: &'a [u8]) -> Result<Self, Error> {
        let (&kind, rest) = buf.split_first().ok_or(Error::Malformed)?;
        let mut r = Reader { buf: rest, at: 0 };
        let m = match kind {
            HELLO => Message::Hello { name: r.str(MAX_NAME, false)? },
            TEXT => {
                let id = r.u64()?;
                let sent_ms = r.u64()?;
                Message::Text { id, sent_ms, body: r.str(MAX_TEXT, true)? }
            }
            DELIVERED => Message::Delivered { id: r.u64()? },
            BYE => Message::Bye,
            k => return Err(Error::Unknown(k)),
        };
        r.end()?;
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(m: Message) {
        let mut buf = [0u8; MAX_ENCODED];
        let n = m.encode(&mut buf).unwrap();
        assert_eq!(Message::decode(&buf[..n]), Ok(m));
    }

    #[test]
    fn messages_round_trip() {
        round(Message::Hello { name: "Portatile di Valerio" });
        round(Message::Text { id: 7, sent_ms: 1_766_000_000_000, body: "Ciao!\nCome va? 👋" });
        round(Message::Delivered { id: u64::MAX });
        round(Message::Bye);
    }

    #[test]
    fn wire_format() {
        let mut buf = [0u8; 64];
        let n = Message::Text { id: 1, sent_ms: 2, body: "hi" }.encode(&mut buf).unwrap();
        assert_eq!(
            &buf[..n],
            &[2, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 2, b'h', b'i']
        );
    }

    #[test]
    fn bad_messages_are_refused() {
        let mut buf = [0u8; MAX_ENCODED + 8];
        assert_eq!(Message::Hello { name: "" }.encode(&mut buf), Err(Error::BadText));
        assert_eq!(Message::Hello { name: "a\nb" }.encode(&mut buf), Err(Error::BadText));
        let long = "x".repeat(MAX_TEXT + 1);
        assert_eq!(
            Message::Text { id: 0, sent_ms: 0, body: &long }.encode(&mut buf),
            Err(Error::BadText)
        );
        assert_eq!(Message::Bye.encode(&mut []), Err(Error::BufferTooSmall));
        assert_eq!(Message::decode(&[]), Err(Error::Malformed));
        assert_eq!(Message::decode(&[3, 0, 0]), Err(Error::Malformed));
        assert_eq!(Message::decode(&[4, 0]), Err(Error::Malformed));
        assert_eq!(Message::decode(&[1, 0, 2, 0xff, 0xfe]), Err(Error::BadText));
        assert_eq!(Message::decode(&[1, 0, 1, 0x07]), Err(Error::BadText));
        assert_eq!(Message::decode(&[16, 1, 2]), Err(Error::Unknown(16)));
    }

    extern crate std;
    use std::string::ToString;
    #[test]
    fn longest_text_fits() {
        let body = "é".repeat(MAX_TEXT / 2).to_string();
        let mut buf = [0u8; MAX_ENCODED];
        let n = Message::Text { id: 1, sent_ms: 1, body: &body }.encode(&mut buf).unwrap();
        assert_eq!(n, MAX_ENCODED);
    }
}
