//! The screen channels: frames made of parts, and their acknowledgements.

use crate::wire::{Reader, Writer};
use crate::{Error, HEADER, Header, channel};

pub const FRAME: u8 = 1;
pub const PART: u8 = 2;
pub const DONE: u8 = 3;
pub const ACK: u8 = 4;

/// Side of a tile: raw, palette and compressed parts are no larger and
/// start at multiples of it.
pub const TILE: u16 = 64;
/// Size of a part's own header, before its data.
pub const PART_HEADER: usize = 12;
/// The largest `PART` body.
pub const PART_CAP: usize = 1 << 20;
/// How many frames of one screen may wait for their `ACK`.
pub const MAX_UNACKED: u32 = 2;

/// Part encodings.
pub mod encoding {
    pub const RAW: u8 = 0;
    pub const FILL: u8 = 1;
    pub const PALETTE: u8 = 2;
    pub const COMPRESSED: u8 = 3;
    pub const COPY: u8 = 4;
    pub const LOSSY: u8 = 5;
}

pub const fn cap(kind: u8) -> usize {
    match kind {
        FRAME | DONE => 8,
        PART => PART_CAP,
        ACK => 8,
        _ => 0,
    }
}

/// One part of a frame: a rectangle of the screen and how to fill it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Part<'a> {
    pub encoding: u8,
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub data: &'a [u8],
}

impl Part<'_> {
    /// Checks the rectangle against a screen of `sw` x `sh` pixels and
    /// the data's size where the encoding fixes it. Palette, compressed
    /// and lossy data are checked by their decoders.
    pub fn check(&self, sw: u16, sh: u16) -> Result<(), Error> {
        if self.w == 0 || self.h == 0 {
            return Err(Error::Invalid);
        }
        if self.x as u32 + self.w as u32 > sw as u32 || self.y as u32 + self.h as u32 > sh as u32 {
            return Err(Error::Invalid);
        }
        // Inside one tile of the grid.
        let tile = self.x / TILE == (self.x + self.w - 1) / TILE
            && self.y / TILE == (self.y + self.h - 1) / TILE;
        let pixels = self.w as usize * self.h as usize;
        match self.encoding {
            encoding::RAW if tile && self.data.len() == pixels * 4 => Ok(()),
            encoding::FILL if self.data.len() == 4 => Ok(()),
            encoding::PALETTE | encoding::COMPRESSED if tile && !self.data.is_empty() => Ok(()),
            // The scale, a reserved byte and at least one byte of bits.
            encoding::LOSSY if tile && self.data.len() > crate::lossy::HEADER => Ok(()),
            encoding::COPY if self.data.len() == 4 => {
                let fx = u16::from_le_bytes([self.data[0], self.data[1]]) as u32;
                let fy = u16::from_le_bytes([self.data[2], self.data[3]]) as u32;
                if fx + self.w as u32 > sw as u32 || fy + self.h as u32 > sh as u32 {
                    return Err(Error::Invalid);
                }
                Ok(())
            }
            _ => Err(Error::Invalid),
        }
    }

    /// Where a copy part takes its pixels from.
    pub fn copy_from(&self) -> Option<(u16, u16)> {
        if self.encoding != encoding::COPY || self.data.len() != 4 {
            return None;
        }
        Some((
            u16::from_le_bytes([self.data[0], self.data[1]]),
            u16::from_le_bytes([self.data[2], self.data[3]]),
        ))
    }
}

/// A message of a screen channel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Message<'a> {
    /// A frame of the layout `layout_id` starts.
    Frame {
        layout_id: u8,
        frame: u32,
    },
    Part(Part<'a>),
    /// The frame is complete after `parts` parts: show it.
    Done {
        frame: u32,
        parts: u32,
    },
    Ack {
        frame: u32,
        shown_ms: u32,
    },
}

