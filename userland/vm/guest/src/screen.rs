//! The test guest's screen: a linear framebuffer of 800x600 pixels, 32 bits
//! each (blue, green, red, unused), given by the monitor in `rdx`. Every
//! line the guest prints on its serial port is also drawn here, under an
//! orange title band, so the Virtual machines app has something to show.
//! The 5x7 letters follow the common dot-matrix shapes of character LCDs,
//! typed in by hand for this file, drawn twice their size; lower case is
//! shown as upper case.

use core::ptr::write_volatile;

const WIDTH: usize = 800;
const HEIGHT: usize = 600;
const SCALE: usize = 2;
const CELL_W: usize = 6 * SCALE;
const CELL_H: usize = 9 * SCALE;
const TOP: usize = 48;
const LEFT: usize = 16;
const COLUMNS: usize = (WIDTH - 2 * LEFT) / CELL_W;
const ROWS: usize = (HEIGHT - TOP - 8) / CELL_H;

const BACKGROUND: u32 = 0x0f172a;
const TEXT: u32 = 0xe2e8f0;
const BAND: u32 = 0xf97316;
const BAND_TEXT: u32 = 0x1c1917;

struct Console {
    fb: *mut u32,
    row: usize,
    column: usize,
}

static mut CONSOLE: Console = Console { fb: core::ptr::null_mut(), row: 0, column: 0 };

fn console() -> &'static mut Console {
    // SAFETY: the guest runs on one CPU without interrupts, so there is
    // never more than one reference at a time.
    unsafe { &mut *core::ptr::addr_of_mut!(CONSOLE) }
}

impl Console {
    fn pixel(&self, x: usize, y: usize, c: u32) {
        if x < WIDTH && y < HEIGHT {
            // SAFETY: `fb` is the monitor's 800x600 screen (checked non-null
            // in `init`), identity-mapped; (x, y) is inside it.
            unsafe { write_volatile(self.fb.add(y * WIDTH + x), c) };
        }
    }

    fn fill(&self, x: usize, y: usize, w: usize, h: usize, c: u32) {
        for yy in y..y + h {
            for xx in x..x + w {
                self.pixel(xx, yy, c);
            }
        }
    }

    fn glyph(&self, x: usize, y: usize, ch: u8, fg: u32, bg: u32) {
        let rows = glyph(ch);
        for (r, bits) in rows.iter().enumerate() {
            for col in 0..5 {
                let on = bits >> (4 - col) & 1 != 0;
                self.fill(x + col * SCALE, y + r * SCALE, SCALE, SCALE, if on { fg } else { bg });
            }
        }
    }

    fn put(&mut self, b: u8) {
        if b == b'\n' {
            self.newline();
            return;
        }
        if b == b'\r' {
            return;
        }
        if self.column == COLUMNS {
            self.newline();
        }
        let x = LEFT + self.column * CELL_W;
        let y = TOP + self.row * CELL_H;
        self.glyph(x, y, b, TEXT, BACKGROUND);
        self.column += 1;
    }

    fn newline(&mut self) {
        self.column = 0;
        if self.row + 1 < ROWS {
            self.row += 1;
            return;
        }
        // Scroll the text area up by one line.
        let area = TOP * WIDTH;
        let line = CELL_H * WIDTH;
        let text = ROWS * CELL_H * WIDTH;
        for i in 0..text - line {
            // SAFETY: both indices are inside the 800x600 screen.
            unsafe {
                let v = core::ptr::read_volatile(self.fb.add(area + i + line));
                write_volatile(self.fb.add(area + i), v);
            }
        }
        self.fill(0, TOP + (ROWS - 1) * CELL_H, WIDTH, CELL_H, BACKGROUND);
    }
}

