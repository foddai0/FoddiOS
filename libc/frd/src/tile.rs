//! How a tile's pixels travel when they are few colours: one colour
//! (fill), or a palette of up to 16 with run lengths (encoding 2 of the
//! protocol document).

use crate::Error;

/// The most colours of a palette tile.
pub const MAX_COLOURS: usize = 16;

/// The colour of a tile that has only one, without its unused byte.
pub fn plain(pixels: &[u32]) -> Option<u32> {
    let first = *pixels.first()? & 0x00ff_ffff;
    pixels.iter().all(|&p| p & 0x00ff_ffff == first).then_some(first)
}

/// Writes `pixels` (rows in order) as a palette and runs; returns the
/// size. `None` if the tile has more than 16 colours or fewer than two,
/// or the result does not fit `out`.
pub fn pack(pixels: &[u32], out: &mut [u8]) -> Option<usize> {
    let mut colours = [0u32; MAX_COLOURS];
    let mut count = 0;
    for &p in pixels {
        let p = p & 0x00ff_ffff;
        if !colours[..count].contains(&p) {
            if count == MAX_COLOURS {
                return None;
            }
            colours[count] = p;
            count += 1;
        }
    }
    if count < 2 {
        return None;
    }
    let mut n = 0;
    let mut put = |bytes: &[u8]| -> Option<()> {
        out.get_mut(n..n + bytes.len())?.copy_from_slice(bytes);
        n += bytes.len();
        Some(())
    };
    put(&[count as u8])?;
    for c in &colours[..count] {
        put(&c.to_le_bytes())?;
    }
    let mut i = 0;
    while i < pixels.len() {
        let p = pixels[i] & 0x00ff_ffff;
        let run = pixels[i..].iter().take_while(|&&q| q & 0x00ff_ffff == p).count();
        let index = colours[..count].iter().position(|&c| c == p)? as u8;
        if run <= 15 {
            put(&[index << 4 | (run as u8 - 1)])?;
        } else {
            // A tile has at most 4096 pixels, so the long form is enough.
            let more = u16::try_from(run - 16).ok()?;
            put(&[index << 4 | 15])?;
            put(&more.to_le_bytes())?;
        }
        i += run;
    }
    Some(n)
}

/// Reads palette data into `out`, which it must fill exactly.
pub fn unpack(data: &[u8], out: &mut [u32]) -> Result<(), Error> {
    let count = *data.first().ok_or(Error::Truncated)? as usize;
    if !(2..=MAX_COLOURS).contains(&count) {
        return Err(Error::Invalid);
    }
    let table = data.get(1..1 + count * 4).ok_or(Error::Truncated)?;
    let mut colours = [0u32; MAX_COLOURS];
    for (c, b) in colours.iter_mut().zip(table.chunks_exact(4)) {
        if b[3] != 0 {
            return Err(Error::Invalid);
        }
        *c = u32::from_le_bytes([b[0], b[1], b[2], 0]);
    }
    let mut runs = &data[1 + count * 4..];
    let mut at = 0;
    while let Some((&b, rest)) = runs.split_first() {
        let index = (b >> 4) as usize;
        if index >= count {
            return Err(Error::Invalid);
        }
        let (run, rest) = match b & 15 {
            15 => {
                let more = rest.get(..2).ok_or(Error::Truncated)?;
                (16 + u16::from_le_bytes([more[0], more[1]]) as usize, &rest[2..])
            }
            short => (short as usize + 1, rest),
        };
        out.get_mut(at..at + run).ok_or(Error::Invalid)?.fill(colours[index]);
        at += run;
        runs = rest;
    }
    if at == out.len() { Ok(()) } else { Err(Error::Invalid) }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec;
    use std::vec::Vec;

    #[test]
    fn plain_tiles() {
        assert_eq!(plain(&[0x0012_3456; 100]), Some(0x0012_3456));
        // The unused byte does not count.
        assert_eq!(plain(&[0xff12_3456, 0x0012_3456]), Some(0x0012_3456));
        assert_eq!(plain(&[1, 2]), None);
        assert_eq!(plain(&[]), None);
    }

    #[test]
    fn round_trip() {
        // Text-like: two colours, short and long runs, a run of 15, 16
        // and 17, and the whole tile's worth.
        let mut pixels = Vec::new();
        for (n, c) in
            [(1usize, 7u32), (15, 9), (16, 7), (17, 9), (300, 7), (2, 0xabcdef), (3745, 9)]
        {
            pixels.extend(core::iter::repeat_n(c, n));
        }
        assert_eq!(pixels.len(), 4096);
        let mut packed = [0u8; 64];
        let n = pack(&pixels, &mut packed).unwrap();
        assert_eq!(n, 1 + 3 * 4 + 1 + 1 + 3 + 3 + 3 + 1 + 3);
        let mut back = vec![0u32; 4096];
        unpack(&packed[..n], &mut back).unwrap();
        assert_eq!(back, pixels);
        // Every cut is refused, and so is the wrong size of tile.
        for cut in 0..n {
            assert!(unpack(&packed[..cut], &mut back).is_err(), "cut at {cut}");
        }
        assert!(unpack(&packed[..n], &mut back[..4095]).is_err());
        let mut more = vec![0u32; 4097];
        assert!(unpack(&packed[..n], &mut more).is_err());
    }

    #[test]
    fn limits() {
        let mut packed = [0u8; 4096];
        // Sixteen colours fit, seventeen do not, one is a fill.
        let sixteen: Vec<u32> = (0..64).map(|i| i % 16).collect();
        let n = pack(&sixteen, &mut packed).unwrap();
        let mut back = vec![0u32; 64];
        unpack(&packed[..n], &mut back).unwrap();
        assert_eq!(back, sixteen);
        let seventeen: Vec<u32> = (0..64).map(|i| i % 17).collect();
        assert_eq!(pack(&seventeen, &mut packed), None);
        assert_eq!(pack(&[5; 64], &mut packed), None);
        // No room: refused.
        assert_eq!(pack(&sixteen, &mut packed[..40]), None);
        // An index outside the palette, a colour with its unused byte
        // set, too few and too many colours.
        assert!(unpack(&[2, 1, 0, 0, 0, 2, 0, 0, 0, 0x20], &mut back[..1]).is_err());
        assert!(unpack(&[2, 1, 0, 0, 9, 2, 0, 0, 0, 0x00], &mut back[..1]).is_err());
        assert!(unpack(&[1, 1, 0, 0, 0, 0x00], &mut back[..1]).is_err());
        assert!(unpack(&[17], &mut back[..1]).is_err());
    }
}
