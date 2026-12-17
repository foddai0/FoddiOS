//! Console output of the Windows program.
//!
//! The standard output and error handles lead to the console's screen
//! buffer (`screen.rs`), shown in the console window when there is one
//! (`window.rs`), and to the FoddiOS debug output (the serial log), one
//! line at a time, each prefixed with the program name. The log gets the
//! text without virtual terminal sequences. Standard input reads lines
//! typed into the console window; without a window it is at its end.

use alloc::vec::Vec;
use libfoddi::syscall;

use crate::screen::{ENABLE_VIRTUAL_TERMINAL_PROCESSING, Screen};
use crate::window;

/// Where the log copy is in a virtual terminal sequence (they are left
/// out of the log).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Strip {
    Text,
    Escape,
    Csi,
    Osc,
    OscEscape,
}

const LINE: usize = 400;

pub struct Console {
    prefix: [u8; 48],
    prefix_len: usize,
    line: [u8; LINE],
    len: usize,
    /// The rest of the last line read from the window.
    input: Vec<u8>,
    input_pos: usize,
    /// Standard input reached its end (no window, or Ctrl+Z).
    input_end: bool,
    pub screen: Screen,
    strip: Strip,
}

impl Console {
    pub fn new(name: &str) -> Console {
        Console {
            prefix: [0; 48],
            prefix_len: 0,
            line: [0; LINE],
            len: 0,
            input: Vec::new(),
            input_pos: 0,
            input_end: false,
            screen: Screen::new(name),
            strip: Strip::Text,
        }
    }

    pub fn set_prefix(&mut self, name: &str) {
        let n = name.len().min(self.prefix.len() - 2);
        self.prefix[..n].copy_from_slice(&name.as_bytes()[..n]);
        self.prefix[n..n + 2].copy_from_slice(b": ");
        self.prefix_len = n + 2;
    }

    /// Writes bytes in the console code page (UTF-8; bytes that are not
    /// valid UTF-8 are shown as Windows-1252/Latin-1 when the line is
    /// flushed).
    pub fn write(&mut self, bytes: &[u8]) {
        self.screen.write(bytes);
        if let Some(w) = window::get() {
            w.show(&mut self.screen);
        }
        let vt = self.screen.output_mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING != 0;
        for &b in bytes {
            if vt && self.skip(b) {
                continue;
            }
            match b {
                b'\n' => self.flush(),
                b'\r' => {}
                _ => {
                    // Leave room for the line to grow when re-encoded.
                    if self.len >= LINE / 2 {
                        self.flush();
                    }
                    self.line[self.len] = b;
                    self.len += 1;
                }
            }
        }
    }

    /// True for the bytes of a virtual terminal sequence.
    fn skip(&mut self, b: u8) -> bool {
        self.strip = match (self.strip, b) {
            (Strip::Text, 0x1b) => Strip::Escape,
            (Strip::Text, _) => return false,
            (Strip::Escape, b'[') => Strip::Csi,
            (Strip::Escape, b']') => Strip::Osc,
            (Strip::Escape, b'(' | b')' | b'*' | b'+' | b'#' | b' ') => Strip::Escape,
            (Strip::Escape, _) => Strip::Text,
            (Strip::Csi, 0x40..=0x7e) => Strip::Text,
            (Strip::Csi, _) => Strip::Csi,
            (Strip::Osc, 0x07) => Strip::Text,
            (Strip::Osc, 0x1b) => Strip::OscEscape,
            (Strip::Osc, _) => Strip::Osc,
            (Strip::OscEscape, b'\\') => Strip::Text,
            (Strip::OscEscape, _) => Strip::Text,
        };
        true
    }

    /// Writes UTF-16 text.
    pub fn write_utf16(&mut self, units: &[u16]) {
        let mut out = Vec::with_capacity(units.len());
        for c in core::char::decode_utf16(units.iter().copied()) {
            let c = c.unwrap_or(char::REPLACEMENT_CHARACTER);
            let mut buf = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
        self.write(&out);
    }

    /// Makes sure there is unread input: what is left of the last line,
    /// or a new line typed into the window. False at the end of input.
    fn fill(&mut self) -> bool {
        if self.input_pos < self.input.len() {
            return true;
        }
        if self.input_end {
            return false;
        }
        self.finish();
        match window::get().and_then(|w| w.read_line(&mut self.screen)) {
            Some(line) => {
                self.input = line;
                self.input_pos = 0;
                true
            }
            None => {
                self.input_end = true;
                false
            }
        }
    }

    /// Reads standard input (UTF-8, lines end with "\r\n"). Returns 0 at
    /// the end of input.
    pub fn read(&mut self, out: &mut [u8]) -> usize {
        if out.is_empty() || !self.fill() {
            return 0;
        }
        let n = out.len().min(self.input.len() - self.input_pos);
        out[..n].copy_from_slice(&self.input[self.input_pos..self.input_pos + n]);
        self.input_pos += n;
        n
    }

    /// Reads standard input as UTF-16 (for `ReadConsoleW`). Returns the
    /// number of units, 0 at the end of input.
    pub fn read_utf16(&mut self, out: &mut [u16]) -> usize {
        if out.is_empty() || !self.fill() {
            return 0;
        }
        let rest = &self.input[self.input_pos..];
        let text = match core::str::from_utf8(rest) {
            Ok(t) => t,
            Err(e) => core::str::from_utf8(&rest[..e.valid_up_to()]).unwrap_or(""),
        };
        let (mut n, mut used) = (0, 0);
        for c in text.chars() {
            if n + c.len_utf16() > out.len() {
                break;
            }
            n += c.encode_utf16(&mut out[n..]).len();
            used += c.len_utf8();
        }
        if used == 0 && text.is_empty() {
            // A byte that is not UTF-8: pass it on as Latin-1.
            out[0] = rest[0] as u16;
            used = 1;
            n = 1;
        }
        self.input_pos += used;
        n
    }

    pub fn flush(&mut self) {
        let mut out = [0u8; 48 + LINE * 2 + 1];
        out[..self.prefix_len].copy_from_slice(&self.prefix[..self.prefix_len]);
        let mut n = self.prefix_len;
        let line = &self.line[..self.len];
        if core::str::from_utf8(line).is_ok() {
            out[n..n + line.len()].copy_from_slice(line);
            n += line.len();
        } else {
            for &b in line {
                let c = char::from(b);
                n += c.encode_utf8(&mut out[n..n + 2]).len();
            }
        }
        out[n] = b'\n';
        syscall::debug_write(&out[..n + 1]);
        self.len = 0;
    }

    /// Flushes an unfinished line (at exit).
    pub fn finish(&mut self) {
        if self.len > 0 {
            self.flush();
        }
    }
}
