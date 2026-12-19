//! The two board games' screens: the board on the left, the game's
//! controls on the right.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use foddi_gfx::ui::{self, ButtonKind, color};
use foddi_gfx::{Canvas, Color, Rect};

use crate::art::Pieces;
use crate::chess;
use crate::draughts;
use crate::ui::{HEIGHT, Input, Nav, Shared, WIDTH, centred, key};

/// The side of a square of the board.
pub const SQUARE: i32 = 68;
const BOARD_X: i32 = 48;
const BOARD_Y: i32 = 48;
const LIGHT: Color = Color(0xc8d5e8);
const DARK: Color = Color(0x4f74ad);
const FRAME: Color = Color(0x16203a);
const FRAME_TEXT: Color = Color(0x8fa3c8);
const MARK_LAST: Color = Color(0xf2cf63);
const MARK_PICK: Color = Color(0x7ddcff);
const MARK_DANGER: Color = Color(0xef4444);

const PANEL_X: i32 = 648;
const PANEL_W: i32 = 308;
/// How long a piece takes to slide to its square, and how long the
/// computer waits before it thinks (so its "thinking" line is seen).
const SLIDE_MS: u64 = 170;
const THINK_DELAY_MS: u64 = 220;
/// The longest the computer thinks about a move.
const THINK_LIMIT_MS: u64 = 2500;

/// The rectangle of the square in display column `col` and row `row`.
fn cell(col: i32, row: i32) -> Rect {
    Rect::new(BOARD_X + col * SQUARE, BOARD_Y + row * SQUARE, SQUARE, SQUARE)
}

fn cell_at(x: i32, y: i32) -> Option<(i32, i32)> {
    let board = Rect::new(BOARD_X, BOARD_Y, 8 * SQUARE, 8 * SQUARE);
    board.contains(x, y).then(|| ((x - BOARD_X) / SQUARE, (y - BOARD_Y) / SQUARE))
}

/// The board's frame and squares; `dark_corner` is true when the bottom
/// right square is dark (draughts).
fn board(c: &mut Canvas, dark_corner: bool) {
    c.fill_rect(Rect::new(0, 0, WIDTH, HEIGHT), color::canvas());
    c.fill_round_rect(
        Rect::new(BOARD_X - 22, BOARD_Y - 22, 8 * SQUARE + 44, 8 * SQUARE + 44),
        14,
        FRAME,
    );
    for row in 0..8 {
        for col in 0..8 {
            let dark = ((row + col) % 2 == 0) == dark_corner;
            c.fill_rect(cell(col, row), if dark { DARK } else { LIGHT });
        }
    }
}

fn mark(c: &mut Canvas, r: Rect, colour: Color, alpha: u32) {
    c.fill_rect_alpha(r, colour, alpha);
}

/// A dot on a square a piece can go to; a ring if it captures there.
fn target(c: &mut Canvas, r: Rect, capture: bool) {
    let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
    if capture {
        let ring = Rect::new(r.x + 4, r.y + 4, r.w - 8, r.h - 8);
        c.stroke_round_rect(ring, ring.w / 2, 5, Color(0x12203c));
    } else {
        c.fill_round_rect_alpha(Rect::new(cx - 11, cy - 11, 22, 22), 11, Color(0x0b1730), 110);
    }
}

/// A small board for the cards of the first screen.
pub fn little_board(
    c: &mut Canvas,
    area: Rect,
    at: impl Fn(u8, u8) -> Option<(u8, bool)>,
    pieces: &Pieces,
    chess_board: bool,
) {
    c.fill_rect(area, FRAME);
    let n = pieces.size;
    let (x0, y0) = (area.x + (area.w - 8 * n) / 2, area.y + (area.h - 8 * n) / 2);
    for row in 0..8 {
        for col in 0..8 {
            let dark = ((row + col) % 2 == 0) != chess_board;
            let r = Rect::new(x0 + col * n, y0 + row * n, n, n);
            c.fill_rect(r, if dark { DARK } else { LIGHT });
            if let Some((kind, white)) = at(col as u8, row as u8) {
                if chess_board {
                    pieces.chess(c, r.x, r.y, kind, white, 255);
                } else {
                    pieces.disc(c, r.x, r.y, white, false);
                }
            }
        }
    }
}

