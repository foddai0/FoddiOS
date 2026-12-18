//! Chess: the rules (every legal move, check, mate, the draws) and a
//! computer player. Written from the laws of chess; positions use the
//! "0x88" square numbering (rank * 16 + file), where a square is on the
//! board when `sq & 0x88 == 0`.

use alloc::vec::Vec;

use crate::fixed::Rng;

pub const WHITE: u8 = 0;
pub const BLACK: u8 = 1;

pub const EMPTY: u8 = 0;
pub const PAWN: u8 = 1;
pub const KNIGHT: u8 = 2;
pub const BISHOP: u8 = 3;
pub const ROOK: u8 = 4;
pub const QUEEN: u8 = 5;
pub const KING: u8 = 6;

/// A piece is its kind plus 8 for black.
pub const fn piece(color: u8, kind: u8) -> u8 {
    kind | (color << 3)
}
pub const fn kind_of(p: u8) -> u8 {
    p & 7
}
pub const fn color_of(p: u8) -> u8 {
    p >> 3
}

pub const fn sq(file: u8, rank: u8) -> u8 {
    rank * 16 + file
}
pub const fn file_of(s: u8) -> u8 {
    s & 7
}
pub const fn rank_of(s: u8) -> u8 {
    s >> 4
}
const fn on_board(s: i32) -> bool {
    s & !0x77 == 0
}

const NO_SQUARE: u8 = 0xff;

const CASTLE_WK: u8 = 1;
const CASTLE_WQ: u8 = 2;
const CASTLE_BK: u8 = 4;
const CASTLE_BQ: u8 = 8;

const FLAG_CAPTURE: u8 = 1;
const FLAG_EN_PASSANT: u8 = 2;
const FLAG_CASTLE: u8 = 4;
const FLAG_DOUBLE: u8 = 8;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Move {
    pub from: u8,
    pub to: u8,
    /// The kind a pawn becomes on the last rank, else 0.
    pub promo: u8,
    flags: u8,
}

impl Move {
    pub const NONE: Move = Move { from: 0, to: 0, promo: 0, flags: 0 };

    pub fn is_capture(&self) -> bool {
        self.flags & (FLAG_CAPTURE | FLAG_EN_PASSANT) != 0
    }
    pub fn is_castle(&self) -> bool {
        self.flags & FLAG_CASTLE != 0
    }
    pub fn is_en_passant(&self) -> bool {
        self.flags & FLAG_EN_PASSANT != 0
    }

    /// Coordinate notation ("e2e4", "e7e8q"), for logs.
    pub fn write(&self, out: &mut [u8; 5]) -> usize {
        out[0] = b'a' + file_of(self.from);
        out[1] = b'1' + rank_of(self.from);
        out[2] = b'a' + file_of(self.to);
        out[3] = b'1' + rank_of(self.to);
        if self.promo != 0 {
            out[4] = b" pnbrqk"[self.promo as usize];
            5
        } else {
            4
        }
    }
}

/// What `make` needs to take a move back.
#[derive(Clone, Copy, Default)]
pub struct Undo {
    captured: u8,
    castle: u8,
    ep: u8,
    half: u16,
    hash: u64,
}

const KNIGHT_STEPS: [i32; 8] = [33, 31, 18, 14, -33, -31, -18, -14];
const KING_STEPS: [i32; 8] = [1, -1, 16, -16, 17, 15, -17, -15];
const BISHOP_STEPS: [i32; 4] = [17, 15, -17, -15];
const ROOK_STEPS: [i32; 4] = [1, -1, 16, -16];

// The SplitMix64 finalizer (a published, public-domain mixing function).
const fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// The key of a piece on a square, for position hashes.
const fn piece_key(p: u8, s: u8) -> u64 {
    mix(0x9e37_79b9_7f4a_7c15u64.wrapping_mul(p as u64 * 128 + s as u64 + 1))
}
const SIDE_KEY: u64 = mix(0x51de);
const fn castle_key(c: u8) -> u64 {
    mix(0xca57_0000 + c as u64)
}
const fn ep_key(s: u8) -> u64 {
    if s == NO_SQUARE { 0 } else { mix(0xe900 + (s & 7) as u64) }
}

#[derive(Clone)]
pub struct Position {
    pub board: [u8; 128],
    pub side: u8,
    castle: u8,
    ep: u8,
    /// Half moves since a capture or a pawn move.
    pub half: u16,
    king: [u8; 2],
    pub hash: u64,
}

impl Position {
    pub fn start() -> Position {
        Position::from_fen("rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1").unwrap()
    }

