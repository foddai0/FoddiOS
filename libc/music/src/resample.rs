//! From a file's sampling rate to the sound card's, with a windowed-sinc
//! filter: each output sample is a weighted sum of the input around its
//! moment, with the weights prepared for up to [`PHASES`] positions
//! between two input samples.

use alloc::vec::Vec;

use foddi_math::{PI, ceil, cos, sin};

const PHASES: usize = 640;
/// Input samples on each side that count, before scaling down.
const HALF: usize = 16;

pub struct Resampler {
    from: u32,
    to: u32,
    /// Weights: `phases` rows of `2 * half` values.
    table: Vec<f32>,
    phases: usize,
    half: usize,
    /// Input frames that are still needed, interleaved.
    input: Vec<i16>,
    /// The moment of the next output frame, in 1/`to` of an input frame
    /// from the start of `input`.
    at: u64,
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

impl Resampler {
    /// Both rates must not be zero.
    pub fn new(from: u32, to: u32) -> Resampler {
        let g = gcd(from, to).max(1);
        let (from, to) = (from / g, to / g);
        let mut r = Resampler {
            from,
            to,
            table: Vec::new(),
            phases: (to as usize).min(PHASES),
            half: 0,
            input: Vec::new(),
            at: 0,
        };
        if from != to {
            // When the rate goes down the filter must also remove what the
            // lower rate cannot carry, and gets longer for it.
            let scale = if from > to { to as f64 / from as f64 } else { 1.0 };
            r.half = (ceil(HALF as f64 / scale) as usize).min(8 * HALF);
            r.fill_table(scale * 0.95);
        }
        r.reset();
        r
    }

    fn fill_table(&mut self, cutoff: f64) {
        let width = 2 * self.half;
        self.table.reserve_exact(self.phases * width);
        for p in 0..self.phases {
            let frac = p as f64 / self.phases as f64;
            let row = self.table.len();
            let mut sum = 0.0;
            for k in 0..width {
                // Distance from the output's moment, in input samples.
                let x = k as f64 - (self.half as f64 - 1.0) - frac;
                let t = x / self.half as f64;
                let sinc = if x == 0.0 { cutoff } else { sin(PI * x * cutoff) / (PI * x) };
                // The Blackman window.
                let w = 0.42 + 0.5 * cos(PI * t) + 0.08 * cos(2.0 * PI * t);
                sum += sinc * w;
                self.table.push((sinc * w) as f32);
            }
            // The same loudness at every phase.
            for v in &mut self.table[row..] {
                *v = (*v as f64 / sum) as f32;
            }
        }
    }

    /// Forgets what it heard (after a jump in the song).
    pub fn reset(&mut self) {
        self.input.clear();
        self.at = 0;
        // Silence before the first frame.
        self.input.resize(self.half.saturating_sub(1) * 2, 0);
    }

    /// Takes interleaved stereo frames and appends what can be played.
    pub fn push(&mut self, frames: &[i16], out: &mut Vec<i16>) {
        if self.from == self.to {
            out.extend_from_slice(frames);
            return;
        }
        self.input.extend_from_slice(frames);
        let width = 2 * self.half;
        let have = self.input.len() / 2;
        loop {
            let first = (self.at / self.to as u64) as usize;
            if first + width > have {
                break;
            }
            let frac = self.at % self.to as u64;
            let phase = (frac * self.phases as u64 / self.to as u64) as usize;
            let row = &self.table[phase * width..][..width];
            let part = &self.input[first * 2..][..width * 2];
            let (mut l, mut r) = (0f32, 0f32);
            for (w, f) in row.iter().zip(part.chunks_exact(2)) {
                l += w * f[0] as f32;
                r += w * f[1] as f32;
            }
            let near = |v: f32| (if v < 0.0 { v - 0.5 } else { v + 0.5 }) as i16;
            out.extend([near(l), near(r)]);
            self.at += self.from as u64;
        }
        let used = ((self.at / self.to as u64) as usize).min(have);
        self.input.drain(..used * 2);
        self.at -= used as u64 * self.to as u64;
    }

    /// The end of the song: what is still inside comes out.
    pub fn finish(&mut self, out: &mut Vec<i16>) {
        let tail = alloc::vec![0i16; self.half * 2];
        self.push(&tail, out);
        self.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, hz: f64, frames: usize) -> Vec<i16> {
        (0..frames)
            .flat_map(|i| {
                let v = (10000.0 * sin(2.0 * PI * hz * i as f64 / rate as f64)) as i16;
                [v, -v]
            })
            .collect()
    }

    /// The strength of `hz` in the left channel (10000 for the tone above).
    fn level(s: &[i16], rate: u32, hz: f64) -> f64 {
        let (mut a, mut b) = (0.0, 0.0);
        let n = s.len() / 2;
        for i in 0..n {
            let w = 2.0 * PI * hz * i as f64 / rate as f64;
            a += s[i * 2] as f64 * cos(w);
            b += s[i * 2] as f64 * sin(w);
        }
        2.0 * foddi_math::sqrt(a * a + b * b) / n as f64
    }

    #[test]
    fn keeps_tone_and_length() {
        for from in [8000, 11025, 22050, 32000, 44100, 48000, 88200, 96000, 192000, 44101] {
            let input = tone(from, 1000.0, from as usize);
            let mut r = Resampler::new(from, 48000);
            let mut out = Vec::new();
            // In uneven parts, as decoders give them.
            for part in input.chunks(2 * 577) {
                r.push(part, &mut out);
            }
            r.finish(&mut out);
            assert!((out.len() as i64 / 2 - 48000).abs() <= 8, "{from}: {}", out.len() / 2);
            let l = level(&out[9600..86400], 48000, 1000.0);
            assert!((l - 10000.0).abs() < 60.0, "{from}: {l}");
            assert!(level(&out[9600..86400], 48000, 3100.0) < 20.0);
        }
    }

    #[test]
    fn removes_what_does_not_fit() {
        // 30 kHz in a 96 kHz file would come out as 18 kHz.
        let mut out = Vec::new();
        Resampler::new(96000, 48000).push(&tone(96000, 30000.0, 48000), &mut out);
        assert!(level(&out[4800..43200], 48000, 18000.0) < 30.0);
    }
}
