//! File records of the MFT and the attributes in them.

use crate::runs::{self, Run};
use crate::{Error, le16, le32, le64, slice};
use alloc::vec::Vec;

/// Attribute types.
pub const STANDARD_INFORMATION: u32 = 0x10;
pub const ATTRIBUTE_LIST: u32 = 0x20;
pub const VOLUME_NAME: u32 = 0x60;
pub const VOLUME_INFORMATION: u32 = 0x70;
pub const DATA: u32 = 0x80;
pub const INDEX_ROOT: u32 = 0x90;
pub const INDEX_ALLOCATION: u32 = 0xa0;
pub const BITMAP: u32 = 0xb0;
pub const REPARSE_POINT: u32 = 0xc0;
const END: u32 = 0xffff_ffff;

/// Attribute flags.
pub const COMPRESSION_MASK: u16 = 0x00ff;
pub const ENCRYPTED: u16 = 0x4000;

/// Bytes each update sequence number protects.
const STRIDE: usize = 512;

/// A file reference without its sequence number.
pub fn segment(reference: u64) -> u64 {
    reference & 0xffff_ffff_ffff
}

pub fn sequence(reference: u64) -> u16 {
    (reference >> 48) as u16
}

/// Checks and undoes the update sequence of a record or index block: the
/// last two bytes of each 512 were replaced when it was written, so that a
/// write cut short shows.
pub fn fix_up(b: &mut [u8], signature: &[u8; 4]) -> Result<(), Error> {
    if b.get(..4) != Some(signature) {
        return Err(Error::Corrupt);
    }
    let (at, count) = (le16(b, 4)? as usize, le16(b, 6)? as usize);
    let strides = b.len() / STRIDE;
    // The sequence lies before the first number it replaces.
    if count < strides + 1 || at + 2 * (strides + 1) > STRIDE - 2 {
        return Err(Error::Corrupt);
    }
    let number = le16(b, at)?;
    for i in 0..strides {
        let end = (i + 1) * STRIDE - 2;
        if le16(b, end)? != number {
            return Err(Error::Corrupt);
        }
        let original = le16(b, at + 2 + 2 * i)?;
        b[end..end + 2].copy_from_slice(&original.to_le_bytes());
    }
    Ok(())
}

/// The value of an attribute.
#[derive(Clone, Debug)]
pub enum Form {
    /// In the file record itself.
    Resident(Vec<u8>),
    /// In clusters of its own.
    Clusters(Stream),
}

/// An attribute's clusters.
#[derive(Clone, Default, Debug)]
pub struct Stream {
    pub runs: Vec<Run>,
    /// The cluster after the last one described so far.
    pub end: u64,
    pub size: u64,
    /// Bytes written so far: what follows reads as zeros.
    pub valid: u64,
    /// Clusters compressed together (0: not compressed).
    pub unit: u64,
}

#[derive(Clone, Debug)]
pub struct Attribute {
    pub kind: u32,
    /// Unnamed, or the index of file names (`$I30`).
    pub indexed: bool,
    pub flags: u16,
    /// The first cluster this part describes.
    lowest: u64,
    pub form: Form,
}

/// Whether an attribute is one this library reads: the unnamed ones, and
/// for directories the index of file names. Others (alternate streams, and
/// indexes of other things) are skipped.
fn wanted(kind: u32, name: &[u8]) -> Option<bool> {
    let index = matches!(kind, INDEX_ROOT | INDEX_ALLOCATION | BITMAP);
    match name {
        [] => Some(false),
        b"$\0I\x003\x000\0" if index => Some(true),
        _ => None,
    }
}

/// A file record read from the MFT, its update sequence undone.
pub struct Record {
    pub data: Vec<u8>,
}

impl Record {
    pub fn parse(mut data: Vec<u8>) -> Result<Record, Error> {
        fix_up(&mut data, b"FILE")?;
        Ok(Record { data })
    }

    pub fn sequence(&self) -> Result<u16, Error> {
        le16(&self.data, 16)
    }

    pub fn in_use(&self) -> Result<bool, Error> {
        Ok(le16(&self.data, 22)? & 1 != 0)
    }

