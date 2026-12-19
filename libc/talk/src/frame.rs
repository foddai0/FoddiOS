//! How Noise messages travel over a TCP stream: each one is sent after its
//! length as two bytes, most significant first (the framing the Noise
//! specification suggests in section 13).

use crate::noise::MAX_MESSAGE;

/// Bytes of the length before each message.
pub const HEADER: usize = 2;

/// The header for a message of `len` bytes, or `None` when it is too long.
pub fn header(len: usize) -> Option<[u8; HEADER]> {
    (len <= MAX_MESSAGE).then(|| (len as u16).to_be_bytes())
}

/// Looks at the start of `buf` (bytes received so far). When it holds a
/// whole frame, returns the message's range in `buf` and the number of
/// bytes to drop once it is handled; `None` while more bytes are needed.
pub fn next(buf: &[u8]) -> Option<(core::ops::Range<usize>, usize)> {
    let len = u16::from_be_bytes([*buf.first()?, *buf.get(1)?]) as usize;
    let end = HEADER + len;
    (buf.len() >= end).then_some((HEADER..end, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        assert_eq!(header(0x1234), Some([0x12, 0x34]));
        assert_eq!(header(MAX_MESSAGE), Some([0xff, 0xff]));
        assert_eq!(header(MAX_MESSAGE + 1), None);
        let stream = [0, 3, b'a', b'b', b'c', 0, 1];
        assert_eq!(next(&stream), Some((2..5, 5)));
        // A second frame that has only arrived in part.
        assert_eq!(next(&stream[5..]), None);
        assert_eq!(next(&[0]), None);
        assert_eq!(next(&[]), None);
        assert_eq!(next(&[0, 0]), Some((2..2, 2)));
    }
}