/// A piece on its way from one place on the screen to another.
struct Slide {
    stops: Vec<(i32, i32)>,
    start: u64,
    /// The square it lands on (not drawn until it gets there).
    lands: u8,
    kind: u8,
    white: bool,
}

impl Slide {
    fn done(&self, now: u64) -> bool {
        now >= self.start + SLIDE_MS * (self.stops.len() as u64 - 1)
    }

    fn at(&self, now: u64) -> (i32, i32) {
        let t = now.saturating_sub(self.start);
        let hop = ((t / SLIDE_MS) as usize).min(self.stops.len() - 2);
        let f = ((t - hop as u64 * SLIDE_MS).min(SLIDE_MS) * 256 / SLIDE_MS) as i32;
        // Ease in and out.
        let f = f * f * (768 - 2 * f) / 65536;
        let (a, b) = (self.stops[hop], self.stops[hop + 1]);
        (a.0 + (b.0 - a.0) * f / 256, a.1 + (b.1 - a.1) * f / 256)
    }
}

/// The controls both games share, on the right of the board.
struct Panel;

impl Panel {
    fn back(s: &Shared) -> Rect {
        Rect::new(PANEL_X, 44, s.back_width(), 34)
    }
    const LEVEL: Rect = Rect::new(PANEL_X, 196, PANEL_W, 34);
    const SIDE: Rect = Rect::new(PANEL_X, 266, PANEL_W, 34);
    const NEW: Rect = Rect::new(PANEL_X, 320, 150, 36);
    const UNDO: Rect = Rect::new(PANEL_X + 158, 320, 150, 36);

    fn draw(
        s: &Shared,
        c: &mut Canvas,
        title: &str,
        status: &str,
        alert: bool,
        level: usize,
        side: usize,
    ) {
        ui::panel(c, Rect::new(PANEL_X - 20, 26, PANEL_W + 40, HEIGHT - 52));
        s.back_button(c, Panel::back(s));
        s.f.medium28.draw(c, PANEL_X, 124, title, color::foreground());
        let tone = if alert { color::warning() } else { color::muted() };
        s.f.regular16.draw(c, PANEL_X, 152, status, tone);
        s.f.medium14.draw(c, PANEL_X, 186, s.t("games.level"), color::muted());
        s.choice(c, Panel::LEVEL, s.levels(), level);
        s.f.medium14.draw(c, PANEL_X, 256, s.t("games.side"), color::muted());
        s.choice(c, Panel::SIDE, [s.t("games.side.white"), s.t("games.side.black")], side);
        s.button(c, Panel::NEW, s.t("games.new"), ButtonKind::Primary);
        s.button(c, Panel::UNDO, s.t("games.undo"), ButtonKind::Secondary);
    }
}

/// The card over the board when the game is over.
fn verdict(s: &Shared, c: &mut Canvas, how: &str, who: &str) {
    let r = Rect::new(BOARD_X + 4 * SQUARE - 210, BOARD_Y + 4 * SQUARE - 52, 420, 104);
    c.drop_shadow(r, 16, 18, 6, Color(0x000000), 120);
    c.fill_round_rect(r, 16, color::border());
    c.fill_round_rect(r.inset(1), 15, color::surface());
    if who.is_empty() {
        centred(c, &s.f.medium16, r, how, color::foreground());
    } else {
        centred(c, &s.f.medium20, Rect::new(r.x, r.y + 14, r.w, 40), who, color::foreground());
        centred(c, &s.f.regular14, Rect::new(r.x, r.y + 54, r.w, 30), how, color::muted());
    }
}

// ---- chess -------------------------------------------------------------

pub struct ChessTable {
    game: chess::Game,
    human: u8,
    level: usize,
    picked: Option<u8>,
    /// The legal moves of the picked piece.
    targets: Vec<chess::Move>,
    /// A pawn waiting for the choice of what it becomes: from, to.
    promoting: Option<(u8, u8)>,
    think_at: Option<u64>,
    slide: Option<Slide>,
    status: chess::Status,
    notes: Vec<String>,
}

const PROMOTIONS: [u8; 4] = [chess::QUEEN, chess::ROOK, chess::BISHOP, chess::KNIGHT];

fn promotion_card() -> Rect {
    Rect::new(
        BOARD_X + 4 * SQUARE - 2 * SQUARE - 20,
        BOARD_Y + 4 * SQUARE - 70,
        4 * SQUARE + 40,
        140,
    )
}

