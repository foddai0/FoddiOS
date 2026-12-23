//! Partition tables, written from the UEFI specification (chapter 5, "GUID
//! Partition Table Disk Layout") and the classic MBR layout.
//!
//! - [`crc32`]: the CRC-32 that GPT headers and entry arrays carry;
//! - [`Guid`]: GUIDs in their on-disk (mixed-endian) byte order;
//! - [`Gpt`]: a table of up to 128 entries that can be read from sectors,
//!   edited (add an entry at a place or in free space, delete one) and
//!   turned back into sectors, with the protective MBR and the backup copy;
//! - [`mbr_entries`]: the four primary entries of an MBR.
//!
//! No heap and no I/O: callers read and write the sectors. Sectors are
//! 512 bytes.

#![no_std]

pub mod existing;
pub mod mirror;

pub const SECTOR: usize = 512;
/// Entries in a table written by this crate (the usual minimum).
pub const MAX_ENTRIES: usize = 128;
/// Bytes per entry in a table written by this crate.
pub const ENTRY_SIZE: usize = 128;
/// Sectors taken by the entry array (128 x 128 bytes).
pub const ENTRY_SECTORS: u64 = (MAX_ENTRIES * ENTRY_SIZE / SECTOR) as u64;
/// UTF-16 code units in a partition name.
pub const NAME_UNITS: usize = 36;

/// CRC-32 (IEEE 802.3, reflected, polynomial 0xEDB88320), as GPT uses it.
pub fn crc32(data: &[u8]) -> u32 {
    crc32_update(0, data)
}

/// Continues a CRC-32 over more data (`crc` is a previous result).
pub fn crc32_update(crc: u32, data: &[u8]) -> u32 {
    let mut c = !crc;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xedb8_8320 } else { c >> 1 };
        }
    }
    !c
}

/// A GUID as stored on disk: the first three fields little-endian, the
/// last eight bytes as written.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Guid(pub [u8; 16]);

impl Guid {
    pub const ZERO: Guid = Guid([0; 16]);
    /// EFI system partition.
    pub const EFI_SYSTEM: Guid = Guid::from_fields(
        0xc12a_7328,
        0xf81f,
        0x11d2,
        [0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b],
    );
    /// Windows' recovery tools (an NTFS volume Windows hides).
    pub const WINDOWS_RECOVERY: Guid = Guid::from_fields(
        0xde94_bba4,
        0x06d1,
        0x4d40,
        [0xa1, 0x6a, 0xbf, 0xd5, 0x01, 0x79, 0xd6, 0xac],
    );
    /// BIOS boot partition (holds a BIOS boot loader's second stage).
    pub const BIOS_BOOT: Guid = Guid::from_fields(
        0x2168_6148,
        0x6449,
        0x6e6f,
        [0x74, 0x4e, 0x65, 0x65, 0x64, 0x45, 0x46, 0x49],
    );
    /// Microsoft basic data (FAT and NTFS volumes).
    pub const BASIC_DATA: Guid = Guid::from_fields(
        0xebd0_a0a2,
        0xb9e5,
        0x4433,
        [0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99, 0xc7],
    );

    /// Microsoft reserved (every GPT disk Windows prepares has one, data
    /// disks too).
    pub const MICROSOFT_RESERVED: Guid = Guid::from_fields(
        0xe3c9_e316,
        0x0b5c,
        0x4db8,
        [0x81, 0x7d, 0xf9, 0x2d, 0xf0, 0x02, 0x15, 0xae],
    );
    /// Linux file system data.
    pub const LINUX: Guid = Guid::from_fields(
        0x0fc6_3daf,
        0x8483,
        0x4772,
        [0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47, 0x7d, 0xe4],
    );

