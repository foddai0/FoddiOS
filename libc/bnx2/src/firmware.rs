//! The BCM5709's on-chip processor code.
//!
//! Broadcom (now part of Marvell, by way of QLogic and Cavium) published
//! this code as data, with permission to distribute it in hexadecimal or
//! equivalent form as long as its copyright notice goes with it. FreeBSD
//! carries it in `sys/dev/bce/if_bcefw.h`; `tools/bnx2fw.py` turns the
//! BCM5709 parts of that file (firmware release 6.0.17) into
//! `firmware/bcm5709.bin`, and the notice is in `firmware/NOTICE`, next to
//! it. See ADR-0102.

/// The address the MIPS processors see their scratch memory at.
pub const MIPS_VIEW_BASE: u32 = 0x0800_0000;

const MAGIC: u32 = 0x3258_4e42; // "BNX2"
const SECTIONS: usize = 5;
const HEADER_WORDS: usize = 2 + 5 * (1 + 3 * SECTIONS) + 2 * 4;

/// One section of a processor image: where it goes, how long it is, its
/// words (`None`: zeros).
#[derive(Clone, Copy, Debug)]
pub struct Section<'a> {
    pub addr: u32,
    pub len: u32,
    pub data: Option<&'a [u8]>,
}

/// The code of one processor: text, data, sbss, bss, read-only data.
#[derive(Clone, Copy, Debug)]
pub struct CpuImage<'a> {
    pub start: u32,
    pub sections: [Section<'a>; SECTIONS],
}

/// The whole image, in the order of [`crate::CPUS`].
#[derive(Clone, Copy, Debug)]
pub struct Firmware<'a> {
    pub cpus: [CpuImage<'a>; 5],
    /// RV2P code for revision B and later chips (proc1, proc2).
    pub rv2p: (&'a [u8], &'a [u8]),
    /// RV2P code for revision A chips.
    pub rv2p_ax: (&'a [u8], &'a [u8]),
}

fn word(data: &[u8], i: usize) -> Option<u32> {
    let b = data.get(4 * i..4 * i + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn slice(data: &[u8], off: u32, len: u32) -> Option<&[u8]> {
    let (off, len) = (off as usize, len as usize);
    if len % 4 != 0 || off < 4 * HEADER_WORDS {
        return None;
    }
    data.get(off..off.checked_add(len)?)
}

impl<'a> Firmware<'a> {
    /// Checks and splits an image made by `tools/bnx2fw.py`.
    pub fn parse(data: &'a [u8]) -> Option<Firmware<'a>> {
        if word(data, 0)? != MAGIC || word(data, 1)? != 1 {
            return None;
        }
        let mut w = 2;
        let empty = Section { addr: 0, len: 0, data: None };
        let mut cpus = [CpuImage { start: 0, sections: [empty; SECTIONS] }; 5];
        for cpu in cpus.iter_mut() {
            cpu.start = word(data, w)?;
            w += 1;
            for s in cpu.sections.iter_mut() {
                let (addr, len, off) = (word(data, w)?, word(data, w + 1)?, word(data, w + 2)?);
                w += 3;
                if len % 4 != 0 || addr < MIPS_VIEW_BASE && len != 0 {
                    return None;
                }
                let bytes = if off == 0 { None } else { Some(slice(data, off, len)?) };
                *s = Section { addr, len, data: bytes };
            }
        }
        let mut rv2p = [&data[..0]; 4];
        for r in rv2p.iter_mut() {
            let (off, len) = (word(data, w)?, word(data, w + 1)?);
            w += 2;
            if len % 8 != 0 {
                return None;
            }
            *r = slice(data, off, len)?;
        }
        Some(Firmware { cpus, rv2p: (rv2p[0], rv2p[1]), rv2p_ax: (rv2p[2], rv2p[3]) })
    }

    /// The release string in the receive processor's text ("rxp6.0.17"
    /// at its byte 16), for the log. The text holds big-endian MIPS words.
    pub fn version(&self) -> [u8; 12] {
        let text = self.cpus[0].sections[0].data.unwrap_or(&[]);
        let mut out = [0u8; 12];
        for i in 0..3 {
            if let Some(w) = word(text, 4 + i) {
                out[4 * i..4 * i + 4].copy_from_slice(&w.to_be_bytes());
            }
        }
        out
    }
}
