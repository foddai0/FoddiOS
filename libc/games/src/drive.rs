//! The drive's screen: the 3D picture with the dials over it, the start
//! card, the pause and the finish.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use foddi_gfx::ui::{ButtonKind, color};
use foddi_gfx::{Canvas, Color, Font, Rect};
use foddi_locale::tr_fmt;

use crate::fixed::{cos, mul, sin};
use crate::fxf;
use crate::r3d::{Renderer, v3};
use crate::race::{CAR_COLOURS, Controls, PLAYER, Pace, Race, TICKS};
use crate::scene::{self, View, World};
use crate::ui::{HEIGHT, Input, Nav, Shared, WIDTH, centred, key};

const LAPS: i32 = 3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    /// The card with the pace and the controls, before the race.
    Menu,
    Racing,
    Paused,
    Finished,
}

pub struct Drive {
    seed: u64,
    pace: usize,
    race: Race,
    world: World,
    r: Renderer,
    scratch: Vec<u32>,
    /// The heading of the camera behind the car.
    camera: i32,
    stage: Stage,
    left: bool,
    right: bool,
    up: bool,
    down: bool,
    space: bool,
    /// When the race was last advanced, and the time not yet turned into
    /// steps (in 1/60000 s).
    last: u64,
    carry: u64,
    said_go: bool,
    said_speed: bool,
}

const CARD: Rect = Rect::new(WIDTH - 404 - 36, 60, 404, 520);
const PACE: Rect = Rect::new(CARD.x + 24, CARD.y + 168, CARD.w - 48, 34);
const START: Rect = Rect::new(CARD.x + 24, CARD.y + CARD.h - 24 - 40, CARD.w - 48, 40);
const OVER: Rect = Rect::new((WIDTH - 420) / 2, 170, 420, 290);

fn over_button(i: i32, of: i32) -> Rect {
    let w = (OVER.w - 48 - (of - 1) * 10) / of;
    Rect::new(OVER.x + 24 + i * (w + 10), OVER.y + OVER.h - 24 - 38, w, 38)
}