fn promotion_choice(i: usize) -> Rect {
    let r = promotion_card();
    Rect::new(r.x + 20 + i as i32 * SQUARE, r.y + 52, SQUARE, SQUARE)
}

impl Default for ChessTable {
    fn default() -> ChessTable {
        ChessTable::new()
    }
}

impl ChessTable {
    pub fn new() -> ChessTable {
        ChessTable {
            game: chess::Game::new(),
            human: chess::WHITE,
            level: 1,
            picked: None,
            targets: Vec::new(),
            promoting: None,
            think_at: None,
            slide: None,
            status: chess::Status::Playing,
            notes: Vec::new(),
        }
    }

    pub fn busy(&self) -> bool {
        self.slide.is_some() || self.think_at.is_some()
    }

    fn restart(&mut self, s: &Shared, human: u8) {
        let level = self.level;
        *self = ChessTable::new();
        self.level = level;
        self.human = human;
        if human == chess::BLACK {
            self.think_at = Some(s.now + THINK_DELAY_MS);
        }
    }

    /// Display column and row of a square.
    fn place(&self, sq: u8) -> (i32, i32) {
        let (file, rank) = (chess::file_of(sq) as i32, chess::rank_of(sq) as i32);
        if self.human == chess::WHITE { (file, 7 - rank) } else { (7 - file, rank) }
    }

    fn square(&self, col: i32, row: i32) -> u8 {
        if self.human == chess::WHITE {
            chess::sq(col as u8, 7 - row as u8)
        } else {
            chess::sq(7 - col as u8, row as u8)
        }
    }

    fn play(&mut self, s: &mut Shared, m: chess::Move, who: &str) {
        let letters: Vec<char> = s.t("games.chess.letters").chars().collect();
        let letters: [char; 5] = core::array::from_fn(|i| *letters.get(i).unwrap_or(&'?'));
        let mut out = [0u8; 16];
        let n = self.game.notation(m, &letters, &mut out);
        self.notes.push(String::from_utf8_lossy(&out[..n]).into_owned());
        let p = self.game.pos.board[m.from as usize];
        let (a, b) = (self.place(m.from), self.place(m.to));
        self.slide = Some(Slide {
            stops: alloc::vec![
                (cell(a.0, a.1).x, cell(a.0, a.1).y),
                (cell(b.0, b.1).x, cell(b.0, b.1).y)
            ],
            start: s.now,
            lands: m.to,
            kind: if m.promo != 0 { m.promo } else { chess::kind_of(p) },
            white: chess::color_of(p) == chess::WHITE,
        });
        self.game.play(m);
        self.picked = None;
        self.targets.clear();
        self.promoting = None;
        self.status = self.game.status();
        let mut text = [0u8; 5];
        let len = m.write(&mut text);
        s.say(format!("games: chess {who}{}", core::str::from_utf8(&text[..len]).unwrap_or("")));
        if self.status != chess::Status::Playing {
            s.say(format!("games: chess over {:?}", self.status));
            self.think_at = None;
        } else if self.game.pos.side != self.human {
            self.think_at = Some(s.now + THINK_DELAY_MS);
        }
    }

    fn undo(&mut self) {
        self.think_at = None;
        self.slide = None;
        self.picked = None;
        self.targets.clear();
        self.promoting = None;
        // Back to the player's last turn.
        while self.game.undo().is_some() {
            self.notes.pop();
            if self.game.pos.side == self.human {
                break;
            }
        }
        self.status = self.game.status();
    }

