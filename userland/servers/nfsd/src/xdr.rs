//! XDR (RFC 4506): big-endian 32-bit units, opaque data padded to four
//! bytes.

/// Reads XDR values from a request; every read fails cleanly at the end.
pub struct Reader<'a> {
    buf: &'a [u8],
    pub pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }

    pub fn u32(&mut self) -> Option<u32> {
        let b = self.buf.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub fn u64(&mut self) -> Option<u64> {
        Some((self.u32()? as u64) << 32 | self.u32()? as u64)
    }

    pub fn bool(&mut self) -> Option<bool> {
        Some(self.u32()? != 0)
    }

    /// Fixed-size opaque data.
    pub fn fixed(&mut self, n: usize) -> Option<&'a [u8]> {
        let b = self.buf.get(self.pos..self.pos + n)?;
        self.pos += n.div_ceil(4) * 4;
        Some(b)
    }

    /// Variable-size opaque data of at most `max` bytes.
    pub fn opaque(&mut self, max: usize) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        if n > max {
            return None;
        }
        self.fixed(n)
    }

    pub fn string(&mut self, max: usize) -> Option<&'a str> {
        core::str::from_utf8(self.opaque(max)?).ok()
    }
}

/// Writes XDR values into a reply buffer; `ok` turns false if it is full.
pub struct Writer<'a> {
    pub buf: &'a mut [u8],
    pub len: usize,
    pub ok: bool,
}

impl<'a> Writer<'a> {
    pub fn new(buf: &'a mut [u8]) -> Self {
        Writer { buf, len: 0, ok: true }
    }

    fn put(&mut self, b: &[u8]) {
        match self.buf.get_mut(self.len..self.len + b.len()) {
            Some(dst) => {
                dst.copy_from_slice(b);
                self.len += b.len();
            }
            None => self.ok = false,
        }
    }

    pub fn u32(&mut self, v: u32) {
        self.put(&v.to_be_bytes());
    }

    pub fn u64(&mut self, v: u64) {
        self.put(&v.to_be_bytes());
    }

    pub fn bool(&mut self, v: bool) {
        self.u32(v as u32);
    }

    pub fn fixed(&mut self, b: &[u8]) {
        self.put(b);
        let pad = b.len().div_ceil(4) * 4 - b.len();
        self.put(&[0u8; 3][..pad]);
    }

    pub fn opaque(&mut self, b: &[u8]) {
        self.u32(b.len() as u32);
        self.fixed(b);
    }

    /// Reserves room for `n` bytes of opaque data (written by the
    /// caller at the returned offset) and its length and padding.
    pub fn opaque_space(&mut self, n: usize) -> Option<usize> {
        self.u32(n as u32);
        let at = self.len;
        let padded = n.div_ceil(4) * 4;
        if at + padded > self.buf.len() {
            self.ok = false;
            return None;
        }
        self.buf[at + n..at + padded].fill(0);
        self.len += padded;
        Some(at)
    }
}
