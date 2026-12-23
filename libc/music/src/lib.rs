//! The parts of FoddiOS's music player that need no hardware and no other
//! program, so that they can be tested on the host (ADR-0110):
//!
//! - [`Decoder`]: sound files ([`wav`], [`flac`], [`mp3`]) to 16-bit stereo;
//! - [`tags`]: title, artist, album and cover picture;
//! - [`resample`]: any sampling rate to the sound card's 48 kHz;
//! - [`playlist`]: `.m3u` and `.m3u8` files;
//! - [`find`]: from what the user says or types to the songs meant.
//!
//! Files come from anywhere, so every length in them is checked before it
//! is used and memory is bounded.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod find;
pub mod flac;
pub mod mp3;
pub mod playlist;
pub mod resample;
pub mod tags;
pub mod wav;

use alloc::boxed::Box;
use alloc::vec::Vec;

/// A file that is read a piece at a time.
pub trait Source {
    /// Its length in bytes.
    fn size(&self) -> u64;
    /// Reads at `offset`; returns the bytes read, 0 at the end or when the
    /// file cannot be read.
    fn read_at(&mut self, offset: u64, out: &mut [u8]) -> usize;
}

impl Source for &[u8] {
    fn size(&self) -> u64 {
        self.len() as u64
    }

    fn read_at(&mut self, offset: u64, out: &mut [u8]) -> usize {
        let start = (offset.min(self.len() as u64)) as usize;
        let n = out.len().min(self.len() - start);
        out[..n].copy_from_slice(&self[start..start + n]);
        n
    }
}

/// Reads exactly `out.len()` bytes at `offset`.
pub fn read_exact(s: &mut dyn Source, offset: u64, out: &mut [u8]) -> Option<()> {
    let mut done = 0;
    while done < out.len() {
        match s.read_at(offset + done as u64, &mut out[done..]) {
            0 => return None,
            n => done += n,
        }
    }
    Some(())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// Not a sound file this crate knows.
    Unknown,
    /// Known, but with something that is not supported.
    Unsupported,
    /// Damaged, or it ends too early.
    Damaged,
}

/// What a file holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Info {
    /// Sampling rate in Hz.
    pub rate: u32,
    pub channels: u32,
    /// Length in frames (one sample of every channel); 0 if not known.
    pub frames: u64,
}

impl Info {
    pub fn length_ms(&self) -> u64 {
        self.frames.saturating_mul(1000) / self.rate.max(1) as u64
    }
}

/// The formats, by what the file starts with, not by its name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Wav,
    Flac,
    Mp3,
}

/// Tells the format, and where its data starts (after an ID3 tag, which
/// some programs put in front of any file).
pub fn format(s: &mut dyn Source) -> Option<(Format, u64)> {
    let mut head = [0u8; 12];
    let mut at = 0;
    read_exact(s, 0, &mut head)?;
    if let Some(n) = tags::id3_len(&head) {
        at = n;
        read_exact(s, at, &mut head)?;
    }
    if &head[..4] == b"fLaC" {
        Some((Format::Flac, at))
    } else if &head[..4] == b"RIFF" && &head[8..12] == b"WAVE" {
        Some((Format::Wav, at))
    } else if mp3::Mp3::is(s, at) {
        Some((Format::Mp3, at))
    } else {
        None
    }
}

/// An open sound file.
pub enum Decoder {
    Wav(wav::Wav),
    Flac(Box<flac::Flac>),
    Mp3(Box<mp3::Mp3>),
}

impl Decoder {
    pub fn open(s: &mut dyn Source) -> Result<Decoder, Error> {
        match format(s).ok_or(Error::Unknown)? {
            (Format::Wav, at) => wav::Wav::open(s, at).map(Decoder::Wav),
            (Format::Flac, at) => flac::Flac::open(s, at).map(|f| Decoder::Flac(Box::new(f))),
            (Format::Mp3, at) => mp3::Mp3::open(s, at).map(|m| Decoder::Mp3(Box::new(m))),
        }
    }

    pub fn info(&self) -> Info {
        match self {
            Decoder::Wav(d) => d.info,
            Decoder::Flac(d) => d.info,
            Decoder::Mp3(d) => d.info,
        }
    }

    /// Decodes the next part and appends it to `out`, always as two
    /// interleaved 16-bit channels at the file's rate. Returns false at
    /// the end.
    pub fn next(&mut self, s: &mut dyn Source, out: &mut Vec<i16>) -> bool {
        match self {
            Decoder::Wav(d) => d.next(s, out),
            Decoder::Flac(d) => d.next(s, out),
            Decoder::Mp3(d) => d.next(s, out),
        }
    }

    /// Goes to `frame`; returns the frame that comes next, which is at
    /// most a part earlier.
    pub fn seek(&mut self, s: &mut dyn Source, frame: u64) -> u64 {
        match self {
            Decoder::Wav(d) => d.seek(frame),
            Decoder::Flac(d) => d.seek(s, frame),
            Decoder::Mp3(d) => d.seek(frame),
        }
    }
}

/// Mixes one frame of up to eight channels down to two. The order is the
/// one WAV and FLAC share: left, right, centre, bass, back left, back
/// right, side left, side right.
pub(crate) fn stereo(ch: &[i32]) -> [i16; 2] {
    let clip = |v: i32| v.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
    match *ch {
        [] => [0, 0],
        [m] => [clip(m); 2],
        [l, r] => [clip(l), clip(r)],
        // Left, right, back left, back right.
        [l, r, bl, br] => [clip((l * 2 + bl) / 3), clip((r * 2 + br) / 3)],
        [l, r, c, ref rest @ ..] => {
            // The bass channel (when there are more than five) is left out,
            // as small speakers would only distort it.
            let rest = if rest.len() > 2 { &rest[1..] } else { rest };
            let (mut a, mut b) = (l * 10 + c * 7, r * 10 + c * 7);
            for (i, v) in rest.iter().enumerate() {
                if i % 2 == 0 { a += v * 7 } else { b += v * 7 }
            }
            let sum = 17 + 7 * (rest.len() as i32).div_euclid(2);
            [clip(a / sum), clip(b / sum)]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixes_down() {
        assert_eq!(stereo(&[5]), [5, 5]);
        assert_eq!(stereo(&[40000, -40000]), [32767, -32768]);
        assert_eq!(stereo(&[300, 600, 0, 0]), [200, 400]);
        // A full scale signal on every channel stays in range.
        assert_eq!(stereo(&[32767; 6]), [32767; 2]);
        assert_eq!(stereo(&[32767; 8]), [32767; 2]);
    }

    #[test]
    fn unknown_files() {
        let mut s: &[u8] = b"not a sound file at all";
        assert_eq!(Decoder::open(&mut s).err(), Some(Error::Unknown));
        let mut s: &[u8] = b"";
        assert_eq!(Decoder::open(&mut s).err(), Some(Error::Unknown));
    }
}
