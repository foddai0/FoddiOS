//! The drive: a closed road, cars that follow simple physics, computer
//! drivers and the race around them. Lengths are metres and speeds metres
//! per second in 16.16; headings are 65536 to the turn, 0 to the north
//! (+z), growing clockwise.

use alloc::vec::Vec;

use crate::fixed::{ONE, Rng, angle_diff, atan2, cos, div, fx, hypot, mul, sin, sqrt};

/// A number with a fraction as 16.16, worked out when compiling.
#[macro_export]
macro_rules! fxf {
    ($v:expr) => {
        const { ($v * 65536.0) as i32 }
    };
}

/// Half the width of the road.
pub const HALF_WIDTH: i32 = fxf!(6.5);
/// How far from the middle of the road a car can get.
pub const LIMIT: i32 = fxf!(19.0);
/// Simulation steps per second.
pub const TICKS: i32 = 60;
const DT: i32 = ONE / TICKS;
/// Top speed on the road: 165 km/h.
pub const TOP_SPEED: i32 = fxf!(46.0);
const REVERSE_SPEED: i32 = fxf!(9.0);
/// Headings per radian.
const PER_RADIAN: i32 = 10430;

/// One point of the middle line of the road.
#[derive(Clone, Copy, Debug)]
pub struct Pt {
    pub x: i32,
    pub z: i32,
    /// The direction of travel (unit vector) and as a heading.
    pub tx: i32,
    pub tz: i32,
    pub heading: i32,
    /// How fast the road turns here, in radians per metre (positive to
    /// the right).
    pub curve: i32,
}

pub struct Track {
    pub pts: Vec<Pt>,
    /// Metres between two points.
    pub spacing: i32,
}

/// The corners the road goes through, in metres. It starts on a long
/// straight heading west along the coast.
const CORNERS: [(i32, i32); 14] = [
    (90, -125),
    (-40, -135),
    (-160, -120),
    (-225, -85),
    (-245, -10),
    (-205, 70),
    (-130, 115),
    (-105, 190),
    (-20, 230),
    (75, 200),
    (105, 125),
    (165, 65),
    (215, -15),
    (180, -95),
];

impl Track {
    pub fn new() -> Track {
        // A smooth closed curve through the corners (Catmull-Rom), walked
        // in small steps, then cut into pieces of equal length.
        let n = CORNERS.len();
        let at = |i: usize| {
            let (x, z) = CORNERS[i % n];
            (fx(x), fx(z))
        };
        let mut fine: Vec<(i32, i32)> = Vec::new();
        const STEPS: i32 = 48;
        for i in 0..n {
            let (p0, p1, p2, p3) = (at(i + n - 1), at(i), at(i + 1), at(i + 2));
            for k in 0..STEPS {
                let t = ONE * k / STEPS;
                let (t2, t3) = (mul(t, t), mul(mul(t, t), t));
                let f = |a: i32, b: i32, c: i32, d: i32| {
                    // 0.5 * (2b + (c-a)t + (2a-5b+4c-d)t^2 + (-a+3b-3c+d)t^3)
                    (2 * b as i64
                        + (((c - a) as i64 * t as i64) >> 16)
                        + (((2 * a as i64 - 5 * b as i64 + 4 * c as i64 - d as i64) * t2 as i64)
                            >> 16)
                        + (((-(a as i64) + 3 * b as i64 - 3 * c as i64 + d as i64) * t3 as i64)
                            >> 16))
                        / 2
                };
                fine.push((f(p0.0, p1.0, p2.0, p3.0) as i32, f(p0.1, p1.1, p2.1, p3.1) as i32));
            }
        }
        let m = fine.len();
        let mut total = 0i64;
        let mut along = Vec::with_capacity(m + 1);
        for i in 0..m {
            along.push(total);
            let (a, b) = (fine[i], fine[(i + 1) % m]);
            total += hypot(b.0 - a.0, b.1 - a.1) as i64;
        }
        along.push(total);
        let count = (total / fxf!(6.0) as i64) as usize;
        let spacing = (total / count as i64) as i32;
        let mut pts: Vec<Pt> = Vec::with_capacity(count);
        let mut j = 0;
        for i in 0..count {
            let want = total * i as i64 / count as i64;
            while along[j + 1] <= want {
                j += 1;
            }
            let (a, b) = (fine[j], fine[(j + 1) % m]);
            let t = ((want - along[j]) << 16) / (along[j + 1] - along[j]).max(1);
            let lerp = |u: i32, v: i32| u + (((v - u) as i64 * t) >> 16) as i32;
            pts.push(Pt {
                x: lerp(a.0, b.0),
                z: lerp(a.1, b.1),
                tx: 0,
                tz: ONE,
                heading: 0,
                curve: 0,
            });
        }
        for i in 0..count {
            let (a, b) = (pts[(i + count - 1) % count], pts[(i + 1) % count]);
            let (dx, dz) = (b.x - a.x, b.z - a.z);
            let l = hypot(dx, dz).max(1);
            pts[i].tx = div(dx, l);
            pts[i].tz = div(dz, l);
            pts[i].heading = atan2(dx, dz);
        }
        for i in 0..count {
            let turn =
                angle_diff(pts[(i + 1) % count].heading, pts[(i + count - 1) % count].heading);
            // Headings over two spacings, as radians per metre.
            pts[i].curve = ((turn as i64 * ONE as i64 / PER_RADIAN as i64) * ONE as i64
                / (2 * spacing as i64)) as i32;
        }
        Track { pts, spacing }
    }

