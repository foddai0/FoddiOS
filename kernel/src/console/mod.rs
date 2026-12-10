//! Text console drawn on the boot framebuffer.
//!
//! This is the kernel's emergency/debug console. The real display stack
//! (compositor, terminal) will live in userspace servers (M7, M13).

mod font_data;

use crate::boot::Framebuffer;
use crate::sync::SpinLock;
use core::fmt;
use font_data::{GLYPH_HEIGHT, GLYPH_WIDTH, GLYPHS, RANGES};

/// A 24-bit RGB colour.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const WHITE: Rgb = Rgb(0xe6, 0xe6, 0xe6);
    pub const GREY: Rgb = Rgb(0x8a, 0x8f, 0x98);
    pub const BACKGROUND: Rgb = Rgb(0x10, 0x14, 0x1c);
    pub const ACCENT: Rgb = Rgb(0x4f, 0xb4, 0xff);
    pub const GREEN: Rgb = Rgb(0x5f, 0xd0, 0x7a);
    pub const YELLOW: Rgb = Rgb(0xf2, 0xc9, 0x4c);
    pub const PANIC_BG: Rgb = Rgb(0x5a, 0x0e, 0x14);
}

/// Returns the glyph bitmap for `c`, or a replacement box for unknown characters.
fn glyph(c: char) -> &'static [u8; GLYPH_HEIGHT] {
    let cp = c as u32;
    for &(lo, hi, index) in RANGES {
        if (lo..=hi).contains(&cp) {
            return &GLYPHS[index + (cp - lo) as usize];
        }
    }
    &REPLACEMENT
}

const REPLACEMENT: [u8; GLYPH_HEIGHT] = [
    0, 0, 0x7e, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x7e, 0, 0, 0,
];

pub struct Console {
    fb: *mut u8,
    width: usize,
    height: usize,
    pitch: usize,
    shifts: (u8, u8, u8),
    cols: usize,
    rows: usize,
    col: usize,
    row: usize,
    fg: Rgb,
    bg: Rgb,
}

// SAFETY: the framebuffer memory is owned by the console, and the console is
// only reached through a `SpinLock`.
unsafe impl Send for Console {}

impl Console {
    /// Creates a console on a 32 bits-per-pixel framebuffer.
    fn new(fb: &Framebuffer) -> Option<Self> {
        if fb.bpp != 32 || fb.address.is_null() {
            return None;
        }
        let width = fb.width as usize;
        let height = fb.height as usize;
        let mut console = Self {
            fb: fb.address,
            width,
            height,
            pitch: fb.pitch as usize,
            shifts: (fb.red_mask_shift, fb.green_mask_shift, fb.blue_mask_shift),
            cols: width / GLYPH_WIDTH,
            rows: height / GLYPH_HEIGHT,
            col: 0,
            row: 0,
            fg: Rgb::WHITE,
            bg: Rgb::BACKGROUND,
        };
        console.clear();
        Some(console)
    }

    pub fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    pub fn grid(&self) -> (usize, usize) {
        (self.cols, self.rows)
    }

    pub fn set_colors(&mut self, fg: Rgb, bg: Rgb) {
        self.fg = fg;
        self.bg = bg;
    }

    pub fn set_fg(&mut self, fg: Rgb) {
        self.fg = fg;
    }

    fn encode(&self, c: Rgb) -> u32 {
        ((c.0 as u32) << self.shifts.0)
            | ((c.1 as u32) << self.shifts.1)
            | ((c.2 as u32) << self.shifts.2)
    }

    fn row_ptr(&self, y: usize) -> *mut u32 {
        // SAFETY: callers pass y < height, so the offset stays inside the framebuffer.
        unsafe { self.fb.add(y * self.pitch) as *mut u32 }
    }

    /// Fills a rectangle of pixels with a colour.
    pub fn fill_rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: Rgb) {
        let px = self.encode(color);
        for yy in y..(y + h).min(self.height) {
            let row = self.row_ptr(yy);
            for xx in x..(x + w).min(self.width) {
                // SAFETY: xx < width and yy < height.
                unsafe { row.add(xx).write_volatile(px) };
            }
        }
    }

    /// Clears the screen with the current background colour.
    pub fn clear(&mut self) {
        self.fill_rect(0, 0, self.width, self.height, self.bg);
        self.col = 0;
        self.row = 0;
    }

    fn draw_glyph(&mut self, c: char, col: usize, row: usize) {
        let bitmap = glyph(c);
        let fg = self.encode(self.fg);
        let bg = self.encode(self.bg);
        let x0 = col * GLYPH_WIDTH;
        for (dy, bits) in bitmap.iter().enumerate() {
            let row_ptr = self.row_ptr(row * GLYPH_HEIGHT + dy);
            for dx in 0..GLYPH_WIDTH {
                let px = if bits & (0x80 >> dx) != 0 { fg } else { bg };
                // SAFETY: col < cols and row < rows keep the pixel on screen.
                unsafe { row_ptr.add(x0 + dx).write_volatile(px) };
            }
        }
    }

    /// Scrolls the text up by one line.
    fn scroll(&mut self) {
        let line_bytes = self.pitch * GLYPH_HEIGHT;
        let text_bytes = self.pitch * GLYPH_HEIGHT * self.rows;
        // SAFETY: both ranges are inside the framebuffer; `copy` handles overlap.
        unsafe { core::ptr::copy(self.fb.add(line_bytes), self.fb, text_bytes - line_bytes) };
        let y = (self.rows - 1) * GLYPH_HEIGHT;
        self.fill_rect(0, y, self.width, GLYPH_HEIGHT, self.bg);
    }

    fn newline(&mut self) {
        self.col = 0;
        if self.row + 1 < self.rows {
            self.row += 1;
        } else {
            self.scroll();
        }
    }

    pub fn put_char(&mut self, c: char) {
        match c {
            '\n' => self.newline(),
            '\r' => self.col = 0,
            '\t' => {
                let next = (self.col / 4 + 1) * 4;
                while self.col < next.min(self.cols) {
                    self.put_char(' ');
                }
            }
            _ => {
                if self.col >= self.cols {
                    self.newline();
                }
                self.draw_glyph(c, self.col, self.row);
                self.col += 1;
            }
        }
    }
}

impl fmt::Write for Console {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            self.put_char(c);
        }
        Ok(())
    }
}

pub static CONSOLE: SpinLock<Option<Console>> = SpinLock::new(None);

/// Sets up the console on the first framebuffer offered by the bootloader.
/// Returns the resolution, or `None` if no usable framebuffer exists.
pub fn init() -> Option<(usize, usize)> {
    let fb = crate::boot::FRAMEBUFFER.response()?.framebuffers().next()?;
    let console = Console::new(fb)?;
    let size = console.size();
    *CONSOLE.lock() = Some(console);
    Some(size)
}

/// Runs `f` on the console if there is one.
pub fn with<R>(f: impl FnOnce(&mut Console) -> R) -> Option<R> {
    CONSOLE.lock().as_mut().map(f)
}

pub mod tests {
    use super::*;

    pub fn assert_has_glyph(c: char) {
        assert!(
            !core::ptr::eq(glyph(c), &REPLACEMENT),
            "missing glyph for {c:?}"
        );
    }

    pub fn assert_missing_glyph(c: char) {
        assert!(
            core::ptr::eq(glyph(c), &REPLACEMENT),
            "unexpected glyph for {c:?}"
        );
    }
}
