//! Mouse pointer shapes: an arrow, and double arrows shown over the edges
//! and corners of windows that can be resized. Each has a dark outline,
//! a white fill and (the arrow) a soft shadow down and to the right.

use foddi_gfx::Color;

/// A pointer picture: rows of cells (B = outline, W = fill, S = shadow,
/// space = transparent) and the hot spot, the cell that is at the
/// pointer's position.
pub struct Shape {
    pub rows: &'static [&'static [u8]],
    pub hot_x: i32,
    pub hot_y: i32,
}

impl Shape {
    pub fn width(&self) -> i32 {
        self.rows[0].len() as i32
    }

    pub fn height(&self) -> i32 {
        self.rows.len() as i32
    }
}

/// Which picture the pointer shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cursor {
    Arrow,
    /// Left or right edge.
    ResizeEw,
    /// Top or bottom edge.
    ResizeNs,
    /// Top-left or bottom-right corner.
    ResizeNwse,
    /// Top-right or bottom-left corner.
    ResizeNesw,
}

impl Cursor {
    pub fn shape(self) -> &'static Shape {
        match self {
            Cursor::Arrow => &ARROW,
            Cursor::ResizeEw => &RESIZE_EW,
            Cursor::ResizeNs => &RESIZE_NS,
            Cursor::ResizeNwse => &RESIZE_NWSE,
            Cursor::ResizeNesw => &RESIZE_NESW,
        }
    }
}

const ARROW_ROWS: [&[u8]; 21] = [
    b"B             ",
    b"BB            ",
    b"BWB           ",
    b"BWWB          ",
    b"BWWWB         ",
    b"BWWWWB        ",
    b"BWWWWWB       ",
    b"BWWWWWWB      ",
    b"BWWWWWWWB     ",
    b"BWWWWWWWWB    ",
    b"BWWWWWWWWWB   ",
    b"BWWWWWWWWWWB  ",
    b"BWWWWWWBBBBBS ",
    b"BWWWBWWBSSSSS ",
    b"BWWBSBWWBS    ",
    b"BWBS BWWBS    ",
    b"BBS   BWWBS   ",
    b"BS    BWWBS   ",
    b" S     BWWBS  ",
    b"       BBBS   ",
    b"        SS    ",
];
const EW_ROWS: [&[u8]; 9] = [
    b"    B           B    ",
    b"   BB           BB   ",
    b"  BWB           BWB  ",
    b" BWWBBBBBBBBBBBBBWWB ",
    b"BWWWWWWWWWWWWWWWWWWWB",
    b" BWWBBBBBBBBBBBBBWWB ",
    b"  BWB           BWB  ",
    b"   BB           BB   ",
    b"    B           B    ",
];
const NS_ROWS: [&[u8]; 21] = [
    b"    B    ",
    b"   BWB   ",
    b"  BWWWB  ",
    b" BWWWWWB ",
    b"BBBBWBBBB",
    b"   BWB   ",
    b"   BWB   ",
    b"   BWB   ",
    b"   BWB   ",
    b"   BWB   ",
    b"   BWB   ",
    b"   BWB   ",
    b"   BWB   ",
    b"   BWB   ",
    b"   BWB   ",
    b"   BWB   ",
    b"BBBBWBBBB",
    b" BWWWWWB ",
    b"  BWWWB  ",
    b"   BWB   ",
    b"    B    ",
];
const NWSE_ROWS: [&[u8]; 17] = [
    b"BBBBBBBB         ",
    b"BWWWWWWB         ",
    b"BWWWWWBB         ",
    b"BWWWWBB          ",
    b"BWWWWBB          ",
    b"BWWBBWBB         ",
    b"BWBBBBWBB        ",
    b"BBB  BBWBB       ",
    b"      BBWBB      ",
    b"       BBWBB  BBB",
    b"        BBWBBBBWB",
    b"         BBWBBWWB",
    b"          BBWWWWB",
    b"          BBWWWWB",
    b"         BBWWWWWB",
    b"         BWWWWWWB",
    b"         BBBBBBBB",
];
const NESW_ROWS: [&[u8]; 17] = [
    b"         BBBBBBBB",
    b"         BWWWWWWB",
    b"         BBWWWWWB",
    b"          BBWWWWB",
    b"          BBWWWWB",
    b"         BBWBBWWB",
    b"        BBWBBBBWB",
    b"       BBWBB  BBB",
    b"      BBWBB      ",
    b"BBB  BBWBB       ",
    b"BWBBBBWBB        ",
    b"BWWBBWBB         ",
    b"BWWWWBB          ",
    b"BWWWWBB          ",
    b"BWWWWWBB         ",
    b"BWWWWWWB         ",
    b"BBBBBBBB         ",
];

static ARROW: Shape = Shape { rows: &ARROW_ROWS, hot_x: 0, hot_y: 0 };
static RESIZE_EW: Shape = Shape { rows: &EW_ROWS, hot_x: 10, hot_y: 4 };
static RESIZE_NS: Shape = Shape { rows: &NS_ROWS, hot_x: 4, hot_y: 10 };
static RESIZE_NWSE: Shape = Shape { rows: &NWSE_ROWS, hot_x: 8, hot_y: 8 };
static RESIZE_NESW: Shape = Shape { rows: &NESW_ROWS, hot_x: 8, hot_y: 8 };

/// The pointer's colour at a shape cell, over `under`.
pub fn color(cell: u8, under: Color) -> Color {
    match cell {
        b'B' => Color::hex(0x0f1115),
        b'W' => Color::hex(0xffffff),
        _ => Color::hex(0x000000).over(under, 60),
    }
}