/// Parses the body of screen message `kind`. `Ok(None)`: a kind this
/// version does not know, to be skipped.
pub fn parse(kind: u8, body: &[u8]) -> Result<Option<Message<'_>>, Error> {
    if cap(kind) == 0 {
        return Ok(None);
    }
    if body.len() > cap(kind) {
        return Err(Error::TooLong);
    }
    let mut r = Reader::new(body);
    let msg = match kind {
        FRAME => {
            let layout_id = r.u8()?;
            r.skip(3)?;
            Message::Frame { layout_id, frame: r.u32()? }
        }
        PART => {
            let encoding = r.u8()?;
            r.skip(3)?;
            let (x, y, w, h) = (r.u16()?, r.u16()?, r.u16()?, r.u16()?);
            if encoding > encoding::LOSSY {
                return Err(Error::Invalid);
            }
            let data = r.bytes(r.left())?;
            Message::Part(Part { encoding, x, y, w, h, data })
        }
        DONE => Message::Done { frame: r.u32()?, parts: r.u32()? },
        ACK => Message::Ack { frame: r.u32()?, shown_ms: r.u32()? },
        _ => return Ok(None),
    };
    r.end()?;
    Ok(Some(msg))
}

/// Writes a whole `FRAME` message for screen `n`; returns its size.
pub fn write_frame(out: &mut [u8], n: u8, layout_id: u8, frame: u32) -> Result<usize, Error> {
    let mut w = Writer::new(out);
    header(&mut w, n, FRAME, 8)?;
    w.u8(layout_id)?;
    w.zeros(3)?;
    w.u32(frame)?;
    Ok(w.len())
}

/// Writes the message header and the part header of a `PART` for screen
/// `n` whose data will be `data_len` bytes; the caller puts the data
/// right after. Returns the size written (`HEADER + PART_HEADER`).
pub fn write_part_start(
    out: &mut [u8],
    n: u8,
    encoding: u8,
    rect: (u16, u16, u16, u16),
    data_len: usize,
) -> Result<usize, Error> {
    if PART_HEADER + data_len > PART_CAP {
        return Err(Error::TooLong);
    }
    let mut w = Writer::new(out);
    header(&mut w, n, PART, PART_HEADER + data_len)?;
    w.u8(encoding)?;
    w.zeros(3)?;
    w.u16(rect.0)?;
    w.u16(rect.1)?;
    w.u16(rect.2)?;
    w.u16(rect.3)?;
    Ok(w.len())
}

/// Writes a whole `DONE` message for screen `n`.
pub fn write_done(out: &mut [u8], n: u8, frame: u32, parts: u32) -> Result<usize, Error> {
    let mut w = Writer::new(out);
    header(&mut w, n, DONE, 8)?;
    w.u32(frame)?;
    w.u32(parts)?;
    Ok(w.len())
}

/// Writes a whole `ACK` message for screen `n`.
pub fn write_ack(out: &mut [u8], n: u8, frame: u32, shown_ms: u32) -> Result<usize, Error> {
    let mut w = Writer::new(out);
    header(&mut w, n, ACK, 8)?;
    w.u32(frame)?;
    w.u32(shown_ms)?;
    Ok(w.len())
}

