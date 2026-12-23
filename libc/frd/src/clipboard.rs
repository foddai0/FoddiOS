//! The clipboard channel: each side says when its clipboard changed, and
//! the content travels only when the other side asks for it.

use crate::Error;
use crate::wire::{Reader, Writer};

pub const OFFER: u8 = 1;
pub const REQUEST: u8 = 2;
pub const DATA: u8 = 3;

/// Format bits.
pub mod format {
    /// UTF-8 text with `\n` line ends.
    pub const TEXT: u32 = 1 << 0;
}

/// Bytes of content in one `DATA` message, at most.
pub const PIECE: usize = 1008;
/// Size of the fields of `DATA` before the content.
pub const DATA_HEADER: usize = 16;
/// The most content one clipboard may have.
pub const MAX_TOTAL: u32 = 1 << 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Clip<'a> {
    /// The sender's clipboard changed and has these formats (none: it is
    /// empty). `serial` names this content in what follows.
    Offer { serial: u32, formats: u32 },
    /// The sender wants the content of offer `serial` in one format.
    Request { serial: u32, format: u32 },
    /// A piece of the content asked for: `bytes` belong at `offset` of
    /// `total`. Pieces come in order and without gaps.
    Data { serial: u32, format: u32, total: u32, offset: u32, bytes: &'a [u8] },
}

pub const fn cap(kind: u8) -> usize {
    match kind {
        OFFER | REQUEST => 8,
        DATA => DATA_HEADER + PIECE,
        _ => 0,
    }
}

/// Parses the body of clipboard message `kind`. `Ok(None)`: unknown, skip.
pub fn parse(kind: u8, body: &[u8]) -> Result<Option<Clip<'_>>, Error> {
    if cap(kind) == 0 {
        return Ok(None);
    }
    if body.len() > cap(kind) {
        return Err(Error::TooLong);
    }
    let mut r = Reader::new(body);
    let msg = match kind {
        OFFER => Clip::Offer { serial: r.u32()?, formats: r.u32()? },
        REQUEST => {
            let (serial, format) = (r.u32()?, r.u32()?);
            // Exactly one format is asked for.
            if format.count_ones() != 1 {
                return Err(Error::Invalid);
            }
            Clip::Request { serial, format }
        }
        _ => {
            let (serial, format, total, offset) = (r.u32()?, r.u32()?, r.u32()?, r.u32()?);
            let bytes = r.bytes(r.left())?;
            let end = offset.checked_add(bytes.len() as u32).ok_or(Error::Invalid)?;
            // A piece is empty only when the whole content is.
            if format.count_ones() != 1
                || total > MAX_TOTAL
                || end > total
                || (bytes.is_empty() && total != 0)
            {
                return Err(Error::Invalid);
            }
            Clip::Data { serial, format, total, offset, bytes }
        }
    };
    r.end()?;
    Ok(Some(msg))
}

/// Writes the body of `msg`; returns its kind and size.
pub fn write(out: &mut [u8], msg: &Clip) -> Result<(u8, usize), Error> {
    let mut w = Writer::new(out);
    let kind = match *msg {
        Clip::Offer { serial, formats } => {
            w.u32(serial)?;
            w.u32(formats)?;
            OFFER
        }
        Clip::Request { serial, format } => {
            w.u32(serial)?;
            w.u32(format)?;
            REQUEST
        }
        Clip::Data { serial, format, total, offset, bytes } => {
            if bytes.len() > PIECE {
                return Err(Error::TooLong);
            }
            w.u32(serial)?;
            w.u32(format)?;
            w.u32(total)?;
            w.u32(offset)?;
            w.bytes(bytes)?;
            DATA
        }
    };
    Ok((kind, w.len()))
}

/// Collects the pieces of one content as they arrive.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Incoming {
    serial: u32,
    total: u32,
    got: u32,
    waiting: bool,
}

impl Incoming {
    pub const fn new() -> Incoming {
        Incoming { serial: 0, total: 0, got: 0, waiting: false }
    }

    /// The content of offer `serial` was asked for.
    pub fn expect(&mut self, serial: u32) {
        *self = Incoming { serial, total: 0, got: 0, waiting: true };
    }

    pub fn clear(&mut self) {
        self.waiting = false;
    }