    /// Reads a position in Forsyth-Edwards notation.
    pub fn from_fen(fen: &str) -> Option<Position> {
        let mut p = Position {
            board: [EMPTY; 128],
            side: WHITE,
            castle: 0,
            ep: NO_SQUARE,
            half: 0,
            king: [NO_SQUARE; 2],
            hash: 0,
        };
        let mut parts = fen.split_ascii_whitespace();
        let (mut file, mut rank) = (0u8, 7u8);
        for c in parts.next()?.chars() {
            match c {
                '/' => {
                    file = 0;
                    rank = rank.checked_sub(1)?;
                }
                '1'..='8' => file += c as u8 - b'0',
                _ => {
                    let kind = match c.to_ascii_lowercase() {
                        'p' => PAWN,
                        'n' => KNIGHT,
                        'b' => BISHOP,
                        'r' => ROOK,
                        'q' => QUEEN,
                        'k' => KING,
                        _ => return None,
                    };
                    if file > 7 {
                        return None;
                    }
                    let color = if c.is_ascii_uppercase() { WHITE } else { BLACK };
                    p.board[sq(file, rank) as usize] = piece(color, kind);
                    if kind == KING {
                        p.king[color as usize] = sq(file, rank);
                    }
                    file += 1;
                }
            }
        }
        p.side = if parts.next()? == "b" { BLACK } else { WHITE };
        for c in parts.next().unwrap_or("-").chars() {
            p.castle |= match c {
                'K' => CASTLE_WK,
                'Q' => CASTLE_WQ,
                'k' => CASTLE_BK,
                'q' => CASTLE_BQ,
                _ => 0,
            };
        }
        let ep = parts.next().unwrap_or("-").as_bytes();
        if ep.len() == 2 && (b'a'..=b'h').contains(&ep[0]) && (b'1'..=b'8').contains(&ep[1]) {
            p.ep = sq(ep[0] - b'a', ep[1] - b'1');
        }
        p.half = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        if p.king[0] == NO_SQUARE || p.king[1] == NO_SQUARE {
            return None;
        }
        p.hash = p.full_hash();
        Some(p)
    }

    fn full_hash(&self) -> u64 {
        let mut h = castle_key(self.castle) ^ ep_key(self.ep);
        if self.side == BLACK {
            h ^= SIDE_KEY;
        }
        for s in 0..128u8 {
            if s & 0x88 == 0 && self.board[s as usize] != EMPTY {
                h ^= piece_key(self.board[s as usize], s);
            }
        }
        h
    }

    pub fn at(&self, file: u8, rank: u8) -> u8 {
        self.board[sq(file, rank) as usize]
    }

    pub fn king_square(&self, color: u8) -> u8 {
        self.king[color as usize]
    }

    /// True if `by` attacks square `s`.
    pub fn attacked(&self, s: u8, by: u8) -> bool {
        let s = s as i32;
        // Pawns attack diagonally forwards, so look backwards from `s`.
        let back = if by == WHITE { -16 } else { 16 };
        for d in [back + 1, back - 1] {
            let t = s + d;
            if on_board(t) && self.board[t as usize] == piece(by, PAWN) {
                return true;
            }
        }
        for d in KNIGHT_STEPS {
            let t = s + d;
            if on_board(t) && self.board[t as usize] == piece(by, KNIGHT) {
                return true;
            }
        }
        for d in KING_STEPS {
            let t = s + d;
            if on_board(t) && self.board[t as usize] == piece(by, KING) {
                return true;
            }
        }
        for (steps, slider) in [(BISHOP_STEPS, BISHOP), (ROOK_STEPS, ROOK)] {
            for d in steps {
                let mut t = s + d;
                while on_board(t) {
                    let p = self.board[t as usize];
                    if p != EMPTY {
                        if color_of(p) == by && (kind_of(p) == slider || kind_of(p) == QUEEN) {
                            return true;
                        }
                        break;
                    }
                    t += d;
                }
            }
        }
        false
    }

    pub fn in_check(&self) -> bool {
        self.attacked(self.king[self.side as usize], self.side ^ 1)
    }