    pub fn input(&mut self, s: &mut Shared, i: Input) -> Option<Nav> {
        match i {
            Input::Tick => {
                if self.slide.as_ref().is_some_and(|sl| sl.done(s.now)) {
                    self.slide = None;
                }
                if self.slide.is_none() && self.think_at.is_some_and(|t| s.now >= t) {
                    self.think_at = None;
                    let (clock, start) = (s.clock, s.now);
                    let level = chess::LEVELS[self.level];
                    let m = chess::best_move(&mut self.game, level, &mut s.rng, &mut || {
                        clock() > start + THINK_LIMIT_MS
                    });
                    s.now = clock();
                    if let Some(m) = m {
                        self.play(s, m, "reply ");
                    }
                }
            }
            Input::Key(key::ESCAPE) => return Some(Nav::Home),
            Input::Down(x, y) => self.press(s, x, y),
            Input::Up(x, y) => {
                let up = (x, y);
                if s.clicked(Panel::back(s), up) {
                    return Some(Nav::Home);
                }
                if let Some(l) = s.chosen::<3>(Panel::LEVEL, up) {
                    self.level = l;
                    s.say(format!("games: chess level {l}"));
                }
                if let Some(side) = s.chosen::<2>(Panel::SIDE, up)
                    && side as u8 != self.human
                {
                    self.restart(s, side as u8);
                    s.say(format!("games: chess new game, side {side}"));
                }
                if s.clicked(Panel::NEW, up) {
                    self.restart(s, self.human);
                    s.say("games: chess new game".into());
                }
                if s.clicked(Panel::UNDO, up) {
                    self.undo();
                    s.say(format!("games: chess undo, {} moves", self.game.move_count()));
                }
            }
            _ => {}
        }
        None
    }

    fn press(&mut self, s: &mut Shared, x: i32, y: i32) {
        if self.status != chess::Status::Playing || self.busy() || self.game.pos.side != self.human
        {
            return;
        }
        if let Some((from, to)) = self.promoting {
            let pick = (0..4).find(|&k| promotion_choice(k).contains(x, y));
            self.promoting = None;
            if let Some(k) = pick
                && let Some(&m) = self
                    .targets
                    .iter()
                    .find(|m| m.from == from && m.to == to && m.promo == PROMOTIONS[k])
            {
                self.play(s, m, "");
            }
            return;
        }
        let Some((col, row)) = cell_at(x, y) else { return };
        let sq = self.square(col, row);
        if let Some(&m) = self.targets.iter().find(|m| m.to == sq) {
            if m.promo != 0 {
                self.promoting = Some((m.from, m.to));
            } else {
                self.play(s, m, "");
            }
            return;
        }
        let p = self.game.pos.board[sq as usize];
        if p != chess::EMPTY && chess::color_of(p) == self.human && self.picked != Some(sq) {
            self.picked = Some(sq);
            self.targets = self.game.legal_moves().into_iter().filter(|m| m.from == sq).collect();
        } else {
            self.picked = None;
            self.targets.clear();
        }
    }

