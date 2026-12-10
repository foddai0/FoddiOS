//! The FoddiOS 8x16 bitmap font (ASCII + Latin-1), shared by the kernel's
//! emergency console and the userspace console server.

#![no_std]

mod data;

pub use data::{GLYPH_HEIGHT, GLYPH_WIDTH};

/// Shown for characters the font does not cover.
pub const REPLACEMENT: [u8; GLYPH_HEIGHT] =
    [0, 0, 0x7e, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x7e, 0, 0, 0];

/// Returns the glyph bitmap for `c` (one byte per row, MSB = leftmost pixel).
pub fn glyph(c: char) -> &'static [u8; GLYPH_HEIGHT] {
    let cp = c as u32;
    for &(lo, hi, index) in data::RANGES {
        if (lo..=hi).contains(&cp) {
            return &data::GLYPHS[index + (cp - lo) as usize];
        }
    }
    &REPLACEMENT
}

/// True if the font has a real glyph for `c`.
pub fn has_glyph(c: char) -> bool {
    !core::ptr::eq(glyph(c), &REPLACEMENT)
}