    pub fn len(&self) -> usize {
        self.pts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pts.is_empty()
    }

    pub fn pt(&self, i: i32) -> &Pt {
        &self.pts[i.rem_euclid(self.pts.len() as i32) as usize]
    }

    /// A place on the road: `lateral` metres to the right of the middle
    /// line at point `i`.
    pub fn place(&self, i: i32, lateral: i32) -> (i32, i32) {
        let p = self.pt(i);
        (p.x + mul(p.tz, lateral), p.z - mul(p.tx, lateral))
    }

    /// The point of the middle line nearest to (x, z) among those around
    /// `hint`, how far to its right the position is, and how far past it
    /// along the road.
    pub fn locate(&self, x: i32, z: i32, hint: usize, reach: i32) -> (usize, i32, i32) {
        let mut best = (hint, i64::MAX);
        for k in -reach..=reach {
            let i = (hint as i32 + k).rem_euclid(self.len() as i32) as usize;
            let p = &self.pts[i];
            let (dx, dz) = ((x - p.x) as i64, (z - p.z) as i64);
            let d = dx * dx + dz * dz;
            if d < best.1 {
                best = (i, d);
            }
        }
        let p = &self.pts[best.0];
        let (dx, dz) = (x - p.x, z - p.z);
        (best.0, mul(dx, p.tz) - mul(dz, p.tx), mul(dx, p.tx) + mul(dz, p.tz))
    }

    /// The distance from (x, z) to the middle of the road, looking at
    /// every point (for building the scenery).
    pub fn distance(&self, x: i32, z: i32) -> i32 {
        let mut best = i64::MAX;
        for p in &self.pts {
            let (dx, dz) = ((x - p.x) as i64, (z - p.z) as i64);
            best = best.min(dx * dx + dz * dz);
        }
        crate::fixed::isqrt(best as u64) as i32
    }
}

impl Default for Track {
    fn default() -> Track {
        Track::new()
    }
}

/// What the driver asks of the car.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Controls {
    /// -1 left, 0 straight, 1 right.
    pub steer: i32,
    pub throttle: bool,
    pub reverse: bool,
    pub brake: bool,
}

#[derive(Clone, Debug)]
pub struct Car {
    pub x: i32,
    pub z: i32,
    pub heading: i32,
    /// Negative when going backwards.
    pub speed: i32,
    /// The steering wheel, -ONE (left) to ONE.
    pub wheel: i32,
    pub braking: bool,
    /// The nearest point of the road and the offset to its right.
    pub at: usize,
    pub lateral: i32,
    /// Road points passed since the start line (negative before it).
    pub progress: i32,
    /// The race time at the end of each lap, in ticks.
    pub lap_ticks: Vec<u32>,
    pub finished: bool,
    pub colour: u32,
    /// Computer drivers: the lane they keep and how fast they dare go
    /// (ONE is the car's limits).
    pub lane: i32,
    pub skill: i32,
}

