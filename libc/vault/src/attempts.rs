//! The pause after wrong passwords: the first few are free, then each
//! wrong one makes the next wait longer. The count starts again when the
//! machine does; Argon2id is what slows down someone who has the disk.

/// Wrong passwords before the first pause.
pub const FREE: u32 = 5;
const FIRST_MS: u64 = 30_000;
const LONGEST_MS: u64 = 5 * 60_000;

#[derive(Clone, Copy, Default, Debug)]
pub struct Attempts {
    wrong: u32,
    until: u64,
}

impl Attempts {
    pub const fn new() -> Attempts {
        Attempts { wrong: 0, until: 0 }
    }

    /// How long to wait still, in milliseconds (0: try now). `now` is the
    /// time since the machine started, which nobody can set back.
    pub fn wait(&self, now: u64) -> u64 {
        self.until.saturating_sub(now)
    }

    /// Counts a wrong password; returns the pause it brings.
    pub fn wrong(&mut self, now: u64) -> u64 {
        self.wrong = self.wrong.saturating_add(1);
        if self.wrong < FREE {
            return 0;
        }
        let pause = (FIRST_MS << (self.wrong - FREE).min(8)).min(LONGEST_MS);
        self.until = now + pause;
        pause
    }

    /// The right password: the count starts again.
    pub fn right(&mut self) {
        *self = Attempts::new();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pauses() {
        let mut a = Attempts::new();
        let mut now = 1000;
        for _ in 1..FREE {
            assert_eq!((a.wrong(now), a.wait(now)), (0, 0));
        }
        for want in [30_000, 60_000, 120_000, 240_000, 300_000, 300_000] {
            assert_eq!(a.wrong(now), want);
            assert_eq!(a.wait(now), want);
            assert_eq!(a.wait(now + want - 1), 1);
            now += want;
            assert_eq!(a.wait(now), 0);
        }
        a.right();
        assert_eq!(a.wrong(now), 0);
    }
}