    /// Adds every move that follows the pieces' rules; some may leave the
    /// own king in check (see [`Position::make`]).
    fn generate(&self, out: &mut Vec<Move>, captures_only: bool) {
        let us = self.side;
        let them = us ^ 1;
        let mut push = |from: i32, to: i32, promo: u8, flags: u8| {
            out.push(Move { from: from as u8, to: to as u8, promo, flags });
        };
        for s in 0..128i32 {
            if s & 0x88 != 0 {
                continue;
            }
            let p = self.board[s as usize];
            if p == EMPTY || color_of(p) != us {
                continue;
            }
            match kind_of(p) {
                PAWN => {
                    let (up, start, last) = if us == WHITE { (16, 1, 7) } else { (-16, 6, 0) };
                    let mut add = |to: i32, flags: u8| {
                        if to >> 4 == last {
                            for promo in [QUEEN, KNIGHT, ROOK, BISHOP] {
                                push(s, to, promo, flags);
                            }
                        } else {
                            push(s, to, 0, flags);
                        }
                    };
                    let one = s + up;
                    if on_board(one) && self.board[one as usize] == EMPTY {
                        if !captures_only || one >> 4 == last {
                            add(one, 0);
                        }
                        let two = one + up;
                        if !captures_only && s >> 4 == start && self.board[two as usize] == EMPTY {
                            add(two, FLAG_DOUBLE);
                        }
                    }
                    for d in [up + 1, up - 1] {
                        let t = s + d;
                        if !on_board(t) {
                            continue;
                        }
                        let q = self.board[t as usize];
                        if q != EMPTY && color_of(q) == them {
                            add(t, FLAG_CAPTURE);
                        } else if t as u8 == self.ep {
                            add(t, FLAG_EN_PASSANT);
                        }
                    }
                }
                KNIGHT | KING => {
                    let steps = if kind_of(p) == KNIGHT { KNIGHT_STEPS } else { KING_STEPS };
                    for d in steps {
                        let t = s + d;
                        if !on_board(t) {
                            continue;
                        }
                        let q = self.board[t as usize];
                        if q == EMPTY {
                            if !captures_only {
                                push(s, t, 0, 0);
                            }
                        } else if color_of(q) == them {
                            push(s, t, 0, FLAG_CAPTURE);
                        }
                    }
                }
                k => {
                    let steps: &[i32] = match k {
                        BISHOP => &BISHOP_STEPS,
                        ROOK => &ROOK_STEPS,
                        _ => &KING_STEPS,
                    };
                    for &d in steps {
                        let mut t = s + d;
                        while on_board(t) {
                            let q = self.board[t as usize];
                            if q == EMPTY {
                                if !captures_only {
                                    push(s, t, 0, 0);
                                }
                            } else {
                                if color_of(q) == them {
                                    push(s, t, 0, FLAG_CAPTURE);
                                }
                                break;
                            }
                            t += d;
                        }
                    }
                }
            }
        }
        if captures_only {
            return;
        }
        // Castling: the right still there, the squares between empty, and
        // the king not in check on its way.
        let (home, king_side, queen_side) =
            if us == WHITE { (0x04, CASTLE_WK, CASTLE_WQ) } else { (0x74, CASTLE_BK, CASTLE_BQ) };
        let empty = |s: i32| self.board[s as usize] == EMPTY;
        let safe = |s: i32| !self.attacked(s as u8, them);
        if self.castle & king_side != 0
            && empty(home + 1)
            && empty(home + 2)
            && safe(home)
            && safe(home + 1)
            && safe(home + 2)
        {
            push(home, home + 2, 0, FLAG_CASTLE);
        }
        if self.castle & queen_side != 0
            && empty(home - 1)
            && empty(home - 2)
            && empty(home - 3)
            && safe(home)
            && safe(home - 1)
            && safe(home - 2)
        {
            push(home, home - 2, 0, FLAG_CASTLE);
        }
    }

    fn set(&mut self, s: u8, p: u8) {
        let old = self.board[s as usize];
        if old != EMPTY {
            self.hash ^= piece_key(old, s);
        }
        if p != EMPTY {
            self.hash ^= piece_key(p, s);
        }
        self.board[s as usize] = p;
    }

    /// Plays a generated move. Returns `None`, leaving the position as it
    /// was, if the move would leave the mover's king in check.
    pub fn make(&mut self, m: Move) -> Option<Undo> {
        let us = self.side;
        let undo = Undo {
            captured: self.board[m.to as usize],
            castle: self.castle,
            ep: self.ep,
            half: self.half,
            hash: self.hash,
        };
        let p = self.board[m.from as usize];
        self.hash ^= castle_key(self.castle) ^ ep_key(self.ep);
        self.half = if kind_of(p) == PAWN || m.is_capture() { 0 } else { self.half + 1 };
        self.set(m.from, EMPTY);
        self.set(m.to, if m.promo != 0 { piece(us, m.promo) } else { p });
        self.ep = NO_SQUARE;
        if m.flags & FLAG_EN_PASSANT != 0 {
            self.set(sq(file_of(m.to), rank_of(m.from)), EMPTY);
        } else if m.flags & FLAG_DOUBLE != 0 {
            self.ep = (m.from + m.to) / 2;
        } else if m.flags & FLAG_CASTLE != 0 {
            let rank = m.from & 0x70;
            let (rook_from, rook_to) =
                if m.to > m.from { (rank | 7, rank | 5) } else { (rank, rank | 3) };
            self.set(rook_from, EMPTY);
            self.set(rook_to, piece(us, ROOK));
        }
        if kind_of(p) == KING {
            self.king[us as usize] = m.to;
        }
        for s in [m.from, m.to] {
            self.castle &= match s {
                0x00 => !CASTLE_WQ,
                0x07 => !CASTLE_WK,
                0x04 => !(CASTLE_WK | CASTLE_WQ),
                0x70 => !CASTLE_BQ,
                0x77 => !CASTLE_BK,
                0x74 => !(CASTLE_BK | CASTLE_BQ),
                _ => 0xff,
            };
        }
        self.side = us ^ 1;
        self.hash ^= castle_key(self.castle) ^ ep_key(self.ep) ^ SIDE_KEY;
        if self.attacked(self.king[us as usize], us ^ 1) {
            self.unmake(m, undo);
            return None;
        }
        Some(undo)
    }

    pub fn unmake(&mut self, m: Move, undo: Undo) {
        let us = self.side ^ 1;
        self.side = us;
        let p = self.board[m.to as usize];
        self.board[m.from as usize] = if m.promo != 0 { piece(us, PAWN) } else { p };
        self.board[m.to as usize] = undo.captured;
        if m.flags & FLAG_EN_PASSANT != 0 {
            self.board[sq(file_of(m.to), rank_of(m.from)) as usize] = piece(us ^ 1, PAWN);
        } else if m.flags & FLAG_CASTLE != 0 {
            let rank = m.from & 0x70;
            let (rook_from, rook_to) =
                if m.to > m.from { (rank | 7, rank | 5) } else { (rank, rank | 3) };
            self.board[rook_to as usize] = EMPTY;
            self.board[rook_from as usize] = piece(us, ROOK);
        }
        if kind_of(p) == KING {
            self.king[us as usize] = m.from;
        }
        self.castle = undo.castle;
        self.ep = undo.ep;
        self.half = undo.half;
        self.hash = undo.hash;
    }