impl Car {
    pub fn off_road(&self) -> bool {
        self.lateral.abs() > HALF_WIDTH + fxf!(0.8)
    }

    /// Speed on the dial, km/h.
    pub fn kmh(&self) -> i32 {
        ((self.speed.abs() as i64 * 36 / 10) >> 16) as i32
    }

    fn drive(&mut self, c: Controls, track: &Track) {
        // The wheel turns at a finite rate and returns quicker than it
        // goes.
        let target = c.steer.signum() * ONE;
        let rate = if target == 0 { fxf!(5.0) } else { fxf!(3.2) };
        let step = mul(rate, DT);
        self.wheel += (target - self.wheel).clamp(-step, step);

        let v = self.speed;
        let mut a; // acceleration
        self.braking = c.brake || (c.reverse && v > fxf!(1.0)) || (c.throttle && v < -fxf!(1.0));
        if c.brake {
            a = -v.signum() * fxf!(17.0);
            if v.abs() < mul(fxf!(17.0), DT) {
                self.speed = 0;
                a = 0;
            }
        } else if c.throttle {
            // Strong from a standstill, fading towards the top speed.
            a = if v < 0 { fxf!(14.0) } else { mul(fxf!(8.5), ONE - div(v, TOP_SPEED)).max(0) };
        } else if c.reverse {
            a = if v > fxf!(0.5) {
                -fxf!(12.0)
            } else if v > -REVERSE_SPEED {
                -fxf!(3.5)
            } else {
                0
            };
        } else {
            // Rolling: the engine and the air slow the car gently.
            a = -v.signum() * fxf!(0.7) - mul(v, fxf!(0.06));
            if v.abs() < fxf!(0.05) {
                self.speed = 0;
                a = 0;
            }
        }
        let off = self.off_road();
        if off {
            // Grass: heavy going above a walking pace.
            let slow = fxf!(11.0);
            if v.abs() > slow {
                a -= v.signum() * mul(v.abs() - slow, fxf!(1.6));
            }
        }
        self.speed += mul(a, DT);
        self.speed = self.speed.clamp(-REVERSE_SPEED, TOP_SPEED);

        // Turning: at low speed the car follows its smallest circle, at
        // high speed the tyres' grip limits it.
        let v = self.speed;
        let grip = if off { fxf!(7.0) } else { fxf!(12.5) };
        let by_circle = div(v.abs(), fxf!(8.0));
        let by_grip = div(grip, v.abs().max(fxf!(1.0)));
        let turn = mul(self.wheel, by_circle.min(by_grip)); // radians per second
        let turn = if v < 0 { -turn } else { turn };
        self.heading =
            (self.heading + ((mul(turn, DT) as i64 * PER_RADIAN as i64) >> 16) as i32) & 0xffff;
        self.x += mul(mul(sin(self.heading), v), DT);
        self.z += mul(mul(cos(self.heading), v), DT);
        self.follow(track);
        if self.lateral.abs() > LIMIT {
            // The edge of the world: slide back along it.
            let (x, z) = track.place(self.at as i32, self.lateral.signum() * LIMIT);
            let p = track.pts[self.at];
            let along = mul(self.x - p.x, p.tx) + mul(self.z - p.z, p.tz);
            self.x = x + mul(p.tx, along);
            self.z = z + mul(p.tz, along);
            self.speed -= mul(self.speed, fxf!(2.0) / TICKS);
            self.lateral = self.lateral.signum() * LIMIT;
        }
    }

    /// Finds the car on the road again after it moved.
    fn follow(&mut self, track: &Track) {
        let (at, lateral, _) = track.locate(self.x, self.z, self.at, 4);
        let n = track.len() as i32;
        let mut d = at as i32 - self.at as i32;
        if d > n / 2 {
            d -= n;
        } else if d < -n / 2 {
            d += n;
        }
        self.progress += d;
        self.at = at;
        self.lateral = lateral;
    }
}

/// How hard the other drivers push.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pace {
    Calm,
    Steady,
    Quick,
}