    pub fn draw(&self, s: &Shared, c: &mut Canvas) {
        board(c, false);
        let pos = &self.game.pos;
        // File letters and rank numbers on the frame.
        for k in 0..8 {
            let (file, rank) = if self.human == chess::WHITE { (k, 7 - k) } else { (7 - k, k) };
            let letter = [b'a' + file as u8];
            let digit = [b'1' + rank as u8];
            let f = &s.f.medium14;
            centred(
                c,
                f,
                Rect::new(BOARD_X + k * SQUARE, BOARD_Y + 8 * SQUARE, SQUARE, 22),
                core::str::from_utf8(&letter).unwrap_or(""),
                FRAME_TEXT,
            );
            centred(
                c,
                f,
                Rect::new(BOARD_X - 22, BOARD_Y + k * SQUARE, 22, SQUARE),
                core::str::from_utf8(&digit).unwrap_or(""),
                FRAME_TEXT,
            );
        }
        let rect = |sq: u8| {
            let (col, row) = self.place(sq);
            cell(col, row)
        };
        if let Some(m) = self.game.last_move() {
            mark(c, rect(m.from), MARK_LAST, 90);
            mark(c, rect(m.to), MARK_LAST, 120);
        }
        if let Some(sq) = self.picked {
            mark(c, rect(sq), MARK_PICK, 130);
        }
        if self.status == chess::Status::Playing && pos.in_check()
            || self.status == chess::Status::Checkmate
        {
            mark(c, rect(pos.king_square(pos.side)), MARK_DANGER, 150);
        }
        let hidden = self.slide.as_ref().map(|sl| sl.lands);
        for sq in 0..128u8 {
            if sq & 0x88 != 0 || Some(sq) == hidden {
                continue;
            }
            let p = pos.board[sq as usize];
            if p != chess::EMPTY {
                let r = rect(sq);
                s.big.chess(
                    c,
                    r.x,
                    r.y,
                    chess::kind_of(p),
                    chess::color_of(p) == chess::WHITE,
                    255,
                );
            }
        }
        for m in &self.targets {
            if m.promo == 0 || m.promo == chess::QUEEN {
                target(c, rect(m.to), m.is_capture());
            }
        }
        if let Some(sl) = &self.slide {
            let (x, y) = sl.at(s.now);
            s.big.chess(c, x, y, sl.kind, sl.white, 255);
        }

        use chess::Status::*;
        let mine = pos.side == self.human;
        let (status, alert) = match self.status {
            Playing if !mine => (s.t("games.turn.computer"), false),
            Playing if pos.in_check() => (s.t("games.check"), true),
            Playing => (s.t("games.turn.you"), false),
            Checkmate => (s.t("games.chess.mate"), true),
            Stalemate => (s.t("games.chess.stalemate"), false),
            FiftyMoves => (s.t("games.chess.fifty"), false),
            Repetition => (s.t("games.chess.repetition"), false),
            Material => (s.t("games.chess.material"), false),
        };
        let short = if self.status == Playing || self.status == Checkmate { status } else { "" };
        Panel::draw(s, c, s.t("games.chess"), short, alert, self.level, self.human as usize);

        // The pieces each side has lost.
        s.f.medium14.draw(c, PANEL_X, 390, s.t("games.taken"), color::muted());
        let lost = self.game.captured();
        for (line, side) in [chess::BLACK, chess::WHITE].into_iter().enumerate() {
            let mut x = PANEL_X - 3;
            for kind in [chess::QUEEN, chess::ROOK, chess::BISHOP, chess::KNIGHT, chess::PAWN] {
                for _ in 0..lost[side as usize][kind as usize] {
                    s.tiny.chess(c, x, 398 + line as i32 * 28, kind, side == chess::WHITE, 255);
                    x += if kind == chess::PAWN { 13 } else { 17 };
                }
            }
        }
        // The last moves, in two columns of five.
        s.f.medium14.draw(c, PANEL_X, 480, s.t("games.moves"), color::muted());
        let pairs = self.notes.len().div_ceil(2);
        let first = pairs.saturating_sub(10);
        for k in first..pairs {
            let (col, line) = (((k - first) / 5) as i32, ((k - first) % 5) as i32);
            let (x, y) = (PANEL_X + col * 158, 504 + line * 21);
            s.f.regular14.draw(c, x, y, &format!("{}.", k + 1), color::muted());
            s.f.regular14.draw(c, x + 30, y, &self.notes[2 * k], color::foreground());
            if let Some(black) = self.notes.get(2 * k + 1) {
                s.f.regular14.draw(c, x + 88, y, black, color::foreground());
            }
        }

        if self.promoting.is_some() {
            let r = promotion_card();
            c.drop_shadow(r, 16, 18, 6, Color(0x000000), 120);
            c.fill_round_rect(r, 16, color::border());
            c.fill_round_rect(r.inset(1), 15, color::surface());
            centred(
                c,
                &s.f.medium16,
                Rect::new(r.x, r.y + 10, r.w, 36),
                s.t("games.chess.promote"),
                color::foreground(),
            );
            for (k, &kind) in PROMOTIONS.iter().enumerate() {
                let q = promotion_choice(k);
                if q.contains(s.x, s.y) {
                    c.fill_round_rect(q, 10, color::nav_hover());
                }
                s.big.chess(c, q.x, q.y, kind, self.human == chess::WHITE, 255);
            }
        } else if self.status != Playing && self.slide.is_none() {
            let who = match self.status {
                Checkmate if mine => s.t("games.lost"),
                Checkmate => s.t("games.won"),
                _ => "",
            };
            verdict(s, c, status, who);
        }
    }
}

// ---- draughts ----------------------------------------------------------

pub struct DraughtsTable {
    game: draughts::Game,
    human: u8,
    level: usize,
    /// The squares clicked so far: the piece, then where it goes.
    path: Vec<u8>,
    moves: Vec<draughts::Move>,
    think_at: Option<u64>,
    slide: Option<Slide>,
    status: draughts::Status,
}

impl Default for DraughtsTable {
    fn default() -> DraughtsTable {
        DraughtsTable::new()
    }
}

