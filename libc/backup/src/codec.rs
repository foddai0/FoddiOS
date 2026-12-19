//! The small binary encoding of every structure in a repository: little
//! endian integers, byte strings and text with a 32-bit length in front.

use crate::{Error, Id};
use alloc::string::String;
use alloc::vec::Vec;

/// Appends encoded values to a buffer.
#[derive(Default)]
pub struct Writer {
    pub buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }
    pub fn raw(&mut self, v: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(v);
        self
    }
    pub fn id(&mut self, v: &Id) -> &mut Self {
        self.raw(v)
    }
    pub fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.u32(v.len() as u32).raw(v)
    }
    pub fn str(&mut self, v: &str) -> &mut Self {
        self.bytes(v.as_bytes())
    }
}

/// Reads encoded values; every read past the end is `Corrupt`.
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

const SHORT: Error = Error::Corrupt("object too short");

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    pub fn raw(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self.pos.checked_add(n).ok_or(SHORT)?;
        let s = self.data.get(self.pos..end).ok_or(SHORT)?;
        self.pos = end;
        Ok(s)
    }
    pub fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.raw(1)?[0])
    }
    pub fn u32(&mut self) -> Result<u32, Error> {
        let b = self.raw(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    pub fn u64(&mut self) -> Result<u64, Error> {
        let mut a = [0u8; 8];
        a.copy_from_slice(self.raw(8)?);
        Ok(u64::from_le_bytes(a))
    }
    pub fn id(&mut self) -> Result<Id, Error> {
        let mut a = [0u8; 32];
        a.copy_from_slice(self.raw(32)?);
        Ok(a)
    }
    pub fn bytes(&mut self) -> Result<&'a [u8], Error> {
        let n = self.u32()? as usize;
        self.raw(n)
    }
    pub fn str(&mut self) -> Result<String, Error> {
        let b = self.bytes()?;
        core::str::from_utf8(b).map(String::from).map_err(|_| Error::Corrupt("text is not UTF-8"))
    }
    /// A count of items that each take at least `min_size` bytes, refused
    /// when the rest of the object cannot hold that many (so a damaged
    /// count cannot ask for a huge allocation).
    pub fn count(&mut self, min_size: usize) -> Result<usize, Error> {
        let n = self.u32()? as usize;
        if n.saturating_mul(min_size.max(1)) > self.remaining() {
            return Err(SHORT);
        }
        Ok(n)
    }
    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }
    pub fn end(&self) -> Result<(), Error> {
        if self.remaining() == 0 { Ok(()) } else { Err(Error::Corrupt("trailing bytes")) }
    }
}