impl Pace {
    pub fn from_index(i: usize) -> Pace {
        [Pace::Calm, Pace::Steady, Pace::Quick][i.min(2)]
    }
    fn skill(self) -> i32 {
        match self {
            Pace::Calm => fxf!(0.60),
            Pace::Steady => fxf!(0.76),
            Pace::Quick => fxf!(0.91),
        }
    }
}

pub const RIVALS: usize = 5;
pub const PLAYER: usize = RIVALS;
pub const COUNTDOWN_TICKS: i32 = 3 * TICKS + TICKS / 2;

pub const CAR_COLOURS: [u32; RIVALS + 1] =
    [0xe8833a, 0xf2f2f0, 0x3fae6a, 0xd94a4a, 0xf0c53a, 0x3d7dff];

pub struct Race {
    pub track: Track,
    /// The rivals, then the player ([`PLAYER`]).
    pub cars: Vec<Car>,
    pub laps: i32,
    /// Ticks until the start (counting down), then 0.
    pub countdown: i32,
    /// Ticks since the start.
    pub ticks: u32,
    /// Cars in the order they finished.
    pub finishers: Vec<usize>,
}

impl Race {
    pub fn new(pace: Pace, laps: i32, seed: u64) -> Race {
        let track = Track::new();
        let mut rng = Rng::new(seed);
        let mut cars = Vec::with_capacity(RIVALS + 1);
        for (i, &colour) in CAR_COLOURS.iter().enumerate() {
            // Two by two behind the line, the player at the back.
            let row = i as i32 / 2 + 1;
            let at = track.len() as i32 - 2 * row;
            let lateral = if i % 2 == 0 { -fxf!(2.6) } else { fxf!(2.6) };
            let (x, z) = track.place(at, lateral);
            cars.push(Car {
                x,
                z,
                heading: track.pt(at).heading,
                speed: 0,
                wheel: 0,
                braking: false,
                at: at as usize,
                lateral,
                progress: -2 * row,
                lap_ticks: Vec::new(),
                finished: false,
                colour,
                lane: lateral + rng.spread(fxf!(0.8)),
                skill: pace.skill() + rng.spread(fxf!(0.035)) + (RIVALS as i32 - i as i32) * 400,
            });
        }
        Race { track, cars, laps, countdown: COUNTDOWN_TICKS, ticks: 0, finishers: Vec::new() }
    }

    pub fn player(&self) -> &Car {
        &self.cars[PLAYER]
    }

    /// The lap a car is on, from 1.
    pub fn lap_of(&self, car: usize) -> i32 {
        (self.cars[car].progress.max(0) / self.track.len() as i32 + 1).min(self.laps)
    }

    /// The place of a car in the race, from 1.
    pub fn place_of(&self, car: usize) -> usize {
        if let Some(i) = self.finishers.iter().position(|&c| c == car) {
            return i + 1;
        }
        let mine = self.cars[car].progress;
        let ahead = (0..self.cars.len())
            .filter(|&o| {
                o != car && !self.cars[o].finished && {
                    let p = self.cars[o].progress;
                    p > mine || (p == mine && o < car)
                }
            })
            .count();
        self.finishers.len() + ahead + 1
    }

    /// True once the player has done every lap.
    pub fn over(&self) -> bool {
        self.cars[PLAYER].finished
    }

