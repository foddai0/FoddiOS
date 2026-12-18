//! The Games app as a program without a screen of its own: it takes
//! pointer, key and clock events and draws itself on a canvas. The app in
//! `apps/games` connects it to the display server; the tests and the
//! preview tool drive it on the host.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Color, Font, Rect, icon, icons};
use foddi_locale::{Lang, tr};

use crate::art::Pieces;
use crate::drive::Drive;
use crate::fixed::Rng;
use crate::tables::{ChessTable, DraughtsTable};

/// The size of the app's window.
pub const WIDTH: i32 = 1000;
pub const HEIGHT: i32 = 640;

/// Key codes, as the display server sends them.
pub mod key {
    pub use foddi_keymap::code::{DOWN, ENTER, ESCAPE, LEFT, RIGHT, UP};
    pub const SPACE: u32 = ' ' as u32;
}

/// What happened, in window coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    Move(i32, i32),
    Down(i32, i32),
    Up(i32, i32),
    /// The pointer left the window.
    Leave,
    Key(u32),
    KeyUp(u32),
    /// The window lost the keyboard.
    Blur,
    /// Time passed (see [`App::frame_ms`]).
    Tick,
}

/// What every screen shares: language, fonts, pieces, the pointer and the
/// clock.
pub struct Shared {
    pub lang: Lang,
    pub f: Fonts,
    pub big: Pieces,
    pub small: Pieces,
    pub tiny: Pieces,
    pub x: i32,
    pub y: i32,
    /// Where the button went down, while it is down.
    pub press: Option<(i32, i32)>,
    /// Milliseconds, from `clock`.
    pub now: u64,
    pub clock: fn() -> u64,
    pub rng: Rng,
    /// Lines for the system log, taken by the app (the boot tests wait
    /// for them).
    pub log: Vec<String>,
}

impl Shared {
    pub fn t(&self, key: &'static str) -> &'static str {
        tr(self.lang, key)
    }

    pub fn say(&mut self, line: String) {
        self.log.push(line);
    }

    pub fn state(&self, r: Rect) -> State {
        match (r.contains(self.x, self.y), self.press) {
            (true, Some((px, py))) if r.contains(px, py) => State::Pressed,
            (true, None) => State::Hover,
            _ => State::Normal,
        }
    }

    /// True if a press that began in `r` was released in it at `up`.
    pub fn clicked(&self, r: Rect, up: (i32, i32)) -> bool {
        r.contains(up.0, up.1) && self.press.is_some_and(|(x, y)| r.contains(x, y))
    }

    pub fn button(&self, c: &mut Canvas, r: Rect, label: &str, kind: ButtonKind) {
        ui::button(c, &self.f.medium14, r, label, kind, self.state(r));
    }

    /// The "back to the games" button of every game.
    pub fn back_button(&self, c: &mut Canvas, r: Rect) {
        let state = self.state(r);
        let fill = match state {
            State::Hover => color::control_hover(),
            State::Pressed => color::control_pressed(),
            _ => color::surface(),
        };
        c.fill_round_rect(r, 8, color::control_border());
        c.fill_round_rect(r.inset(1), 7, fill);
        icon::draw(c, icons::ARROW_LEFT, r.x + 10, r.y + (r.h - 16) / 2, 16, color::foreground());
        self.f.medium14.draw_centered_v(
            c,
            r.x + 34,
            r.y,
            r.h,
            self.t("games.back"),
            color::foreground(),
        );
    }

    pub fn back_width(&self) -> i32 {
        34 + self.f.medium14.width(self.t("games.back")) + 14
    }

    /// A choice of N labels; returns the rectangle for hit tests.
    pub fn choice<const N: usize>(
        &self,
        c: &mut Canvas,
        r: Rect,
        labels: [&str; N],
        selected: usize,
    ) {
        let hover = ui::segments::<N>(r).iter().position(|s| s.contains(self.x, self.y));
        ui::segmented(c, &self.f.medium14, r, labels, selected, hover);
    }

    /// Which segment of a choice a click hit.
    pub fn chosen<const N: usize>(&self, r: Rect, up: (i32, i32)) -> Option<usize> {
        ui::segments::<N>(r).iter().position(|s| self.clicked(*s, up))
    }

    pub fn levels(&self) -> [&'static str; 3] {
        [self.t("games.level.easy"), self.t("games.level.medium"), self.t("games.level.hard")]
    }
}

/// Text centred in a rectangle.
pub fn centred(c: &mut Canvas, font: &Font, r: Rect, text: &str, colour: Color) {
    font.draw_centered_v(c, r.x + (r.w - font.width(text)) / 2, r.y, r.h, text, colour);
}

/// Where a screen sends the app.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Nav {
    Home,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Screen {
    Home,
    Chess,
    Draughts,
    Drive,
}

pub struct App {
    pub s: Shared,
    pub screen: Screen,
    chess: ChessTable,
    draughts: DraughtsTable,
    drive: Drive,
    /// The picture of the drive on its card.
    thumb: Vec<u32>,
}

const CARD_W: i32 = 296;
const CARD_H: i32 = 452;
const CARD_Y: i32 = 136;
const THUMB_W: i32 = CARD_W - 32;
const THUMB_H: i32 = 200;

fn card(i: usize) -> Rect {
    Rect::new(40 + i as i32 * (CARD_W + 16), CARD_Y, CARD_W, CARD_H)
}

fn card_button(i: usize) -> Rect {
    let r = card(i);
    Rect::new(r.x + 16, r.bottom() - 16 - 36, r.w - 32, 36)
}

const GAMES: [(Screen, &str, &str); 3] = [
    (Screen::Chess, "games.chess", "games.chess.about"),
    (Screen::Draughts, "games.draughts", "games.draughts.about"),
    (Screen::Drive, "games.drive", "games.drive.about"),
];

impl App {
    /// `clock` gives milliseconds that only grow; `seed` makes each start
    /// play differently.
    pub fn new(lang: Lang, clock: fn() -> u64, seed: u64) -> App {
        let s = Shared {
            lang,
            f: Fonts::load(),
            big: Pieces::new(crate::tables::SQUARE),
            small: Pieces::new(THUMB_H / 8),
            tiny: Pieces::new(24),
            x: -1,
            y: -1,
            press: None,
            now: clock(),
            clock,
            rng: Rng::new(seed),
            log: Vec::new(),
        };
        let mut drive = Drive::new(seed);
        let thumb = drive.picture(THUMB_W, THUMB_H);
        let mut app = App {
            s,
            screen: Screen::Home,
            chess: ChessTable::new(),
            draughts: DraughtsTable::new(),
            drive,
            thumb,
        };
        app.s.say("games: home".into());
        app
    }