fn header(w: &mut Writer, n: u8, kind: u8, length: usize) -> Result<(), Error> {
    let mut h = [0u8; HEADER];
    let channel = channel::SCREEN.checked_add(n).ok_or(Error::Invalid)?;
    Header { kind, channel, length: length as u32 }.write(&mut h)?;
    w.bytes(&h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        let mut out = [0u8; 64];
        let n = write_frame(&mut out, 2, 7, 41).unwrap();
        assert_eq!(Header::parse(&out), Some(Header { kind: FRAME, channel: 18, length: 8 }));
        assert_eq!(
            parse(FRAME, &out[HEADER..n]),
            Ok(Some(Message::Frame { layout_id: 7, frame: 41 }))
        );
        let n = write_done(&mut out, 0, 41, 3).unwrap();
        assert_eq!(parse(DONE, &out[HEADER..n]), Ok(Some(Message::Done { frame: 41, parts: 3 })));
        let n = write_ack(&mut out, 0, 41, 9).unwrap();
        assert_eq!(parse(ACK, &out[HEADER..n]), Ok(Some(Message::Ack { frame: 41, shown_ms: 9 })));
        assert_eq!(parse(DONE, &[0; 9]), Err(Error::TooLong));
        assert_eq!(parse(ACK, &[0; 7]), Err(Error::Truncated));
        assert_eq!(parse(9, &[0; 7]), Ok(None));
    }

    #[test]
    fn parts() {
        let mut out = [0u8; 64];
        let n = write_part_start(&mut out, 1, encoding::FILL, (64, 128, 300, 20), 4).unwrap();
        assert_eq!(n, HEADER + PART_HEADER);
        out[n..n + 4].copy_from_slice(&[1, 2, 3, 0]);
        let h = Header::parse(&out).unwrap();
        assert_eq!((h.channel, h.kind, h.length), (17, PART, 16));
        let Ok(Some(Message::Part(p))) = parse(PART, &out[HEADER..HEADER + 16]) else {
            panic!("not a part");
        };
        assert_eq!(
            (p.encoding, p.x, p.y, p.w, p.h, p.data),
            (1, 64, 128, 300, 20, &[1, 2, 3, 0][..])
        );
        assert_eq!(p.check(800, 600), Ok(()));
        // Reaching outside the screen.
        assert_eq!(p.check(363, 600), Err(Error::Invalid));
        assert_eq!(p.check(800, 147), Err(Error::Invalid));
    }

    #[test]
    fn part_rules() {
        let raw = [0u8; 64 * 64 * 4];
        let part = |encoding, x, y, w, h, data| Part { encoding, x, y, w, h, data };
        assert_eq!(part(encoding::RAW, 64, 0, 64, 64, &raw[..]).check(800, 600), Ok(()));
        // The last tile of a row or column is cut by the screen's edge.
        assert_eq!(
            part(encoding::RAW, 768, 576, 32, 24, &raw[..32 * 24 * 4]).check(800, 600),
            Ok(())
        );
        // A rectangle inside a tile.
        assert_eq!(part(encoding::RAW, 70, 5, 20, 30, &raw[..20 * 30 * 4]).check(800, 600), Ok(()));
        // Across tiles, too large, wrong size of data, empty.
        assert!(part(encoding::RAW, 10, 0, 64, 64, &raw[..]).check(800, 600).is_err());
        assert!(part(encoding::RAW, 0, 0, 65, 1, &raw[..65 * 4]).check(800, 600).is_err());
        assert!(part(encoding::RAW, 0, 0, 64, 64, &raw[..100]).check(800, 600).is_err());
        assert!(part(encoding::FILL, 0, 0, 0, 5, &raw[..4]).check(800, 600).is_err());
        assert!(part(encoding::FILL, 0, 0, 5, 5, &raw[..5]).check(800, 600).is_err());
        // A copy must come from inside the screen too.
        let from = [0x20, 0x03, 0, 0];
        let copy = part(encoding::COPY, 0, 0, 10, 10, &from[..]);
        assert_eq!(copy.copy_from(), Some((800, 0)));
        assert!(copy.check(805, 600).is_err());
        assert_eq!(copy.check(810, 600), Ok(()));
        // An encoding that does not exist.
        assert_eq!(parse(PART, &[9, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 0, 0]), Err(Error::Invalid));
        // A lossy part lies inside one tile and has more than its header.
        assert_eq!(part(encoding::LOSSY, 0, 0, 8, 8, &raw[..8]).check(800, 600), Ok(()));
        assert!(part(encoding::LOSSY, 60, 0, 8, 8, &raw[..8]).check(800, 600).is_err());
        assert!(part(encoding::LOSSY, 0, 0, 8, 8, &raw[..2]).check(800, 600).is_err());
    }
}
