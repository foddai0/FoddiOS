//! The console screen buffer: what a Windows console holds, with or
//! without a window to show it.
//!
//! A grid of `COLS` x `ROWS` cells, each a character and a 16-bit
//! attribute (`FOREGROUND_*`, `BACKGROUND_*`, `COMMON_LVB_*` bits, as in
//! the Win32 console documentation), a cursor, the current attribute and
//! the output mode. Text written to the console goes through
//! [`Screen::write`]: control characters are processed when
//! `ENABLE_PROCESSED_OUTPUT` is on, and virtual terminal sequences
//! (Microsoft's "Console Virtual Terminal Sequences" page: cursor
//! movement, erasing, SGR colours, scrolling, the window title) when
//! `ENABLE_VIRTUAL_TERMINAL_PROCESSING` is on. The console functions of
//! kernel32 (`SetConsoleTextAttribute`, `FillConsoleOutputCharacter`,
//! `ReadConsoleOutput`...) work on the cells directly.
//!
//! The buffer is as large as the window (80 x 25), like a console whose
//! buffer size equals its window size: there is no scrollback yet. The
//! window (`window.rs`) draws the rows marked dirty.

use alloc::vec::Vec;

pub const COLS: usize = 80;
pub const ROWS: usize = 25;

// Attribute bits.
pub const FOREGROUND_INTENSITY: u16 = 0x8;
pub const BACKGROUND_INTENSITY: u16 = 0x80;
pub const COMMON_LVB_REVERSE_VIDEO: u16 = 0x4000;
pub const COMMON_LVB_UNDERSCORE: u16 = 0x8000;
/// Grey on black, the attribute of a new console.
pub const DEFAULT_ATTR: u16 = 0x07;

// Output modes.
pub const ENABLE_PROCESSED_OUTPUT: u32 = 0x1;
pub const ENABLE_WRAP_AT_EOL_OUTPUT: u32 = 0x2;
pub const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x4;
pub const DISABLE_NEWLINE_AUTO_RETURN: u32 = 0x8;
/// The output mode of a new console.
pub const DEFAULT_OUTPUT_MODE: u32 = ENABLE_PROCESSED_OUTPUT | ENABLE_WRAP_AT_EOL_OUTPUT;
/// The input mode of a new console: processed, line and echo input.
pub const DEFAULT_INPUT_MODE: u32 = 0x7;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cell {
    pub c: char,
    pub attr: u16,
}

const MAX_PARAMS: usize = 16;
const MAX_TITLE: usize = 1024;

/// Where the virtual terminal parser is in a sequence.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Vt {
    Ground,
    /// After ESC.
    Escape,
    /// After ESC and an intermediate byte such as `(` (character set
    /// designations, ignored with their final byte).
    EscapeIntermediate,
    /// After ESC [ (Control Sequence Introducer).
    Csi,
    /// After ESC ] (Operating System Command), collecting until BEL or ST.
    Osc,
    /// ESC inside an OSC: a backslash ends it (ST).
    OscEscape,
}

pub struct Screen {
    cells: Vec<Cell>,
    /// Cursor column and row.
    pub cx: usize,
    pub cy: usize,
    /// A character was written into the last column with virtual terminal
    /// processing on: the next printable character wraps first (the
    /// "delayed wrap" of terminals).
    wrap_pending: bool,
    /// The attribute of text written from now on.
    pub attr: u16,
    pub cursor_visible: bool,
    /// Cursor size in percent of the cell (1 to 100).
    pub cursor_size: u32,
    pub output_mode: u32,
    pub input_mode: u32,
    /// The cursor position and attribute saved by ESC 7 or CSI s.
    saved: (usize, usize, u16),
    /// Rows changed since the window last drew: first and one past the
    /// last.
    dirty: Option<(usize, usize)>,
    /// The title changed since the window last looked.
    pub title_changed: bool,
    title: Vec<u16>,
    vt: Vt,
    params: [u16; MAX_PARAMS],
    nparams: usize,
    /// A parameter is being read (digits seen since the last separator).
    param_open: bool,
    /// The private marker of a CSI sequence (`?`, `>`, `<`, `=`), if any.
    private: u8,
    /// An intermediate byte of a CSI sequence (`!`, `"`, space...), if any.
    intermediate: u8,
    osc: Vec<u8>,
    utf8: [u8; 4],
    utf8_len: usize,
}

