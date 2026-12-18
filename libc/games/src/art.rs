//! The pieces, drawn as smooth shapes of our own design: each is a list
//! of simple forms on a 1000 x 1000 sheet, filled at four times the size
//! asked for and scaled down, so the edges come out soft.

use alloc::vec;
use alloc::vec::Vec;

use foddi_gfx::{Canvas, Color};

use crate::chess::{BISHOP, KING, KNIGHT, PAWN, QUEEN, ROOK};

/// One form of a shape. Coordinates are on the 1000 x 1000 sheet, y down.
#[derive(Clone, Copy)]
pub enum Form {
    /// A filled polygon.
    Poly(&'static [(i16, i16)]),
    /// A form with the same outline left and right of the middle (x 500):
    /// half widths and heights from top to bottom.
    Sym(&'static [(i16, i16)]),
    /// An ellipse: centre and radii.
    Oval(i16, i16, i16, i16),
    /// A rectangle: left, top, right, bottom.
    Rect(i16, i16, i16, i16),
    /// The same, cut out of what is already there.
    CutPoly(&'static [(i16, i16)]),
    CutOval(i16, i16, i16, i16),
    CutRect(i16, i16, i16, i16),
}

use Form::*;

const BASE: Form = Sym(&[(175, 770), (215, 800), (235, 835), (275, 850), (285, 905)]);

const PAWN_FORMS: &[Form] = &[
    BASE,
    Sym(&[(70, 470), (80, 560), (110, 660), (160, 740), (180, 775)]),
    Oval(500, 472, 132, 30),
    Oval(500, 350, 116, 116),
];

const ROOK_FORMS: &[Form] = &[
    BASE,
    Sym(&[(150, 365), (128, 420), (132, 600), (165, 730), (185, 775)]),
    Rect(315, 245, 685, 372),
    CutRect(398, 245, 448, 300),
    CutRect(552, 245, 602, 300),
];

const BISHOP_FORMS: &[Form] = &[
    BASE,
    Sym(&[(60, 450), (75, 560), (105, 660), (155, 740), (180, 775)]),
    Oval(500, 458, 126, 28),
    Sym(&[(0, 168), (48, 215), (88, 290), (98, 350), (84, 410), (56, 448)]),
    Oval(500, 158, 35, 35),
    CutPoly(&[(528, 222), (556, 242), (500, 330), (472, 310)]),
];

const QUEEN_FORMS: &[Form] = &[
    BASE,
    Sym(&[(75, 480), (85, 560), (110, 660), (160, 740), (185, 775)]),
    Oval(500, 474, 142, 30),
    Poly(&[
        (365, 472),
        (285, 265),
        (395, 395),
        (405, 225),
        (465, 385),
        (500, 205),
        (535, 385),
        (595, 225),
        (605, 395),
        (715, 265),
        (635, 472),
    ]),
    Oval(285, 255, 31, 31),
    Oval(405, 215, 31, 31),
    Oval(500, 195, 31, 31),
    Oval(595, 215, 31, 31),
    Oval(715, 255, 31, 31),
];

const KING_FORMS: &[Form] = &[
    BASE,
    Sym(&[(75, 480), (85, 560), (110, 660), (160, 740), (185, 775)]),
    Oval(500, 474, 142, 30),
    Sym(&[(120, 262), (165, 285), (172, 320), (160, 350), (112, 470)]),
    Rect(477, 95, 523, 275),
    Rect(425, 142, 575, 188),
];

const KNIGHT_FORMS: &[Form] = &[
    BASE,
    Poly(&[
        (322, 790),
        (328, 700),
        (365, 610),
        (425, 535),
        (438, 488),
        (360, 512),
        (290, 552),
        (228, 532),
        (204, 474),
        (236, 404),
        (300, 332),
        (360, 262),
        (392, 196),
        (424, 124),
        (466, 194),
        (546, 214),
        (626, 286),
        (682, 400),
        (702, 540),
        (696, 680),
        (678, 790),
    ]),
    CutOval(352, 362, 19, 19),
    CutPoly(&[(236, 500), (252, 494), (262, 512), (246, 520)]),
];

/// The crown on a draughts king.
const CROWN_FORMS: &[Form] = &[
    Poly(&[
        (230, 700),
        (170, 330),
        (345, 520),
        (500, 250),
        (655, 520),
        (830, 330),
        (770, 700),
    ]),
    Rect(230, 740, 770, 810),
    Oval(170, 310, 52, 52),
    Oval(500, 230, 52, 52),
    Oval(830, 310, 52, 52),
];

/// A shape as two coverage maps: the shape itself and the shape grown by
/// a line's width (its outline).
pub struct Sprite {
    pub size: i32,
    fill: Vec<u8>,
    edge: Vec<u8>,
}

const OVER: i32 = 4;

fn span(bits: &mut [u8], hi: i32, y: i32, from: i32, to: i32, on: bool) {
    if !(0..hi).contains(&y) {
        return;
    }
    let (from, to) = (from.clamp(0, hi), to.clamp(0, hi));
    if from < to {
        bits[(y * hi + from) as usize..(y * hi + to) as usize].fill(on as u8);
    }
}

fn polygon(bits: &mut [u8], hi: i32, pts: &[(i32, i32)], on: bool) {
    // Points are in 1/1000 of the sheet; rows are tested at their centre.
    let to_px = |v: i32| v as i64 * hi as i64;
    let mut xs = [0i64; 32];
    for y in 0..hi {
        let yc = (2 * y as i64 + 1) * 500; // (y + 0.5) * 1000
        let mut n = 0;
        for i in 0..pts.len() {
            let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
            let (ay, by) = (to_px(a.1), to_px(b.1));
            if (ay <= yc) != (by <= yc) && n < xs.len() {
                xs[n] = to_px(a.0) + (to_px(b.0) - to_px(a.0)) * (yc - ay) / (by - ay);
                n += 1;
            }
        }
        xs[..n].sort_unstable();
        for pair in xs[..n].chunks_exact(2) {
            let from = ((pair[0] + 500) / 1000) as i32;
            let to = ((pair[1] + 500) / 1000) as i32;
            span(bits, hi, y, from, to, on);
        }
    }
}

fn oval(bits: &mut [u8], hi: i32, (cx, cy, rx, ry): (i32, i32, i32, i32), on: bool) {
    let s = |v: i32| v as i64 * hi as i64 / 1000;
    let (cx, cy, rx, ry) = (s(cx), s(cy), s(rx).max(1), s(ry).max(1));
    for y in (cy - ry)..=(cy + ry) {
        let dy = 2 * (y - cy) + 1;
        // Half width of the ellipse on this row.
        let inside = 4 * ry * ry - dy * dy;
        if inside <= 0 {
            continue;
        }
        let half = crate::fixed::isqrt((inside * rx * rx / (ry * ry)) as u64) as i64 / 2;
        span(bits, hi, y as i32, (cx - half) as i32, (cx + half) as i32, on);
    }
}

impl Sprite {
    /// Draws the forms `size` pixels square, with an outline `line`
    /// thousandths of the sheet wide.
    pub fn new(forms: &[Form], size: i32, line: i32) -> Sprite {
        let hi = size * OVER;
        let mut bits = vec![0u8; (hi * hi) as usize];
        let mut pts = [(0i32, 0i32); 32];
        for f in forms {
            match *f {
                Poly(p) | CutPoly(p) => {
                    for (i, q) in p.iter().enumerate() {
                        pts[i] = (q.0 as i32, q.1 as i32);
                    }
                    polygon(&mut bits, hi, &pts[..p.len()], matches!(f, Poly(_)));
                }
                Sym(p) => {
                    let n = p.len();
                    for (i, q) in p.iter().enumerate() {
                        pts[i] = (500 + q.0 as i32, q.1 as i32);
                        pts[2 * n - 1 - i] = (500 - q.0 as i32, q.1 as i32);
                    }
                    polygon(&mut bits, hi, &pts[..2 * n], true);
                }
                Oval(a, b, c, d) | CutOval(a, b, c, d) => {
                    let on = matches!(f, Oval(..));
                    oval(&mut bits, hi, (a as i32, b as i32, c as i32, d as i32), on);
                }
                Rect(l, t, r, b) | CutRect(l, t, r, b) => {
                    let s = |v: i16| v as i32 * hi / 1000;
                    for y in s(t)..s(b) {
                        span(&mut bits, hi, y, s(l), s(r), matches!(f, Rect(..)));
                    }
                }
            }
        }
        let fill = shrink(&bits, hi, size);
        // The outline: the shape grown sideways, then up and down.
        let grow = (line * hi / 1000).max(1);
        let mut wide = vec![0u8; bits.len()];
        for y in 0..hi {
            let row = (y * hi) as usize;
            let mut reach = 0;
            for x in -grow..hi {
                let ahead = x + grow;
                if ahead < hi && bits[row + ahead as usize] != 0 {
                    reach = 2 * grow + 1;
                }
                if x >= 0 && reach > 0 {
                    wide[row + x as usize] = 1;
                }
                reach -= 1;
            }
        }
        let mut grown = vec![0u8; bits.len()];
        for x in 0..hi {
            let mut reach = 0;
            for y in -grow..hi {
                let ahead = y + grow;
                if ahead < hi && wide[(ahead * hi + x) as usize] != 0 {
                    reach = 2 * grow + 1;
                }
                if y >= 0 && reach > 0 {
                    grown[(y * hi + x) as usize] = 1;
                }
                reach -= 1;
            }
        }
        Sprite { size, fill, edge: shrink(&grown, hi, size) }
    }

    /// Draws the sprite with its top left corner at (x, y): the outline
    /// in `line`, the inside shading from `top` to `bottom`. `alpha` is
    /// 0..=255.
    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32, top: Color, bottom: Color, line: Color, alpha: u32) {
        let n = self.size;
        for row in 0..n {
            let shade = Color(crate::r3d::mix(top.0, bottom.0, (row * 256 / n) as u32));
            for col in 0..n {
                let i = (row * n + col) as usize;
                let (e, f) = (self.edge[i] as u32, self.fill[i] as u32);
                if e == 0 {
                    continue;
                }
                // Lighter on the left, as if lit from there.
                let lit = Color(crate::r3d::mix(shade.0, 0xffffff, ((n - col) * 28 / n) as u32));
                let colour = Color(crate::r3d::mix(line.0, lit.0, f * 256 / 255));
                c.blend(x + col, y + row, colour, e * alpha / 255);
            }
        }
    }

    /// Draws only the shape, in one colour.
    pub fn stamp(&self, c: &mut Canvas, x: i32, y: i32, colour: Color, alpha: u32) {
        c.draw_mask_alpha(x, y, self.size, &self.fill, colour, alpha);
    }
}

trait MaskAlpha {
    fn draw_mask_alpha(&mut self, x: i32, y: i32, n: i32, mask: &[u8], c: Color, alpha: u32);
}

impl MaskAlpha for Canvas<'_> {
    fn draw_mask_alpha(&mut self, x: i32, y: i32, n: i32, mask: &[u8], c: Color, alpha: u32) {
        for row in 0..n {
            for col in 0..n {
                let m = mask[(row * n + col) as usize] as u32;
                if m != 0 {
                    self.blend(x + col, y + row, c, m * alpha / 255);
                }
            }
        }
    }
}

fn shrink(bits: &[u8], hi: i32, size: i32) -> Vec<u8> {
    let mut out = vec![0u8; (size * size) as usize];
    for y in 0..size {
        for x in 0..size {
            let mut sum = 0u32;
            for dy in 0..OVER {
                let row = ((y * OVER + dy) * hi + x * OVER) as usize;
                for b in &bits[row..row + OVER as usize] {
                    sum += *b as u32;
                }
            }
            out[(y * size + x) as usize] = (sum * 255 / (OVER * OVER) as u32) as u8;
        }
    }
    out
}

/// The chess pieces and the draughts crown at one size.
pub struct Pieces {
    pub size: i32,
    chess: [Sprite; 6],
    pub crown: Sprite,
}

/// The colours of a side's pieces: top and bottom of the shading, and
/// the outline.
pub struct Ink {
    pub top: Color,
    pub bottom: Color,
    pub line: Color,
}

pub const WHITE_INK: Ink =
    Ink { top: Color(0xfbfaf6), bottom: Color(0xcfd2dc), line: Color(0x1a2030) };
pub const BLACK_INK: Ink =
    Ink { top: Color(0x4a5470), bottom: Color(0x1b2030), line: Color(0x090c14) };

impl Pieces {
    pub fn new(size: i32) -> Pieces {
        let line = if size >= 48 { 16 } else { 22 };
        let make = |f: &[Form]| Sprite::new(f, size, line);
        Pieces {
            size,
            chess: [
                make(PAWN_FORMS),
                make(KNIGHT_FORMS),
                make(BISHOP_FORMS),
                make(ROOK_FORMS),
                make(QUEEN_FORMS),
                make(KING_FORMS),
            ],
            crown: Sprite::new(CROWN_FORMS, size * 2 / 5, 0),
        }
    }

