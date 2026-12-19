//! Italian draughts (dama italiana): the rules and a computer player.
//!
//! The rules, as the Italian federation plays them: an 8x8 board with a
//! dark square in each player's right-hand corner, twelve men each on the
//! dark squares, white moves first. Men move one square diagonally
//! forwards and capture forwards only, and never capture a king. Kings
//! move and capture one square in every diagonal direction. Capturing is
//! compulsory, and the capture to play is chosen in this order: the one
//! taking the most pieces; with a king rather than a man; the one taking
//! the most kings; the one that meets a king first. A man reaching the
//! last row becomes a king and its move ends.

use alloc::vec::Vec;

use crate::fixed::Rng;

pub const WHITE: u8 = 0;
pub const BLACK: u8 = 1;

pub const EMPTY: u8 = 0;
pub const MAN: u8 = 1;
pub const KING: u8 = 2;
const BLACK_BIT: u8 = 4;
/// A piece already jumped in the move being built (it leaves the board
/// when the move ends, and cannot be jumped twice).
const TAKEN: u8 = 8;

pub const fn piece(color: u8, kind: u8) -> u8 {
    kind | if color == BLACK { BLACK_BIT } else { 0 }
}
pub const fn kind_of(p: u8) -> u8 {
    p & 3
}
pub const fn color_of(p: u8) -> u8 {
    (p & BLACK_BIT) >> 2
}

/// Squares are `row * 8 + col`, row 0 at the top (black's side). The dark
/// squares, where the game is played, have `row + col` even: the bottom
/// right corner is dark.
pub const fn is_dark(square: u8) -> bool {
    (square / 8 + square % 8).is_multiple_of(2)
}

pub const MAX_PATH: usize = 13;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Move {
    /// The squares the piece stands on, the start first.
    pub path: [u8; MAX_PATH],
    pub len: u8,
    /// The squares of the pieces it takes, in order.
    pub taken: [u8; MAX_PATH - 1],
    pub captures: u8,
}

