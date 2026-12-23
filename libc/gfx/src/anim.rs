//! Motion: the durations, easing curves and timelines every program uses
//! (ADR-0062, section 5).
//!
//! Everything is integer arithmetic. Progress is a fraction in 1/1024
//! steps ([`ONE`] is the end), so `t * distance / ONE` moves a thing along.
//! Programs drive animations from their own timer (`notify_after`) and ask
//! a [`Timeline`] where they are at each tick; a tick that lands after the
//! end gives the end, so a slow machine skips frames instead of slowing
//! down. With animations off ([`enabled`] is false) every timeline is
//! already finished when it starts.

use crate::{Rect, theme};

/// The end of a progress fraction (1.0).
pub const ONE: i32 = 1024;

/// Hover and press feedback.
pub const MICRO: u64 = 100;
/// Fades, tooltips.
pub const SHORT: u64 = 167;
/// Flyouts, the Start menu, notification cards.
pub const MEDIUM: u64 = 250;
/// Onboarding pages, signing in.
pub const LONG: u64 = 400;
/// The first greeting of the onboarding.
pub const HERO: u64 = 700;

/// Time between frames for a small area (about 60 Hz)...
pub const FRAME_SMALL: u64 = 16;
/// ...and for an area larger than about a fifth of the screen (30 Hz).
pub const FRAME_LARGE: u64 = 33;

/// False when the user turned animations off in Settings > Appearance.
pub fn enabled() -> bool {
    theme::get().motion
}

/// The duration to use for `ms`: zero with animations off.
pub fn duration(ms: u64) -> u64 {
    if enabled() { ms } else { 0 }
}

/// How long something takes to leave when it took `ms` to enter.
pub const fn exit(ms: u64) -> u64 {
    ms * 7 / 10
}

/// An easing curve.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ease {
    Linear,
    /// Cubic ease-out: for things that enter.
    Decelerate,
    /// Cubic ease-in: for things that leave.
    Accelerate,
    /// Cubic ease-in-out: for things that move from one place to another.
    Standard,
    /// Ease-out with an overshoot of about 4%, then settling: the
    /// onboarding's checkmark and avatar.
    Spring,
}

impl Ease {
    /// Maps linear progress `t` (0..=ONE) to eased progress. Spring may go
    /// a little above ONE before it settles.
    pub fn apply(self, t: i32) -> i32 {
        let t = t.clamp(0, ONE) as i64;
        let one = ONE as i64;
        let cube = |x: i64| x * x / one * x / one;
        let v = match self {
            Ease::Linear => t,
            Ease::Decelerate => one - cube(one - t),
            Ease::Accelerate => cube(t),
            Ease::Standard => {
                if t < one / 2 {
                    4 * cube(t)
                } else {
                    one - 4 * cube(one - t)
                }
            }
            Ease::Spring => {
                // A cubic ease-out to 104% over the first 70%, then back
                // to 100% with a quadratic ease-in-out.
                let peak = one * 104 / 100;
                let split = one * 7 / 10;
                if t < split {
                    let u = t * one / split;
                    (one - cube(one - u)) * peak / one
                } else {
                    let u = (t - split) * one / (one - split);
                    let s = if u < one / 2 {
                        2 * u * u / one
                    } else {
                        one - 2 * (one - u) * (one - u) / one
                    };
                    peak - (peak - one) * s / one
                }
            }
        };
        v as i32
    }
}

/// Linear interpolation from `a` to `b` at progress `t` (0..=ONE; Spring
/// values above ONE overshoot `b`).
pub fn lerp(a: i32, b: i32, t: i32) -> i32 {
    a + ((b - a) as i64 * t as i64 / ONE as i64) as i32
}

/// The rectangle between `a` and `b` at progress `t`: a panel that changes
/// place and size as one shape.
pub fn lerp_rect(a: Rect, b: Rect, t: i32) -> Rect {
    // The edges move, not the size: opposite edges round the same way, so
    // an edge that stays put does not tremble.
    let (x, y) = (lerp(a.x, b.x, t), lerp(a.y, b.y, t));
    let (r, bottom) = (lerp(a.right(), b.right(), t), lerp(a.bottom(), b.bottom(), t));
    Rect::new(x, y, r - x, bottom - y)
}

