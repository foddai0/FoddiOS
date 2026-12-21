//! foddi-image: decompression and image decoding for the browser
//! (ADR-0023), written from the specifications:
//!
//! - [`inflate`]: DEFLATE (RFC 1951) with the zlib (RFC 1950) and gzip
//!   (RFC 1952) containers and their checksums;
//! - [`gif`]: the first frame of a GIF (GIF89a specification), with
//!   transparency and interlacing;
//! - [`jpeg`]: baseline and progressive JPEG (ITU-T T.81) in grey,
//!   YCbCr or RGB, with any chroma subsampling;
//! - [`png`]: PNG (W3C PNG specification, second edition): every colour
//!   type and bit depth, palettes with transparency, Adam7 interlacing;
//! - [`encode`]: writing PNG and BMP files (and zlib streams).
//!
//! Input comes from the network: every length is checked, output sizes
//! are capped by the caller, and malformed data gives an error, never a
//! panic.

#![no_std]

extern crate alloc;

pub mod encode;
pub mod gif;
pub mod inflate;
pub mod jpeg;
pub mod png;

/// A decoded picture: `width * height` pixels, rows from the top, each
/// `0xAARRGGBB` (alpha 255 is opaque; colours are not premultiplied).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: alloc::vec::Vec<u32>,
}

/// Why a picture could not be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Not a format this crate knows.
    Unknown,
    Truncated,
    Corrupt,
    TooBig,
}

impl From<png::Error> for Error {
    fn from(e: png::Error) -> Error {
        match e {
            png::Error::NotPng => Error::Unknown,
            png::Error::Truncated => Error::Truncated,
            png::Error::Corrupt => Error::Corrupt,
            png::Error::TooBig => Error::TooBig,
        }
    }
}

impl From<jpeg::Error> for Error {
    fn from(e: jpeg::Error) -> Error {
        match e {
            jpeg::Error::NotJpeg | jpeg::Error::Unsupported => Error::Unknown,
            jpeg::Error::Truncated => Error::Truncated,
            jpeg::Error::Corrupt => Error::Corrupt,
            jpeg::Error::TooBig => Error::TooBig,
        }
    }
}

impl From<gif::Error> for Error {
    fn from(e: gif::Error) -> Error {
        match e {
            gif::Error::NotGif => Error::Unknown,
            gif::Error::Truncated => Error::Truncated,
            gif::Error::Corrupt => Error::Corrupt,
            gif::Error::TooBig => Error::TooBig,
        }
    }
}

/// Decodes a picture in any supported format, recognised by its first
/// bytes (not by a file name or a declared type, which are often wrong).
pub fn decode(data: &[u8], max_pixels: usize) -> Result<Image, Error> {
    if data.starts_with(b"\x89PNG") {
        Ok(png::decode(data, max_pixels)?)
    } else if jpeg::is_jpeg(data) {
        Ok(jpeg::decode(data, max_pixels)?)
    } else if gif::is_gif(data) {
        Ok(gif::decode(data, max_pixels)?)
    } else {
        Err(Error::Unknown)
    }
}