impl DraughtsTable {
    pub fn new() -> DraughtsTable {
        let mut game = draughts::Game::new();
        let moves = game.legal_moves();
        DraughtsTable {
            game,
            human: draughts::WHITE,
            level: 1,
            path: Vec::new(),
            moves,
            think_at: None,
            slide: None,
            status: draughts::Status::Playing,
        }
    }

    pub fn busy(&self) -> bool {
        self.slide.is_some() || self.think_at.is_some()
    }

    fn restart(&mut self, s: &Shared, human: u8) {
        let level = self.level;
        *self = DraughtsTable::new();
        self.level = level;
        self.human = human;
        if human == draughts::BLACK {
            self.think_at = Some(s.now + THINK_DELAY_MS);
        }
    }

    fn place(&self, sq: u8) -> (i32, i32) {
        let (col, row) = ((sq % 8) as i32, (sq / 8) as i32);
        if self.human == draughts::WHITE { (col, row) } else { (7 - col, 7 - row) }
    }

    fn square(&self, col: i32, row: i32) -> u8 {
        let (col, row) =
            if self.human == draughts::WHITE { (col, row) } else { (7 - col, 7 - row) };
        (row * 8 + col) as u8
    }

    fn play(&mut self, s: &mut Shared, m: draughts::Move, who: &str) {
        let p = self.game.board.cells[m.from() as usize];
        let stops = m
            .squares()
            .iter()
            .map(|&sq| {
                let (col, row) = self.place(sq);
                (cell(col, row).x, cell(col, row).y)
            })
            .collect();
        let crowned = self.game.play(&m);
        self.slide = Some(Slide {
            stops,
            start: s.now,
            lands: m.to(),
            kind: if crowned { draughts::MAN } else { draughts::kind_of(p) },
            white: draughts::color_of(p) == draughts::WHITE,
        });
        self.path.clear();
        self.moves = self.game.legal_moves();
        self.status = self.game.status();
        let takes = if m.captures > 0 { format!(" takes {}", m.captures) } else { String::new() };
        s.say(format!("games: draughts {who}{}-{}{takes}", m.from(), m.to()));
        if self.status != draughts::Status::Playing {
            s.say(format!("games: draughts over {:?}", self.status));
            self.think_at = None;
        } else if self.game.board.side != self.human {
            self.think_at = Some(s.now + THINK_DELAY_MS);
        }
    }

    fn undo(&mut self) {
        self.think_at = None;
        self.slide = None;
        self.path.clear();
        while self.game.undo().is_some() {
            if self.game.board.side == self.human {
                break;
            }
        }
        self.moves = self.game.legal_moves();
        self.status = self.game.status();
    }

    pub fn input(&mut self, s: &mut Shared, i: Input) -> Option<Nav> {
        match i {
            Input::Tick => {
                if self.slide.as_ref().is_some_and(|sl| sl.done(s.now)) {
                    self.slide = None;
                }
                if self.slide.is_none() && self.think_at.is_some_and(|t| s.now >= t) {
                    self.think_at = None;
                    let (clock, start) = (s.clock, s.now);
                    let level = draughts::LEVELS[self.level];
                    let m = draughts::best_move(&mut self.game, level, &mut s.rng, &mut || {
                        clock() > start + THINK_LIMIT_MS
                    });
                    s.now = clock();
                    if let Some(m) = m {
                        self.play(s, m, "reply ");
                    }
                }
            }
            Input::Key(key::ESCAPE) => return Some(Nav::Home),
            Input::Down(x, y) => self.press(s, x, y),
            Input::Up(x, y) => {
                let up = (x, y);
                if s.clicked(Panel::back(s), up) {
                    return Some(Nav::Home);
                }
                if let Some(l) = s.chosen::<3>(Panel::LEVEL, up) {
                    self.level = l;
                    s.say(format!("games: draughts level {l}"));
                }
                if let Some(side) = s.chosen::<2>(Panel::SIDE, up)
                    && side as u8 != self.human
                {
                    self.restart(s, side as u8);
                    s.say(format!("games: draughts new game, side {side}"));
                }
                if s.clicked(Panel::NEW, up) {
                    self.restart(s, self.human);
                    s.say("games: draughts new game".into());
                }
                if s.clicked(Panel::UNDO, up) {
                    self.undo();
                    s.say(format!("games: draughts undo, {} moves", self.game.move_count()));
                }
            }
            _ => {}
        }
        None
    }

