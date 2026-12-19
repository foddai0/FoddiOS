//! Reader for GGUF model files (versions 2 and 3).
//!
//! Layout, from the public format description of the ggml project: the
//! magic `GGUF`, a version, the number of tensors and of metadata entries,
//! then the metadata (key, type, value), then one description per tensor
//! (name, dimensions, element type, offset), then the tensor data, which
//! starts at the next multiple of `general.alignment` (32 when absent).
//! All numbers are little-endian.
//!
//! Model files come from the internet, so every length, count and offset
//! is checked: a damaged or hostile file gives an error, never a panic or
//! a read outside the buffer.

use alloc::vec::Vec;

/// Why a file could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Not a GGUF file.
    Magic,
    /// A GGUF version this reader does not know.
    Version(u32),
    /// The file ends inside a structure.
    Truncated,
    /// A value of an unknown type.
    ValueType(u32),
    /// A string that is not UTF-8.
    Utf8,
    /// A count or size that cannot be right (larger than the file).
    Size,
    /// A tensor with more than four dimensions, or a dimension of zero.
    Dimensions,
    /// A tensor whose data lies outside the file or is misaligned.
    TensorBounds,
    /// A tensor element type this reader does not know.
    TensorType(u32),
}

/// Metadata value types.
pub mod ty {
    pub const U8: u32 = 0;
    pub const I8: u32 = 1;
    pub const U16: u32 = 2;
    pub const I16: u32 = 3;
    pub const U32: u32 = 4;
    pub const I32: u32 = 5;
    pub const F32: u32 = 6;
    pub const BOOL: u32 = 7;
    pub const STRING: u32 = 8;
    pub const ARRAY: u32 = 9;
    pub const U64: u32 = 10;
    pub const I64: u32 = 11;
    pub const F64: u32 = 12;
}

/// A metadata value. Arrays are kept as a view into the file and read on
/// demand: a tokenizer's vocabulary can hold hundreds of thousands of
/// strings.
#[derive(Debug, Clone, Copy)]
pub enum Value<'a> {
    Int(i64),
    UInt(u64),
    F32(f32),
    F64(f64),
    Bool(bool),
    Str(&'a str),
    Array(Array<'a>),
}

impl<'a> Value<'a> {
    pub fn as_u64(&self) -> Option<u64> {
        match *self {
            Value::UInt(v) => Some(v),
            Value::Int(v) if v >= 0 => Some(v as u64),
            _ => None,
        }
    }

    pub fn as_f32(&self) -> Option<f32> {
        match *self {
            Value::F32(v) => Some(v),
            Value::F64(v) => Some(v as f32),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&'a str> {
        match *self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match *self {
            Value::Bool(b) => Some(b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<Array<'a>> {
        match *self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }
}

/// An array value: element type, count and the bytes that hold them.
#[derive(Debug, Clone, Copy)]
pub struct Array<'a> {
    pub ty: u32,
    pub len: usize,
    bytes: &'a [u8],
}

impl<'a> Array<'a> {
    /// Every element, in order. Nested arrays are not supported by models
    /// and give an error.
    pub fn values(&self) -> Result<Vec<Value<'a>>, Error> {
        let mut c = Cursor { data: self.bytes, pos: 0 };
        let mut out = Vec::new();
        out.try_reserve(self.len).map_err(|_| Error::Size)?;
        for _ in 0..self.len {
            if self.ty == ty::ARRAY {
                return Err(Error::ValueType(self.ty));
            }
            out.push(c.value(self.ty, 0)?);
        }
        Ok(out)
    }

    /// The elements of a string array.
    pub fn strings(&self) -> Result<Vec<&'a str>, Error> {
        if self.ty != ty::STRING {
            return Err(Error::ValueType(self.ty));
        }
        let mut c = Cursor { data: self.bytes, pos: 0 };
        let mut out = Vec::new();
        out.try_reserve(self.len).map_err(|_| Error::Size)?;
        for _ in 0..self.len {
            out.push(c.string()?);
        }
        Ok(out)
    }

    /// The elements of a numeric array, as f32.
    pub fn f32s(&self) -> Result<Vec<f32>, Error> {
        let values = self.values()?;
        values
            .iter()
            .map(|v| match *v {
                Value::F32(x) => Ok(x),
                Value::F64(x) => Ok(x as f32),
                Value::Int(x) => Ok(x as f32),
                Value::UInt(x) => Ok(x as f32),
                _ => Err(Error::ValueType(self.ty)),
            })
            .collect()
    }

    /// The elements of an integer array, as i64.
    pub fn ints(&self) -> Result<Vec<i64>, Error> {
        let values = self.values()?;
        values
            .iter()
            .map(|v| match *v {
                Value::Int(x) => Ok(x),
                Value::UInt(x) => Ok(x as i64),
                _ => Err(Error::ValueType(self.ty)),
            })
            .collect()
    }
}

/// One tensor's description.
#[derive(Debug, Clone, Copy)]
pub struct TensorInfo<'a> {
    pub name: &'a str,
    /// Dimensions, innermost first (`dims[0]` is the length of a row).
    pub dims: [u64; 4],
    pub n_dims: usize,
    /// Element type (`crate::quant::Type` id).
    pub ty: u32,
    /// Offset from the start of the tensor data.
    pub offset: u64,
}

