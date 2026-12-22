//! LZNT1, the compression of NTFS files, from [MS-XCA] section 2.5.

use crate::{Error, le16};

/// Bytes a chunk decompresses to.
const CHUNK: usize = 4096;

/// Decompresses `src` into `out`; what the data does not reach is zeros.
pub fn decompress(mut src: &[u8], out: &mut [u8]) -> Result<(), Error> {
    out.fill(0);
    for chunk in out.chunks_mut(CHUNK) {
        if src.len() < 2 {
            break;
        }
        let head = le16(src, 0)?;
        if head == 0 {
            break;
        }
        let len = (head & 0xfff) as usize + 1;
        let data = src.get(2..2 + len).ok_or(Error::Corrupt)?;
        if head >> 12 & 7 != 3 {
            return Err(Error::Corrupt);
        }
        if head & 0x8000 != 0 {
            expand(data, chunk)?;
        } else {
            chunk.get_mut(..len).ok_or(Error::Corrupt)?.copy_from_slice(data);
        }
        src = &src[2 + len..];
    }
    Ok(())
}

fn expand(src: &[u8], out: &mut [u8]) -> Result<(), Error> {
    let (mut i, mut n) = (0, 0);
    while i < src.len() {
        let flags = src[i];
        i += 1;
        for bit in 0..8 {
            if i == src.len() {
                break;
            }
            if flags & 1 << bit == 0 {
                *out.get_mut(n).ok_or(Error::Corrupt)? = src[i];
                i += 1;
                n += 1;
                continue;
            }
            // A distance back and a length: the distance gets more bits as
            // the chunk grows, at least 4.
            let word = le16(src, i)? as usize;
            i += 2;
            let mut length_bits = 12;
            while length_bits > 4 && n > 1 << (16 - length_bits) {
                length_bits -= 1;
            }
            let back = (word >> length_bits) + 1;
            let len = (word & ((1 << length_bits) - 1)) + 3;
            if back > n || n + len > out.len() {
                return Err(Error::Corrupt);
            }
            // Byte by byte: the source may overlap what is being written.
            for k in n..n + len {
                out[k] = out[k - back];
            }
            n += len;
        }
    }
    Ok(())
}
