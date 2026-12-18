//! Choosing the next token from the model's scores.

use crate::math::exp;
use alloc::vec::Vec;

/// How the next token is chosen.
#[derive(Debug, Clone, Copy)]
pub struct Settings {
    /// 0 picks the most likely token every time (greedy); higher values
    /// make the answer more varied.
    pub temperature: f32,
    /// Only the `top_k` most likely tokens are considered (0: no limit).
    pub top_k: usize,
    /// Only the most likely tokens whose probabilities add up to `top_p`
    /// are considered (1.0: no limit).
    pub top_p: f32,
    /// Scores of tokens already in the last `repeat_window` tokens are
    /// divided (positive) or multiplied (negative) by this (1.0: off).
    pub repeat_penalty: f32,
    pub repeat_window: usize,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings { temperature: 0.7, top_k: 40, top_p: 0.9, repeat_penalty: 1.1, repeat_window: 64 }
    }
}

impl Settings {
    pub fn greedy() -> Settings {
        Settings { temperature: 0.0, top_k: 0, top_p: 1.0, repeat_penalty: 1.0, repeat_window: 0 }
    }
}

/// A sampler with its own random number generator (xorshift64*).
pub struct Sampler {
    pub settings: Settings,
    state: u64,
}

impl Sampler {
    pub fn new(settings: Settings, seed: u64) -> Sampler {
        Sampler { settings, state: seed | 1 }
    }

    fn random(&mut self) -> f32 {
        self.state ^= self.state >> 12;
        self.state ^= self.state << 25;
        self.state ^= self.state >> 27;
        let v = self.state.wrapping_mul(0x2545_f491_4f6c_dd1d);
        (v >> 40) as f32 / (1u64 << 24) as f32
    }

    /// The next token for these scores (changed in place); `recent` are
    /// the last tokens of the conversation.
    pub fn sample(&mut self, logits: &mut [f32], recent: &[u32]) -> u32 {
        let s = self.settings;
        if s.repeat_penalty != 1.0 && s.repeat_window > 0 {
            let from = recent.len().saturating_sub(s.repeat_window);
            for &t in &recent[from..] {
                if let Some(l) = logits.get_mut(t as usize) {
                    *l = if *l > 0.0 { *l / s.repeat_penalty } else { *l * s.repeat_penalty };
                }
            }
        }
        if s.temperature <= 0.0 {
            return argmax(logits);
        }
        // Candidates: the top k (or a generous 256 when unlimited, since the
        // rest of a large vocabulary carries almost no probability).
        let k = if s.top_k == 0 { 256 } else { s.top_k }.min(logits.len()).max(1);
        let mut cand: Vec<(f32, u32)> = Vec::with_capacity(k + 1);
        for (i, &l) in logits.iter().enumerate() {
            if cand.len() < k {
                cand.push((l, i as u32));
                if cand.len() == k {
                    cand.sort_by(|a, b| b.0.total_cmp(&a.0));
                }
            } else if l > cand[k - 1].0 {
                // Insert in order, dropping the smallest.
                let at = cand.partition_point(|c| c.0 >= l);
                cand.insert(at, (l, i as u32));
                cand.pop();
            }
        }
        if cand.len() < k {
            cand.sort_by(|a, b| b.0.total_cmp(&a.0));
        }
        let max = cand[0].0;
        let mut total = 0.0;
        for c in cand.iter_mut() {
            c.0 = exp((c.0 - max) / s.temperature);
            total += c.0;
        }
        // Top-p: keep the smallest prefix that reaches top_p.
        let mut keep = cand.len();
        if s.top_p < 1.0 {
            let mut acc = 0.0;
            for (i, c) in cand.iter().enumerate() {
                acc += c.0 / total;
                if acc >= s.top_p {
                    keep = i + 1;
                    break;
                }
            }
        }
        let kept: f32 = cand[..keep].iter().map(|c| c.0).sum();
        let mut r = self.random() * kept;
        for c in &cand[..keep] {
            if r < c.0 {
                return c.1;
            }
            r -= c.0;
        }
        cand[keep - 1].1
    }
}

/// The index of the largest score (the first of equal ones).
pub fn argmax(x: &[f32]) -> u32 {
    let mut best = 0;
    for (i, &v) in x.iter().enumerate() {
        if v > x[best] {
            best = i;
        }
    }
    best as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greedy_picks_the_largest() {
        let mut s = Sampler::new(Settings::greedy(), 1);
        let mut l = [0.1, 3.0, -1.0, 3.0];
        assert_eq!(s.sample(&mut l, &[]), 1);
    }

    #[test]
    fn sampling_follows_the_probabilities() {
        let mut s = Sampler::new(
            Settings {
                temperature: 1.0,
                top_k: 0,
                top_p: 1.0,
                repeat_penalty: 1.0,
                repeat_window: 0,
            },
            42,
        );
        // ln 3 vs 0: token 0 three times as likely as token 1.
        let mut counts = [0u32; 3];
        for _ in 0..20_000 {
            let mut l = [1.098_612_3, 0.0, -30.0];
            counts[s.sample(&mut l, &[]) as usize] += 1;
        }
        let ratio = counts[0] as f32 / counts[1] as f32;
        assert!((2.7..3.3).contains(&ratio), "{counts:?}");
        assert_eq!(counts[2], 0);
    }

    #[test]
    fn top_p_cuts_the_tail() {
        let mut s = Sampler::new(
            Settings {
                temperature: 1.0,
                top_k: 0,
                top_p: 0.5,
                repeat_penalty: 1.0,
                repeat_window: 0,
            },
            7,
        );
        for _ in 0..1000 {
            let mut l = [2.0, 0.0, 0.0, 0.0];
            assert_eq!(s.sample(&mut l, &[]), 0);
        }
    }

    #[test]
    fn repeat_penalty_lowers_recent_tokens() {
        let mut s = Sampler::new(
            Settings {
                temperature: 0.0,
                top_k: 0,
                top_p: 1.0,
                repeat_penalty: 2.0,
                repeat_window: 8,
            },
            1,
        );
        let mut l = [1.5, 1.0];
        assert_eq!(s.sample(&mut l, &[0]), 1);
    }
}