/// Clears the screen at `fb` (0: no screen) and draws the title band.
pub fn init(fb: u64) {
    if fb == 0 {
        return;
    }
    let c = console();
    c.fb = fb as *mut u32;
    c.fill(0, 0, WIDTH, HEIGHT, BACKGROUND);
    c.fill(0, 0, WIDTH, TOP - 12, BAND);
    for (i, ch) in b"FODDIOS TEST GUEST".iter().enumerate() {
        c.glyph(LEFT + i * CELL_W, 11, *ch, BAND_TEXT, BAND);
    }
}

/// Draws one printed byte.
pub fn put(b: u8) {
    let c = console();
    if !c.fb.is_null() {
        c.put(b);
    }
}

/// The 5x7 shape of `ch`: seven rows, the leftmost column in bit 4.
fn glyph(ch: u8) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        b' ' => [0, 0, 0, 0, 0, 0, 0],
        b'A' => [0x0e, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11],
        b'B' => [0x1e, 0x11, 0x11, 0x1e, 0x11, 0x11, 0x1e],
        b'C' => [0x0e, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0e],
        b'D' => [0x1e, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1e],
        b'E' => [0x1f, 0x10, 0x10, 0x1e, 0x10, 0x10, 0x1f],
        b'F' => [0x1f, 0x10, 0x10, 0x1e, 0x10, 0x10, 0x10],
        b'G' => [0x0e, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0f],
        b'H' => [0x11, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11],
        b'I' => [0x0e, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0e],
        b'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0c],
        b'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        b'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1f],
        b'M' => [0x11, 0x1b, 0x15, 0x15, 0x11, 0x11, 0x11],
        b'N' => [0x11, 0x11, 0x19, 0x15, 0x13, 0x11, 0x11],
        b'O' => [0x0e, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e],
        b'P' => [0x1e, 0x11, 0x11, 0x1e, 0x10, 0x10, 0x10],
        b'Q' => [0x0e, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0d],
        b'R' => [0x1e, 0x11, 0x11, 0x1e, 0x14, 0x12, 0x11],
        b'S' => [0x0f, 0x10, 0x10, 0x0e, 0x01, 0x01, 0x1e],
        b'T' => [0x1f, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        b'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e],
        b'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0a, 0x04],
        b'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x15, 0x0a],
        b'X' => [0x11, 0x11, 0x0a, 0x04, 0x0a, 0x11, 0x11],
        b'Y' => [0x11, 0x11, 0x0a, 0x04, 0x04, 0x04, 0x04],
        b'Z' => [0x1f, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1f],
        b'0' => [0x0e, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0e],
        b'1' => [0x04, 0x0c, 0x04, 0x04, 0x04, 0x04, 0x0e],
        b'2' => [0x0e, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1f],
        b'3' => [0x1f, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0e],
        b'4' => [0x02, 0x06, 0x0a, 0x12, 0x1f, 0x02, 0x02],
        b'5' => [0x1f, 0x10, 0x1e, 0x01, 0x01, 0x11, 0x0e],
        b'6' => [0x06, 0x08, 0x10, 0x1e, 0x11, 0x11, 0x0e],
        b'7' => [0x1f, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        b'8' => [0x0e, 0x11, 0x11, 0x0e, 0x11, 0x11, 0x0e],
        b'9' => [0x0e, 0x11, 0x11, 0x0f, 0x01, 0x02, 0x0c],
        b'.' => [0, 0, 0, 0, 0, 0x0c, 0x0c],
        b',' => [0, 0, 0, 0, 0x0c, 0x04, 0x08],
        b':' => [0, 0x0c, 0x0c, 0, 0x0c, 0x0c, 0],
        b'-' => [0, 0, 0, 0x1f, 0, 0, 0],
        b'_' => [0, 0, 0, 0, 0, 0, 0x1f],
        b'/' => [0x01, 0x01, 0x02, 0x04, 0x08, 0x10, 0x10],
        b'(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        b')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        b'\'' => [0x04, 0x04, 0x08, 0, 0, 0, 0],
        b'!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0, 0x04],
        b'=' => [0, 0, 0x1f, 0, 0x1f, 0, 0],
        b'>' => [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08],
        _ => [0x1f, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1f],
    }
}