    /// Milliseconds until the next [`Input::Tick`] the app wants, if it
    /// is animating.
    pub fn frame_ms(&self) -> Option<u64> {
        match self.screen {
            Screen::Home => None,
            Screen::Chess => self.chess.busy().then_some(16),
            Screen::Draughts => self.draughts.busy().then_some(16),
            Screen::Drive => Some(self.drive.frame_ms()),
        }
    }

    /// Handles an event. Returns true if the window must be drawn again.
    pub fn input(&mut self, i: Input) -> bool {
        self.s.now = (self.s.clock)();
        match i {
            Input::Move(x, y) => (self.s.x, self.s.y) = (x, y),
            Input::Down(x, y) => {
                (self.s.x, self.s.y) = (x, y);
                self.s.press = Some((x, y));
            }
            Input::Leave => (self.s.x, self.s.y) = (-1, -1),
            _ => {}
        }
        let nav = match self.screen {
            Screen::Home => {
                if let Input::Up(x, y) = i {
                    for (k, game) in GAMES.iter().enumerate() {
                        if self.s.clicked(card(k), (x, y)) {
                            self.open(game.0);
                        }
                    }
                }
                None
            }
            Screen::Chess => self.chess.input(&mut self.s, i),
            Screen::Draughts => self.draughts.input(&mut self.s, i),
            Screen::Drive => self.drive.input(&mut self.s, i),
        };
        if let Input::Up(..) = i {
            self.s.press = None;
        }
        if nav == Some(Nav::Home) {
            self.screen = Screen::Home;
            self.s.say("games: home".into());
        }
        // The drive draws only on ticks; the rest on anything.
        !(self.screen == Screen::Drive
            && matches!(i, Input::Move(..))
            && !self.drive.wants_pointer())
    }

