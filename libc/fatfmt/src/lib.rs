//! Formats a FAT32 volume, written from the Microsoft "FAT: General
//! Overview of On-Disk Format" specification (version 1.03): boot sector
//! with its BIOS parameter block, FSInfo sector, backup copies at sector 6,
//! two allocation tables and an empty root directory with a volume label.
//!
//! The caller provides the sectors through [`Sectors`]; addresses are
//! relative to the start of the volume. No heap.

#![no_std]

pub const SECTOR: usize = 512;
const RESERVED: u32 = 32;
const FATS: u32 = 2;
const BACKUP_BOOT: u32 = 6;
/// Sectors zeroed per write by the default `Sectors::zero`.
const CHUNK: usize = 8;
/// The smallest volume the specification allows for FAT32 (65,525
/// clusters of one sector, plus the tables).
pub const MIN_SECTORS: u64 = 66_600;

/// Somewhere to write a volume's sectors.
pub trait Sectors {
    type Error;
    /// Writes whole sectors (`data.len()` is a multiple of 512) at `lba`.
    fn write(&mut self, lba: u64, data: &[u8]) -> Result<(), Self::Error>;

    /// Writes `count` sectors of zeroes at `lba`. The default writes a
    /// few sectors at a time from a small buffer; devices that can do
    /// better (bigger requests) should provide their own.
    fn zero(&mut self, mut lba: u64, mut count: u64) -> Result<(), Self::Error> {
        let zero = [0u8; SECTOR * CHUNK];
        while count > 0 {
            let n = count.min(CHUNK as u64);
            self.write(lba, &zero[..n as usize * SECTOR])?;
            lba += n;
            count -= n;
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error<E> {
    /// Fewer than `MIN_SECTORS` sectors, or more than FAT32 can address.
    BadSize,
    Io(E),
}

/// Parameters of a new volume.
pub struct Options<'a> {
    /// Size of the volume in sectors.
    pub sectors: u64,
    /// Sectors before the volume on its disk (the partition start).
    pub hidden: u32,
    /// Up to 11 ASCII characters; upper-cased, padded with spaces.
    pub label: &'a [u8],
    /// Volume serial number.
    pub serial: u32,
    /// Sectors per cluster; 0 picks the specification's default.
    pub cluster_sectors: u8,
}

/// The layout a format produces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub cluster_sectors: u32,
    pub fat_sectors: u32,
    pub clusters: u32,
    /// First sector of the data area (cluster 2).
    pub data_start: u32,
}

/// Sectors per cluster for a volume size (the table in the specification).
fn default_cluster_sectors(sectors: u64) -> u32 {
    match sectors {
        0..=532_480 => 1,
        532_481..=16_777_216 => 8,
        16_777_217..=33_554_432 => 16,
        33_554_433..=67_108_864 => 32,
        _ => 64,
    }
}

/// Works out the layout without writing anything.
pub fn layout(sectors: u64, cluster_sectors: u8) -> Option<Layout> {
    if sectors < MIN_SECTORS || sectors > u32::MAX as u64 {
        return None;
    }
    let spc = match cluster_sectors {
        0 => default_cluster_sectors(sectors),
        n if n.is_power_of_two() => n as u32,
        _ => return None,
    };
    let total = sectors as u32;
    // The specification's FAT size computation (it may overshoot by a few
    // sectors, never undershoot).
    let tmp1 = total - RESERVED;
    let tmp2 = (256 * spc + FATS) / 2;
    let fat_sectors = tmp1.div_ceil(tmp2);
    let data_start = RESERVED + FATS * fat_sectors;
    let clusters = (total - data_start) / spc;
    // FAT32 needs at least 65,525 clusters and fewer than 2^28 - 10.
    if !(65_525..0x0fff_fff5).contains(&clusters) {
        return None;
    }
    Some(Layout { cluster_sectors: spc, fat_sectors, clusters, data_start })
}

fn put16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}

fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

/// Boot code for a volume nobody should boot from: prints a line through
/// the BIOS and halts.
const BOOT_CODE: &[u8] = &[
    0x0e, 0x1f, // push cs; pop ds
    0xbe, 0x77, 0x7c, // mov si, message (0x7c5a + 29)
    0xac, // lodsb
    0x22, 0xc0, // and al, al
    0x74, 0x0b, // jz halt
    0x56, // push si
    0xb4, 0x0e, // mov ah, 0x0e
    0xbb, 0x07, 0x00, // mov bx, 7
    0xcd, 0x10, // int 0x10
    0x5e, // pop si
    0xeb, 0xf0, // jmp lodsb
    0xf4, // halt: hlt
    0xeb, 0xfd, // jmp halt
];
const BOOT_MESSAGE: &[u8] = b"This is a FoddiOS data volume, not a boot disk.\r\n\0";