    fn rival_controls(&self, i: usize) -> Controls {
        let car = &self.cars[i];
        let track = &self.track;
        let mut lane = car.lane;
        let mut ease = false;
        // Go around a slower car just ahead.
        for (o, other) in self.cars.iter().enumerate() {
            if o == i {
                continue;
            }
            let n = track.len() as i32;
            let gap = (other.at as i32 - car.at as i32).rem_euclid(n);
            if gap <= 3
                && (other.lateral - car.lateral).abs() < fxf!(2.6)
                && other.speed < car.speed
            {
                lane = if other.lateral > 0 {
                    other.lateral - fxf!(3.4)
                } else {
                    other.lateral + fxf!(3.4)
                };
                ease = gap <= 1;
            }
        }
        // Aim at a point of the lane ahead, farther when faster.
        let ahead = 2 + (car.speed.max(0) / fxf!(16.0));
        let (tx, tz) = track.place(car.at as i32 + ahead, lane.clamp(-fxf!(4.6), fxf!(4.6)));
        let want = atan2(tx - car.x, tz - car.z);
        let off = angle_diff(want, car.heading);
        let steer = if off > 250 {
            1
        } else if off < -250 {
            -1
        } else {
            0
        };
        // The speed the coming bends allow, looking as far as it takes
        // to slow down for them.
        let reach = 3 + (mul(car.speed, car.speed) / fxf!(120.0));
        let mut allowed = mul(TOP_SPEED, car.skill);
        for k in 0..=reach {
            let curve = track.pt(car.at as i32 + k).curve.abs().max(1);
            let corner = sqrt(div(mul(fxf!(11.0), car.skill), curve));
            // Farther bends leave room to brake.
            let room = sqrt((k as i64 * track.spacing as i64 * 14).min(i32::MAX as i64) as i32);
            allowed = allowed.min(corner + room / 2);
        }
        Controls {
            steer,
            throttle: car.speed < allowed && !ease,
            reverse: false,
            brake: car.speed > allowed + fxf!(2.0),
        }
    }

