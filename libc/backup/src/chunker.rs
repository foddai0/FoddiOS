//! Content-defined chunking: a gear rolling hash (each byte shifts the hash
//! left and adds a random 64-bit value for that byte) with the two masks of
//! "normalized chunking" (Xia et al., FastCDC, USENIX ATC 2016): before the
//! average size a boundary needs more zero bits, after it fewer, so sizes
//! cluster around the average. Boundaries depend only on the bytes, so an
//! insertion in a big file moves the chunks near it and no others.
//!
//! The gear table is drawn from the repository's chunker key, so where the
//! boundaries fall does not tell the provider which known files are stored.

use foddi_crypto::chacha;

/// Chunk sizes, stored in the repository's config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Params {
    pub min: u32,
    /// A power of two.
    pub avg: u32,
    pub max: u32,
}

impl Params {
    /// 512 KiB to 8 MiB, about 1 MiB on average.
    pub const DEFAULT: Params = Params { min: 512 << 10, avg: 1 << 20, max: 8 << 20 };

    pub fn valid(&self) -> bool {
        self.avg.is_power_of_two()
            && self.min >= 64
            && self.min < self.avg
            && self.avg < self.max
            && self.max <= 64 << 20
    }
}

pub struct Chunker {
    gear: [u64; 256],
    params: Params,
    mask_small: u64,
    mask_large: u64,
}

impl Chunker {
    pub fn new(key: &[u8; 32], params: Params) -> Self {
        let mut stream = [0u8; 2048];
        chacha::chacha20_xor(key, 0, b"foddi-gear\0\0", &mut stream);
        let mut gear = [0u64; 256];
        for (g, b) in gear.iter_mut().zip(stream.chunks_exact(8)) {
            let mut a = [0u8; 8];
            a.copy_from_slice(b);
            *g = u64::from_le_bytes(a);
        }
        foddi_crypto::wipe(&mut stream);
        // The high bits of a left-shifting gear hash depend on the last 64
        // bytes, so the masks test the top bits.
        let bits = params.avg.trailing_zeros();
        let mask = |n: u32| !0u64 << (64 - n);
        Chunker {
            gear,
            params,
            mask_small: mask(bits + 2),
            mask_large: mask(bits.saturating_sub(2).max(1)),
        }
    }

    pub fn params(&self) -> Params {
        self.params
    }

    /// The length of the first chunk of `data`. Call it with at least
    /// `max` bytes, or with the rest of the file at its end.
    pub fn cut(&self, data: &[u8]) -> usize {
        let min = self.params.min as usize;
        if data.len() <= min {
            return data.len();
        }
        let end = data.len().min(self.params.max as usize);
        let normal = end.min(self.params.avg as usize);
        let mut h = 0u64;
        let mut i = min;
        while i < normal {
            h = (h << 1).wrapping_add(self.gear[data[i] as usize]);
            if h & self.mask_small == 0 {
                return i + 1;
            }
            i += 1;
        }
        while i < end {
            h = (h << 1).wrapping_add(self.gear[data[i] as usize]);
            if h & self.mask_large == 0 {
                return i + 1;
            }
            i += 1;
        }
        end
    }
}
