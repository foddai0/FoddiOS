//! Console output of the Windows program.
//!
//! For now the standard output and error handles lead to the FoddiOS debug
//! output (the serial log), one line at a time, each prefixed with the
//! program name. A console window comes later.

use libfoddi::syscall;

const LINE: usize = 400;

pub struct Console {
    prefix: [u8; 48],
    prefix_len: usize,
    line: [u8; LINE],
    len: usize,
}

impl Console {
    pub const fn new() -> Console {
        Console { prefix: [0; 48], prefix_len: 0, line: [0; LINE], len: 0 }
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
        for &b in bytes {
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

    /// Writes UTF-16 text.
    pub fn write_utf16(&mut self, units: &[u16]) {
        for c in core::char::decode_utf16(units.iter().copied()) {
            let c = c.unwrap_or(char::REPLACEMENT_CHARACTER);
            let mut buf = [0u8; 4];
            self.write(c.encode_utf8(&mut buf).as_bytes());
        }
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
