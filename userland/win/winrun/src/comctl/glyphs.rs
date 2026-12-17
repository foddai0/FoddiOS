//! The standard toolbar images (`IDB_STD_*`, `IDB_VIEW_*`, `IDB_HIST_*`
//! from `HINST_COMMCTRL`): small pictures drawn here in code, 16 by 16,
//! and scaled to 24 by 24 for the large sets. They follow the meaning of
//! each documented index (`STD_FILENEW`, `VIEW_DETAILS`, ...), not any
//! particular look.

use alloc::vec::Vec;

const S: i32 = 16;

/// An image: its pixels and the ones to leave transparent.
pub type Image = (Vec<u32>, Vec<bool>);

const INK: u32 = 0x3c3c3c;
const PAPER: u32 = 0xffffff;
const BLUE: u32 = 0x2b79d0;
const YELLOW: u32 = 0xe8b43c;
const RED: u32 = 0xd83b3b;
const GREEN: u32 = 0x2f9e44;
const GRAY: u32 = 0x8a8a8a;
const BROWN: u32 = 0xa06a32;

/// A 16 by 16 picture being drawn: pixels and which ones are drawn.
struct Canvas {
    px: [u32; (S * S) as usize],
    set: [bool; (S * S) as usize],
}

impl Canvas {
    fn new() -> Canvas {
        Canvas { px: [0; (S * S) as usize], set: [false; (S * S) as usize] }
    }

    fn dot(&mut self, x: i32, y: i32, c: u32) {
        if (0..S).contains(&x) && (0..S).contains(&y) {
            let i = (y * S + x) as usize;
            self.px[i] = c;
            self.set[i] = true;
        }
    }

    fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, c: u32) {
        for yy in y..y + h {
            for xx in x..x + w {
                self.dot(xx, yy, c);
            }
        }
    }

    fn frame(&mut self, x: i32, y: i32, w: i32, h: i32, c: u32) {
        self.fill(x, y, w, 1, c);
        self.fill(x, y + h - 1, w, 1, c);
        self.fill(x, y, 1, h, c);
        self.fill(x + w - 1, y, 1, h, c);
    }

    fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: u32) {
        let (dx, dy) = ((x1 - x0).abs(), -(y1 - y0).abs());
        let (sx, sy) = (if x0 < x1 { 1 } else { -1 }, if y0 < y1 { 1 } else { -1 });
        let (mut x, mut y, mut err) = (x0, y0, dx + dy);
        loop {
            self.dot(x, y, c);
            if x == x1 && y == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x += sx;
            }
            if e2 <= dx {
                err += dx;
                y += sy;
            }
        }
    }

    /// A ring (`inner` > 0) or a disc around (cx, cy).
    fn ring(&mut self, cx: i32, cy: i32, outer: i32, inner: i32, c: u32) {
        for y in cy - outer..=cy + outer {
            for x in cx - outer..=cx + outer {
                let d = (x - cx) * (x - cx) + (y - cy) * (y - cy);
                if d <= outer * outer + outer / 2 && d >= inner * inner {
                    self.dot(x, y, c);
                }
            }
        }
    }

    fn page(&mut self, x: i32, y: i32, w: i32, h: i32) {
        self.fill(x, y, w, h, PAPER);
        self.frame(x, y, w, h, INK);
        // The folded corner.
        self.fill(x + w - 3, y, 3, 3, PAPER);
        self.line(x + w - 4, y, x + w - 1, y + 3, INK);
        self.fill(x + w - 4, y, 1, 4, INK);
        self.fill(x + w - 4, y + 3, 4, 1, INK);
    }

    fn lines(&mut self, x: i32, y: i32, w: i32, n: i32) {
        for i in 0..n {
            self.fill(x, y + i * 2, w, 1, GRAY);
        }
    }

    fn folder(&mut self, x: i32, y: i32) {
        self.fill(x, y + 1, 5, 2, YELLOW);
        self.fill(x, y + 3, 14, 9, YELLOW);
        self.frame(x, y + 3, 14, 9, BROWN);
    }

    fn arrow_left(&mut self, x: i32, y: i32, c: u32) {
        self.fill(x + 3, y + 2, 9, 3, c);
        for k in 0..4 {
            self.fill(x + k, y + 3 - k, 1, 1 + 2 * k, c);
        }
    }

    fn arrow_right(&mut self, x: i32, y: i32, c: u32) {
        self.fill(x, y + 2, 9, 3, c);
        for k in 0..4 {
            self.fill(x + 12 - k, y + 3 - k, 1, 1 + 2 * k, c);
        }
    }

    fn magnifier(&mut self, cx: i32, cy: i32) {
        self.ring(cx, cy, 4, 3, INK);
        self.ring(cx, cy, 2, 0, 0xcfe6ff);
        self.line(cx + 3, cy + 3, cx + 6, cy + 6, INK);
        self.line(cx + 4, cy + 3, cx + 7, cy + 6, INK);
    }

    fn grid(&mut self, big: bool) {
        let (n, size, gap) = if big { (2, 6, 2) } else { (3, 3, 2) };
        for j in 0..n {
            for i in 0..n {
                self.fill(1 + i * (size + gap), 1 + j * (size + gap), size, size, BLUE);
            }
        }
    }
}