    /// Every legal move.
    pub fn legal_moves(&mut self) -> Vec<Move> {
        let mut all = Vec::with_capacity(64);
        self.generate(&mut all, false);
        all.retain(|&m| match self.make(m) {
            Some(u) => {
                self.unmake(m, u);
                true
            }
            None => false,
        });
        all
    }

    /// The number of positions after `depth` half moves (to check the
    /// move generator against published counts).
    pub fn perft(&mut self, depth: u32) -> u64 {
        if depth == 0 {
            return 1;
        }
        let mut list = Vec::with_capacity(64);
        self.generate(&mut list, false);
        let mut n = 0;
        for m in list {
            if let Some(u) = self.make(m) {
                n += self.perft(depth - 1);
                self.unmake(m, u);
            }
        }
        n
    }

    /// Neither side can ever give mate: bare kings, or one knight or
    /// bishop against a bare king.
    fn dead(&self) -> bool {
        let mut minors = 0;
        for s in 0..128usize {
            if s & 0x88 != 0 {
                continue;
            }
            match kind_of(self.board[s]) {
                EMPTY | KING => {}
                KNIGHT | BISHOP => minors += 1,
                _ => return false,
            }
        }
        minors <= 1
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Playing,
    /// The side to move is mated.
    Checkmate,
    Stalemate,
    /// Fifty moves by each side without a capture or a pawn move.
    FiftyMoves,
    /// The same position for the third time.
    Repetition,
    /// Not enough pieces left to give mate.
    Material,
}

/// A game: the position and how it was reached.
#[derive(Clone)]
pub struct Game {
    pub pos: Position,
    played: Vec<(Move, Undo)>,
    /// The hash of every position so far, the current one last.
    hashes: Vec<u64>,
}

impl Default for Game {
    fn default() -> Game {
        Game::new()
    }
}

impl Game {
    pub fn new() -> Game {
        Game::from_position(Position::start())
    }

    pub fn from_position(pos: Position) -> Game {
        let hashes = alloc::vec![pos.hash];
        Game { pos, played: Vec::new(), hashes }
    }

    pub fn legal_moves(&mut self) -> Vec<Move> {
        self.pos.legal_moves()
    }

    /// Plays a legal move (one of [`Game::legal_moves`]).
    pub fn play(&mut self, m: Move) -> bool {
        match self.pos.make(m) {
            Some(u) => {
                self.played.push((m, u));
                self.hashes.push(self.pos.hash);
                true
            }
            None => false,
        }
    }

    /// Takes the last move back.
    pub fn undo(&mut self) -> Option<Move> {
        let (m, u) = self.played.pop()?;
        self.hashes.pop();
        self.pos.unmake(m, u);
        Some(m)
    }

    pub fn last_move(&self) -> Option<Move> {
        self.played.last().map(|&(m, _)| m)
    }

    pub fn move_count(&self) -> usize {
        self.played.len()
    }

    pub fn moves(&self) -> impl Iterator<Item = Move> + '_ {
        self.played.iter().map(|&(m, _)| m)
    }

    fn repetitions(&self) -> usize {
        let h = self.pos.hash;
        let window = (self.pos.half as usize + 1).min(self.hashes.len());
        self.hashes[self.hashes.len() - window..].iter().filter(|&&x| x == h).count()
    }

    pub fn status(&mut self) -> Status {
        if self.legal_moves().is_empty() {
            return if self.pos.in_check() { Status::Checkmate } else { Status::Stalemate };
        }
        if self.pos.dead() {
            Status::Material
        } else if self.pos.half >= 100 {
            Status::FiftyMoves
        } else if self.repetitions() >= 3 {
            Status::Repetition
        } else {
            Status::Playing
        }
    }

    /// The pieces each side has lost, as counts by kind (index 1..=5).
    pub fn captured(&self) -> [[u8; 6]; 2] {
        const START: [u8; 6] = [0, 8, 2, 2, 2, 1];
        let mut left = [[0u8; 6]; 2];
        for s in 0..128usize {
            let p = self.pos.board[s];
            if s & 0x88 == 0 && p != EMPTY && kind_of(p) != KING {
                left[color_of(p) as usize][kind_of(p) as usize] += 1;
            }
        }
        let mut lost = [[0u8; 6]; 2];
        for c in 0..2 {
            // Promoted pawns count as pawns lost only once they are gone.
            let mut extra = 0;
            for k in KNIGHT..=QUEEN {
                let k = k as usize;
                extra += left[c][k].saturating_sub(START[k]);
                lost[c][k] = START[k].saturating_sub(left[c][k]);
            }
            lost[c][PAWN as usize] = START[1].saturating_sub(left[c][PAWN as usize] + extra);
        }
        lost
    }