impl TensorInfo<'_> {
    pub fn elements(&self) -> u64 {
        self.dims[..self.n_dims].iter().product()
    }
}

/// A parsed GGUF file over its bytes.
pub struct Gguf<'a> {
    pub data: &'a [u8],
    pub version: u32,
    pub metadata: Vec<(&'a str, Value<'a>)>,
    pub tensors: Vec<TensorInfo<'a>>,
    /// Where the tensor data starts in `data`.
    pub data_offset: usize,
    pub alignment: usize,
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self.pos.checked_add(n).ok_or(Error::Truncated)?;
        let s = self.data.get(self.pos..end).ok_or(Error::Truncated)?;
        self.pos = end;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, Error> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, Error> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, Error> {
        let b = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_le_bytes(a))
    }

    /// A count that must fit in what is left of the file, at `min` bytes
    /// per item.
    fn count(&mut self, min: usize) -> Result<usize, Error> {
        let n = self.u64()?;
        let left = (self.data.len() - self.pos) as u64;
        if n.checked_mul(min.max(1) as u64).is_none_or(|b| b > left) {
            return Err(Error::Size);
        }
        Ok(n as usize)
    }

    fn string(&mut self) -> Result<&'a str, Error> {
        let n = self.count(1)?;
        core::str::from_utf8(self.take(n)?).map_err(|_| Error::Utf8)
    }

    /// Size in bytes of one element of a fixed-size type.
    fn fixed_size(t: u32) -> Option<usize> {
        Some(match t {
            ty::U8 | ty::I8 | ty::BOOL => 1,
            ty::U16 | ty::I16 => 2,
            ty::U32 | ty::I32 | ty::F32 => 4,
            ty::U64 | ty::I64 | ty::F64 => 8,
            _ => return None,
        })
    }

    fn value(&mut self, t: u32, depth: u32) -> Result<Value<'a>, Error> {
        Ok(match t {
            ty::U8 => Value::UInt(self.u8()? as u64),
            ty::I8 => Value::Int(self.u8()? as i8 as i64),
            ty::U16 => Value::UInt(self.u16()? as u64),
            ty::I16 => Value::Int(self.u16()? as i16 as i64),
            ty::U32 => Value::UInt(self.u32()? as u64),
            ty::I32 => Value::Int(self.u32()? as i32 as i64),
            ty::U64 => Value::UInt(self.u64()?),
            ty::I64 => Value::Int(self.u64()? as i64),
            ty::F32 => Value::F32(f32::from_bits(self.u32()?)),
            ty::F64 => Value::F64(f64::from_bits(self.u64()?)),
            ty::BOOL => Value::Bool(self.u8()? != 0),
            ty::STRING => Value::Str(self.string()?),
            ty::ARRAY => {
                if depth > 0 {
                    return Err(Error::ValueType(t));
                }
                let et = self.u32()?;
                let start = self.pos;
                let len = match Self::fixed_size(et) {
                    Some(size) => {
                        let n = self.count(size)?;
                        self.take(n * size)?;
                        n
                    }
                    None if et == ty::STRING => {
                        let n = self.count(8)?;
                        for _ in 0..n {
                            self.string()?;
                        }
                        n
                    }
                    None => return Err(Error::ValueType(et)),
                };
                // The element bytes start after the 8-byte count.
                let bytes = &self.data[start + 8..self.pos];
                Value::Array(Array { ty: et, len, bytes })
            }
            _ => return Err(Error::ValueType(t)),
        })
    }
}