/// Draws standard image `index` of set `set` (0 standard, 1 view, 2
/// history).
fn draw(set: u32, index: usize) -> Canvas {
    let mut c = Canvas::new();
    match (set, index) {
        // STD_CUT: scissors.
        (0, 0) => {
            c.line(5, 1, 9, 9, INK);
            c.line(10, 1, 6, 9, INK);
            c.ring(5, 12, 2, 1, RED);
            c.ring(10, 12, 2, 1, RED);
        }
        // STD_COPY: two pages.
        (0, 1) => {
            c.page(1, 1, 9, 11);
            c.page(6, 4, 9, 11);
            c.lines(8, 8, 5, 3);
        }
        // STD_PASTE: a clipboard with a page.
        (0, 2) => {
            c.fill(1, 2, 10, 13, BROWN);
            c.fill(4, 1, 4, 3, GRAY);
            c.page(6, 6, 9, 9);
        }
        // STD_UNDO, STD_REDOW.
        (0, 3) => c.arrow_left(1, 5, BLUE),
        (0, 4) => c.arrow_right(2, 5, BLUE),
        // STD_DELETE: a cross.
        (0, 5) => {
            for k in 0..3 {
                c.line(3 + k, 3, 12, 12 - k, RED);
                c.line(12 - k, 3, 3, 12 - k, RED);
            }
        }
        // STD_FILENEW: a page.
        (0, 6) => c.page(3, 1, 10, 14),
        // STD_FILEOPEN: a folder.
        (0, 7) => c.folder(1, 2),
        // STD_FILESAVE: a disk.
        (0, 8) => {
            c.fill(2, 2, 12, 12, BLUE);
            c.fill(4, 2, 8, 5, PAPER);
            c.fill(5, 10, 6, 4, 0x1b4f8c);
        }
        // STD_PRINTPRE: a page and a magnifier.
        (0, 9) => {
            c.page(1, 1, 10, 13);
            c.magnifier(9, 9);
        }
        // STD_PROPERTIES: a page with lines.
        (0, 10) => {
            c.page(3, 1, 10, 14);
            c.lines(5, 5, 6, 4);
        }
        // STD_HELP: a question mark in a circle.
        (0, 11) => {
            c.ring(8, 8, 7, 0, BLUE);
            c.fill(6, 4, 4, 1, PAPER);
            c.fill(10, 5, 1, 2, PAPER);
            c.fill(8, 7, 2, 1, PAPER);
            c.fill(8, 8, 1, 2, PAPER);
            c.fill(8, 11, 1, 1, PAPER);
        }
        // STD_FIND: a magnifier.
        (0, 12) => c.magnifier(6, 6),
        // STD_REPLACE: a magnifier and an arrow.
        (0, 13) => {
            c.magnifier(5, 5);
            c.arrow_right(2, 10, GREEN);
        }
        // STD_PRINT: a printer.
        (0, 14) => {
            c.fill(4, 1, 8, 5, PAPER);
            c.frame(4, 1, 8, 5, INK);
            c.fill(1, 6, 14, 6, GRAY);
            c.frame(1, 6, 14, 6, INK);
            c.fill(4, 10, 8, 5, PAPER);
            c.frame(4, 10, 8, 5, INK);
        }
        // VIEW_LARGEICONS, VIEW_SMALLICONS.
        (1, 0) => c.grid(true),
        (1, 1) => c.grid(false),
        // VIEW_LIST, VIEW_DETAILS: rows.
        (1, 2) | (1, 3) => {
            for r in 0..4 {
                c.fill(1, 2 + r * 4, 3, 2, BLUE);
                c.fill(5, 2 + r * 4, if index == 3 { 10 } else { 6 }, 1, INK);
            }
        }
        // VIEW_SORTNAME .. VIEW_SORTTYPE: bars of growing length.
        (1, 4..=7) => {
            for r in 0..4 {
                c.fill(1, 2 + r * 4, 3 + r * 3, 2, if r as usize == index - 4 { RED } else { INK });
            }
        }
        // VIEW_PARENTFOLDER: a folder and an up arrow.
        (1, 8) => {
            c.folder(1, 4);
            c.fill(7, 1, 2, 9, GREEN);
            c.fill(5, 3, 6, 1, GREEN);
            c.fill(6, 2, 4, 1, GREEN);
        }
        // VIEW_NETCONNECT, VIEW_NETDISCONNECT: a cable.
        (1, 9) | (1, 10) => {
            c.fill(1, 3, 6, 5, GRAY);
            c.fill(9, 8, 6, 5, GRAY);
            c.line(6, 8, 9, 10, INK);
            if index == 10 {
                c.line(3, 13, 13, 2, RED);
            }
        }
        // VIEW_NEWFOLDER: a folder with a star.
        (1, 11) => {
            c.folder(1, 4);
            c.fill(11, 0, 1, 5, GREEN);
            c.fill(9, 2, 5, 1, GREEN);
        }
        // HIST_BACK, HIST_FORWARD.
        (2, 0) => c.arrow_left(1, 5, GREEN),
        (2, 1) => c.arrow_right(2, 5, GREEN),
        // HIST_FAVORITES, HIST_ADDTOFAVORITES: a star-like diamond.
        (2, 2) | (2, 3) => {
            for k in 0..6 {
                c.fill(8 - k, 2 + k, 1 + 2 * k, 1, YELLOW);
                c.fill(8 - k, 13 - k, 1 + 2 * k, 1, YELLOW);
            }
            if index == 3 {
                c.fill(12, 10, 1, 5, GREEN);
                c.fill(10, 12, 5, 1, GREEN);
            }
        }
        // HIST_VIEWTREE: a tree of items.
        (2, 4) => {
            c.fill(1, 1, 4, 3, BLUE);
            c.fill(2, 4, 1, 9, INK);
            c.fill(3, 7, 3, 1, INK);
            c.fill(6, 6, 4, 3, BLUE);
            c.fill(3, 12, 3, 1, INK);
            c.fill(6, 11, 4, 3, BLUE);
        }
        _ => {}
    }
    c
}

/// The number of images in a standard set.
pub fn count(set: u32) -> usize {
    match set {
        0 => 15,
        1 => 12,
        _ => 5,
    }
}

/// The images of standard bitmap `id` (`IDB_STD_SMALL_COLOR` = 0 ...
/// `IDB_HIST_LARGE_COLOR` = 9), each `size` by `size`: pixels and the
/// pixels to leave transparent.
pub fn standard(id: u32) -> Option<(i32, Vec<Image>)> {
    let (set, large) = match id {
        0 | 1 => (0, id == 1),
        4 | 5 => (1, id == 5),
        8 | 9 => (2, id == 9),
        _ => return None,
    };
    let size = if large { 24 } else { S };
    let mut out = Vec::new();
    for i in 0..count(set) {
        let c = draw(set, i);
        let mut px = Vec::with_capacity((size * size) as usize);
        let mut mask = Vec::with_capacity((size * size) as usize);
        for y in 0..size {
            for x in 0..size {
                let k = ((y * S / size) * S + x * S / size) as usize;
                px.push(c.px[k]);
                mask.push(!c.set[k]);
            }
        }
        out.push((px, mask));
    }
    Some((size, out))
}
