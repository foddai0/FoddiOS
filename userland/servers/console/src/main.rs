//! Console server.
//!
//! Capabilities: 0 = its endpoint (RECV), 1 = the framebuffer memory object.
//! Start arguments: width, height, pitch (bytes), colour shifts (R, G, B in
//! bytes 0..2).
//!
//! It draws text for other processes (`WRITE`) and echoes keyboard input
//! (`KEY`) on a simple command line. Completed lines are also logged to the
//! serial port, which the automated tests read.

#![no_std]
#![no_main]

mod protocol;

use foddi_font::{GLYPH_HEIGHT, GLYPH_WIDTH, glyph};
use libfoddi::ipc::{self, Message};
use libfoddi::{print, println};

libfoddi::entry!(main);

const ENDPOINT: ipc::Handle = 0;
const FRAMEBUFFER: ipc::Handle = 1;
const FB_ADDR: u64 = 0x1_0000_0000;

const BG: (u8, u8, u8) = (0x10, 0x14, 0x1c);
const FG: (u8, u8, u8) = (0xe6, 0xe6, 0xe6);
const ACCENT: (u8, u8, u8) = (0x4f, 0xb4, 0xff);
const BAR: (u8, u8, u8) = (0x1d, 0x26, 0x33);

struct Screen {
    fb: *mut u8,
    width: usize,
    height: usize,
    pitch: usize,
    shifts: (u32, u32, u32),
    cols: usize,
    rows: usize,
    col: usize,
    row: usize,
    /// First text row (below the title bar).
    top: usize,
    fg: u32,
    bg: u32,
}

impl Screen {
    fn color(&self, c: (u8, u8, u8)) -> u32 {
        (c.0 as u32) << self.shifts.0
            | (c.1 as u32) << self.shifts.1
            | (c.2 as u32) << self.shifts.2
    }

    fn fill(&mut self, x: usize, y: usize, w: usize, h: usize, color: u32) {
        for yy in y..(y + h).min(self.height) {
            // SAFETY: yy < height, so the row is inside the mapped framebuffer.
            let row = unsafe { self.fb.add(yy * self.pitch) as *mut u32 };
            for xx in x..(x + w).min(self.width) {
                // SAFETY: xx < width.
                unsafe { row.add(xx).write_volatile(color) };
            }
        }
    }

    fn draw(&mut self, c: char, col: usize, row: usize) {
        let bitmap = glyph(c);
        for (dy, bits) in bitmap.iter().enumerate() {
            let y = row * GLYPH_HEIGHT + dy;
            // SAFETY: row < rows keeps y inside the framebuffer.
            let line = unsafe { self.fb.add(y * self.pitch) as *mut u32 };
            for dx in 0..GLYPH_WIDTH {
                let px = if bits & (0x80 >> dx) != 0 { self.fg } else { self.bg };
                // SAFETY: col < cols keeps x inside the framebuffer.
                unsafe { line.add(col * GLYPH_WIDTH + dx).write_volatile(px) };
            }
        }
    }

    fn scroll(&mut self) {
        let line = self.pitch * GLYPH_HEIGHT;
        let start = self.top * line;
        let end = self.rows * line;
        // SAFETY: both ranges are inside the framebuffer; `copy` allows overlap.
        unsafe {
            core::ptr::copy(self.fb.add(start + line), self.fb.add(start), end - start - line)
        };
        let bg = self.bg;
        self.fill(0, (self.rows - 1) * GLYPH_HEIGHT, self.width, GLYPH_HEIGHT, bg);
    }

    fn newline(&mut self) {
        self.col = 0;
        if self.row + 1 < self.rows {
            self.row += 1;
        } else {
            self.scroll();
        }
    }

    fn put(&mut self, c: char) {
        match c {
            '\n' => self.newline(),
            '\x08' => {
                if self.col > 0 {
                    self.col -= 1;
                    self.draw(' ', self.col, self.row);
                }
            }
            _ => {
                if self.col >= self.cols {
                    self.newline();
                }
                self.draw(c, self.col, self.row);
                self.col += 1;
            }
        }
    }

    fn write(&mut self, s: &str) {
        s.chars().for_each(|c| self.put(c));
    }

    fn title_bar(&mut self, text: &str) {
        let bar = self.color(BAR);
        self.fill(0, 0, self.width, GLYPH_HEIGHT * 2, bar);
        let (fg, bg) = (self.fg, self.bg);
        self.fg = self.color(ACCENT);
        self.bg = bar;
        for (i, c) in text.chars().enumerate() {
            self.draw(c, 2 + i, 0);
        }
        self.fg = fg;
        self.bg = bg;
    }
}

fn main() -> i32 {
    let [width, height, pitch, shifts] = libfoddi::start_args();
    if ipc::mem_map(FRAMEBUFFER, FB_ADDR).is_err() {
        println!("console: cannot map the framebuffer");
        return 1;
    }
    let mut s = Screen {
        fb: FB_ADDR as *mut u8,
        width: width as usize,
        height: height as usize,
        pitch: pitch as usize,
        shifts: (
            (shifts & 0xff) as u32,
            ((shifts >> 8) & 0xff) as u32,
            ((shifts >> 16) & 0xff) as u32,
        ),
        cols: width as usize / GLYPH_WIDTH,
        rows: height as usize / GLYPH_HEIGHT,
        col: 0,
        row: 2,
        top: 2,
        fg: 0,
        bg: 0,
    };
    s.fg = s.color(FG);
    s.bg = s.color(BG);
    let bg = s.bg;
    s.fill(0, 0, s.width, s.height, bg);
    s.title_bar("FoddiOS  -  console server (userspace)");
    s.write("\n  The screen is now drawn by a userspace server.\n");
    s.write("  Keyboard input comes from the userspace PS/2 driver.\n\n");
    s.write("  Type something and press Enter.\n\n> ");
    println!("console: ready ({width}x{height})");

    let mut line = [0u8; 256];
    let mut len = 0;
    let mut msg = Message::new(0);
    loop {
        let Ok(token) = ipc::recv(ENDPOINT, &mut msg) else { continue };
        match msg.label {
            protocol::WRITE => {
                let n = (msg.data[0] as usize).min(40);
                let mut bytes = [0u8; 40];
                for (i, w) in msg.data[1..].iter().enumerate() {
                    bytes[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
                }
                if let Ok(text) = core::str::from_utf8(&bytes[..n]) {
                    s.write(text);
                }
            }
            protocol::KEY => {
                let c = char::from_u32(msg.data[0] as u32).unwrap_or('?');
                match c {
                    '\n' => {
                        s.put('\n');
                        let text = core::str::from_utf8(&line[..len]).unwrap_or("?");
                        println!("console: line '{text}'");
                        if !text.is_empty() {
                            s.write("  you typed: ");
                            s.write(text);
                            s.put('\n');
                        }
                        s.write("> ");
                        len = 0;
                    }
                    '\x08' => {
                        if len > 0 {
                            // Remove the last UTF-8 character.
                            len -= 1;
                            while len > 0 && line[len] & 0xc0 == 0x80 {
                                len -= 1;
                            }
                            s.put('\x08');
                        }
                    }
                    c => {
                        let mut buf = [0u8; 4];
                        let enc = c.encode_utf8(&mut buf).as_bytes();
                        if len + enc.len() <= line.len() {
                            line[len..len + enc.len()].copy_from_slice(enc);
                            len += enc.len();
                            s.put(c);
                        }
                    }
                }
            }
            _ => print!(""),
        }
        let _ = ipc::reply(token, &Message::new(0));
    }
}