    pub fn open(&mut self, screen: Screen) {
        self.screen = screen;
        let name = match screen {
            Screen::Home => "home",
            Screen::Chess => "chess",
            Screen::Draughts => "draughts",
            Screen::Drive => {
                self.drive.enter(&self.s);
                "drive"
            }
        };
        self.s.say(format!("games: {name}"));
    }

    pub fn draw(&mut self, c: &mut Canvas) {
        match self.screen {
            Screen::Home => self.home(c),
            Screen::Chess => self.chess.draw(&self.s, c),
            Screen::Draughts => self.draughts.draw(&self.s, c),
            Screen::Drive => self.drive.draw(&self.s, c),
        }
    }

    fn home(&self, c: &mut Canvas) {
        let s = &self.s;
        c.fill_rect(Rect::new(0, 0, WIDTH, HEIGHT), color::canvas());
        s.f.medium28.draw(c, 40, 72, s.t("games.title"), color::foreground());
        s.f.regular16.draw(c, 40, 104, s.t("games.subtitle"), color::muted());
        for (k, &(screen, name, about)) in GAMES.iter().enumerate() {
            let r = card(k);
            let hover = r.contains(s.x, s.y);
            c.fill_round_rect(r, 16, if hover { color::primary() } else { color::border() });
            c.fill_round_rect(
                r.inset(1),
                15,
                if hover { color::card_hover() } else { color::surface() },
            );
            let art = Rect::new(r.x + 16, r.y + 16, THUMB_W, THUMB_H);
            match screen {
                Screen::Chess => {
                    let g = crate::chess::Position::start();
                    crate::tables::little_board(
                        c,
                        art,
                        |file, rank| {
                            let p = g.at(file, 7 - rank);
                            (p != 0)
                                .then(|| (crate::chess::kind_of(p), crate::chess::color_of(p) == 0))
                        },
                        &s.small,
                        true,
                    );
                }
                Screen::Draughts => {
                    let b = crate::draughts::Board::start();
                    crate::tables::little_board(
                        c,
                        art,
                        |col, row| {
                            let p = b.cells[(row * 8 + col) as usize];
                            (p != 0).then(|| (0, crate::draughts::color_of(p) == 0))
                        },
                        &s.small,
                        false,
                    );
                }
                _ => {
                    for y in 0..THUMB_H {
                        let row = &self.thumb[(y * THUMB_W) as usize..((y + 1) * THUMB_W) as usize];
                        c.put_row(art.x, art.y + y, row);
                    }
                }
            }
            // Round the picture's corners into the card.
            let bg = if hover { color::card_hover() } else { color::surface() };
            c.stroke_round_rect(art.inset(-3), 13, 3, bg);
            s.f.medium20.draw(c, r.x + 16, art.bottom() + 40, s.t(name), color::foreground());
            s.f.regular14.draw_wrapped(
                c,
                r.x + 16,
                art.bottom() + 68,
                r.w - 32,
                20,
                s.t(about),
                color::muted(),
            );
            let b = card_button(k);
            let state = if hover { State::Hover } else { State::Normal };
            ui::button(c, &s.f.medium14, b, s.t("games.play"), ButtonKind::Primary, state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        static NOW: Cell<u64> = const { Cell::new(5_000) };
    }

    fn clock() -> u64 {
        NOW.with(|n| n.get())
    }

    struct Player {
        app: App,
        pixels: Vec<u32>,
        log: Vec<String>,
    }

    impl Player {
        fn new() -> Player {
            let app = App::new(Lang::Italian, clock, 11);
            Player { app, pixels: alloc::vec![0; (WIDTH * HEIGHT) as usize], log: Vec::new() }
        }
        fn draw(&mut self) {
            let mut c = Canvas::new(&mut self.pixels, WIDTH, HEIGHT, WIDTH as usize);
            self.app.draw(&mut c);
            self.log.append(&mut self.app.s.log);
        }
        fn click(&mut self, x: i32, y: i32) {
            for i in [Input::Move(x, y), Input::Down(x, y), Input::Up(x, y)] {
                self.app.input(i);
            }
            self.draw();
        }
        fn square(&mut self, col: i32, row: i32) {
            self.click(48 + col * 68 + 34, 48 + row * 68 + 34);
        }
        fn wait(&mut self, ms: u64) {
            for _ in 0..ms / 16 {
                NOW.with(|n| n.set(n.get() + 16));
                self.app.input(Input::Tick);
            }
            self.draw();
        }
        fn said(&self, text: &str) -> bool {
            self.log.iter().any(|l| l.contains(text))
        }
        fn pixel(&self, x: i32, y: i32) -> u32 {
            self.pixels[(y * WIDTH + x) as usize] & 0xffffff
        }
    }

    #[test]
    fn a_game_of_chess_against_the_computer() {
        let mut p = Player::new();
        p.draw();
        assert_eq!(p.app.frame_ms(), None, "the first screen stands still");
        p.click(150, 300);
        assert_eq!(p.app.screen, Screen::Chess);
        // e2 to e4: pick the pawn, then its square two ahead.
        p.square(4, 6);
        assert_ne!(p.pixel(48 + 4 * 68 + 34, 48 + 4 * 68 + 34), 0xc8d5e8, "a dot on e4");
        p.square(4, 4);
        assert!(p.said("games: chess e2e4"));
        assert!(p.app.frame_ms().is_some(), "the piece slides, the computer thinks");
        p.wait(1500);
        assert!(p.said("games: chess reply "), "{:?}", p.log);
        assert_eq!(p.app.frame_ms(), None);
        // A click on an empty square or on the other side's piece does nothing.
        p.square(4, 3);
        p.square(0, 0);
        assert_eq!(p.log.iter().filter(|l| l.contains("games: chess ")).count(), 2);
        // Undo takes back both moves; playing black lets the computer start.
        p.click(880, 338);
        assert!(p.said("games: chess undo, 0 moves"));
        p.click(880, 283);
        assert!(p.said("games: chess new game, side 1"));
        p.wait(1500);
        assert_eq!(p.log.iter().filter(|l| l.contains("chess reply")).count(), 2);
        // Black is at the bottom now: its e-pawn is in display column 3.
        p.square(3, 6);
        p.square(3, 4);
        assert!(p.said("games: chess e7e5"), "{:?}", p.log);
        p.app.input(Input::Key(key::ESCAPE));
        assert_eq!(p.app.screen, Screen::Home);
    }

    #[test]
    fn a_game_of_draughts_against_the_computer() {
        let mut p = Player::new();
        p.click(500, 300);
        assert_eq!(p.app.screen, Screen::Draughts);
        p.square(1, 5);
        p.square(2, 4);
        assert!(p.said("games: draughts 41-34"), "{:?}", p.log);
        p.wait(1500);
        assert!(p.said("games: draughts reply "));
        // Both sides keep playing legal moves through the clicks: let the
        // first legal move be clicked a few times.
        p.click(710, 213);
        assert!(p.said("games: draughts level 0"));
        p.click(725, 338);
        assert!(p.said("games: draughts new game"));
        p.click(660, 61);
        assert_eq!(p.app.screen, Screen::Home);
    }

    #[test]
    fn a_drive_with_the_keys_held() {
        let mut p = Player::new();
        p.click(800, 300);
        assert_eq!(p.app.screen, Screen::Drive);
        p.wait(200);
        // The start card is on the right; Enter starts.
        p.app.input(Input::Key(key::ENTER));
        p.app.input(Input::Key(key::UP));
        p.wait(3000);
        assert!(p.said("games: drive start, pace 0"));
        assert!(!p.said("games: drive go"), "still counting down");
        p.wait(4000);
        assert!(p.said("games: drive go"));
        assert!(p.said("games: drive moving, 30 km/h"), "{:?}", p.log);
        // Releasing the key and braking stops the car.
        p.app.input(Input::KeyUp(key::UP));
        p.app.input(Input::Key(key::SPACE));
        p.wait(4000);
        assert_eq!(p.app.drive.speed_kmh(), 0);
        // Losing the keyboard pauses and lets every key go.
        p.app.input(Input::Blur);
        assert!(
            p.said("games: drive paused") || {
                p.draw();
                p.said("games: drive paused")
            }
        );
        p.app.input(Input::Key(key::ENTER));
        p.wait(1000);
        assert_eq!(p.app.drive.speed_kmh(), 0, "the brake is no longer held, nor the throttle");
        p.app.input(Input::Key(key::ESCAPE));
        p.app.input(Input::Up(0, 0));
        p.draw();
        assert!(p.said("games: drive paused"));
    }
}