    /// The move in algebraic notation ("Nf3", "exd5", "O-O", "e8=Q+"),
    /// with the piece letters given for knight, bishop, rook, queen and
    /// king (in that order). Call it before playing the move.
    pub fn notation(&mut self, m: Move, letters: &[char; 5], out: &mut [u8; 16]) -> usize {
        let mut n = 0;
        let mut put = |c: char| {
            let mut b = [0u8; 4];
            for &x in c.encode_utf8(&mut b).as_bytes() {
                if n < 14 {
                    out[n] = x;
                    n += 1;
                }
            }
        };
        let kind = kind_of(self.pos.board[m.from as usize]);
        if m.is_castle() {
            for c in (if m.to > m.from { "O-O" } else { "O-O-O" }).chars() {
                put(c);
            }
        } else {
            if kind == PAWN {
                if m.is_capture() {
                    put((b'a' + file_of(m.from)) as char);
                }
            } else {
                put(letters[(kind - KNIGHT) as usize]);
                // Say which piece when another of the kind could go there.
                let others: Vec<Move> = self
                    .legal_moves()
                    .into_iter()
                    .filter(|o| {
                        o.to == m.to
                            && o.from != m.from
                            && kind_of(self.pos.board[o.from as usize]) == kind
                    })
                    .collect();
                if !others.is_empty() {
                    let same_file = others.iter().any(|o| file_of(o.from) == file_of(m.from));
                    let same_rank = others.iter().any(|o| rank_of(o.from) == rank_of(m.from));
                    if !same_file || same_rank {
                        put((b'a' + file_of(m.from)) as char);
                    }
                    if same_file {
                        put((b'1' + rank_of(m.from)) as char);
                    }
                }
            }
            if m.is_capture() {
                put('x');
            }
            put((b'a' + file_of(m.to)) as char);
            put((b'1' + rank_of(m.to)) as char);
            if m.promo != 0 {
                put('=');
                put(letters[(m.promo - KNIGHT) as usize]);
            }
        }
        if let Some(u) = self.pos.make(m) {
            if self.pos.in_check() {
                put(if self.pos.legal_moves().is_empty() { '#' } else { '+' });
            }
            self.pos.unmake(m, u);
        }
        n
    }
}

// ---- the computer player ----------------------------------------------

// Conventional piece values in hundredths of a pawn, as commonly published.
const VALUE: [i32; 7] = [0, 100, 320, 330, 500, 900, 0];
const MATE: i32 = 30_000;
const INFINITE: i32 = 32_000;
const MAX_PLY: usize = 48;

/// How far a square is from the centre: 1 (the four centre squares), 3, 5
/// or 7 (the edge).
fn centre_distance(file: i32, rank: i32) -> i32 {
    (2 * file - 7).abs().max((2 * rank - 7).abs())
}

/// The value of where a piece stands, seen from its own side (rank 0 is
/// its back rank). `endgame` is 0 (all pieces on) to 256 (bare kings).
fn place_value(kind: u8, file: i32, rank: i32, endgame: i32) -> i32 {
    let cd = centre_distance(file, rank);
    match kind {
        PAWN => {
            let centre = match (file, rank) {
                (3 | 4, 3 | 4) => 18,
                (2..=5, 2..=4) => 6,
                (3 | 4, 1) => -12,
                _ => 0,
            };
            // Advanced pawns matter more as the pieces come off.
            rank * (4 + endgame / 24) + centre
        }
        KNIGHT => 22 - cd * 7 - if rank == 0 { 8 } else { 0 },
        BISHOP => 12 - cd * 3 - if rank == 0 { 8 } else { 0 },
        ROOK => (if rank == 6 { 18 } else { 0 }) + (if file == 3 || file == 4 { 6 } else { 0 }),
        QUEEN => 4 - cd,
        _ => {
            // The king hides in a corner while the queens are on and walks
            // to the centre in the endgame.
            let shelter = match (file, rank) {
                (6 | 1 | 2, 0) => 28,
                (7 | 0, 0) => 16,
                (_, 0) => 0,
                (_, 1) => -18,
                _ => -40,
            };
            let active = 24 - cd * 7;
            (shelter * (256 - endgame) + active * endgame) / 256
        }
    }
}

/// The position's value for the side to move, in hundredths of a pawn.
fn evaluate(p: &Position) -> i32 {
    let mut material = [0i32; 2];
    let mut bishops = [0i32; 2];
    for s in 0..128usize {
        if s & 0x88 == 0 {
            let q = p.board[s];
            if q != EMPTY && kind_of(q) != PAWN {
                material[color_of(q) as usize] += VALUE[kind_of(q) as usize];
                bishops[color_of(q) as usize] += (kind_of(q) == BISHOP) as i32;
            }
        }
    }
    let endgame = (256 - (material[0] + material[1]) * 256 / 6400).clamp(0, 256);
    let mut score = [0i32; 2];
    for s in 0..128usize {
        if s & 0x88 != 0 {
            continue;
        }
        let q = p.board[s];
        if q == EMPTY {
            continue;
        }
        let c = color_of(q) as usize;
        let (file, rank) = ((s & 7) as i32, (s >> 4) as i32);
        let rank = if c == 0 { rank } else { 7 - rank };
        score[c] += VALUE[kind_of(q) as usize] + place_value(kind_of(q), file, rank, endgame);
    }
    for c in 0..2 {
        if bishops[c] >= 2 {
            score[c] += 30;
        }
    }
    let v = score[0] - score[1];
    if p.side == WHITE { v } else { -v }
}