    /// The moves that begin with the squares clicked so far.
    fn following(&self) -> impl Iterator<Item = &draughts::Move> {
        let n = self.path.len();
        self.moves.iter().filter(move |m| m.len as usize >= n && m.squares()[..n] == self.path[..])
    }

    fn press(&mut self, s: &mut Shared, x: i32, y: i32) {
        if self.status != draughts::Status::Playing
            || self.busy()
            || self.game.board.side != self.human
        {
            return;
        }
        let Some((col, row)) = cell_at(x, y) else { return };
        let sq = self.square(col, row);
        let n = self.path.len();
        if n > 0 && self.following().any(|m| m.len as usize > n && m.path[n] == sq) {
            self.path.push(sq);
            let done = self.following().find(|m| m.len as usize == n + 1).copied();
            if let Some(m) = done {
                self.play(s, m, "");
            }
        } else if self.moves.iter().any(|m| m.from() == sq) && self.path != [sq] {
            self.path.clear();
            self.path.push(sq);
        } else {
            self.path.clear();
        }
    }

    pub fn draw(&self, s: &Shared, c: &mut Canvas) {
        board(c, true);
        let b = &self.game.board;
        let rect = |sq: u8| {
            let (col, row) = self.place(sq);
            cell(col, row)
        };
        if let Some(m) = self.game.last_move() {
            for &sq in m.squares() {
                mark(c, rect(sq), MARK_LAST, 100);
            }
        }
        let mine = b.side == self.human && self.status == draughts::Status::Playing;
        let must = mine && self.moves.first().is_some_and(|m| m.captures > 0);
        if must && self.path.is_empty() && !self.busy() {
            // Show which pieces have to capture.
            for m in &self.moves {
                mark(c, rect(m.from()), MARK_DANGER, 90);
            }
        }
        for &sq in &self.path {
            mark(c, rect(sq), MARK_PICK, 130);
        }
        let hidden = self.slide.as_ref().map(|sl| sl.lands);
        for sq in 0..64u8 {
            let p = b.cells[sq as usize];
            if p != draughts::EMPTY && Some(sq) != hidden {
                let r = rect(sq);
                let white = draughts::color_of(p) == draughts::WHITE;
                s.big.disc(c, r.x, r.y, white, draughts::kind_of(p) == draughts::KING);
            }
        }
        let n = self.path.len();
        if n > 0 {
            for m in self.following() {
                if (m.len as usize) > n {
                    target(c, rect(m.path[n]), false);
                }
            }
        }
        if let Some(sl) = &self.slide {
            let (x, y) = sl.at(s.now);
            s.big.disc(c, x, y, sl.white, sl.kind == draughts::KING);
        }

        use draughts::Status::*;
        let (status, alert) = match self.status {
            Playing if b.side != self.human => (s.t("games.turn.computer"), false),
            Playing if must => (s.t("games.draughts.must"), true),
            Playing => (s.t("games.turn.you"), false),
            Lost => (s.t("games.draughts.blocked"), false),
            QuietMoves => (s.t("games.draughts.quiet"), false),
            Repetition => (s.t("games.draughts.repetition"), false),
        };
        let short = if self.status == Playing { status } else { "" };
        Panel::draw(s, c, s.t("games.draughts"), short, alert, self.level, self.human as usize);

        // What each side has left.
        for (line, side) in [draughts::WHITE, draughts::BLACK].into_iter().enumerate() {
            let y = 384 + line as i32 * 34;
            s.tiny.disc(c, PANEL_X - 2, y, side == draughts::WHITE, false);
            let (men, kings) = b.count(side);
            let text = format!(
                "{men} {}, {kings} {}",
                s.t("games.draughts.men"),
                s.t("games.draughts.kings")
            );
            s.f.regular14.draw(c, PANEL_X + 32, y + 17, &text, color::foreground());
        }
        s.f.regular14.draw_wrapped(
            c,
            PANEL_X,
            486,
            PANEL_W,
            20,
            s.t("games.draughts.rules"),
            color::muted(),
        );

        if self.status != Playing && self.slide.is_none() {
            let who = match self.status {
                Lost if b.side == self.human => s.t("games.lost"),
                Lost => s.t("games.won"),
                _ => "",
            };
            verdict(s, c, status, who);
        }
    }
}
