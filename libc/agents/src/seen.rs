//! Remembers what was already asked, so the same question is not paid
//! for twice: an incident that repeats (the same service crashing every
//! hour) gets one diagnosis, not twenty-four.

/// A fingerprint of a text that ignores its digits, so "restarted 3
/// times at 10:42" and "restarted 4 times at 11:42" are the same question
/// (FNV-1a, 64 bits).
pub fn fingerprint(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes().filter(|b| !b.is_ascii_digit()) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// The last `N` fingerprints and the day each was last asked.
pub struct Seen<const N: usize> {
    slots: [(u64, u32); N],
    next: usize,
}

impl<const N: usize> Default for Seen<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Seen<N> {
    pub const fn new() -> Self {
        Seen { slots: [(0, 0); N], next: 0 }
    }

    /// Whether `print` was asked within the last `days` days. If not, it
    /// is remembered as asked today.
    pub fn asked(&mut self, print: u64, today: u32, days: u32) -> bool {
        if let Some(s) = self.slots.iter().find(|s| s.0 == print && s.1 != 0)
            && today >= s.1
            && today - s.1 < days
        {
            return true;
        }
        let slot = self.slots.iter().position(|s| s.0 == print).unwrap_or_else(|| {
            let n = self.next;
            self.next = (self.next + 1) % N;
            n
        });
        self.slots[slot] = (print, today);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeats_are_recognised_whatever_their_numbers() {
        let a = fingerprint("netd restarted 3 times at 10:42");
        assert_eq!(a, fingerprint("netd restarted 4 times at 11:42"));
        assert_ne!(a, fingerprint("fat restarted 3 times at 10:42"));
        let mut seen = Seen::<4>::new();
        assert!(!seen.asked(a, 100, 7));
        assert!(seen.asked(a, 100, 7));
        assert!(seen.asked(a, 106, 7));
        // After a week it is worth asking again.
        assert!(!seen.asked(a, 107, 7));
        assert!(seen.asked(a, 108, 7));
    }

    #[test]
    fn the_oldest_makes_room() {
        let mut seen = Seen::<2>::new();
        assert!(!seen.asked(1, 100, 7));
        assert!(!seen.asked(2, 100, 7));
        assert!(!seen.asked(3, 100, 7));
        assert!(!seen.asked(1, 100, 7));
        assert!(seen.asked(3, 100, 7));
    }
}