fn boot_sector(o: &Options, l: &Layout) -> [u8; SECTOR] {
    let mut b = [0u8; SECTOR];
    b[0..3].copy_from_slice(&[0xeb, 0x58, 0x90]);
    b[3..11].copy_from_slice(b"FODDIOS ");
    put16(&mut b, 11, SECTOR as u16);
    b[13] = l.cluster_sectors as u8;
    put16(&mut b, 14, RESERVED as u16);
    b[16] = FATS as u8;
    // Root entries 0, 16-bit total 0, FAT16 size 0 (FAT32).
    b[21] = 0xf8;
    put16(&mut b, 24, 63);
    put16(&mut b, 26, 255);
    put32(&mut b, 28, o.hidden);
    put32(&mut b, 32, o.sectors as u32);
    put32(&mut b, 36, l.fat_sectors);
    put32(&mut b, 44, 2); // root cluster
    put16(&mut b, 48, 1); // FSInfo sector
    put16(&mut b, 50, BACKUP_BOOT as u16);
    b[64] = 0x80;
    b[66] = 0x29;
    put32(&mut b, 67, o.serial);
    b[71..82].copy_from_slice(&label(o.label));
    b[82..90].copy_from_slice(b"FAT32   ");
    // Boot code from 0x5a (after the extended BPB), message after it.
    b[90..90 + BOOT_CODE.len()].copy_from_slice(BOOT_CODE);
    let msg = 90 + BOOT_CODE.len() + 5;
    b[msg..msg + BOOT_MESSAGE.len()].copy_from_slice(BOOT_MESSAGE);
    b[510] = 0x55;
    b[511] = 0xaa;
    b
}

fn fsinfo(l: &Layout) -> [u8; SECTOR] {
    let mut b = [0u8; SECTOR];
    put32(&mut b, 0, 0x4161_5252);
    put32(&mut b, 484, 0x6141_7272);
    // Every cluster but the root directory's is free; cluster 3 is next.
    put32(&mut b, 488, l.clusters - 1);
    put32(&mut b, 492, 3);
    put32(&mut b, 508, 0xaa55_0000);
    b
}

/// An 11-byte label: upper case, padded with spaces, "NO NAME" if empty.
fn label(text: &[u8]) -> [u8; 11] {
    let mut out = [b' '; 11];
    if text.is_empty() {
        out[..7].copy_from_slice(b"NO NAME");
    }
    for (o, c) in out.iter_mut().zip(text) {
        *o = c.to_ascii_uppercase();
    }
    out
}

/// Formats the volume. Every sector that matters is written: the reserved
/// area, both tables and the root directory's cluster (the rest of the
/// data area is left as it is).
pub fn format<S: Sectors>(dev: &mut S, o: &Options) -> Result<Layout, Error<S::Error>> {
    let l = layout(o.sectors, o.cluster_sectors).ok_or(Error::BadSize)?;
    // Reserved area, tables and root cluster start out zeroed.
    dev.zero(0, l.data_start as u64 + l.cluster_sectors as u64).map_err(Error::Io)?;

    let boot = boot_sector(o, &l);
    let info = fsinfo(&l);
    for base in [0, BACKUP_BOOT] {
        dev.write(base as u64, &boot).map_err(Error::Io)?;
        dev.write(base as u64 + 1, &info).map_err(Error::Io)?;
        // Sector 2 of each boot record only carries the signature.
        let mut third = [0u8; SECTOR];
        third[510] = 0x55;
        third[511] = 0xaa;
        dev.write(base as u64 + 2, &third).map_err(Error::Io)?;
    }

    let mut first = [0u8; SECTOR];
    put32(&mut first, 0, 0x0fff_fff8); // media byte
    put32(&mut first, 4, 0x0fff_ffff); // clean shutdown, no errors
    put32(&mut first, 8, 0x0fff_ffff); // root directory: one cluster
    for i in 0..FATS {
        dev.write((RESERVED + i * l.fat_sectors) as u64, &first).map_err(Error::Io)?;
    }

    let mut root = [0u8; SECTOR];
    root[..11].copy_from_slice(&label(o.label));
    root[11] = 0x08; // volume label
    dev.write(l.data_start as u64, &root).map_err(Error::Io)?;
    Ok(l)
}

#[cfg(test)]
mod tests;
