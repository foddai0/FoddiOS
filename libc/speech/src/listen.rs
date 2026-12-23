//! From the microphone to the speech model (ADR-0109): the sound card's
//! 48 kHz stereo turned into 16 kHz mono, and the end of a sentence found
//! from the silence after it.

use alloc::vec::Vec;
use foddi_llm::math::sin_cos64;

/// Taps of the low-pass filter before keeping one sample in three.
const TAPS: usize = 48;

/// 48 kHz stereo 16-bit samples to 16 kHz mono in [-1, 1].
///
/// A windowed-sinc low-pass at 7.2 kHz (below the new Nyquist frequency,
/// 8 kHz) keeps higher sounds from folding into the speech band; then one
/// sample in three is kept. The filter state carries over between calls,
/// so the sound may come in pieces of any length.
pub struct Resampler {
    taps: [f32; TAPS],
    /// The last `TAPS` mono samples at 48 kHz, oldest first.
    history: [f32; TAPS],
    /// Mono samples seen, to keep one in three across calls.
    seen: u64,
}

impl Default for Resampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Resampler {
    pub fn new() -> Resampler {
        let mut taps = [0f32; TAPS];
        let cut = 7_200.0 / 48_000.0;
        let mid = (TAPS - 1) as f64 / 2.0;
        let mut sum = 0.0;
        for (i, t) in taps.iter_mut().enumerate() {
            let x = i as f64 - mid;
            let sinc = if x == 0.0 {
                2.0 * cut
            } else {
                let (s, _) = sin_cos64(2.0 * core::f64::consts::PI * cut * x);
                s / (core::f64::consts::PI * x)
            };
            // Blackman window.
            let n = i as f64 / (TAPS - 1) as f64;
            let (_, c1) = sin_cos64(2.0 * core::f64::consts::PI * n);
            let (_, c2) = sin_cos64(4.0 * core::f64::consts::PI * n);
            let w = 0.42 - 0.5 * c1 + 0.08 * c2;
            *t = (sinc * w) as f32;
            sum += sinc * w;
        }
        for t in &mut taps {
            *t /= sum as f32;
        }
        Resampler { taps, history: [0.0; TAPS], seen: 0 }
    }

    /// Takes interleaved stereo frames (4 bytes each, little-endian) and
    /// appends the 16 kHz samples they give to `out`. A trailing partial
    /// frame is ignored.
    pub fn push(&mut self, pcm: &[u8], out: &mut Vec<f32>) {
        for f in pcm.chunks_exact(4) {
            let l = i16::from_le_bytes([f[0], f[1]]) as f32;
            let r = i16::from_le_bytes([f[2], f[3]]) as f32;
            self.history.copy_within(1.., 0);
            self.history[TAPS - 1] = (l + r) / 65_536.0;
            self.seen += 1;
            if self.seen.is_multiple_of(3) {
                let mut acc = 0.0;
                for (h, t) in self.history.iter().zip(&self.taps) {
                    acc += h * t;
                }
                out.push(acc);
            }
        }
    }
}

/// Where the speech in the sound is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Heard {
    /// Nothing yet, or still speaking.
    Waiting,
    /// A sentence ended at this many samples: the silence after it lasted
    /// long enough, or the sound reached the longest sentence.
    End(usize),
    /// Nobody spoke before the time ran out.
    Nothing,
}

/// Finds a sentence and its end from the loudness of 10 ms pieces.
///
/// The quietest pieces give the level of the room; a piece clearly above
/// it is speech. After some speech, [`END_SILENCE_MS`] below it ends the
/// sentence. Simple and cheap, enough for one person close to the
/// microphone; the user can always end it with the button.
pub struct EndPoint {
    /// Mean square of the piece being filled, and its samples so far.
    sum: f32,
    count: usize,
    pieces: usize,
    /// The level of the room (mean square), followed slowly.
    floor: f32,
    /// Pieces of speech heard, and the quiet pieces since the last one.
    speech: usize,
    quiet: usize,
    /// The sample just after the last piece of speech.
    last_speech_end: usize,
}

/// Samples in one piece (10 ms at 16 kHz).
pub const PIECE: usize = 160;
/// Silence that ends a sentence.
pub const END_SILENCE_MS: usize = 800;
/// Speech needed before a silence counts (so a click is not a sentence).
pub const MIN_SPEECH_MS: usize = 150;
/// Waiting for the first word.
pub const START_MS: usize = 6_000;
/// The longest sentence; the model reads 30 s at most.
pub const MAX_MS: usize = 15_000;

/// A piece is speech when it is this many times louder than the room
/// (in power, about 12 dB).
const RATIO: f32 = 16.0;
/// Below this mean square everything is silence (digital silence, a
/// muted microphone).
const QUIET: f32 = 1e-7;