/// One animation: a start time, a duration and a curve.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Timeline {
    start: u64,
    ms: u64,
    ease: Ease,
}

impl Timeline {
    /// An animation that starts at `now` (milliseconds) and lasts `ms`,
    /// or zero with animations off.
    pub fn new(now: u64, ms: u64, ease: Ease) -> Timeline {
        Timeline::exact(now, duration(ms), ease)
    }

    /// An animation of exactly `ms`, whatever the animations setting.
    pub const fn exact(now: u64, ms: u64, ease: Ease) -> Timeline {
        Timeline { start: now, ms, ease }
    }

    /// An animation that is already over.
    pub const fn done() -> Timeline {
        Timeline { start: 0, ms: 0, ease: Ease::Linear }
    }

    /// Linear progress at `now`, 0..=ONE.
    pub fn linear(&self, now: u64) -> i32 {
        if self.ms == 0 || now >= self.start + self.ms {
            return ONE;
        }
        let dt = now.saturating_sub(self.start);
        (dt * ONE as u64 / self.ms) as i32
    }

    /// Eased progress at `now`.
    pub fn at(&self, now: u64) -> i32 {
        self.ease.apply(self.linear(now))
    }

    /// True once `now` is at or past the end.
    pub fn finished(&self, now: u64) -> bool {
        self.linear(now) >= ONE
    }

    /// When it ends.
    pub fn end(&self) -> u64 {
        self.start + self.ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_start_at_zero_and_end_at_one() {
        for e in [Ease::Linear, Ease::Decelerate, Ease::Accelerate, Ease::Standard, Ease::Spring] {
            assert_eq!(e.apply(0), 0, "{e:?}");
            assert_eq!(e.apply(ONE), ONE, "{e:?}");
            assert_eq!(e.apply(-5), 0);
            assert_eq!(e.apply(ONE + 99), ONE);
        }
    }

    #[test]
    fn curves_have_their_shape() {
        let half = ONE / 2;
        assert!(Ease::Decelerate.apply(half) > 3 * ONE / 4);
        assert!(Ease::Accelerate.apply(half) < ONE / 4);
        assert!((Ease::Standard.apply(half) - half).abs() <= 1);
        let peak = (0..=ONE).map(|t| Ease::Spring.apply(t)).max().unwrap();
        assert!(peak > ONE && peak <= ONE * 105 / 100, "spring peak {peak}");
        for e in [Ease::Linear, Ease::Decelerate, Ease::Accelerate, Ease::Standard] {
            let mut last = 0;
            for t in 0..=ONE {
                let v = e.apply(t);
                assert!(v >= last, "{e:?} goes back at {t}");
                last = v;
            }
        }
    }

    #[test]
    fn timelines_clamp_and_turn_off() {
        let t = Timeline::exact(1000, 200, Ease::Linear);
        assert_eq!(t.at(900), 0);
        assert_eq!(t.at(1100), ONE / 2);
        assert_eq!(t.at(5000), ONE);
        assert!(t.finished(1200) && !t.finished(1199));
        assert_eq!(lerp(10, 30, ONE / 2), 20);
        let (a, b) = (Rect::new(700, 400, 380, 270), Rect::new(24, 24, 1056, 646));
        assert_eq!(lerp_rect(a, b, 0), a);
        assert_eq!(lerp_rect(a, b, ONE), b);
        // The shared bottom right corner stays put on the way.
        for t in 0..=ONE {
            let r = lerp_rect(a, b, t);
            assert_eq!((r.right(), r.bottom()), (1080, 670));
        }
        // What `new` makes with animations off.
        let off = Timeline::exact(1000, 0, Ease::Decelerate);
        assert!(off.finished(1000));
        assert_eq!(off.at(1000), ONE);
    }
}