    /// Advances the race by one tick with the player's controls.
    pub fn step(&mut self, player: Controls) {
        if self.countdown > 0 {
            self.countdown -= 1;
            return;
        }
        self.ticks += 1;
        let n = self.track.len() as i32;
        for i in 0..self.cars.len() {
            let c = if i == PLAYER && !self.cars[i].finished {
                player
            } else if self.cars[i].finished {
                // After the flag: roll on and slow down.
                let mut c = self.rival_controls(i);
                c.throttle = self.cars[i].speed < fxf!(16.0);
                c.brake = self.cars[i].speed > fxf!(22.0);
                c
            } else {
                self.rival_controls(i)
            };
            let before = self.cars[i].progress.div_euclid(n);
            self.cars[i].drive(c, &self.track);
            let after = self.cars[i].progress.div_euclid(n);
            let car = &mut self.cars[i];
            if after > before && after >= 1 && car.lap_ticks.len() < after as usize && !car.finished
            {
                car.lap_ticks.push(self.ticks);
                if after >= self.laps {
                    car.finished = true;
                    self.finishers.push(i);
                }
            }
        }
        // Cars that touch push each other apart; the one behind loses
        // speed.
        for i in 0..self.cars.len() {
            for j in i + 1..self.cars.len() {
                let (dx, dz) = (self.cars[j].x - self.cars[i].x, self.cars[j].z - self.cars[i].z);
                let d = hypot(dx, dz);
                let min = fxf!(2.7);
                if d >= min || d == 0 {
                    continue;
                }
                let push = (min - d) / 2;
                let (ux, uz) = (div(dx, d), div(dz, d));
                self.cars[i].x -= mul(ux, push);
                self.cars[i].z -= mul(uz, push);
                self.cars[j].x += mul(ux, push);
                self.cars[j].z += mul(uz, push);
                let behind = if self.cars[i].progress <= self.cars[j].progress { i } else { j };
                let v = self.cars[behind].speed;
                self.cars[behind].speed = v - mul(v, fxf!(0.06));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_road_is_a_smooth_closed_loop() {
        let t = Track::new();
        assert!(t.len() > 150 && t.len() < 320, "{} points", t.len());
        let n = t.len();
        let mut turned = 0;
        let mut worst = 0;
        for i in 0..n {
            let (a, b) = (t.pts[i], t.pts[(i + 1) % n]);
            let d = hypot(b.x - a.x, b.z - a.z);
            assert!((d - t.spacing).abs() < fxf!(0.5), "even spacing at {i}");
            let turn = angle_diff(b.heading, a.heading);
            assert!(turn.abs() < 2600, "no kink at {i}: {turn}");
            turned += turn;
            worst = worst.max(turn.abs());
            // The tightest bend still has room for a car at speed.
            assert!(a.curve.abs() < fxf!(0.05), "bend at {i}: {}", a.curve);
        }
        assert_eq!(turned.abs(), 65536, "one full turn");
        assert!(worst < 2000, "the tightest bend turns {worst} per point");
        // No part of the road comes near another part.
        for i in 0..n {
            for j in i + 12..n {
                if (i + n - j) % n < 12 {
                    continue;
                }
                let d = hypot(t.pts[i].x - t.pts[j].x, t.pts[i].z - t.pts[j].z);
                assert!(d > 2 * LIMIT + fx(4), "points {i} and {j} are {} m apart", d >> 16);
            }
        }
        let (at, lateral, _) = t.locate(t.place(40, fx(3)).0, t.place(40, fx(3)).1, 38, 4);
        assert_eq!(at, 40);
        assert!((lateral - fx(3)).abs() < 2000);
    }

    fn run(race: &mut Race, seconds: i32, c: Controls) {
        for _ in 0..seconds * TICKS {
            race.step(c);
        }
    }

    #[test]
    fn the_car_answers_the_controls() {
        let mut r = Race::new(Pace::Calm, 3, 1);
        let go = Controls { throttle: true, ..Controls::default() };
        run(&mut r, 2, go);
        assert_eq!(r.player().speed, 0, "nobody moves during the countdown");
        run(&mut r, 2, Controls::default());
        assert_eq!(r.countdown, 0);
        r.cars.truncate(PLAYER + 1);
        let start = r.player().progress;
        run(&mut r, 4, go);
        let v = r.player().kmh();
        assert!((70..140).contains(&v), "after 4 s of throttle: {v} km/h");
        assert!(r.player().progress > start + 5);
        // The brake stops the car within a few seconds.
        run(&mut r, 3, Controls { brake: true, ..Controls::default() });
        assert_eq!(r.player().speed, 0);
        // Down goes backwards, slowly.
        let before = r.player().progress;
        run(&mut r, 3, Controls { reverse: true, ..Controls::default() });
        assert!(r.player().speed < 0 && r.player().kmh() <= 33);
        assert!(r.player().progress < before);
        // Up from reverse first stops, then goes forwards.
        run(&mut r, 3, go);
        assert!(r.player().speed > 0);
        // Steering right turns the heading clockwise.
        let h = r.player().heading;
        run(&mut r, 1, Controls { steer: 1, throttle: true, ..Controls::default() });
        assert!(angle_diff(r.player().heading, h) > 1000);
    }

    #[test]
    fn leaving_the_road_slows_the_car_and_the_edge_holds_it() {
        let mut r = Race::new(Pace::Calm, 3, 1);
        r.countdown = 0;
        let c = Controls { throttle: true, steer: -1, ..Controls::default() };
        run(&mut r, 2, Controls { throttle: true, ..Controls::default() });
        run(&mut r, 1, c);
        run(&mut r, 6, Controls { throttle: true, ..Controls::default() });
        let p = r.player();
        assert!(p.off_road());
        assert!(p.lateral.abs() <= LIMIT + fx(1), "held at the edge: {}", p.lateral >> 16);
        assert!(p.kmh() < 60, "slow on the grass: {} km/h", p.kmh());
    }

    #[test]
    fn the_rivals_drive_the_whole_race() {
        for (pace, low, high) in
            [(Pace::Calm, 44, 54), (Pace::Steady, 39, 47), (Pace::Quick, 36, 44)]
        {
            let mut r = Race::new(pace, 2, 9);
            r.countdown = 0;
            let mut worst_off = 0;
            // The player stays parked on the grid, out of the way.
            for _ in 0..TICKS * 400 {
                r.step(Controls::default());
                for c in &r.cars[..RIVALS] {
                    worst_off = worst_off.max(c.lateral.abs());
                }
                if r.finishers.len() == RIVALS {
                    break;
                }
            }
            assert_eq!(r.finishers.len(), RIVALS, "{pace:?}: every rival finishes");
            assert!(
                worst_off < HALF_WIDTH + fx(2),
                "{pace:?}: rivals stay on the road ({} m)",
                worst_off >> 16
            );
            let lap = r.cars[r.finishers[0]].lap_ticks[1] - r.cars[r.finishers[0]].lap_ticks[0];
            let secs = lap as i32 / TICKS;
            assert!((low..high).contains(&secs), "{pace:?}: lap of {secs} s");
            assert_eq!(r.place_of(r.finishers[0]), 1);
            assert_eq!(r.place_of(PLAYER), RIVALS + 1);
            assert!(!r.over());
        }
    }
}