    /// Builds a GUID from the fields of its text form
    /// `aaaaaaaa-bbbb-cccc-dddd-dddddddddddd`.
    pub const fn from_fields(a: u32, b: u16, c: u16, d: [u8; 8]) -> Guid {
        let a = a.to_le_bytes();
        let b = b.to_le_bytes();
        let c = c.to_le_bytes();
        Guid([
            a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5],
            d[6], d[7],
        ])
    }

    /// A random (version 4) GUID from 16 random bytes.
    pub fn random(mut bytes: [u8; 16]) -> Guid {
        // Version 4 in the high nibble of field c (byte 7 on disk), variant
        // 10b in the top bits of byte 8.
        bytes[7] = (bytes[7] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        Guid(bytes)
    }

    /// The text form, in lower case.
    pub fn text(&self) -> [u8; 36] {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        // Byte order of the text; 0xff stands for a dash.
        const ORDER: [u8; 20] =
            [3, 2, 1, 0, 0xff, 5, 4, 0xff, 7, 6, 0xff, 8, 9, 0xff, 10, 11, 12, 13, 14, 15];
        let mut out = [b'-'; 36];
        let mut at = 0;
        for i in ORDER {
            if i == 0xff {
                at += 1;
                continue;
            }
            let b = self.0[i as usize];
            out[at] = DIGITS[(b >> 4) as usize];
            out[at + 1] = DIGITS[(b & 15) as usize];
            at += 2;
        }
        out
    }

    pub fn is_zero(&self) -> bool {
        self.0 == [0; 16]
    }
}

/// One partition.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Entry {
    pub kind: Guid,
    pub id: Guid,
    pub first_lba: u64,
    /// Inclusive.
    pub last_lba: u64,
    pub attributes: u64,
    /// UTF-16LE, zero-padded.
    pub name: [u16; NAME_UNITS],
}

impl Entry {
    pub const EMPTY: Entry = Entry {
        kind: Guid::ZERO,
        id: Guid::ZERO,
        first_lba: 0,
        last_lba: 0,
        attributes: 0,
        name: [0; NAME_UNITS],
    };

    /// A new entry named `name` (ASCII or any text; cut at 36 units).
    pub fn new(kind: Guid, id: Guid, first_lba: u64, last_lba: u64, name: &str) -> Entry {
        let mut e = Entry { kind, id, first_lba, last_lba, ..Entry::EMPTY };
        e.set_name(name);
        e
    }

    pub fn is_used(&self) -> bool {
        !self.kind.is_zero()
    }

    pub fn sectors(&self) -> u64 {
        self.last_lba - self.first_lba + 1
    }

    pub fn set_name(&mut self, name: &str) {
        self.name = [0; NAME_UNITS];
        for (slot, unit) in self.name.iter_mut().zip(name.encode_utf16()) {
            *slot = unit;
        }
    }

    /// True if the name equals `name`.
    pub fn name_is(&self, name: &str) -> bool {
        let len = self.name.iter().position(|&u| u == 0).unwrap_or(NAME_UNITS);
        self.name[..len].iter().copied().eq(name.encode_utf16())
    }

    fn parse(b: &[u8]) -> Entry {
        let mut kind = [0; 16];
        let mut id = [0; 16];
        kind.copy_from_slice(&b[0..16]);
        id.copy_from_slice(&b[16..32]);
        let mut name = [0u16; NAME_UNITS];
        for (i, unit) in name.iter_mut().enumerate() {
            *unit = u16::from_le_bytes([b[56 + 2 * i], b[57 + 2 * i]]);
        }
        Entry {
            kind: Guid(kind),
            id: Guid(id),
            first_lba: le64(b, 32),
            last_lba: le64(b, 40),
            attributes: le64(b, 48),
            name,
        }
    }