/// How strong the computer plays.
#[derive(Clone, Copy, Debug)]
pub struct Level {
    /// Half moves it looks ahead.
    pub depth: u32,
    /// Positions it may look at.
    pub nodes: u64,
    /// Random error added to each move's value (hundredths of a pawn), so
    /// the lower levels make human-like mistakes.
    pub noise: i32,
}

pub const LEVELS: [Level; 3] = [
    Level { depth: 1, nodes: 2_000, noise: 160 },
    Level { depth: 3, nodes: 40_000, noise: 35 },
    Level { depth: 6, nodes: 600_000, noise: 0 },
];

struct Search<'a> {
    pos: Position,
    /// Moves of every ply, one after the other.
    moves: Vec<Move>,
    scores: Vec<i32>,
    /// Hashes of the game and of the line being looked at.
    path: Vec<u64>,
    killers: [[Move; 2]; MAX_PLY],
    nodes: u64,
    limit: u64,
    stopped: bool,
    stop: &'a mut dyn FnMut() -> bool,
}

impl Search<'_> {
    fn tick(&mut self) -> bool {
        self.nodes += 1;
        if self.nodes >= self.limit || (self.nodes & 1023 == 0 && (self.stop)()) {
            self.stopped = true;
        }
        self.stopped
    }

    /// Generates the moves of this ply at the end of `moves`, best
    /// guesses first; returns where they start.
    fn generate(&mut self, ply: usize, captures_only: bool, first: Move) -> usize {
        let start = self.moves.len();
        self.pos.generate(&mut self.moves, captures_only);
        self.scores.truncate(start);
        for i in start..self.moves.len() {
            let m = self.moves[i];
            let victim =
                if m.is_en_passant() { PAWN } else { kind_of(self.pos.board[m.to as usize]) };
            let mover = kind_of(self.pos.board[m.from as usize]);
            let s = if m == first {
                1_000_000
            } else if m.is_capture() {
                // The most valuable victim with the least valuable piece.
                100_000 + VALUE[victim as usize] * 16 - VALUE[mover as usize]
            } else if m.promo == QUEEN {
                90_000
            } else if ply < MAX_PLY && m == self.killers[ply][0] {
                80_000
            } else if ply < MAX_PLY && m == self.killers[ply][1] {
                79_000
            } else {
                0
            };
            self.scores.push(s);
        }
        start
    }

    /// Moves the best remaining move to position `i`.
    fn pick(&mut self, i: usize) -> Move {
        let mut best = i;
        for j in i + 1..self.moves.len() {
            if self.scores[j] > self.scores[best] {
                best = j;
            }
        }
        self.moves.swap(i, best);
        self.scores.swap(i, best);
        self.moves[i]
    }

    /// Follows captures until the position is quiet, so a piece left
    /// hanging at the end of the line is not counted as won.
    fn quiesce(&mut self, mut alpha: i32, beta: i32, ply: usize) -> i32 {
        if self.tick() {
            return 0;
        }
        let stand = evaluate(&self.pos);
        if stand >= beta || ply >= MAX_PLY - 1 {
            return stand;
        }
        alpha = alpha.max(stand);
        let start = self.generate(ply, true, Move::NONE);
        let mut i = start;
        while i < self.moves.len() {
            let m = self.pick(i);
            i += 1;
            let Some(u) = self.pos.make(m) else { continue };
            let v = -self.quiesce(-beta, -alpha, ply + 1);
            self.pos.unmake(m, u);
            if self.stopped {
                break;
            }
            if v > alpha {
                alpha = v;
                if v >= beta {
                    break;
                }
            }
        }
        self.moves.truncate(start);
        alpha
    }

    fn search(&mut self, mut depth: u32, mut alpha: i32, beta: i32, ply: usize) -> i32 {
        let check = self.pos.in_check();
        if check && ply < MAX_PLY / 2 {
            depth += 1; // look further while in check
        }
        if depth == 0 {
            return self.quiesce(alpha, beta, ply);
        }
        if self.tick() {
            return 0;
        }
        // A position seen before in this line or game is heading for a draw.
        let window = (self.pos.half as usize).min(self.path.len());
        if self.path[self.path.len() - window..].contains(&self.pos.hash) || self.pos.half >= 100 {
            return 0;
        }
        self.path.push(self.pos.hash);
        let start = self.generate(ply, false, Move::NONE);
        let mut i = start;
        let mut legal = 0;
        while i < self.moves.len() {
            let m = self.pick(i);
            i += 1;
            let Some(u) = self.pos.make(m) else { continue };
            legal += 1;
            let v = -self.search(depth - 1, -beta, -alpha, ply + 1);
            self.pos.unmake(m, u);
            if self.stopped {
                break;
            }
            if v > alpha {
                alpha = v;
                if v >= beta {
                    if !m.is_capture() && ply < MAX_PLY && self.killers[ply][0] != m {
                        self.killers[ply][1] = self.killers[ply][0];
                        self.killers[ply][0] = m;
                    }
                    break;
                }
            }
        }
        self.moves.truncate(start);
        self.path.pop();
        if legal == 0 && !self.stopped {
            return if check { -MATE + ply as i32 } else { 0 };
        }
        alpha
    }
}