    /// Puts a piece into `store`. `Ok(Some(n))`: the content is whole,
    /// `n` bytes. `Ok(None)`: more to come, or a piece of content nobody
    /// waits for (an older offer), which is skipped. `Err`: pieces out of
    /// order, a changed total, or more than `store` holds.
    pub fn piece(
        &mut self,
        store: &mut [u8],
        serial: u32,
        total: u32,
        offset: u32,
        bytes: &[u8],
    ) -> Result<Option<usize>, Error> {
        if !self.waiting || serial != self.serial {
            return Ok(None);
        }
        if self.got == 0 && offset == 0 {
            self.total = total;
        }
        let end = offset as usize + bytes.len();
        if total != self.total || offset != self.got || end > total as usize {
            self.waiting = false;
            return Err(Error::Invalid);
        }
        if total as usize > store.len() {
            self.waiting = false;
            return Err(Error::TooLong);
        }
        store[offset as usize..end].copy_from_slice(bytes);
        self.got = end as u32;
        if self.got < total {
            return Ok(None);
        }
        self.waiting = false;
        Ok(Some(total as usize))
    }
}

impl Default for Incoming {
    fn default() -> Incoming {
        Incoming::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let all = [
            Clip::Offer { serial: 7, formats: format::TEXT },
            Clip::Offer { serial: 8, formats: 0 },
            Clip::Request { serial: 7, format: format::TEXT },
            Clip::Data { serial: 7, format: format::TEXT, total: 9, offset: 4, bytes: b"perch" },
            Clip::Data { serial: 9, format: format::TEXT, total: 0, offset: 0, bytes: b"" },
        ];
        for msg in all {
            let mut buf = [0u8; 64];
            let (kind, n) = write(&mut buf, &msg).unwrap();
            assert!(n <= cap(kind));
            assert_eq!(parse(kind, &buf[..n]), Ok(Some(msg)));
        }
        assert_eq!(parse(9, &[1, 2, 3]), Ok(None));
    }

    #[test]
    fn refusals() {
        let mut buf = [0u8; 2048];
        // Past the end of the content, beyond the limit, empty piece.
        for (total, offset, bytes) in
            [(4u32, 2u32, &b"abc"[..]), (MAX_TOTAL + 1, 0, b"a"), (5, 0, b""), (5, u32::MAX, b"a")]
        {
            let msg = Clip::Data { serial: 1, format: format::TEXT, total, offset, bytes };
            let (kind, n) = write(&mut buf, &msg).unwrap();
            assert_eq!(parse(kind, &buf[..n]), Err(Error::Invalid));
        }
        // Two formats in one request, a short offer, a long one.
        let (kind, n) = write(&mut buf, &Clip::Request { serial: 1, format: 3 }).unwrap();
        assert_eq!(parse(kind, &buf[..n]), Err(Error::Invalid));
        assert_eq!(parse(OFFER, &[0; 7]), Err(Error::Truncated));
        assert_eq!(parse(OFFER, &[0; 9]), Err(Error::TooLong));
        let big = [0u8; PIECE + 1];
        let msg = Clip::Data { serial: 1, format: 1, total: 2000, offset: 0, bytes: &big };
        assert_eq!(write(&mut buf, &msg), Err(Error::TooLong));
    }

    #[test]
    fn pieces() {
        let mut store = [0u8; 8];
        let mut inc = Incoming::new();
        // Nothing asked for: skipped.
        assert_eq!(inc.piece(&mut store, 3, 5, 0, b"he"), Ok(None));
        inc.expect(3);
        assert_eq!(inc.piece(&mut store, 2, 5, 0, b"zz"), Ok(None));
        assert_eq!(inc.piece(&mut store, 3, 5, 0, b"he"), Ok(None));
        assert_eq!(inc.piece(&mut store, 3, 5, 2, b"llo"), Ok(Some(5)));
        assert_eq!(&store[..5], b"hello");
        // Whole: later pieces are nobody's.
        assert_eq!(inc.piece(&mut store, 3, 5, 0, b"he"), Ok(None));
        // A gap, a changed total, too much for the store, empty content.
        inc.expect(4);
        assert_eq!(inc.piece(&mut store, 4, 5, 1, b"e"), Err(Error::Invalid));
        inc.expect(5);
        assert_eq!(inc.piece(&mut store, 5, 5, 0, b"he"), Ok(None));
        assert_eq!(inc.piece(&mut store, 5, 6, 2, b"l"), Err(Error::Invalid));
        inc.expect(6);
        assert_eq!(inc.piece(&mut store, 6, 9, 0, b"he"), Err(Error::TooLong));
        inc.expect(7);
        assert_eq!(inc.piece(&mut store, 7, 0, 0, b""), Ok(Some(0)));
    }
}