    fn write(&self, b: &mut [u8]) {
        b[..ENTRY_SIZE].fill(0);
        if !self.is_used() {
            return;
        }
        b[0..16].copy_from_slice(&self.kind.0);
        b[16..32].copy_from_slice(&self.id.0);
        b[32..40].copy_from_slice(&self.first_lba.to_le_bytes());
        b[40..48].copy_from_slice(&self.last_lba.to_le_bytes());
        b[48..56].copy_from_slice(&self.attributes.to_le_bytes());
        for (i, unit) in self.name.iter().enumerate() {
            b[56 + 2 * i..58 + 2 * i].copy_from_slice(&unit.to_le_bytes());
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// No "EFI PART" signature, or a field out of range.
    NotGpt,
    /// A header or entry-array CRC does not match.
    BadCrc,
    /// The disk is too small for the request.
    TooSmall,
    /// The range overlaps another partition or lies outside the usable area.
    Overlap,
    /// All entries are in use.
    Full,
    /// No free space of the requested size.
    NoSpace,
    /// No such entry.
    NotFound,
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// Where a GPT header says its entries are.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct HeaderInfo {
    pub entries_lba: u64,
    pub entry_count: u32,
    pub entry_size: u32,
    pub entries_crc: u32,
    pub first_usable: u64,
    pub last_usable: u64,
    pub disk_guid: Guid,
}

impl HeaderInfo {
    /// Bytes of the entry array.
    pub fn entries_bytes(&self) -> usize {
        self.entry_count as usize * self.entry_size as usize
    }

    /// Sectors of the entry array.
    pub fn entries_sectors(&self) -> u64 {
        self.entries_bytes().div_ceil(SECTOR) as u64
    }
}

/// Checks a GPT header sector (signature, size, CRC) and tells where its
/// entries are.
pub fn parse_header(sector: &[u8]) -> Result<HeaderInfo, Error> {
    if sector.len() < SECTOR || &sector[0..8] != b"EFI PART" {
        return Err(Error::NotGpt);
    }
    let size = le32(sector, 12) as usize;
    if !(92..=SECTOR).contains(&size) {
        return Err(Error::NotGpt);
    }
    let mut copy = [0u8; SECTOR];
    copy[..size].copy_from_slice(&sector[..size]);
    copy[16..20].fill(0);
    if crc32(&copy[..size]) != le32(sector, 16) {
        return Err(Error::BadCrc);
    }
    let entry_count = le32(sector, 80);
    let entry_size = le32(sector, 84);
    if entry_size < ENTRY_SIZE as u32
        || !entry_size.is_power_of_two()
        || entry_count == 0
        || entry_count > 4096
    {
        return Err(Error::NotGpt);
    }
    let mut guid = [0; 16];
    guid.copy_from_slice(&sector[56..72]);
    Ok(HeaderInfo {
        entries_lba: le64(sector, 72),
        entry_count,
        entry_size,
        entries_crc: le32(sector, 88),
        first_usable: le64(sector, 40),
        last_usable: le64(sector, 48),
        disk_guid: Guid(guid),
    })
}

/// A GUID partition table.
#[derive(Clone, Debug)]
pub struct Gpt {
    /// Size of the disk in sectors.
    pub disk_sectors: u64,
    pub disk_guid: Guid,
    pub first_usable: u64,
    pub last_usable: u64,
    pub entries: [Entry; MAX_ENTRIES],
}

impl Gpt {
    /// An empty table for a disk of `disk_sectors` sectors.
    pub fn new(disk_sectors: u64, disk_guid: Guid) -> Result<Gpt, Error> {
        let mut gpt = Gpt::EMPTY;
        gpt.reset(disk_sectors, disk_guid)?;
        Ok(gpt)
    }

    /// A table with no partitions on a zero-sized disk, to fill in place
    /// with [`Gpt::reset`] or [`Gpt::parse_in`] (a `Gpt` is 16 KiB: small
    /// stacks keep one in a static).
    pub const EMPTY: Gpt = Gpt {
        disk_sectors: 0,
        disk_guid: Guid::ZERO,
        first_usable: 0,
        last_usable: 0,
        entries: [Entry::EMPTY; MAX_ENTRIES],
    };

    /// Makes this an empty table for a disk of `disk_sectors` sectors.
    pub fn reset(&mut self, disk_sectors: u64, disk_guid: Guid) -> Result<(), Error> {
        if disk_sectors < 3 + 2 * ENTRY_SECTORS + 1 {
            return Err(Error::TooSmall);
        }
        self.disk_sectors = disk_sectors;
        self.disk_guid = disk_guid;
        self.first_usable = 2 + ENTRY_SECTORS;
        self.last_usable = disk_sectors - 2 - ENTRY_SECTORS;
        self.entries = [Entry::EMPTY; MAX_ENTRIES];
        Ok(())
    }

    pub fn parse(disk_sectors: u64, header: &[u8], entries: &[u8]) -> Result<Gpt, Error> {
        let mut gpt = Gpt::EMPTY;
        gpt.parse_in(disk_sectors, header, entries)?;
        Ok(gpt)
    }

    /// [`Gpt::parse`] into an existing table (left unchanged on error).
    pub fn parse_in(
        &mut self,
        disk_sectors: u64,
        header: &[u8],
        entries: &[u8],
    ) -> Result<(), Error> {
        let info = parse_header(header)?;
        let bytes = info.entries_bytes();
        if entries.len() < bytes {
            return Err(Error::NotGpt);
        }
        if crc32(&entries[..bytes]) != info.entries_crc {
            return Err(Error::BadCrc);
        }
        if info.last_usable >= disk_sectors || info.first_usable > info.last_usable {
            return Err(Error::NotGpt);
        }
        let size = info.entry_size as usize;
        if (0..info.entry_count as usize).any(|i| {
            i >= MAX_ENTRIES && Entry::parse(&entries[i * size..i * size + ENTRY_SIZE]).is_used()
        }) {
            return Err(Error::Full);
        }
        self.disk_sectors = disk_sectors;
        self.disk_guid = info.disk_guid;
        self.first_usable = info.first_usable;
        self.last_usable = info.last_usable;
        self.entries = [Entry::EMPTY; MAX_ENTRIES];
        for i in 0..(info.entry_count as usize).min(MAX_ENTRIES) {
            let e = Entry::parse(&entries[i * size..i * size + ENTRY_SIZE]);
            if e.is_used() {
                self.entries[i] = e;
            }
        }
        Ok(())
    }

    pub fn used(&self) -> impl Iterator<Item = (usize, &Entry)> {
        self.entries.iter().enumerate().filter(|(_, e)| e.is_used())
    }

    /// The first used entry of type `kind`.
    pub fn find_kind(&self, kind: Guid) -> Option<&Entry> {
        self.used().map(|(_, e)| e).find(|e| e.kind == kind)
    }

    /// The first used entry named `name`.
    pub fn find_name(&self, name: &str) -> Option<&Entry> {
        self.used().map(|(_, e)| e).find(|e| e.name_is(name))
    }

    /// Adds `entry` at its own place; it must lie in the usable area and
    /// not overlap another partition. Returns its index.
    pub fn add(&mut self, entry: Entry) -> Result<usize, Error> {
        if entry.first_lba < self.first_usable
            || entry.last_lba > self.last_usable
            || entry.first_lba > entry.last_lba
        {
            return Err(Error::Overlap);
        }
        if self.used().any(|(_, e)| entry.first_lba <= e.last_lba && e.first_lba <= entry.last_lba)
        {
            return Err(Error::Overlap);
        }
        let index = self.entries.iter().position(|e| !e.is_used()).ok_or(Error::Full)?;
        self.entries[index] = entry;
        Ok(index)
    }

    /// Adds a partition of `sectors` sectors (0: all of the free run) in
    /// the first free run that fits, starting at a multiple of `align`
    /// sectors (2048 = 1 MiB is usual). Returns its index.
    pub fn add_in_free(
        &mut self,
        kind: Guid,
        id: Guid,
        name: &str,
        sectors: u64,
        align: u64,
    ) -> Result<usize, Error> {
        let align = align.max(1);
        let mut start = self.first_usable;
        loop {
            start = start.div_ceil(align) * align;
            if start > self.last_usable {
                return Err(Error::NoSpace);
            }
            // The partition that blocks `start`, or the next one after it.
            let blocking =
                self.used().map(|(_, e)| e).find(|e| e.first_lba <= start && start <= e.last_lba);
            if let Some(e) = blocking {
                start = e.last_lba + 1;
                continue;
            }
            let end_of_run = self
                .used()
                .map(|(_, e)| e.first_lba)
                .filter(|&f| f > start)
                .min()
                .map_or(self.last_usable, |f| f - 1);
            let last = if sectors == 0 { end_of_run } else { start + sectors - 1 };
            if last <= end_of_run {
                return self.add(Entry::new(kind, id, start, last, name));
            }
            if end_of_run >= self.last_usable {
                return Err(Error::NoSpace);
            }
            start = end_of_run + 1;
        }
    }

    /// Deletes entry `index`.
    pub fn remove(&mut self, index: usize) -> Result<(), Error> {
        match self.entries.get_mut(index) {
            Some(e) if e.is_used() => {
                *e = Entry::EMPTY;
                Ok(())
            }
            _ => Err(Error::NotFound),
        }
    }

    /// LBA of the backup header (the last sector).
    pub fn backup_header_lba(&self) -> u64 {
        self.disk_sectors - 1
    }

    /// LBA of the backup entry array.
    pub fn backup_entries_lba(&self) -> u64 {
        self.disk_sectors - 1 - ENTRY_SECTORS
    }

    /// The entry array as written to disk (both copies are the same).
    pub fn entries_bytes(&self, out: &mut [u8; MAX_ENTRIES * ENTRY_SIZE]) {
        for (i, e) in self.entries.iter().enumerate() {
            e.write(&mut out[i * ENTRY_SIZE..(i + 1) * ENTRY_SIZE]);
        }
    }

    /// The primary (LBA 1) or backup (last LBA) header sector.
    pub fn header(&self, backup: bool) -> [u8; SECTOR] {
        // CRC of the entry array, one entry at a time (small stacks).
        let mut array_crc = 0;
        let mut one = [0u8; ENTRY_SIZE];
        for e in &self.entries {
            e.write(&mut one);
            array_crc = crc32_update(array_crc, &one);
        }
        let (mine, other, entries) = if backup {
            (self.backup_header_lba(), 1, self.backup_entries_lba())
        } else {
            (1, self.backup_header_lba(), 2)
        };
        let mut h = [0u8; SECTOR];
        h[0..8].copy_from_slice(b"EFI PART");
        h[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
        h[12..16].copy_from_slice(&92u32.to_le_bytes());
        h[24..32].copy_from_slice(&mine.to_le_bytes());
        h[32..40].copy_from_slice(&other.to_le_bytes());
        h[40..48].copy_from_slice(&self.first_usable.to_le_bytes());
        h[48..56].copy_from_slice(&self.last_usable.to_le_bytes());
        h[56..72].copy_from_slice(&self.disk_guid.0);
        h[72..80].copy_from_slice(&entries.to_le_bytes());
        h[80..84].copy_from_slice(&(MAX_ENTRIES as u32).to_le_bytes());
        h[84..88].copy_from_slice(&(ENTRY_SIZE as u32).to_le_bytes());
        h[88..92].copy_from_slice(&array_crc.to_le_bytes());
        let crc = crc32(&h[..92]);
        h[16..20].copy_from_slice(&crc.to_le_bytes());
        h
    }

    /// Turns `mbr` (sector 0, whose first 440 bytes of boot code are kept)
    /// into the protective MBR: one partition of type 0xEE over the disk.
    pub fn protective_mbr(&self, mbr: &mut [u8; SECTOR]) {
        mbr[440..SECTOR].fill(0);
        let size = (self.disk_sectors - 1).min(u32::MAX as u64) as u32;
        let e = &mut mbr[446..462];
        e[0] = 0; // not bootable
        e[1..4].copy_from_slice(&[0x00, 0x02, 0x00]); // CHS of LBA 1
        e[4] = 0xee;
        e[5..8].copy_from_slice(&[0xff, 0xff, 0xff]);
        e[8..12].copy_from_slice(&1u32.to_le_bytes());
        e[12..16].copy_from_slice(&size.to_le_bytes());
        mbr[510] = 0x55;
        mbr[511] = 0xaa;
    }
}

/// One primary MBR entry.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct MbrEntry {
    pub bootable: bool,
    pub kind: u8,
    pub first_lba: u32,
    pub sectors: u32,
}

/// The four primary entries of an MBR sector, or `None` without the
/// 0x55AA signature. Unused entries have kind 0.
pub fn mbr_entries(sector: &[u8]) -> Option<[MbrEntry; 4]> {
    if sector.len() < SECTOR || sector[510] != 0x55 || sector[511] != 0xaa {
        return None;
    }
    let mut out = [MbrEntry::default(); 4];
    for (i, e) in out.iter_mut().enumerate() {
        let b = &sector[446 + 16 * i..462 + 16 * i];
        *e = MbrEntry {
            bootable: b[0] == 0x80,
            kind: b[4],
            first_lba: le32(b, 8),
            sectors: le32(b, 12),
        };
    }
    Some(out)
}

/// True if `sector` (LBA 0) is a protective MBR, i.e. the disk uses GPT.
pub fn is_protective_mbr(sector: &[u8]) -> bool {
    mbr_entries(sector).is_some_and(|e| e.iter().any(|e| e.kind == 0xee))
}

#[cfg(test)]
mod tests;