impl Screen {
    pub fn new(title: &str) -> Screen {
        Screen {
            cells: alloc::vec![Cell { c: ' ', attr: DEFAULT_ATTR }; COLS * ROWS],
            cx: 0,
            cy: 0,
            wrap_pending: false,
            attr: DEFAULT_ATTR,
            cursor_visible: true,
            cursor_size: 25,
            output_mode: DEFAULT_OUTPUT_MODE,
            input_mode: DEFAULT_INPUT_MODE,
            saved: (0, 0, DEFAULT_ATTR),
            dirty: Some((0, ROWS)),
            title_changed: false,
            title: title.encode_utf16().collect(),
            vt: Vt::Ground,
            params: [0; MAX_PARAMS],
            nparams: 0,
            param_open: false,
            private: 0,
            intermediate: 0,
            osc: Vec::new(),
            utf8: [0; 4],
            utf8_len: 0,
        }
    }

    // ---- Cells -------------------------------------------------------------

    pub fn cell(&self, x: usize, y: usize) -> Cell {
        self.cells[y * COLS + x]
    }

    pub fn set_cell(&mut self, x: usize, y: usize, cell: Cell) {
        self.cells[y * COLS + x] = cell;
        self.mark(y, y + 1);
    }

    fn blank(&self) -> Cell {
        Cell { c: ' ', attr: self.attr & !(COMMON_LVB_UNDERSCORE | COMMON_LVB_REVERSE_VIDEO) }
    }

    fn mark(&mut self, first: usize, end: usize) {
        if first >= end {
            return;
        }
        self.dirty = Some(match self.dirty {
            Some((a, b)) => (a.min(first), b.max(end)),
            None => (first, end),
        });
    }

    /// Marks the cursor's row, for a window that draws the cursor.
    pub fn mark_cursor(&mut self) {
        self.mark(self.cy, self.cy + 1);
    }

    /// The rows to draw, and forgets them.
    pub fn take_dirty(&mut self) -> Option<(usize, usize)> {
        self.dirty.take()
    }

    pub fn mark_all(&mut self) {
        self.dirty = Some((0, ROWS));
    }

    // ---- The cursor --------------------------------------------------------

    /// Moves the cursor, clamped to the buffer.
    pub fn set_cursor(&mut self, x: usize, y: usize) {
        self.mark_cursor();
        self.cx = x.min(COLS - 1);
        self.cy = y.min(ROWS - 1);
        self.wrap_pending = false;
        self.mark_cursor();
    }

    /// Moves the cursor back one cell, to the end of the previous row from
    /// the start of a row (line editing of typed input).
    pub fn back(&mut self) {
        self.wrap_pending = false;
        if self.cx > 0 {
            self.cx -= 1;
        } else if self.cy > 0 {
            self.mark_cursor();
            self.cy -= 1;
            self.cx = COLS - 1;
        }
        self.mark_cursor();
    }

    // ---- The title ---------------------------------------------------------

    pub fn title(&self) -> &[u16] {
        &self.title
    }

    pub fn set_title(&mut self, title: &[u16]) {
        self.title.clear();
        self.title.extend_from_slice(&title[..title.len().min(MAX_TITLE)]);
        self.title_changed = true;
    }

    // ---- Regions (the functions of kernel32) -------------------------------

    /// Index of a cell, or `None` outside the buffer.
    fn index(x: i32, y: i32) -> Option<usize> {
        ((0..COLS as i32).contains(&x) && (0..ROWS as i32).contains(&y))
            .then(|| y as usize * COLS + x as usize)
    }

