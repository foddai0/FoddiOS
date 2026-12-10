//! The mouse pointer: an arrow with a dark outline, white fill and a soft
//! shadow down and to the right.

use foddi_gfx::Color;

/// B = outline, W = fill, S = shadow, space = transparent.
pub const SHAPE: [&[u8; 14]; 21] = [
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
pub const WIDTH: i32 = 14;
pub const HEIGHT: i32 = 21;

/// The pointer's colour at a shape cell, over `under`.
pub fn color(cell: u8, under: Color) -> Color {
    match cell {
        b'B' => Color::hex(0x0f1115),
        b'W' => Color::hex(0xffffff),
        _ => Color::hex(0x000000).over(under, 60),
    }
}