impl Move {
    pub fn from(&self) -> u8 {
        self.path[0]
    }
    pub fn to(&self) -> u8 {
        self.path[self.len as usize - 1]
    }
    pub fn squares(&self) -> &[u8] {
        &self.path[..self.len as usize]
    }
    pub fn taken(&self) -> &[u8] {
        &self.taken[..self.captures as usize]
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Board {
    pub cells: [u8; 64],
    pub side: u8,
}

const DIRS: [(i32, i32); 4] = [(-1, -1), (-1, 1), (1, -1), (1, 1)];

fn step(square: u8, (dr, dc): (i32, i32)) -> Option<u8> {
    let (r, c) = (square as i32 / 8 + dr, square as i32 % 8 + dc);
    ((0..8).contains(&r) && (0..8).contains(&c)).then_some((r * 8 + c) as u8)
}

impl Board {
    pub fn start() -> Board {
        let mut cells = [EMPTY; 64];
        for s in 0..64u8 {
            if is_dark(s) {
                cells[s as usize] = match s / 8 {
                    0..=2 => piece(BLACK, MAN),
                    5..=7 => piece(WHITE, MAN),
                    _ => EMPTY,
                };
            }
        }
        Board { cells, side: WHITE }
    }

    /// A board from eight rows of text, top row first: `w` `W` white man
    /// and king, `b` `B` black, anything else empty.
    pub fn from_rows(rows: [&str; 8], side: u8) -> Board {
        let mut cells = [EMPTY; 64];
        for (r, row) in rows.iter().enumerate() {
            for (c, ch) in row.chars().take(8).enumerate() {
                cells[r * 8 + c] = match ch {
                    'w' => piece(WHITE, MAN),
                    'W' => piece(WHITE, KING),
                    'b' => piece(BLACK, MAN),
                    'B' => piece(BLACK, KING),
                    _ => EMPTY,
                };
            }
        }
        Board { cells, side }
    }

    /// The directions a piece may go: men only towards the other side.
    fn dirs(p: u8) -> &'static [(i32, i32)] {
        if kind_of(p) == KING {
            &DIRS
        } else if color_of(p) == WHITE {
            &DIRS[..2]
        } else {
            &DIRS[2..]
        }
    }

    fn jumps(&mut self, p: u8, m: &mut Move, out: &mut Vec<Move>) {
        let at = m.to();
        let mut any = false;
        // A man that has reached the last row stops there.
        let crowned = kind_of(p) == MAN && at / 8 == if color_of(p) == WHITE { 0 } else { 7 };
        if !crowned || m.captures == 0 {
            for &d in Board::dirs(p) {
                let Some(over) = step(at, d) else { continue };
                let Some(land) = step(over, d) else { continue };
                let q = self.cells[over as usize];
                if q == EMPTY
                    || q & TAKEN != 0
                    || color_of(q) == color_of(p)
                    || (kind_of(p) == MAN && kind_of(q) == KING)
                    || self.cells[land as usize] != EMPTY
                {
                    continue;
                }
                any = true;
                self.cells[over as usize] |= TAKEN;
                m.path[m.len as usize] = land;
                m.len += 1;
                m.taken[m.captures as usize] = over;
                m.captures += 1;
                self.jumps(p, m, out);
                m.len -= 1;
                m.captures -= 1;
                self.cells[over as usize] &= !TAKEN;
            }
        }
        if !any && m.captures > 0 {
            out.push(*m);
        }
    }

    /// Every legal move of the side to move.
    pub fn legal_moves(&mut self) -> Vec<Move> {
        let mut out = Vec::new();
        for s in 0..64u8 {
            let p = self.cells[s as usize];
            if p == EMPTY || color_of(p) != self.side {
                continue;
            }
            let mut m = Move { path: [0; MAX_PATH], len: 1, taken: [0; MAX_PATH - 1], captures: 0 };
            m.path[0] = s;
            // The piece leaves its square while it jumps (it may pass over
            // it again).
            self.cells[s as usize] = EMPTY;
            self.jumps(p, &mut m, &mut out);
            self.cells[s as usize] = p;
        }
        if !out.is_empty() {
            // The capture rules, one after the other.
            let cells = &self.cells;
            let is_king = |s: u8| kind_of(cells[s as usize]) == KING;
            let keep_best = |out: &mut Vec<Move>, key: &dyn Fn(&Move) -> i32| {
                let best = out.iter().map(key).max().unwrap_or(0);
                out.retain(|m| key(m) == best);
            };
            keep_best(&mut out, &|m| m.captures as i32);
            keep_best(&mut out, &|m| is_king(m.from()) as i32);
            keep_best(&mut out, &|m| m.taken().iter().filter(|&&s| is_king(s)).count() as i32);
            keep_best(&mut out, &|m| {
                -(m.taken().iter().position(|&s| is_king(s)).unwrap_or(MAX_PATH) as i32)
            });
            return out;
        }
        for s in 0..64u8 {
            let p = self.cells[s as usize];
            if p == EMPTY || color_of(p) != self.side {
                continue;
            }
            for &d in Board::dirs(p) {
                if let Some(t) = step(s, d)
                    && self.cells[t as usize] == EMPTY
                {
                    let mut m =
                        Move { path: [0; MAX_PATH], len: 2, taken: [0; MAX_PATH - 1], captures: 0 };
                    m.path[0] = s;
                    m.path[1] = t;
                    out.push(m);
                }
            }
        }
        out
    }

    /// Plays a legal move. Returns true if a man was crowned.
    pub fn play(&mut self, m: &Move) -> bool {
        let p = self.cells[m.from() as usize];
        self.cells[m.from() as usize] = EMPTY;
        for &s in m.taken() {
            self.cells[s as usize] = EMPTY;
        }
        let last_row = if color_of(p) == WHITE { 0 } else { 7 };
        let crowned = kind_of(p) == MAN && m.to() / 8 == last_row;
        self.cells[m.to() as usize] = if crowned { piece(color_of(p), KING) } else { p };
        self.side ^= 1;
        crowned
    }

    /// Men and kings of a colour.
    pub fn count(&self, color: u8) -> (u32, u32) {
        let mut n = (0, 0);
        for &p in &self.cells {
            if p != EMPTY && color_of(p) == color {
                if kind_of(p) == KING {
                    n.1 += 1;
                } else {
                    n.0 += 1;
                }
            }
        }
        n
    }

    fn hash(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64 ^ self.side as u64;
        for &p in &self.cells {
            h = (h ^ p as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    /// The position's value for the side to move.
    fn evaluate(&self) -> i32 {
        let mut v = [0i32; 2];
        for s in 0..64usize {
            let p = self.cells[s];
            if p == EMPTY {
                continue;
            }
            let c = color_of(p) as usize;
            let (row, col) = ((s / 8) as i32, (s % 8) as i32);
            // Rows walked towards the other side.
            let walked = if c == 0 { 7 - row } else { row };
            v[c] += if kind_of(p) == KING {
                // Kings are safe from men, and better off the edge.
                330 + if (1..7).contains(&row) && (1..7).contains(&col) { 12 } else { 0 }
            } else {
                // Men are worth more as they near the last row; the back
                // row keeps the other side from crowning.
                100 + walked * walked
                    + if walked == 0 { 14 } else { 0 }
                    + if (2..6).contains(&col) { 4 } else { 0 }
            };
        }
        let d = v[0] - v[1];
        if self.side == WHITE { d } else { -d }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Playing,
    /// The side to move has no pieces or no moves and loses.
    Lost,
    /// Forty moves by each side with no capture and no man moved.
    QuietMoves,
    /// The same position for the third time.
    Repetition,
}

/// Half moves without a capture or a man's move after which the game is
/// drawn.
const QUIET_LIMIT: u32 = 80;

#[derive(Clone)]
struct Played {
    before: Board,
    quiet: u32,
}

#[derive(Clone)]
pub struct Game {
    pub board: Board,
    played: Vec<Played>,
    last: Vec<Move>,
    hashes: Vec<u64>,
    quiet: u32,
}

impl Default for Game {
    fn default() -> Game {
        Game::new()
    }
}

impl Game {
    pub fn new() -> Game {
        Game::from_board(Board::start())
    }

    pub fn from_board(board: Board) -> Game {
        let hashes = alloc::vec![board.hash()];
        Game { board, played: Vec::new(), last: Vec::new(), hashes, quiet: 0 }
    }

    pub fn legal_moves(&mut self) -> Vec<Move> {
        self.board.legal_moves()
    }

    /// Plays a legal move. Returns true if a man was crowned.
    pub fn play(&mut self, m: &Move) -> bool {
        let man = kind_of(self.board.cells[m.from() as usize]) == MAN;
        self.played.push(Played { before: self.board.clone(), quiet: self.quiet });
        self.last.push(*m);
        self.quiet = if man || m.captures > 0 { 0 } else { self.quiet + 1 };
        let crowned = self.board.play(m);
        self.hashes.push(self.board.hash());
        crowned
    }

    pub fn undo(&mut self) -> Option<Move> {
        let p = self.played.pop()?;
        self.board = p.before;
        self.quiet = p.quiet;
        self.hashes.pop();
        self.last.pop()
    }

    pub fn last_move(&self) -> Option<&Move> {
        self.last.last()
    }

    pub fn move_count(&self) -> usize {
        self.last.len()
    }

    pub fn status(&mut self) -> Status {
        if self.legal_moves().is_empty() {
            return Status::Lost;
        }
        let h = self.board.hash();
        let window = (self.quiet as usize + 1).min(self.hashes.len());
        let seen = self.hashes[self.hashes.len() - window..].iter().filter(|&&x| x == h).count();
        if seen >= 3 {
            Status::Repetition
        } else if self.quiet >= QUIET_LIMIT {
            Status::QuietMoves
        } else {
            Status::Playing
        }
    }
}

/// How strong the computer plays (see [`crate::chess::Level`]).
#[derive(Clone, Copy, Debug)]
pub struct Level {
    pub depth: u32,
    pub nodes: u64,
    pub noise: i32,
}

pub const LEVELS: [Level; 3] = [
    Level { depth: 1, nodes: 2_000, noise: 90 },
    Level { depth: 4, nodes: 30_000, noise: 18 },
    Level { depth: 11, nodes: 500_000, noise: 0 },
];

const WIN: i32 = 30_000;
const INFINITE: i32 = 32_000;

struct Search<'a> {
    nodes: u64,
    limit: u64,
    stopped: bool,
    stop: &'a mut dyn FnMut() -> bool,
}

impl Search<'_> {
    fn search(&mut self, b: &mut Board, depth: i32, mut alpha: i32, beta: i32, ply: i32) -> i32 {
        self.nodes += 1;
        if self.nodes >= self.limit || (self.nodes & 255 == 0 && (self.stop)()) {
            self.stopped = true;
            return 0;
        }
        let moves = b.legal_moves();
        if moves.is_empty() {
            return -WIN + ply;
        }
        // Never judge a position in the middle of an exchange: a capture
        // that must be played is played.
        let forced = moves[0].captures > 0;
        if (depth <= 0 && !forced) || ply > 40 {
            return b.evaluate();
        }
        for m in &moves {
            let mut next = b.clone();
            next.play(m);
            let v = -self.search(&mut next, depth - 1, -beta, -alpha, ply + 1);
            if self.stopped {
                return 0;
            }
            if v > alpha {
                alpha = v;
                if v >= beta {
                    break;
                }
            }
        }
        alpha
    }
}

/// Chooses a move for the side to move, or `None` when it has none.
pub fn best_move(
    game: &mut Game,
    level: Level,
    rng: &mut Rng,
    stop: &mut dyn FnMut() -> bool,
) -> Option<Move> {
    let mut root = game.legal_moves();
    if root.is_empty() {
        return None;
    }
    for i in (1..root.len()).rev() {
        root.swap(i, rng.below(i as u32 + 1) as usize);
    }
    if root.len() == 1 {
        return Some(root[0]);
    }
    let mut s = Search { nodes: 0, limit: level.nodes, stopped: false, stop };
    let mut values: Vec<i32> = root.iter().map(|_| 0).collect();
    let mut done = false;
    for depth in 1..=level.depth as i32 {
        let mut now = values.clone();
        let mut alpha = -INFINITE;
        for (i, m) in root.iter().enumerate() {
            let mut next = game.board.clone();
            next.play(m);
            let a = if level.noise > 0 { -INFINITE } else { alpha };
            let v = -s.search(&mut next, depth - 1, -INFINITE, -a, 1);
            if s.stopped {
                break;
            }
            now[i] = if v > alpha || level.noise > 0 { v } else { alpha - 1 };
            alpha = alpha.max(v);
        }
        if s.stopped && done {
            break;
        }
        values = now;
        done = true;
        let mut order: Vec<usize> = (0..root.len()).collect();
        order.sort_by_key(|&i| -values[i]);
        root = order.iter().map(|&i| root[i]).collect();
        values = order.iter().map(|&i| values[i]).collect();
        if s.stopped || values[0] > WIN - 100 {
            break;
        }
    }
    let mut best = 0;
    let mut best_value = i32::MIN;
    for (i, &v) in values.iter().enumerate() {
        let v = if v > WIN - 100 { v } else { v + rng.spread(level.noise) };
        if v > best_value {
            best_value = v;
            best = i;
        }
    }
    Some(root[best])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sq(row: u8, col: u8) -> u8 {
        row * 8 + col
    }

    #[test]
    fn the_start_position() {
        let mut b = Board::start();
        assert_eq!(b.count(WHITE), (12, 0));
        assert_eq!(b.count(BLACK), (12, 0));
        assert!(is_dark(sq(7, 7)) && is_dark(sq(0, 0)) && !is_dark(sq(7, 0)));
        assert_eq!(b.cells[sq(7, 7) as usize], piece(WHITE, MAN));
        // Four men on the third row, seven moves in all (the one on the
        // edge has a single move).
        assert_eq!(b.legal_moves().len(), 7);
    }

    #[test]
    fn capturing_is_compulsory_and_forwards() {
        let mut b = Board::from_rows(
            [
                "........", "........", "........", "..b.....", "...w....", "........", "........",
                "w.......",
            ],
            WHITE,
        );
        let moves = b.legal_moves();
        assert_eq!(moves.len(), 1);
        assert_eq!(moves[0].squares(), &[sq(4, 3), sq(2, 1)]);
        assert_eq!(moves[0].taken(), &[sq(3, 2)]);
        // Black to move must take too, forwards (downwards) only.
        b.side = BLACK;
        let moves = b.legal_moves();
        assert_eq!(moves.len(), 1);
        assert_eq!(moves[0].squares(), &[sq(3, 2), sq(5, 4)]);
        // A man does not capture backwards.
        let mut b = Board::from_rows(
            [
                "........", "........", "........", "........", "...w....", "....b...", "........",
                "........",
            ],
            WHITE,
        );
        assert!(b.legal_moves().iter().all(|m| m.captures == 0));
    }

    #[test]
    fn a_man_cannot_take_a_king_but_a_king_can() {
        let rows = [
            "........", "........", "........", "..B.....", "...w....", "........", "........",
            "........",
        ];
        let mut b = Board::from_rows(rows, WHITE);
        assert!(b.legal_moves().iter().all(|m| m.captures == 0));
        b.side = BLACK;
        let moves = b.legal_moves();
        assert_eq!(moves.len(), 1);
        assert_eq!(moves[0].taken(), &[sq(4, 3)]);
    }

    fn board(rows: [&str; 8], side: u8) -> Board {
        Board::from_rows(rows, side)
    }

    #[test]
    fn the_longest_capture_must_be_played() {
        // The man on (5,2) can take one piece to the left or two to the
        // right: only the double capture is legal.
        let mut b = board(
            [
                "........", "........", ".....b..", "........", ".b.b....", "..w.....", "........",
                "........",
            ],
            WHITE,
        );
        let moves = b.legal_moves();
        assert_eq!(moves.len(), 1);
        assert_eq!(moves[0].squares(), &[sq(5, 2), sq(3, 4), sq(1, 6)]);
        assert_eq!(moves[0].taken(), &[sq(4, 3), sq(2, 5)]);
        b.play(&moves[0]);
        assert_eq!(b.count(BLACK), (1, 0));
        assert_eq!(b.side, BLACK);
    }

    #[test]
    fn the_king_captures_before_the_man() {
        // A man and a king can each take one piece: the king must.
        let mut b = board(
            [
                "........", "........", "........", ".b...b..", "..w...W.", "........", "........",
                "........",
            ],
            WHITE,
        );
        let moves = b.legal_moves();
        assert_eq!(moves.len(), 1);
        assert_eq!(moves[0].from(), sq(4, 6));
    }

    #[test]
    fn more_kings_and_the_king_met_first() {
        // The white king can take a man or a king: the king.
        let mut b = board(
            [
                "........", "........", "........", "..b.B...", "...W....", "........", "........",
                "........",
            ],
            WHITE,
        );
        let moves = b.legal_moves();
        assert_eq!(moves.len(), 1);
        assert_eq!(moves[0].taken(), &[sq(3, 4)]);
        // Two captures of a man and a king each: the one that takes the
        // king first.
        let mut b = board(
            [
                "........", "..b...B.", "........", "..B.b...", "...W....", "........", "........",
                "........",
            ],
            WHITE,
        );
        let moves = b.legal_moves();
        assert_eq!(moves.len(), 1);
        assert_eq!(moves[0].taken(), &[sq(3, 2), sq(1, 2)]);
    }

    #[test]
    fn a_man_is_crowned_on_the_last_row_and_stops() {
        // After its capture the man stands on the last row; as a king it
        // could take again backwards, but its move is over.
        let mut b = board(
            [
                "........", "...b.b..", "..w.....", "........", "........", "........", "........",
                "........",
            ],
            WHITE,
        );
        let moves = b.legal_moves();
        assert_eq!(moves.len(), 1);
        assert_eq!(moves[0].squares(), &[sq(2, 2), sq(0, 4)]);
        assert!(b.play(&moves[0]));
        assert_eq!(b.cells[sq(0, 4) as usize], piece(WHITE, KING));
        assert_eq!(b.count(BLACK), (1, 0));
    }

    #[test]
    fn a_blocked_side_loses_and_undo_works() {
        let mut g = Game::from_board(board(
            [
                "........", "........", "........", "........", "........", ".....b..", "......b.",
                ".......w",
            ],
            WHITE,
        ));
        assert_eq!(g.status(), Status::Lost, "white cannot move");
        let mut g = Game::new();
        let first = g.legal_moves()[0];
        g.play(&first);
        assert_eq!(g.move_count(), 1);
        assert_eq!(g.undo(), Some(first));
        assert!(g.board == Board::start());
        assert_eq!(g.status(), Status::Playing);
    }

    #[test]
    fn kings_shuffling_is_a_draw() {
        let mut g = Game::from_board(board(
            [
                "W.......", "........", "........", "........", "........", "........", "........",
                ".......B",
            ],
            WHITE,
        ));
        let mut n = 0;
        while g.status() == Status::Playing {
            let m = g.legal_moves()[0];
            g.play(&m);
            n += 1;
            assert!(n <= 400, "the game must end");
        }
        assert_ne!(g.status(), Status::Playing);
    }

    #[test]
    fn the_computer_takes_what_it_can_and_plays_whole_games() {
        let mut wins = [0; 2];
        for seed in 1..=4 {
            let mut g = Game::new();
            let mut rng = Rng::new(seed);
            let mut plies = 0;
            while g.status() == Status::Playing && plies < 400 {
                // White plays the middle level, black the easy one.
                let level = LEVELS[if g.board.side == WHITE { 1 } else { 0 }];
                let m = best_move(&mut g, level, &mut rng, &mut || false).unwrap();
                assert!(g.legal_moves().contains(&m));
                g.play(&m);
                plies += 1;
            }
            if g.status() == Status::Lost {
                wins[(g.board.side ^ 1) as usize] += 1;
            }
        }
        assert!(wins[0] > wins[1], "medium should beat easy: {wins:?}");
    }
}