    /// Visits `n` cells from (x, y) on, row after row, stopping at the end
    /// of the buffer. Returns how many were visited.
    fn run(&mut self, x: i32, y: i32, n: usize, mut f: impl FnMut(usize, &mut Cell)) -> usize {
        let Some(start) = Self::index(x, y) else { return 0 };
        let end = (start + n).min(COLS * ROWS);
        for (i, cell) in self.cells[start..end].iter_mut().enumerate() {
            f(i, cell);
        }
        if end > start {
            self.mark(start / COLS, (end - 1) / COLS + 1);
        }
        end - start
    }

    /// `FillConsoleOutputCharacter`: the character in `n` cells.
    pub fn fill_chars(&mut self, x: i32, y: i32, n: usize, c: char) -> usize {
        self.run(x, y, n, |_, cell| cell.c = c)
    }

    /// `FillConsoleOutputAttribute`: the attribute of `n` cells.
    pub fn fill_attrs(&mut self, x: i32, y: i32, n: usize, attr: u16) -> usize {
        self.run(x, y, n, |_, cell| cell.attr = attr)
    }

    /// `WriteConsoleOutputCharacter`: characters into consecutive cells,
    /// keeping their attributes.
    pub fn write_chars(&mut self, x: i32, y: i32, chars: &[char]) -> usize {
        self.run(x, y, chars.len(), |i, cell| cell.c = chars[i])
    }

    /// `WriteConsoleOutputAttribute`.
    pub fn write_attrs(&mut self, x: i32, y: i32, attrs: &[u16]) -> usize {
        self.run(x, y, attrs.len(), |i, cell| cell.attr = attrs[i])
    }

    /// `ReadConsoleOutputCharacter` and `ReadConsoleOutputAttribute`: up to
    /// `n` consecutive cells from (x, y).
    pub fn read_cells(&self, x: i32, y: i32, n: usize) -> &[Cell] {
        let Some(start) = Self::index(x, y) else { return &[] };
        &self.cells[start..(start + n).min(COLS * ROWS)]
    }

    /// `ScrollConsoleScreenBuffer`: moves the cells of `src` (left, top,
    /// right, bottom, inclusive) so that its top left corner lands on
    /// (`dx`, `dy`). Only cells inside `clip` change; the cells of `src`
    /// that the move leaves are filled with `fill`.
    pub fn scroll_rect(&mut self, src: [i32; 4], clip: [i32; 4], dx: i32, dy: i32, fill: Cell) {
        let full = [0, 0, COLS as i32 - 1, ROWS as i32 - 1];
        let src = intersect(src, full);
        let clip = intersect(clip, full);
        if src[0] > src[2] || src[1] > src[3] {
            return;
        }
        let before = self.cells.clone();
        let (ox, oy) = (dx - src[0], dy - src[1]);
        let inside = |r: [i32; 4], x: i32, y: i32| x >= r[0] && x <= r[2] && y >= r[1] && y <= r[3];
        // The cells the source leaves get the fill first; the moved cells
        // are then written over them where they land.
        for y in src[1]..=src[3] {
            for x in src[0]..=src[2] {
                if inside(clip, x, y) {
                    self.cells[y as usize * COLS + x as usize] = fill;
                }
            }
        }
        for y in src[1]..=src[3] {
            for x in src[0]..=src[2] {
                let (tx, ty) = (x + ox, y + oy);
                if inside(clip, tx, ty) {
                    self.cells[ty as usize * COLS + tx as usize] =
                        before[y as usize * COLS + x as usize];
                }
            }
        }
        self.mark_all();
    }

    // ---- Writing text ------------------------------------------------------

