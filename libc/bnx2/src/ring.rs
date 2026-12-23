//! Descriptor chain arithmetic, the receive frame header and the PHY's
//! resolved speed.
//!
//! Each ring is one 4 KiB page of 256 16-byte descriptors whose last entry
//! points to the next page (here: back to itself). The chip's 16-bit
//! indices count descriptors and skip that last entry: after index 254 of
//! a page comes 256.

use crate::Link;

/// Usable descriptors per page.
pub const USABLE: usize = 255;

/// The index after `i`, skipping the next-page entry.
pub fn next(i: u16) -> u16 {
    if (i & 0xff) == 0xfe { i.wrapping_add(2) } else { i.wrapping_add(1) }
}

/// The descriptor slot (0..USABLE) of index `i`.
pub fn slot(i: u16) -> usize {
    (i & 0xff) as usize
}

/// A consumer index from the status block: one that lands on the
/// next-page entry means the first entry after it.
pub fn hw_index(i: u16) -> u16 {
    if (i & 0xff) == 0xff { i.wrapping_add(1) } else { i }
}

/// Descriptors between consumer `cons` and producer `prod`.
pub fn in_flight(prod: u16, cons: u16) -> usize {
    let raw = prod.wrapping_sub(cons) as usize;
    // Every page boundary crossed skipped one index.
    let pages = ((prod >> 8) as u8).wrapping_sub((cons >> 8) as u8) as usize;
    raw - pages
}

/// Where the frame starts in a receive buffer: after the 16-byte header
/// and two bytes of padding.
pub const RX_DATA_OFF: usize = 18;

const ERRORS: u32 = 1 << 17 | 1 << 18 | 1 << 19 | 1 << 20 | 1 << 21;

/// The header the chip writes before each received frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    pub status: u32,
    /// Frame length including its 4-byte CRC.
    pub len: u16,
}

impl FrameHeader {
    /// From the header's first word and its third word (VLAN tag in the
    /// low half, length in the high half).
    pub fn parse(status: u32, word2: u32) -> FrameHeader {
        FrameHeader { status, len: (word2 >> 16) as u16 }
    }

    /// No CRC, PHY, alignment or length error.
    pub fn is_good(&self) -> bool {
        self.status & ERRORS == 0 && self.len > 4
    }

    /// The frame's length without its CRC.
    pub fn payload_len(&self) -> usize {
        (self.len as usize).saturating_sub(4)
    }
}

/// Speed and duplex from the Broadcom PHY's auxiliary status register
/// (the resolved auto-negotiation result in bits 10..8).
pub fn resolve(aux: u16) -> Option<Link> {
    let (speed, full_duplex) = match (aux >> 8) & 7 {
        7 => (1000, true),
        6 => (1000, false),
        5 => (100, true),
        3 | 4 => (100, false),
        2 => (10, true),
        1 => (10, false),
        _ => return None,
    };
    Some(Link { speed, full_duplex })
}