impl Default for EndPoint {
    fn default() -> Self {
        Self::new()
    }
}

impl EndPoint {
    pub fn new() -> EndPoint {
        EndPoint {
            sum: 0.0,
            count: 0,
            pieces: 0,
            floor: f32::MAX,
            speech: 0,
            quiet: 0,
            last_speech_end: 0,
        }
    }

    /// Whether any speech was heard.
    pub fn heard_speech(&self) -> bool {
        self.speech * 10 >= MIN_SPEECH_MS
    }

    /// Takes the next samples and says whether the sentence has ended.
    pub fn push(&mut self, samples: &[f32]) -> Heard {
        for &s in samples {
            self.sum += s * s;
            self.count += 1;
            if self.count < PIECE {
                continue;
            }
            let power = self.sum / PIECE as f32;
            self.sum = 0.0;
            self.count = 0;
            self.pieces += 1;
            // The room: the quietest recent level, rising slowly.
            if power < self.floor {
                self.floor = power;
            } else {
                self.floor *= 1.002;
            }
            let loud = power > QUIET && power > self.floor.max(QUIET) * RATIO;
            if loud {
                self.speech += 1;
                self.quiet = 0;
                self.last_speech_end = self.pieces * PIECE;
            } else if self.speech > 0 {
                self.quiet += 1;
            }
            let ms = self.pieces * 10;
            if self.heard_speech() && self.quiet * 10 >= END_SILENCE_MS {
                return Heard::End(self.last_speech_end);
            }
            if ms >= MAX_MS {
                return if self.heard_speech() {
                    Heard::End(self.pieces * PIECE)
                } else {
                    Heard::Nothing
                };
            }
            if !self.heard_speech() && ms >= START_MS {
                return Heard::Nothing;
            }
        }
        Heard::Waiting
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stereo(f: impl Fn(usize) -> f32, frames: usize) -> Vec<u8> {
        let mut v = Vec::with_capacity(frames * 4);
        for i in 0..frames {
            let s = (f(i) * 32_000.0) as i16;
            v.extend(s.to_le_bytes());
            v.extend(s.to_le_bytes());
        }
        v
    }

    fn tone(hz: f32) -> impl Fn(usize) -> f32 {
        move |i| (2.0 * core::f32::consts::PI * hz * i as f32 / 48_000.0).sin()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn keeps_speech_drops_high_sounds() {
        let mut out = Vec::new();
        let mut r = Resampler::new();
        let pcm = stereo(tone(1_000.0), 48_000);
        // In uneven pieces: the state carries over.
        for part in pcm.chunks(4 * 997) {
            r.push(part, &mut out);
        }
        assert_eq!(out.len(), 16_000);
        let level = rms(&out[1_000..]);
        assert!((level - 0.69).abs() < 0.03, "1 kHz at {level}");

        let mut out = Vec::new();
        Resampler::new().push(&stereo(tone(12_000.0), 48_000), &mut out);
        assert!(rms(&out[1_000..]) < 0.01, "12 kHz folded in");
    }

    #[test]
    fn finds_the_end_of_a_sentence() {
        // Quiet room, 1 s of "speech", then silence.
        let noise = |i: usize| ((i * 7919 % 1000) as f32 / 1000.0 - 0.5) * 0.002;
        let speech = |i: usize| (i as f32 * 0.07).sin() * 0.3;
        let mut sound = Vec::new();
        for i in 0..16_000 * 4 {
            let s = if (8_000..24_000).contains(&i) { speech(i) } else { noise(i) };
            sound.push(s);
        }
        let mut e = EndPoint::new();
        let mut end = None;
        for (n, part) in sound.chunks(1_000).enumerate() {
            match e.push(part) {
                Heard::Waiting => {}
                Heard::End(at) => {
                    end = Some((n, at));
                    break;
                }
                Heard::Nothing => panic!("missed the speech"),
            }
        }
        let (n, at) = end.expect("no end");
        assert_eq!(at, 24_000);
        // Found 0.8 s after the speech ended, not later.
        assert!((n + 1) * 1_000 >= 24_000 + 12_800 && n * 1_000 < 24_000 + 12_800 + 1_000);
    }

    #[test]
    fn silence_is_nothing() {
        let mut e = EndPoint::new();
        let quiet = alloc::vec![0.0f32; 16_000 * 7];
        assert_eq!(e.push(&quiet), Heard::Nothing);
        // A click is not a sentence.
        let mut e = EndPoint::new();
        let mut s = alloc::vec![0.0005f32; 16_000 * 7];
        for x in &mut s[16_000..16_000 + 480] {
            *x = 0.5;
        }
        assert_eq!(e.push(&s), Heard::Nothing);
    }
}