    /// Draws a chess piece of a kind ([`PAWN`]..=[`KING`]).
    pub fn chess(&self, c: &mut Canvas, x: i32, y: i32, kind: u8, white: bool, alpha: u32) {
        debug_assert!((PAWN..=KING).contains(&kind));
        let _ = (KNIGHT, BISHOP, ROOK, QUEEN);
        let ink = if white { &WHITE_INK } else { &BLACK_INK };
        self.chess[(kind - PAWN) as usize].draw(c, x, y, ink.top, ink.bottom, ink.line, alpha);
    }

    /// Draws a draughts piece centred in the square at (x, y).
    pub fn disc(&self, c: &mut Canvas, x: i32, y: i32, white: bool, king: bool) {
        let n = self.size;
        let (cx, cy) = (x + n / 2, y + n / 2);
        let r = n * 38 / 100;
        let (face, side, groove) = if white {
            (Color(0xf4f1e9), Color(0xa9a59a), Color(0xd4d0c4))
        } else {
            (Color(0x2f374e), Color(0x0c0f17), Color(0x1b2132))
        };
        let thick = (n / 14).max(2);
        let one = |c: &mut Canvas, cy: i32| {
            c.fill_circle(cx, cy + thick, r, side);
            c.fill_rect(foddi_gfx::Rect::new(cx - r, cy, 2 * r, thick), side);
            c.fill_circle(cx, cy, r, face);
            c.fill_circle(cx, cy, r * 78 / 100, groove);
            c.fill_circle(cx, cy, r * 68 / 100, face);
        };
        // Its shadow on the board.
        let shadow = foddi_gfx::Rect::new(cx - r, cy - r + thick + 3, 2 * r, 2 * r);
        c.fill_round_rect_alpha(shadow, r, Color(0x05070c), 70);
        if king {
            // A king is two pieces, one on the other, with a crown.
            one(c, cy + thick / 2);
            one(c, cy - thick);
            let s = self.crown.size;
            let gold = if white { Color(0xb8862b) } else { Color(0xe9c46a) };
            self.crown.stamp(c, cx - s / 2, cy - thick - s / 2 - 1, gold, 255);
        } else {
            one(c, cy);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sprites_have_a_soft_edge_and_an_outline() {
        let p = Pieces::new(64);
        for s in &p.chess {
            let filled = s.fill.iter().filter(|&&v| v == 255).count();
            let soft = s.fill.iter().filter(|&&v| v > 0 && v < 255).count();
            let outline = s.edge.iter().filter(|&&v| v > 0).count();
            assert!(filled > 600 && filled < 2600, "{filled} px inside");
            assert!(soft > 60, "{soft} px on the edge");
            assert!(outline > filled + soft, "the outline is wider than the shape");
            // Nothing touches the sides of the square.
            for i in 0..64 {
                assert_eq!(s.edge[i], 0);
                assert_eq!(s.edge[i * 64], 0);
                assert_eq!(s.edge[i * 64 + 63], 0);
            }
        }
    }
}