/// Chooses a move for the side to move, or `None` when the game is over.
/// `stop` is asked now and then whether time is up.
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
    // Start from a random order, so equal moves do not always come out
    // the same.
    for i in (1..root.len()).rev() {
        root.swap(i, rng.below(i as u32 + 1) as usize);
    }
    let mut path = game.hashes.clone();
    path.pop();
    let mut s = Search {
        pos: game.pos.clone(),
        moves: Vec::with_capacity(1024),
        scores: Vec::with_capacity(1024),
        path,
        killers: [[Move::NONE; 2]; MAX_PLY],
        nodes: 0,
        limit: level.nodes,
        stopped: false,
        stop,
    };
    let mut values: Vec<i32> = root.iter().map(|_| 0).collect();
    let mut done = false;
    for depth in 1..=level.depth {
        let mut now = values.clone();
        let mut alpha = -INFINITE;
        s.path.push(s.pos.hash);
        for (i, &m) in root.iter().enumerate() {
            let Some(u) = s.pos.make(m) else { continue };
            // With noise every move needs its true value; without, only
            // whether it beats the best so far.
            let a = if level.noise > 0 { -INFINITE } else { alpha };
            let v = -s.search(depth - 1, -INFINITE, -a, 1);
            s.pos.unmake(m, u);
            if s.stopped {
                break;
            }
            now[i] = if v > alpha || level.noise > 0 { v } else { alpha - 1 };
            alpha = alpha.max(v);
        }
        s.path.pop();
        if s.stopped && done {
            break;
        }
        values = now;
        done = true;
        // Best first for the next, deeper pass.
        let mut order: Vec<usize> = (0..root.len()).collect();
        order.sort_by_key(|&i| -values[i]);
        root = order.iter().map(|&i| root[i]).collect();
        values = order.iter().map(|&i| values[i]).collect();
        if s.stopped || values[0] > MATE - 100 {
            break;
        }
    }
    let mut best = 0;
    let mut best_value = i32::MIN;
    for (i, &v) in values.iter().enumerate() {
        // A forced mate is never spoiled by the noise.
        let v = if v > MATE - 100 { v } else { v + rng.spread(level.noise) };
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

    fn perft(fen: &str, depth: u32) -> u64 {
        Position::from_fen(fen).unwrap().perft(depth)
    }

    // Counts published on the Chess Programming Wiki ("Perft Results").
    #[test]
    fn move_generation_matches_known_counts() {
        let start = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";
        assert_eq!(perft(start, 1), 20);
        assert_eq!(perft(start, 2), 400);
        assert_eq!(perft(start, 3), 8_902);
        assert_eq!(perft(start, 4), 197_281);
        let kiwipete = "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1";
        assert_eq!(perft(kiwipete, 1), 48);
        assert_eq!(perft(kiwipete, 2), 2_039);
        assert_eq!(perft(kiwipete, 3), 97_862);
        let endgame = "8/2p5/3p4/KP5r/1R3p1k/8/4P1P1/8 w - - 0 1";
        assert_eq!(perft(endgame, 1), 14);
        assert_eq!(perft(endgame, 2), 191);
        assert_eq!(perft(endgame, 3), 2_812);
        assert_eq!(perft(endgame, 4), 43_238);
        let promotions = "r3k2r/Pppp1ppp/1b3nbN/nP6/BBP1P3/q4N2/Pp1P2PP/R2Q1RK1 w kq - 0 1";
        assert_eq!(perft(promotions, 1), 6);
        assert_eq!(perft(promotions, 2), 264);
        assert_eq!(perft(promotions, 3), 9_467);
        let middle = "rnbq1k1r/pp1Pbppp/2p5/8/2B5/8/PPP1NnPP/RNBQK2R w KQ - 1 8";
        assert_eq!(perft(middle, 1), 44);
        assert_eq!(perft(middle, 2), 1_486);
        assert_eq!(perft(middle, 3), 62_379);
    }

    #[test]
    fn unmake_restores_the_position() {
        let mut p = Position::from_fen(
            "r3k2r/p1ppqpb1/bn2pnp1/3PN3/1p2P3/2N2Q1p/PPPBBPPP/R3K2R w KQkq - 0 1",
        )
        .unwrap();
        let before = (p.board, p.hash, p.castle, p.ep, p.king);
        for m in p.legal_moves() {
            let u = p.make(m).unwrap();
            assert_eq!(p.hash, p.full_hash(), "hash kept up to date");
            p.unmake(m, u);
            assert!((p.board, p.hash, p.castle, p.ep, p.king) == before);
        }
    }

    fn find(g: &mut Game, text: &str) -> Move {
        let mut b = [0u8; 5];
        g.legal_moves()
            .into_iter()
            .find(|m| {
                let n = m.write(&mut b);
                &b[..n] == text.as_bytes()
            })
            .unwrap_or_else(|| panic!("no move {text}"))
    }

    fn note(g: &mut Game, text: &str) -> alloc::string::String {
        let m = find(g, text);
        let mut out = [0u8; 16];
        let n = g.notation(m, &['N', 'B', 'R', 'Q', 'K'], &mut out);
        g.play(m);
        core::str::from_utf8(&out[..n]).unwrap().into()
    }

    #[test]
    fn a_short_game_ends_in_mate() {
        let mut g = Game::new();
        assert_eq!(note(&mut g, "f2f3"), "f3");
        assert_eq!(note(&mut g, "e7e5"), "e5");
        assert_eq!(note(&mut g, "g2g4"), "g4");
        assert_eq!(g.status(), Status::Playing);
        assert_eq!(note(&mut g, "d8h4"), "Qh4#");
        assert_eq!(g.status(), Status::Checkmate);
        assert!(best_move(&mut g, LEVELS[2], &mut Rng::new(1), &mut || false).is_none());
        g.undo();
        assert_eq!(g.status(), Status::Playing);
        assert_eq!(g.move_count(), 3);
    }

    #[test]
    fn notation_and_special_moves() {
        let mut g = Game::from_position(
            Position::from_fen("r3k2r/1P6/8/3pP3/8/2N3N1/8/R3K2R w KQkq d6 0 1").unwrap(),
        );
        assert_eq!(note(&mut g, "e5d6"), "exd6");
        assert_eq!(g.pos.at(3, 4), EMPTY, "the pawn taken in passing is gone");
        assert_eq!(note(&mut g, "e8g8"), "O-O");
        assert_eq!(note(&mut g, "g3e4"), "Nge4");
        assert_eq!(note(&mut g, "g8g7"), "Kg7");
        assert_eq!(note(&mut g, "b7a8q"), "bxa8=Q");
        assert_eq!(g.captured()[BLACK as usize][ROOK as usize], 1);
        assert_eq!(g.captured()[BLACK as usize][PAWN as usize], 8);
        assert_eq!(g.captured()[WHITE as usize][PAWN as usize], 7);
        assert_eq!(note(&mut g, "f8a8"), "Rxa8");
        assert_eq!(note(&mut g, "e1c1"), "O-O-O");
    }

    #[test]
    fn draws() {
        let mut g =
            Game::from_position(Position::from_fen("7k/5Q2/6K1/8/8/8/8/8 b - - 0 1").unwrap());
        assert_eq!(g.status(), Status::Stalemate);
        let mut g =
            Game::from_position(Position::from_fen("7k/8/6K1/8/8/8/8/5B2 w - - 0 1").unwrap());
        assert_eq!(g.status(), Status::Material);
        let mut g = Game::new();
        for _ in 0..2 {
            for m in ["g1f3", "g8f6", "f3g1", "f6g8"] {
                assert_eq!(g.status(), Status::Playing);
                let m = find(&mut g, m);
                g.play(m);
            }
        }
        assert_eq!(g.status(), Status::Repetition);
        let mut g =
            Game::from_position(Position::from_fen("7k/8/8/8/8/8/R7/K7 w - - 99 80").unwrap());
        let m = find(&mut g, "a2a3");
        g.play(m);
        assert_eq!(g.status(), Status::FiftyMoves);
    }

    fn best(fen: &str, level: usize) -> alloc::string::String {
        let mut g = Game::from_position(Position::from_fen(fen).unwrap());
        let m = best_move(&mut g, LEVELS[level], &mut Rng::new(7), &mut || false).unwrap();
        let mut b = [0u8; 5];
        let n = m.write(&mut b);
        core::str::from_utf8(&b[..n]).unwrap().into()
    }

    #[test]
    fn the_computer_finds_tactics() {
        // Mate in one.
        assert_eq!(best("6k1/5ppp/8/8/8/8/5PPP/R5K1 w - - 0 1", 2), "a1a8");
        assert_eq!(best("6k1/5ppp/8/8/8/8/5PPP/R5K1 w - - 0 1", 1), "a1a8");
        // Mate in two: the queen sacrifice on g8 forces a smothered mate.
        assert_eq!(best("r6k/6pp/7N/8/8/1Q6/6PP/6K1 w - - 0 1", 2), "b3g8");
        // A free queen.
        assert_eq!(best("4k3/8/8/3q4/8/2N5/8/4K3 w - - 0 1", 2), "c3d5");
        // Do not take a defended pawn with the queen.
        assert_ne!(best("4k3/2p5/3p4/8/8/8/8/3QK3 w - - 0 1", 2), "d1d6");
    }

    #[test]
    fn the_computer_plays_a_whole_game_against_itself() {
        let mut g = Game::new();
        let mut rng = Rng::new(42);
        let mut plies = 0;
        while g.status() == Status::Playing && plies < 300 {
            let level = LEVELS[if plies % 2 == 0 { 1 } else { 0 }];
            let m = best_move(&mut g, level, &mut rng, &mut || false).unwrap();
            assert!(g.legal_moves().contains(&m));
            assert!(g.play(m));
            plies += 1;
        }
        // The stronger level (white) should not be the one mated.
        if g.status() == Status::Checkmate {
            assert_eq!(g.pos.side, BLACK, "medium lost to easy");
        }
    }

    #[test]
    fn the_search_stops_when_asked() {
        let mut g = Game::new();
        let mut asked = 0;
        let level = Level { depth: 30, nodes: u64::MAX, noise: 0 };
        let m = best_move(&mut g, level, &mut Rng::new(3), &mut || {
            asked += 1;
            asked > 20
        });
        assert!(m.is_some());
        assert!(asked <= 22);
    }
}