fn time_text(ticks: u32) -> String {
    let tenths = ticks as u64 * 10 / TICKS as u64;
    format!("{}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}

/// A dark rounded label over the picture.
fn pill(c: &mut Canvas, font: &Font, x: i32, y: i32, text: &str) -> i32 {
    let w = font.width(text) + 28;
    let r = Rect::new(x, y, w, 36);
    c.fill_round_rect_alpha(r, 18, Color(0x0a1022), 170);
    centred(c, font, r, text, Color(0xf4f6fb));
    w
}

fn sheet(c: &mut Canvas, r: Rect) {
    c.drop_shadow(r, 18, 24, 8, Color(0x000000), 130);
    c.fill_round_rect(r, 18, color::border());
    c.fill_round_rect(r.inset(1), 17, color::surface());
}

impl Drive {
    pub fn new(seed: u64) -> Drive {
        let race = Race::new(Pace::Calm, LAPS, seed);
        let world = World::new(&race.track);
        let camera = race.player().heading;
        Drive {
            seed,
            pace: 0,
            race,
            world,
            r: Renderer::new(WIDTH, HEIGHT),
            scratch: Vec::new(),
            camera,
            stage: Stage::Menu,
            left: false,
            right: false,
            up: false,
            down: false,
            space: false,
            last: 0,
            carry: 0,
            said_go: false,
            said_speed: false,
        }
    }

    /// A small picture of the start, for the card of the first screen.
    pub fn picture(&mut self, w: i32, h: i32) -> Vec<u32> {
        let mut r = Renderer::new(w, h);
        let mut camera = self.race.player().heading;
        let view = scene::chase(self.race.player(), &mut camera);
        scene::draw(&mut r, &self.world, &self.race, &view, &mut self.scratch);
        r.pixels
    }

    /// The player's speed on the dial.
    pub fn speed_kmh(&self) -> i32 {
        self.race.player().kmh()
    }

    pub fn frame_ms(&self) -> u64 {
        match self.stage {
            Stage::Racing => 16,
            Stage::Menu => 40,
            _ => 250,
        }
    }

    /// True when there are buttons under the pointer to light up.
    pub fn wants_pointer(&self) -> bool {
        self.stage != Stage::Racing
    }

    fn release_keys(&mut self) {
        (self.left, self.right, self.up, self.down, self.space) =
            (false, false, false, false, false);
    }

    fn reset(&mut self) {
        self.seed = self.seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        self.race = Race::new(Pace::from_index(self.pace), LAPS, self.seed);
        self.camera = self.race.player().heading;
        self.carry = 0;
        self.said_go = false;
        self.said_speed = false;
        self.release_keys();
    }

    /// Opens the screen on its start card.
    pub fn enter(&mut self, _s: &Shared) {
        self.reset();
        self.stage = Stage::Menu;
    }

    fn start(&mut self, s: &mut Shared) {
        self.reset();
        self.stage = Stage::Racing;
        self.last = s.now;
        s.say(format!("games: drive start, pace {}", self.pace));
    }

    fn pause(&mut self, s: &mut Shared) {
        if self.stage == Stage::Racing {
            self.stage = Stage::Paused;
            self.release_keys();
            s.say("games: drive paused".into());
        }
    }

    fn resume(&mut self, s: &mut Shared) {
        self.stage = Stage::Racing;
        self.last = s.now;
        s.say("games: drive resumed".into());
    }

    fn hold(&mut self, code: u32, held: bool) {
        match code {
            key::LEFT => self.left = held,
            key::RIGHT => self.right = held,
            key::UP => self.up = held,
            key::DOWN => self.down = held,
            key::SPACE => self.space = held,
            _ => {}
        }
    }

    fn tick(&mut self, s: &mut Shared) {
        if self.stage != Stage::Racing {
            return;
        }
        // Whole steps of 1/60 s for the time that passed; after a long
        // stall the race does not jump ahead.
        self.carry += s.now.saturating_sub(self.last).min(120) * TICKS as u64;
        self.last = s.now;
        let controls = Controls {
            steer: self.right as i32 - self.left as i32,
            throttle: self.up,
            reverse: self.down,
            brake: self.space,
        };
        while self.carry >= 1000 {
            self.carry -= 1000;
            self.race.step(controls);
            scene::chase(self.race.player(), &mut self.camera);
            if self.race.countdown == 0 && !self.said_go {
                self.said_go = true;
                s.say("games: drive go".into());
            }
            if !self.said_speed && self.race.player().kmh() >= 30 {
                self.said_speed = true;
                s.say("games: drive moving, 30 km/h".into());
            }
            if self.race.over() {
                self.stage = Stage::Finished;
                self.release_keys();
                s.say(format!(
                    "games: drive finished, place {} in {}",
                    self.race.place_of(PLAYER),
                    time_text(self.race.ticks)
                ));
                break;
            }
        }
    }

    pub fn input(&mut self, s: &mut Shared, i: Input) -> Option<Nav> {
        match i {
            Input::Tick => self.tick(s),
            Input::Blur => self.pause(s),
            Input::KeyUp(code) => self.hold(code, false),
            Input::Key(code) => match (self.stage, code) {
                (Stage::Racing, key::ESCAPE) => self.pause(s),
                (Stage::Racing, _) => self.hold(code, true),
                (Stage::Menu, key::ENTER) | (Stage::Finished, key::ENTER) => self.start(s),
                (Stage::Paused, key::ENTER | key::ESCAPE) => self.resume(s),
                (Stage::Menu | Stage::Finished, key::ESCAPE) => return Some(Nav::Home),
                _ => {}
            },
            Input::Up(x, y) => {
                let up = (x, y);
                match self.stage {
                    Stage::Menu => {
                        if s.clicked(Rect::new(24, 24, s.back_width(), 34), up) {
                            return Some(Nav::Home);
                        }
                        if let Some(p) = s.chosen::<3>(PACE, up) {
                            self.pace = p;
                            self.reset();
                            s.say(format!("games: drive pace {p}"));
                        }
                        if s.clicked(START, up) {
                            self.start(s);
                        }
                    }
                    Stage::Racing => {}
                    Stage::Paused => {
                        if s.clicked(over_button(0, 3), up) {
                            self.resume(s);
                        } else if s.clicked(over_button(1, 3), up) {
                            self.start(s);
                        } else if s.clicked(over_button(2, 3), up) {
                            return Some(Nav::Home);
                        }
                    }
                    Stage::Finished => {
                        if s.clicked(over_button(0, 2), up) {
                            self.start(s);
                        } else if s.clicked(over_button(1, 2), up) {
                            return Some(Nav::Home);
                        }
                    }
                }
            }
            _ => {}
        }
        None
    }

    fn view(&mut self, s: &Shared) -> View {
        let car = self.race.player();
        if self.stage == Stage::Menu {
            // Walk slowly around the cars on the grid.
            let heading = (car.heading + 0x6000 + (s.now * 2) as i32) & 0xffff;
            let back = fxf!(15.0);
            return View {
                eye: v3(
                    car.x - mul(sin(heading), back),
                    fxf!(4.6),
                    car.z - mul(cos(heading), back),
                ),
                heading,
                pitch: 2_300,
            };
        }
        let mut camera = self.camera;
        let view = scene::chase(car, &mut camera);
        View { heading: self.camera, ..view }
    }

    pub fn draw(&mut self, s: &Shared, c: &mut Canvas) {
        let view = self.view(s);
        scene::draw(&mut self.r, &self.world, &self.race, &view, &mut self.scratch);
        for y in 0..HEIGHT {
            c.put_row(0, y, &self.r.pixels[(y * WIDTH) as usize..((y + 1) * WIDTH) as usize]);
        }
        match self.stage {
            Stage::Menu => self.menu(s, c),
            Stage::Racing => self.dials(s, c),
            Stage::Paused => {
                self.dials(s, c);
                c.fill_rect_alpha(Rect::new(0, 0, WIDTH, HEIGHT), Color(0x060a16), 110);
                let r = Rect::new(OVER.x, OVER.y + 40, OVER.w, 170);
                sheet(c, r);
                centred(
                    c,
                    &s.f.medium28,
                    Rect::new(r.x, r.y + 20, r.w, 50),
                    s.t("games.drive.paused"),
                    color::foreground(),
                );
                let labels = ["games.drive.resume", "games.drive.restart", "games.back"];
                for (k, label) in labels.into_iter().enumerate() {
                    let kind = if k == 0 { ButtonKind::Primary } else { ButtonKind::Secondary };
                    let b = over_button(k as i32, 3);
                    s.button(c, Rect::new(b.x, r.bottom() - 24 - 38, b.w, 38), s.t(label), kind);
                }
            }
            Stage::Finished => {
                c.fill_rect_alpha(Rect::new(0, 0, WIDTH, HEIGHT), Color(0x060a16), 110);
                sheet(c, OVER);
                centred(
                    c,
                    &s.f.medium28,
                    Rect::new(OVER.x, OVER.y + 22, OVER.w, 50),
                    s.t("games.drive.finish"),
                    color::foreground(),
                );
                let mut buf = [0u8; 96];
                let place = format!("{}", self.race.place_of(PLAYER));
                let line = tr_fmt(s.lang, "games.drive.finish.place", &place, &mut buf);
                centred(
                    c,
                    &s.f.medium16,
                    Rect::new(OVER.x, OVER.y + 78, OVER.w, 30),
                    line,
                    color::foreground(),
                );
                let laps = &self.race.player().lap_ticks;
                let total = laps.last().copied().unwrap_or(self.race.ticks);
                let mut best = u32::MAX;
                let mut from = 0;
                for &t in laps {
                    best = best.min(t - from);
                    from = t;
                }
                for (k, (label, value)) in [("games.drive.time", total), ("games.drive.best", best)]
                    .into_iter()
                    .enumerate()
                {
                    let y = OVER.y + 128 + k as i32 * 30;
                    s.f.regular16.draw(c, OVER.x + 70, y, s.t(label), color::muted());
                    let text = time_text(value);
                    let w = s.f.medium16.width(&text);
                    s.f.medium16.draw(c, OVER.right() - 70 - w, y, &text, color::foreground());
                }
                s.button(c, over_button(0, 2), s.t("games.drive.again"), ButtonKind::Primary);
                s.button(c, over_button(1, 2), s.t("games.back"), ButtonKind::Secondary);
            }
        }
    }

    fn menu(&self, s: &Shared, c: &mut Canvas) {
        s.back_button(c, Rect::new(24, 24, s.back_width(), 34));
        sheet(c, CARD);
        let x = CARD.x + 24;
        s.f.medium28.draw(c, x, CARD.y + 54, s.t("games.drive"), color::foreground());
        s.f.regular14.draw_wrapped(
            c,
            x,
            CARD.y + 84,
            CARD.w - 48,
            20,
            s.t("games.drive.about"),
            color::muted(),
        );
        s.f.medium14.draw(c, x, PACE.y - 10, s.t("games.drive.pace"), color::muted());
        let paces = [
            s.t("games.drive.pace.calm"),
            s.t("games.drive.pace.steady"),
            s.t("games.drive.pace.quick"),
        ];
        s.choice(c, PACE, paces, self.pace);
        s.f.medium14.draw(c, x, PACE.bottom() + 36, s.t("games.drive.keys"), color::muted());
        let lines = [
            "games.drive.keys.steer",
            "games.drive.keys.go",
            "games.drive.keys.reverse",
            "games.drive.keys.brake",
            "games.drive.keys.pause",
            "games.drive.laps",
        ];
        for (k, line) in lines.into_iter().enumerate() {
            let y = PACE.bottom() + 64 + k as i32 * 26;
            c.fill_circle(x + 4, y - 5, 3, color::primary());
            s.f.regular14.draw(c, x + 18, y, s.t(line), color::foreground());
        }
        s.button(c, START, s.t("games.drive.start"), ButtonKind::Primary);
    }

    fn dials(&self, s: &Shared, c: &mut Canvas) {
        let race = &self.race;
        let lap = format!("{} {}/{}", s.t("games.drive.lap"), race.lap_of(PLAYER), race.laps);
        pill(c, &s.f.medium16, 20, 20, &lap);
        let place =
            format!("{} {}/{}", s.t("games.drive.place"), race.place_of(PLAYER), race.cars.len());
        let w = s.f.medium16.width(&place) + 28;
        pill(c, &s.f.medium16, WIDTH - 20 - w, 20, &place);
        let time = time_text(race.ticks);
        let w = s.f.medium16.width("0:00.0") + 28;
        pill(c, &s.f.medium16, (WIDTH - w) / 2, 20, &time);

        // The speed, bottom right.
        let dial = Rect::new(WIDTH - 20 - 170, HEIGHT - 20 - 84, 170, 84);
        c.fill_round_rect_alpha(dial, 20, Color(0x0a1022), 170);
        let speed = format!("{}", race.player().kmh());
        let w = s.f.medium44.width(&speed);
        s.f.medium44.draw(c, dial.right() - 70 - w, dial.y + 60, &speed, Color(0xf4f6fb));
        s.f.medium14.draw(
            c,
            dial.right() - 60,
            dial.y + 60,
            s.t("games.drive.kmh"),
            Color(0xaab6d0),
        );

        // The road from above, bottom left, with every car on it.
        let map = Rect::new(20, HEIGHT - 20 - 150, 170, 150);
        c.fill_round_rect_alpha(map, 20, Color(0x0a1022), 170);
        let spot = |x: i32, z: i32| {
            // The road spans about 470 m by 370 m.
            let px = map.x + 18 + ((x >> 16) + 250) * 134 / 470;
            let py = map.bottom() - 20 - ((z >> 16) + 140) * 134 / 470;
            (px, py)
        };
        for p in &race.track.pts {
            let (x, y) = spot(p.x, p.z);
            c.fill_rect(Rect::new(x - 1, y - 1, 3, 3), Color(0x7f8db0));
        }
        for (i, car) in race.cars.iter().enumerate() {
            let (x, y) = spot(car.x, car.z);
            if i == PLAYER {
                c.fill_circle(x, y, 6, Color(0xffffff));
            }
            c.fill_circle(x, y, 4, Color(CAR_COLOURS[i]));
        }

        // The count before the start, then "Go!".
        if race.countdown > 0 {
            let n = (race.countdown + TICKS - 1) / TICKS;
            if n <= 3 {
                let digit = [b'0' + n as u8];
                let text = core::str::from_utf8(&digit).unwrap_or("");
                let f = &s.f.clock112;
                let x = (WIDTH - f.width(text)) / 2;
                f.draw(c, x + 3, 263, text, Color(0x0a1022));
                f.draw(c, x, 260, text, Color(0xffffff));
            }
        } else if race.ticks < TICKS as u32 {
            let text = s.t("games.drive.go");
            let f = &s.f.medium44;
            let x = (WIDTH - f.width(text)) / 2;
            f.draw(c, x + 2, 242, text, Color(0x0a1022));
            f.draw(c, x, 240, text, Color(0xffffff));
        }
    }
}