impl<'a> Gguf<'a> {
    /// Parses the header of a GGUF file held in `data`, checking that every
    /// tensor's data lies inside it.
    pub fn parse(data: &'a [u8]) -> Result<Gguf<'a>, Error> {
        let mut c = Cursor { data, pos: 0 };
        if c.take(4).map_err(|_| Error::Magic)? != b"GGUF" {
            return Err(Error::Magic);
        }
        let version = c.u32()?;
        if version != 2 && version != 3 {
            return Err(Error::Version(version));
        }
        // Each tensor description takes at least 8 + 4 + 8 + 4 + 8 bytes,
        // each metadata entry at least 8 + 4 + 1.
        let n_tensors = c.u64()?;
        let n_kv = c.u64()?;
        let left = (data.len() - c.pos) as u64;
        if n_tensors.saturating_mul(32) > left || n_kv.saturating_mul(13) > left {
            return Err(Error::Size);
        }
        let mut metadata = Vec::with_capacity(n_kv as usize);
        for _ in 0..n_kv {
            let key = c.string()?;
            let t = c.u32()?;
            let v = c.value(t, 0)?;
            metadata.push((key, v));
        }
        let mut alignment = 32usize;
        if let Some(a) =
            metadata.iter().find(|(k, _)| *k == "general.alignment").and_then(|(_, v)| v.as_u64())
        {
            if a == 0 || !a.is_power_of_two() || a > 1 << 20 {
                return Err(Error::Size);
            }
            alignment = a as usize;
        }
        let mut tensors = Vec::with_capacity(n_tensors as usize);
        for _ in 0..n_tensors {
            let name = c.string()?;
            let n_dims = c.u32()? as usize;
            if n_dims == 0 || n_dims > 4 {
                return Err(Error::Dimensions);
            }
            let mut dims = [1u64; 4];
            for d in dims.iter_mut().take(n_dims) {
                *d = c.u64()?;
                if *d == 0 {
                    return Err(Error::Dimensions);
                }
            }
            let ty = c.u32()?;
            let offset = c.u64()?;
            tensors.push(TensorInfo { name, dims, n_dims, ty, offset });
        }
        let data_offset = c.pos.next_multiple_of(alignment);
        if data_offset > data.len() && !tensors.is_empty() {
            return Err(Error::Truncated);
        }
        let file = Gguf { data, version, metadata, tensors, data_offset, alignment };
        for t in &file.tensors {
            file.tensor_bytes(t)?;
        }
        Ok(file)
    }

    /// A metadata value by key.
    pub fn get(&self, key: &str) -> Option<Value<'a>> {
        self.metadata.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
    }

    pub fn get_u64(&self, key: &str) -> Option<u64> {
        self.get(key).and_then(|v| v.as_u64())
    }

    pub fn get_f32(&self, key: &str) -> Option<f32> {
        self.get(key).and_then(|v| v.as_f32())
    }

    pub fn get_str(&self, key: &str) -> Option<&'a str> {
        self.get(key).and_then(|v| v.as_str())
    }

    pub fn tensor(&self, name: &str) -> Option<&TensorInfo<'a>> {
        self.tensors.iter().find(|t| t.name == name)
    }

    /// The bytes of a tensor's data.
    pub fn tensor_bytes(&self, t: &TensorInfo<'a>) -> Result<&'a [u8], Error> {
        let ty = crate::quant::Type::from_id(t.ty).ok_or(Error::TensorType(t.ty))?;
        let (block, size) = (ty.block_len() as u64, ty.block_bytes() as u64);
        let elements = t.dims[..t.n_dims]
            .iter()
            .try_fold(1u64, |a, &d| a.checked_mul(d))
            .ok_or(Error::Size)?;
        if !t.dims[0].is_multiple_of(block) {
            return Err(Error::Dimensions);
        }
        let len = (elements / block).checked_mul(size).ok_or(Error::Size)?;
        if !t.offset.is_multiple_of(self.alignment as u64) {
            return Err(Error::TensorBounds);
        }
        let start = (self.data_offset as u64).checked_add(t.offset).ok_or(Error::TensorBounds)?;
        let end = start.checked_add(len).ok_or(Error::TensorBounds)?;
        if end > self.data.len() as u64 {
            return Err(Error::TensorBounds);
        }
        Ok(&self.data[start as usize..end as usize])
    }
}
