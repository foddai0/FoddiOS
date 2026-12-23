//! WAV files (RIFF): PCM of 8, 16, 24 and 32 bits and 32-bit floating
//! point, from Microsoft's description of `WAVEFORMATEX` and
//! `WAVEFORMATEXTENSIBLE`.

use alloc::vec::Vec;

use crate::{Error, Info, Source, read_exact, stereo};

const PCM: u16 = 1;
const FLOAT: u16 = 3;
const EXTENSIBLE: u16 = 0xfffe;
/// Frames decoded at a time.
const PART: usize = 1024;

pub struct Wav {
    pub info: Info,
    /// Where the samples are, and the bytes of one frame.
    data: u64,
    align: usize,
    bits: u16,
    float: bool,
    /// The next frame.
    at: u64,
}

/// Calls `visit(id, offset, size)` for the chunks of the file at `start`
/// until it returns false.
pub(crate) fn chunks(
    s: &mut dyn Source,
    start: u64,
    mut visit: impl FnMut(&mut dyn Source, &[u8; 4], u64, u64) -> bool,
) {
    let mut at = start + 12;
    // No real file has this many chunks.
    for _ in 0..256 {
        let mut h = [0u8; 8];
        if read_exact(s, at, &mut h).is_none() {
            return;
        }
        let id = [h[0], h[1], h[2], h[3]];
        // A program that was stopped while it wrote leaves a wrong size.
        let left = s.size().saturating_sub(at + 8);
        let size = (u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as u64).min(left);
        if !visit(s, &id, at + 8, size) {
            return;
        }
        at += 8 + size + size % 2;
    }
}

impl Wav {
    pub fn open(s: &mut dyn Source, start: u64) -> Result<Wav, Error> {
        let mut fmt = None;
        let mut data = None;
        chunks(s, start, |s, id, at, size| {
            if id == b"fmt " && size >= 16 {
                let mut f = [0u8; 26];
                let n = size.min(26) as usize;
                if read_exact(s, at, &mut f[..n]).is_some() {
                    fmt = Some(f);
                }
            } else if id == b"data" {
                data = Some((at, size));
            }
            fmt.is_none() || data.is_none()
        });
        let (Some(f), Some((data, size))) = (fmt, data) else { return Err(Error::Damaged) };
        let le16 = |i: usize| u16::from_le_bytes([f[i], f[i + 1]]);
        let tag = if le16(0) == EXTENSIBLE { le16(24) } else { le16(0) };
        let (channels, bits) = (le16(2) as u32, le16(14));
        let rate = u32::from_le_bytes([f[4], f[5], f[6], f[7]]);
        let float = match (tag, bits) {
            (PCM, 8 | 16 | 24 | 32) => false,
            (FLOAT, 32) => true,
            _ => return Err(Error::Unsupported),
        };
        if !(1..=8).contains(&channels) || !(4000..=384_000).contains(&rate) {
            return Err(Error::Unsupported);
        }
        let align = channels as usize * bits as usize / 8;
        let info = Info { rate, channels, frames: size / align as u64 };
        Ok(Wav { info, data, align, bits, float, at: 0 })
    }

    pub fn next(&mut self, s: &mut dyn Source, out: &mut Vec<i16>) -> bool {
        let n = (self.info.frames - self.at).min(PART as u64) as usize;
        let mut raw = alloc::vec![0u8; n * self.align];
        let from = self.data + self.at * self.align as u64;
        if n == 0 || read_exact(s, from, &mut raw).is_none() {
            return false;
        }
        for frame in raw.chunks_exact(self.align) {
            let mut ch = [0i32; 8];
            let count = self.info.channels as usize;
            for (v, b) in ch.iter_mut().zip(frame.chunks_exact(self.bits as usize / 8)) {
                *v = match *b {
                    [b] => (b as i32 - 128) << 8,
                    [a, b] => i16::from_le_bytes([a, b]) as i32,
                    [_, a, b] => i16::from_le_bytes([a, b]) as i32,
                    [a, b, c, d] if self.float => {
                        // The cast takes care of NaN and of the range.
                        (f32::from_le_bytes([a, b, c, d]) * 32767.0) as i32
                    }
                    [_, _, a, b] => i16::from_le_bytes([a, b]) as i32,
                    _ => 0,
                }
                .clamp(-32768, 32767);
            }
            out.extend(stereo(&ch[..count]));
        }
        self.at += n as u64;
        true
    }

    pub fn seek(&mut self, frame: u64) -> u64 {
        self.at = frame.min(self.info.frames);
        self.at
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::Decoder;

    /// A WAV file of the given samples.
    pub fn file(tag: u16, channels: u16, rate: u32, bits: u16, data: &[u8]) -> Vec<u8> {
        let align = channels * bits / 8;
        let mut f = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        f.extend(16u32.to_le_bytes());
        f.extend(tag.to_le_bytes());
        f.extend(channels.to_le_bytes());
        f.extend(rate.to_le_bytes());
        f.extend((rate * align as u32).to_le_bytes());
        f.extend(align.to_le_bytes());
        f.extend(bits.to_le_bytes());
        f.extend(b"data");
        f.extend((data.len() as u32).to_le_bytes());
        f.extend(data);
        f
    }

    fn decode(f: &[u8]) -> Vec<i16> {
        let mut s = f;
        let mut d = Decoder::open(&mut s).unwrap();
        let mut out = Vec::new();
        while d.next(&mut s, &mut out) {}
        out
    }

    #[test]
    fn sample_sizes() {
        assert_eq!(
            decode(&file(1, 1, 8000, 8, &[128, 255, 0])),
            [0, 0, 32512, 32512, -32768, -32768]
        );
        assert_eq!(decode(&file(1, 2, 44100, 16, &[1, 0, 2, 0])), [1, 2]);
        assert_eq!(decode(&file(1, 2, 44100, 24, &[9, 1, 0, 9, 2, 0])), [1, 2]);
        assert_eq!(decode(&file(1, 1, 44100, 32, &[9, 9, 1, 0])), [1, 1]);
        let mut fl = 0.5f32.to_le_bytes().to_vec();
        fl.extend(f32::NAN.to_le_bytes());
        fl.extend(9.0f32.to_le_bytes());
        fl.extend((-9.0f32).to_le_bytes());
        assert_eq!(decode(&file(3, 2, 48000, 32, &fl)), [16383, 0, 32767, -32768]);
    }

    #[test]
    fn seek_and_damage() {
        let data: Vec<u8> = (0..5000i16).flat_map(|v| v.to_le_bytes()).collect();
        let f = file(1, 1, 48000, 16, &data);
        let mut s = &f[..];
        let mut d = Decoder::open(&mut s).unwrap();
        assert_eq!(d.info().frames, 5000);
        assert_eq!(d.seek(&mut s, 4998), 4998);
        let mut out = Vec::new();
        assert!(d.next(&mut s, &mut out) && !d.next(&mut s, &mut out));
        assert_eq!(out, [4998, 4998, 4999, 4999]);
        // Cut anywhere, it opens or it does not, but never fails otherwise.
        for n in 0..200 {
            let mut s = &f[..n];
            if let Ok(mut d) = Decoder::open(&mut s) {
                while d.next(&mut s, &mut Vec::new()) {}
            }
        }
        assert!(Decoder::open(&mut &file(1, 0, 48000, 16, &data)[..]).is_err());
        assert!(Decoder::open(&mut &file(2, 1, 48000, 16, &data)[..]).is_err());
    }
}
