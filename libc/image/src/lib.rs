//! foddi-image: decompression and image decoding for the browser
//! (ADR-0015), written from the specifications:
//!
//! - [`inflate`]: DEFLATE (RFC 1951) with the zlib (RFC 1950) and gzip
//!   (RFC 1952) containers and their checksums;
//! - [`png`]: PNG (W3C PNG specification, second edition): every colour
//!   type and bit depth, palettes with transparency, Adam7 interlacing.
//!
//! Input comes from the network: every length is checked, output sizes
//! are capped by the caller, and malformed data gives an error, never a
//! panic.

#![no_std]

extern crate alloc;

pub mod inflate;
pub mod png;

/// A decoded picture: `width * height` pixels, rows from the top, each
/// `0xAARRGGBB` (alpha 255 is opaque; colours are not premultiplied).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: alloc::vec::Vec<u32>,
}