    /// Writes bytes in the console code page (UTF-8; a byte that is not
    /// part of valid UTF-8 is shown as Latin-1).
    pub fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if self.utf8_len == 0 && b < 0x80 {
                self.put(b as char);
                continue;
            }
            self.utf8[self.utf8_len] = b;
            self.utf8_len += 1;
            match core::str::from_utf8(&self.utf8[..self.utf8_len]) {
                Ok(s) => {
                    let c = s.chars().next().unwrap_or('?');
                    self.utf8_len = 0;
                    self.put(c);
                }
                Err(e) if e.error_len().is_none() && self.utf8_len < 4 => {}
                Err(_) => {
                    let pending = self.utf8;
                    let n = core::mem::take(&mut self.utf8_len);
                    for &b in &pending[..n] {
                        self.put(char::from(b));
                    }
                }
            }
        }
    }

    /// Writes one character: part of a virtual terminal sequence, a
    /// control character or a character to show.
    pub fn put(&mut self, c: char) {
        if self.vt != Vt::Ground {
            self.sequence(c);
            return;
        }
        if c == '\u{1b}' && self.output_mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0 {
            self.vt = Vt::Escape;
            return;
        }
        if self.output_mode & ENABLE_PROCESSED_OUTPUT != 0 {
            match c {
                '\n' => {
                    if self.output_mode & DISABLE_NEWLINE_AUTO_RETURN == 0
                        || self.output_mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING == 0
                    {
                        self.cx = 0;
                    }
                    self.line_feed();
                    return;
                }
                '\r' => {
                    self.wrap_pending = false;
                    self.cx = 0;
                    self.mark_cursor();
                    return;
                }
                '\t' => {
                    let next = ((self.cx / 8 + 1) * 8).min(COLS - 1);
                    while self.cx < next {
                        self.print(' ');
                    }
                    return;
                }
                '\u{8}' => {
                    self.wrap_pending = false;
                    self.cx = self.cx.saturating_sub(1);
                    self.mark_cursor();
                    return;
                }
                '\u{7}' => return,
                _ => {}
            }
        }
        let c = if c.is_control() { '?' } else { c };
        self.print(c);
    }

    /// Shows a character at the cursor and advances it.
    fn print(&mut self, c: char) {
        if self.wrap_pending {
            self.wrap_pending = false;
            self.cx = 0;
            self.line_feed();
        }
        let cell = Cell { c, attr: self.attr };
        self.set_cell(self.cx, self.cy, cell);
        if self.cx + 1 < COLS {
            self.cx += 1;
        } else if self.output_mode & ENABLE_WRAP_AT_EOL_OUTPUT != 0 {
            if self.output_mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0 {
                self.wrap_pending = true;
            } else {
                self.cx = 0;
                self.line_feed();
            }
        }
    }

    /// Moves the cursor down a row, scrolling the buffer up at the bottom.
    fn line_feed(&mut self) {
        self.wrap_pending = false;
        self.mark_cursor();
        if self.cy + 1 == ROWS {
            self.scroll_up(0, ROWS, 1);
        } else {
            self.cy += 1;
        }
        self.mark_cursor();
    }

    /// Moves rows `top..end` up by `n`, blanking the rows that come in at
    /// the bottom.
    fn scroll_up(&mut self, top: usize, end: usize, n: usize) {
        let n = n.min(end - top);
        let blank = self.blank();
        self.cells.copy_within((top + n) * COLS..end * COLS, top * COLS);
        self.cells[(end - n) * COLS..end * COLS].fill(blank);
        self.mark(top, end);
    }

    /// Moves rows `top..end` down by `n`, blanking the rows at the top.
    fn scroll_down(&mut self, top: usize, end: usize, n: usize) {
        let n = n.min(end - top);
        let blank = self.blank();
        self.cells.copy_within(top * COLS..(end - n) * COLS, (top + n) * COLS);
        self.cells[top * COLS..(top + n) * COLS].fill(blank);
        self.mark(top, end);
    }

    // ---- Virtual terminal sequences ----------------------------------------

    fn sequence(&mut self, c: char) {
        match self.vt {
            Vt::Ground => {}
            Vt::Escape => {
                self.vt = Vt::Ground;
                match c {
                    '[' => {
                        self.vt = Vt::Csi;
                        self.nparams = 0;
                        self.param_open = false;
                        self.params = [0; MAX_PARAMS];
                        self.private = 0;
                        self.intermediate = 0;
                    }
                    ']' => {
                        self.vt = Vt::Osc;
                        self.osc.clear();
                    }
                    '7' => self.saved = (self.cx, self.cy, self.attr),
                    '8' => {
                        let (x, y, a) = self.saved;
                        self.attr = a;
                        self.set_cursor(x, y);
                    }
                    // Reverse index: up a row, scrolling down at the top.
                    'M' => {
                        if self.cy == 0 {
                            self.scroll_down(0, ROWS, 1);
                        } else {
                            self.set_cursor(self.cx, self.cy - 1);
                        }
                    }
                    // Index and next line.
                    'D' => self.line_feed(),
                    'E' => {
                        self.cx = 0;
                        self.line_feed();
                    }
                    'c' => self.reset(),
                    '(' | ')' | '*' | '+' | '#' | ' ' => self.vt = Vt::EscapeIntermediate,
                    // Keypad modes and anything else: ignored.
                    _ => {}
                }
            }
            Vt::EscapeIntermediate => self.vt = Vt::Ground,
            Vt::Csi => self.csi_char(c),
            Vt::Osc => match c {
                '\u{7}' => self.osc_end(),
                '\u{1b}' => self.vt = Vt::OscEscape,
                c => {
                    if self.osc.len() < 4 * MAX_TITLE {
                        let mut buf = [0u8; 4];
                        self.osc.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                    }
                }
            },
            Vt::OscEscape => {
                // ESC \ ends the string; anything else abandons it.
                if c == '\\' {
                    self.osc_end();
                } else {
                    self.vt = Vt::Ground;
                }
            }
        }
    }

    fn csi_char(&mut self, c: char) {
        match c {
            '0'..='9' => {
                if !self.param_open {
                    self.param_open = true;
                    if self.nparams < MAX_PARAMS {
                        self.nparams += 1;
                    }
                }
                let p = &mut self.params[self.nparams - 1];
                *p = p.saturating_mul(10).saturating_add(c as u16 - b'0' as u16);
            }
            ';' | ':' => {
                if !self.param_open && self.nparams < MAX_PARAMS {
                    // An empty parameter: its default.
                    self.nparams += 1;
                }
                self.param_open = false;
            }
            '?' | '>' | '<' | '=' => self.private = c as u8,
            ' '..='/' => self.intermediate = c as u8,
            '@'..='~' => {
                self.vt = Vt::Ground;
                self.csi_final(c);
            }
            // A control character inside a sequence is carried out (as on
            // terminals); anything else abandons the sequence.
            '\u{8}' | '\r' | '\n' => {
                let vt = self.vt;
                self.vt = Vt::Ground;
                self.put(c);
                self.vt = vt;
            }
            _ => self.vt = Vt::Ground,
        }
    }

    /// Parameter `i`, or `default` when it is missing or 0 (for counts).
    fn count(&self, i: usize, default: u16) -> usize {
        match self.params[..self.nparams].get(i) {
            Some(&0) | None => default as usize,
            Some(&v) => v as usize,
        }
    }

    /// Parameter `i`, or 0 when missing (for selectors).
    fn param(&self, i: usize) -> u16 {
        self.params[..self.nparams].get(i).copied().unwrap_or(0)
    }

    fn csi_final(&mut self, c: char) {
        if self.intermediate != 0 {
            // Soft reset (CSI ! p); cursor shapes (CSI n SP q) are ignored.
            if self.intermediate == b'!' && c == 'p' {
                self.attr = DEFAULT_ATTR;
                self.cursor_visible = true;
                self.mark_cursor();
            }
            return;
        }
        if self.private == b'?' {
            let on = c == 'h';
            if c == 'h' || c == 'l' {
                for i in 0..self.nparams {
                    match self.params[i] {
                        25 => {
                            self.cursor_visible = on;
                            self.mark_cursor();
                        }
                        // The alternate screen buffer: a fresh screen
                        // (there is one buffer, so leaving it clears too).
                        1049 => {
                            self.erase(0, 0, COLS * ROWS);
                            self.set_cursor(0, 0);
                        }
                        _ => {}
                    }
                }
            }
            return;
        }
        if self.private != 0 {
            return;
        }
        let (x, y) = (self.cx, self.cy);
        match c {
            'A' => self.set_cursor(x, y.saturating_sub(self.count(0, 1))),
            'B' => self.set_cursor(x, y + self.count(0, 1)),
            'C' => self.set_cursor(x + self.count(0, 1), y),
            'D' => self.set_cursor(x.saturating_sub(self.count(0, 1)), y),
            'E' => self.set_cursor(0, y + self.count(0, 1)),
            'F' => self.set_cursor(0, y.saturating_sub(self.count(0, 1))),
            'G' | '`' => self.set_cursor(self.count(0, 1) - 1, y),
            'd' => self.set_cursor(x, self.count(0, 1) - 1),
            'H' | 'f' => self.set_cursor(self.count(1, 1) - 1, self.count(0, 1) - 1),
            'J' => match self.param(0) {
                0 => self.erase(x, y, COLS * ROWS),
                1 => self.erase(0, 0, y * COLS + x + 1),
                _ => self.erase(0, 0, COLS * ROWS),
            },
            'K' => match self.param(0) {
                0 => self.erase(x, y, COLS - x),
                1 => self.erase(0, y, x + 1),
                _ => self.erase(0, y, COLS),
            },
            // Erase, insert and delete characters on the cursor's row.
            'X' => self.erase(x, y, self.count(0, 1).min(COLS - x)),
            '@' => {
                let n = self.count(0, 1).min(COLS - x);
                let row = y * COLS;
                self.cells.copy_within(row + x..row + COLS - n, row + x + n);
                self.erase(x, y, n);
            }
            'P' => {
                let n = self.count(0, 1).min(COLS - x);
                let row = y * COLS;
                self.cells.copy_within(row + x + n..row + COLS, row + x);
                self.erase(COLS - n, y, n);
            }
            // Insert and delete lines at the cursor; scroll the screen.
            'L' => self.scroll_down(y, ROWS, self.count(0, 1)),
            'M' => self.scroll_up(y, ROWS, self.count(0, 1)),
            'S' => self.scroll_up(0, ROWS, self.count(0, 1)),
            'T' => self.scroll_down(0, ROWS, self.count(0, 1)),
            'm' => self.sgr(),
            's' => self.saved = (x, y, self.attr),
            'u' => {
                let (sx, sy, a) = self.saved;
                self.attr = a;
                self.set_cursor(sx, sy);
            }
            _ => {}
        }
    }

    /// Blanks `n` cells from (x, y) on with the current colours.
    fn erase(&mut self, x: usize, y: usize, n: usize) {
        let blank = self.blank();
        self.wrap_pending = false;
        self.run(x as i32, y as i32, n, |_, cell| *cell = blank);
    }

    /// Select Graphic Rendition: colours and text attributes.
    fn sgr(&mut self) {
        if self.nparams == 0 {
            self.attr = DEFAULT_ATTR;
            return;
        }
        let mut i = 0;
        while i < self.nparams {
            let p = self.params[i];
            let a = &mut self.attr;
            match p {
                0 => *a = DEFAULT_ATTR,
                // Bold is shown bright, as in the Windows console.
                1 => *a |= FOREGROUND_INTENSITY,
                22 => *a &= !FOREGROUND_INTENSITY,
                4 => *a |= COMMON_LVB_UNDERSCORE,
                24 => *a &= !COMMON_LVB_UNDERSCORE,
                7 => *a |= COMMON_LVB_REVERSE_VIDEO,
                27 => *a &= !COMMON_LVB_REVERSE_VIDEO,
                30..=37 => *a = (*a & !0x7) | ansi_to_windows(p - 30),
                90..=97 => *a = (*a & !0xf) | ansi_to_windows(p - 90) | FOREGROUND_INTENSITY,
                39 => *a = (*a & !0xf) | (DEFAULT_ATTR & 0xf),
                40..=47 => *a = (*a & !0x70) | ansi_to_windows(p - 40) << 4,
                100..=107 => {
                    *a = (*a & !0xf0) | ansi_to_windows(p - 100) << 4 | BACKGROUND_INTENSITY
                }
                49 => *a = (*a & !0xf0) | (DEFAULT_ATTR & 0xf0),
                38 | 48 => {
                    let (index, used) = self.extended_colour(i + 1);
                    i += used;
                    if let Some(index) = index {
                        let a = &mut self.attr;
                        if p == 38 {
                            *a = (*a & !0xf) | index;
                        } else {
                            *a = (*a & !0xf0) | index << 4;
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }

    /// Reads a 256-colour (`5;n`) or true-colour (`2;r;g;b`) argument
    /// starting at parameter `i`: the nearest of the 16 console colours
    /// and the number of parameters used.
    fn extended_colour(&self, i: usize) -> (Option<u16>, usize) {
        match self.param(i) {
            5 if i + 1 < self.nparams => {
                let n = self.param(i + 1);
                let index = match n {
                    0..=7 => ansi_to_windows(n),
                    8..=15 => ansi_to_windows(n - 8) | FOREGROUND_INTENSITY,
                    16..=231 => {
                        let n = n - 16;
                        let level = |v: u16| if v == 0 { 0 } else { 55 + v as u32 * 40 };
                        nearest(level(n / 36), level(n / 6 % 6), level(n % 6))
                    }
                    _ => {
                        let v = 8 + (n.min(255) as u32 - 232) * 10;
                        nearest(v, v, v)
                    }
                };
                (Some(index), 2)
            }
            2 if i + 3 < self.nparams => {
                let ch = |k: usize| self.param(i + k).min(255) as u32;
                (Some(nearest(ch(1), ch(2), ch(3))), 4)
            }
            _ => (None, 0),
        }
    }

    fn osc_end(&mut self) {
        self.vt = Vt::Ground;
        let text = core::mem::take(&mut self.osc);
        let s = core::str::from_utf8(&text).unwrap_or("");
        if let Some(title) = s.strip_prefix("0;").or_else(|| s.strip_prefix("2;")) {
            let t: Vec<u16> = title.encode_utf16().collect();
            self.set_title(&t);
        }
    }

    /// ESC c: back to the state of a new console.
    fn reset(&mut self) {
        self.attr = DEFAULT_ATTR;
        self.erase(0, 0, COLS * ROWS);
        self.set_cursor(0, 0);
        self.cursor_visible = true;
        self.saved = (0, 0, DEFAULT_ATTR);
    }
}

fn intersect(a: [i32; 4], b: [i32; 4]) -> [i32; 4] {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

/// The Windows colour index (blue = 1, green = 2, red = 4) of an ANSI
/// colour number (red = 1, green = 2, blue = 4).
fn ansi_to_windows(n: u16) -> u16 {
    (n & 1) << 2 | (n & 2) | (n & 4) >> 2
}

/// The 16 console colours (the "Campbell" scheme of current Windows), by
/// Windows index.
pub const PALETTE: [u32; 16] = [
    0x0c0c0c, 0x0037da, 0x13a10e, 0x3a96dd, 0xc50f1f, 0x881798, 0xc19c00, 0xcccccc, 0x767676,
    0x3b78ff, 0x16c60c, 0x61d6d6, 0xe74856, 0xb4009e, 0xf9f1a5, 0xf2f2f2,
];

/// The console colour nearest to an RGB colour.
fn nearest(r: u32, g: u32, b: u32) -> u16 {
    let mut best = (u32::MAX, 0);
    for (i, &p) in PALETTE.iter().enumerate() {
        let d = |a: u32, b: u32| a.abs_diff(b).pow(2);
        let dist = d(r, p >> 16) + d(g, p >> 8 & 0xff) + d(b, p & 0xff);
        if dist < best.0 {
            best = (dist, i as u16);
        }
    }
    best.1
}
