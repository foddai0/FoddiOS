//! Mouse pointer shapes: an arrow, double arrows shown over the edges
//! and corners of windows that can be resized, and the shapes programs
//! ask for over their windows (`SURFACE_CURSOR`). Each has a dark outline,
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
    /// Over text that can be selected (an I-beam).
    Text,
    /// The program is busy (an hourglass).
    Wait,
    /// Precise selection (a cross).
    Cross,
    /// A link (a pointing hand).
    Hand,
    /// Moving something (arrows in four directions).
    Move,
    /// Not allowed (a barred circle).
    No,
    /// No pointer: the program hid it over its window.
    Hidden,
}

impl Cursor {
    pub fn shape(self) -> &'static Shape {
        match self {
            Cursor::Arrow => &ARROW,
            Cursor::ResizeEw => &RESIZE_EW,
            Cursor::ResizeNs => &RESIZE_NS,
            Cursor::ResizeNwse => &RESIZE_NWSE,
            Cursor::ResizeNesw => &RESIZE_NESW,
            Cursor::Text => &TEXT,
            Cursor::Wait => &WAIT,
            Cursor::Cross => &CROSS,
            Cursor::Hand => &HAND,
            Cursor::Move => &MOVE,
            Cursor::No => &NO,
            Cursor::Hidden => &HIDDEN,
        }
    }

    /// The shape a program asks for with `SURFACE_CURSOR` (a `POINTER_*`
    /// code); unknown codes get the arrow.
    pub fn from_code(code: u64) -> Cursor {
        use libfoddi::display::*;
        match code {
            POINTER_TEXT => Cursor::Text,
            POINTER_WAIT => Cursor::Wait,
            POINTER_CROSS => Cursor::Cross,
            POINTER_HAND => Cursor::Hand,
            POINTER_RESIZE_EW => Cursor::ResizeEw,
            POINTER_RESIZE_NS => Cursor::ResizeNs,
            POINTER_RESIZE_NWSE => Cursor::ResizeNwse,
            POINTER_RESIZE_NESW => Cursor::ResizeNesw,
            POINTER_MOVE => Cursor::Move,
            POINTER_NO => Cursor::No,
            POINTER_NONE => Cursor::Hidden,
            _ => Cursor::Arrow,
        }
    }

    /// The name used in log lines.
    pub fn name(self) -> &'static str {
        match self {
            Cursor::Arrow => "arrow",
            Cursor::ResizeEw => "resize-ew",
            Cursor::ResizeNs => "resize-ns",
            Cursor::ResizeNwse => "resize-nwse",
            Cursor::ResizeNesw => "resize-nesw",
            Cursor::Text => "text",
            Cursor::Wait => "wait",
            Cursor::Cross => "cross",
            Cursor::Hand => "hand",
            Cursor::Move => "move",
            Cursor::No => "no",
            Cursor::Hidden => "hidden",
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
const TEXT_ROWS: [&[u8]; 18] = [
    b"BBB BBB", b"BWWBWWB", b" BBWBB ", b"   W   ", b"  BWB  ", b"  BWB  ", b"  BWB  ", b"  BWB  ",
    b"  BWB  ", b"  BWB  ", b"  BWB  ", b"  BWB  ", b"  BWB  ", b"  BWB  ", b"   W   ", b" BBWBB ",
    b"BWWBWWB", b"BBB BBB",
];
const WAIT_ROWS: [&[u8]; 19] = [
    b"BBBBBBBBBBBBB",
    b"BWWWWWWWWWWWB",
    b"BBBBBBBBBBBBB",
    b" BWWWWWWWWWB ",
    b" BWBBBBBBBWB ",
    b"  BWBBBBBWB  ",
    b"   BWBBBWB   ",
    b"    BWBWB    ",
    b"     BWB     ",
    b"     BWB     ",
    b"    BWWWB    ",
    b"   BWWBWWB   ",
    b"  BWWWWWWWB  ",
    b" BWWWBBBWWWB ",
    b" BWBBBBBBBWB ",
    b" BWWWWWWWWWB ",
    b"BBBBBBBBBBBBB",
    b"BWWWWWWWWWWWB",
    b"BBBBBBBBBBBBB",
];
const CROSS_ROWS: [&[u8]; 19] = [
    b"        BBB        ",
    b"        BWB        ",
    b"        BWB        ",
    b"        BWB        ",
    b"        BWB        ",
    b"        BWB        ",
    b"        BWB        ",
    b"        BBB        ",
    b"BBBBBBBB   BBBBBBBB",
    b"BWWWWWWW   WWWWWWWB",
    b"BBBBBBBB   BBBBBBBB",
    b"        BBB        ",
    b"        BWB        ",
    b"        BWB        ",
    b"        BWB        ",
    b"        BWB        ",
    b"        BWB        ",
    b"        BWB        ",
    b"        BBB        ",
];
const HAND_ROWS: [&[u8]; 22] = [
    b"     BB          ",
    b"    BWWB         ",
    b"    BWWB         ",
    b"    BWWB         ",
    b"    BWWB         ",
    b"    BWWBBB       ",
    b"    BWWBWWBBB    ",
    b"    BWWBWWBWWBB  ",
    b"    BWWBWWBWWBWB ",
    b"BBB BWWBWWBWWBWWB",
    b"BWWBBWWWWWWWWBWWB",
    b"BWWWBWWWWWWWWWWWB",
    b" BWWBWWWWWWWWWWWB",
    b"  BWWWWWWWWWWWWWB",
    b"  BWWWWWWWWWWWWWB",
    b"   BWWWWWWWWWWWWB",
    b"   BWWWWWWWWWWWB ",
    b"    BWWWWWWWWWWB ",
    b"    BWWWWWWWWWB  ",
    b"     BWWWWWWWWB  ",
    b"     BWWWWWWWWB  ",
    b"     BBBBBBBBBB  ",
];
const MOVE_ROWS: [&[u8]; 21] = [
    b"          B          ",
    b"         BWB         ",
    b"        BWWWB        ",
    b"       BWWWWWB       ",
    b"       BBBWBBB       ",
    b"    B    BWB    B    ",
    b"   BB    BWB    BB   ",
    b"  BWB    BWB    BWB  ",
    b" BWWBBBBBBWBBBBBBWWB ",
    b"BWWWWWWWWWWWWWWWWWWWB",
    b" BWWBBBBBBWBBBBBBWWB ",
    b"  BWB    BWB    BWB  ",
    b"   BB    BWB    BB   ",
    b"    B    BWB    B    ",
    b"       BBBWBBB       ",
    b"       BWWWWWB       ",
    b"        BWWWB        ",
    b"         BWB         ",
    b"          B          ",
    b"                     ",
    b"                     ",
];
const NO_ROWS: [&[u8]; 17] = [
    b"     BBBBBBB     ",
    b"   BBWWWWWWWBB   ",
    b"  BWWWBBBBBWWWB  ",
    b" BWWBB     BWWWB ",
    b" BWB      BWWWWB ",
    b"BWWB     BWWWBWWB",
    b"BWB     BWWWB BWB",
    b"BWB    BWWWB  BWB",
    b"BWB   BWWWB   BWB",
    b"BWB  BWWWB    BWB",
    b"BWB BWWWB     BWB",
    b"BWWBWWWB     BWWB",
    b" BWWWWB      BWB ",
    b" BWWWB     BBWWB ",
    b"  BWWWBBBBBWWWB  ",
    b"   BBWWWWWWWBB   ",
    b"     BBBBBBB     ",
];

static TEXT: Shape = Shape { rows: &TEXT_ROWS, hot_x: 3, hot_y: 9 };
static WAIT: Shape = Shape { rows: &WAIT_ROWS, hot_x: 6, hot_y: 9 };
static CROSS: Shape = Shape { rows: &CROSS_ROWS, hot_x: 9, hot_y: 9 };
static HAND: Shape = Shape { rows: &HAND_ROWS, hot_x: 5, hot_y: 0 };
static MOVE: Shape = Shape { rows: &MOVE_ROWS, hot_x: 10, hot_y: 9 };
static NO: Shape = Shape { rows: &NO_ROWS, hot_x: 8, hot_y: 8 };
const HIDDEN_ROWS: [&[u8]; 1] = [b" "];
static HIDDEN: Shape = Shape { rows: &HIDDEN_ROWS, hot_x: 0, hot_y: 0 };

/// The pointer's colour at a shape cell, over `under`.
pub fn color(cell: u8, under: Color) -> Color {
    match cell {
        b'B' => Color::hex(0x0f1115),
        b'W' => Color::hex(0xffffff),
        _ => Color::hex(0x000000).over(under, 60),
    }
}