    /// The record this one continues (0: it is a file's first).
    pub fn base(&self) -> Result<u64, Error> {
        le64(&self.data, 32)
    }

    /// Reads the record's attributes and adds the wanted ones to `out`.
    /// `clusters`: the volume's size.
    pub fn attributes(&self, clusters: u64, out: &mut Vec<Attribute>) -> Result<(), Error> {
        let used = le32(&self.data, 24)? as usize;
        let b = self.data.get(..used).ok_or(Error::Corrupt)?;
        let mut at = le16(b, 20)? as usize;
        loop {
            let kind = le32(b, at)?;
            if kind == END {
                return Ok(());
            }
            let len = le32(b, at + 4)? as usize;
            if len < 24 {
                return Err(Error::Corrupt);
            }
            let a = slice(b, at, len)?;
            let name = slice(a, le16(a, 10)? as usize, 2 * a[9] as usize);
            let name = if a[9] == 0 { &[] } else { name? };
            if let Some(indexed) = wanted(kind, name) {
                out.push(attribute(a, kind, indexed, clusters)?);
            }
            at += len;
        }
    }
}

fn attribute(a: &[u8], kind: u32, indexed: bool, clusters: u64) -> Result<Attribute, Error> {
    let flags = le16(a, 12)?;
    if a[8] == 0 {
        let value = slice(a, le16(a, 20)? as usize, le32(a, 16)? as usize)?;
        let form = Form::Resident(value.to_vec());
        return Ok(Attribute { kind, indexed, flags, lowest: 0, form });
    }
    let lowest = le64(a, 16)?;
    // -1 for an attribute without clusters.
    let end = le64(a, 24)?.wrapping_add(1);
    if lowest > end || end > 1 << 52 {
        return Err(Error::Corrupt);
    }
    let mut stream = Stream { end, ..Stream::default() };
    // The sizes are only in the first part.
    if lowest == 0 {
        (stream.size, stream.valid) = (le64(a, 48)?, le64(a, 56)?);
        let unit = le16(a, 34)?;
        if flags & COMPRESSION_MASK != 0 {
            if flags & COMPRESSION_MASK != 1 || !(1..=8).contains(&unit) {
                return Err(Error::Unsupported);
            }
            stream.unit = 1 << unit;
        }
        if stream.size > 1 << 62 {
            return Err(Error::Corrupt);
        }
    }
    let pairs = a.get(le16(a, 32)? as usize..).ok_or(Error::Corrupt)?;
    runs::decode(pairs, lowest, end, clusters, &mut stream.runs)?;
    Ok(Attribute { kind, indexed, flags, lowest, form: Form::Clusters(stream) })
}

/// Joins the parts of attributes spread over several records.
pub fn join(mut parts: Vec<Attribute>) -> Result<Vec<Attribute>, Error> {
    parts.sort_by_key(|a| (a.kind, a.indexed, a.lowest));
    let mut out: Vec<Attribute> = Vec::new();
    for part in parts {
        if part.lowest == 0 {
            out.push(part);
            continue;
        }
        match (out.last_mut(), part.form) {
            (
                Some(Attribute { kind, indexed, form: Form::Clusters(all), .. }),
                Form::Clusters(s),
            ) if (*kind, *indexed, all.end) == (part.kind, part.indexed, part.lowest) => {
                all.runs.extend_from_slice(&s.runs);
                all.end = s.end;
            }
            // A part is missing.
            _ => return Err(Error::Corrupt),
        }
    }
    Ok(out)
}

/// An entry of an attribute list: where a part of an attribute is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Listed {
    pub kind: u32,
    pub lowest: u64,
    pub reference: u64,
}

pub fn list(mut b: &[u8]) -> Result<Vec<Listed>, Error> {
    let mut out = Vec::new();
    while !b.is_empty() {
        let len = le16(b, 4)? as usize;
        if len < 26 {
            return Err(Error::Corrupt);
        }
        slice(b, 0, len)?;
        out.push(Listed { kind: le32(b, 0)?, lowest: le64(b, 8)?, reference: le64(b, 16)? });
        b = &b[len..];
    }
    Ok(out)
}
