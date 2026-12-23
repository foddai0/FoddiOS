//! The log-mel spectrogram the models take as input.
//!
//! Definitions, as the paper describes the front end: 25 ms windows
//! (400 samples at 16 kHz) every 10 ms (160 samples), a periodic Hann
//! window, the power of the short-time Fourier transform of each window
//! (the signal reflected by half a window at both ends, the last frame
//! dropped), projected on `n_mels` triangular filters spaced on the mel
//! scale of Slaney (linear below 1 kHz, logarithmic above, each filter
//! normalised to unit area), then `log10`, clamped to 8 below the largest
//! value, and scaled as `(x + 4) / 4`.

use alloc::vec;
use alloc::vec::Vec;
use foddi_llm::math::{ln64, sin_cos64};

pub const N_FFT: usize = 400;
pub const HOP: usize = 160;
const BINS: usize = N_FFT / 2 + 1;

/// A spectrogram: `frames` rows of `n_mels` values.
pub struct Mel {
    pub n_mels: usize,
    pub frames: usize,
    pub data: Vec<f32>,
}

impl Mel {
    pub fn frame(&self, t: usize) -> &[f32] {
        &self.data[t * self.n_mels..(t + 1) * self.n_mels]
    }
}

fn hz_to_mel(hz: f64) -> f64 {
    let step = 200.0 / 3.0;
    if hz < 1000.0 { hz / step } else { 1000.0 / step + ln64(hz / 1000.0) / (ln64(6.4) / 27.0) }
}

fn mel_to_hz(m: f64) -> f64 {
    let step = 200.0 / 3.0;
    let lin = 1000.0 / step;
    if m < lin { m * step } else { 1000.0 * foddi_llm::math::exp64((ln64(6.4) / 27.0) * (m - lin)) }
}

/// The filter bank: `n_mels` rows of `BINS` weights.
pub fn filters(n_mels: usize) -> Vec<f32> {
    let top = hz_to_mel(crate::SAMPLE_RATE as f64 / 2.0);
    let hz: Vec<f64> =
        (0..n_mels + 2).map(|i| mel_to_hz(top * i as f64 / (n_mels + 1) as f64)).collect();
    let mut out = vec![0.0f32; n_mels * BINS];
    for m in 0..n_mels {
        let (lo, mid, hi) = (hz[m], hz[m + 1], hz[m + 2]);
        let norm = 2.0 / (hi - lo);
        for k in 0..BINS {
            let f = k as f64 * crate::SAMPLE_RATE as f64 / N_FFT as f64;
            let up = (f - lo) / (mid - lo);
            let down = (hi - f) / (hi - mid);
            let w = up.min(down).max(0.0);
            out[m * BINS + k] = (w * norm) as f32;
        }
    }
    out
}

/// Cosine and sine tables of the transform: `BINS` rows of `N_FFT`.
fn twiddles() -> (Vec<f32>, Vec<f32>) {
    let mut c = vec![0.0f32; BINS * N_FFT];
    let mut s = vec![0.0f32; BINS * N_FFT];
    for k in 0..BINS {
        for n in 0..N_FFT {
            // k n mod N keeps the argument small and exact.
            let a = core::f64::consts::TAU * ((k * n) % N_FFT) as f64 / N_FFT as f64;
            let (sn, cs) = sin_cos64(a);
            c[k * N_FFT + n] = cs as f32;
            s[k * N_FFT + n] = sn as f32;
        }
    }
    (c, s)
}

fn log10(x: f32) -> f32 {
    (ln64(x as f64) / core::f64::consts::LN_10) as f32
}

/// The log-mel spectrogram of `samples` (16 kHz, mono, -1..1): one frame
/// per 160 samples.
pub fn log_mel(samples: &[f32], n_mels: usize) -> Mel {
    let frames = samples.len() / HOP;
    let half = N_FFT / 2;
    let n = samples.len() as isize;
    // Reflection at both ends, without repeating the edge sample.
    let at = |i: isize| -> f32 {
        if n == 0 {
            return 0.0;
        }
        let mut j = i;
        if j < 0 {
            j = -j;
        }
        if j >= n {
            j = 2 * (n - 1) - j;
        }
        samples[j.clamp(0, n - 1) as usize]
    };
    let window: Vec<f32> = (0..N_FFT)
        .map(|i| {
            let (_, c) = sin_cos64(core::f64::consts::TAU * i as f64 / N_FFT as f64);
            (0.5 - 0.5 * c) as f32
        })
        .collect();
    let (cos, sin) = twiddles();
    let bank = filters(n_mels);
    let mut data = vec![0.0f32; frames * n_mels];
    let mut buf = vec![0.0f32; N_FFT];
    let mut power = vec![0.0f32; BINS];
    for t in 0..frames {
        let start = (t * HOP) as isize - half as isize;
        for (i, b) in buf.iter_mut().enumerate() {
            *b = at(start + i as isize) * window[i];
        }
        for k in 0..BINS {
            let re = foddi_llm::simd::dot(&cos[k * N_FFT..(k + 1) * N_FFT], &buf);
            let im = foddi_llm::simd::dot(&sin[k * N_FFT..(k + 1) * N_FFT], &buf);
            power[k] = re * re + im * im;
        }
        for m in 0..n_mels {
            let e = foddi_llm::simd::dot(&bank[m * BINS..(m + 1) * BINS], &power);
            data[t * n_mels + m] = log10(e.max(1e-10));
        }
    }
    let top = data.iter().cloned().fold(f32::MIN, f32::max);
    for v in data.iter_mut() {
        *v = (v.max(top - 8.0) + 4.0) / 4.0;
    }
    Mel { n_mels, frames, data }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_have_unit_area_shape() {
        let f = filters(80);
        // Every filter has some weight and none is negative.
        for m in 0..80 {
            let row = &f[m * BINS..(m + 1) * BINS];
            assert!(row.iter().all(|&w| w >= 0.0));
            assert!(row.iter().any(|&w| w > 0.0), "filter {m} is empty");
        }
    }

    #[test]
    fn a_tone_lights_its_band() {
        // 1 kHz for 0.25 s: the brightest band must be the one around 1 kHz.
        let s: Vec<f32> = (0..4000)
            .map(|i| {
                let (sn, _) = sin_cos64(core::f64::consts::TAU * 1000.0 * i as f64 / 16000.0);
                0.5 * sn as f32
            })
            .collect();
        let m = log_mel(&s, 80);
        assert_eq!(m.frames, 25);
        let f = m.frame(12);
        let best = (0..80).max_by(|&a, &b| f[a].partial_cmp(&f[b]).unwrap()).unwrap();
        let centre = mel_to_hz(hz_to_mel(8000.0) * (best + 1) as f64 / 81.0);
        assert!((centre - 1000.0).abs() < 120.0, "band {best} at {centre} Hz");
    }
}
