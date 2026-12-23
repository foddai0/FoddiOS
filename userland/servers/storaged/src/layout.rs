//! A disk's layout as `storaged` shows it: the partition table, its
//! partitions and the free areas between them, in disk order.

use crate::Disks;
use alloc::string::String;
use foddi_ntfs::{self as ntfs, Boot};
use foddi_part::{ENTRY_SIZE, Guid, SECTOR, mirror};
use libfoddi::fs::BUF_SIZE;
use libfoddi::storage::{self as stg, Item};

/// Items (partitions and free areas) a layout holds; GPT disks with more
/// show the first ones.
pub const MAX_ITEMS: usize = 40;
/// Free areas smaller than this (1 MiB) are not shown.
const MIN_FREE: u64 = 2048;
/// The MBR kind of Windows' recovery tools (listed, not opened).
const MBR_WINDOWS_RECOVERY: u8 = 0x27;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Table {
    None,
    Gpt,
    Mbr,
}

#[derive(Clone, Copy)]
pub struct Layout {
    pub table: Table,
    pub sectors: u64,
    /// FoddiOS runs from this disk: it is not changed.
    pub system: bool,
    /// A removable (USB) disk: its volume is served as `/usb`.
    pub removable: bool,
    pub items: [Item; MAX_ITEMS],
    pub count: usize,
}

impl Layout {
    pub const EMPTY: Layout = Layout {
        table: Table::None,
        sectors: 0,
        system: false,
        removable: false,
        items: [Item::EMPTY; MAX_ITEMS],
        count: 0,
    };

    fn push(&mut self, item: Item) {
        if self.count < MAX_ITEMS {
            self.items[self.count] = item;
            self.count += 1;
        }
    }
}

/// True if `b` looks like a FAT32 boot sector.
pub fn is_fat32(b: &[u8]) -> bool {
    b.len() >= SECTOR
        && b[510] == 0x55
        && b[511] == 0xaa
        && u16::from_le_bytes([b[0x0b], b[0x0c]]) as usize == SECTOR
        && b[0x0d].is_power_of_two()
        && u16::from_le_bytes([b[0x16], b[0x17]]) == 0
        && u32::from_le_bytes([b[0x24], b[0x25], b[0x26], b[0x27]]) != 0
        && &b[0x52..0x57] == b"FAT32"
}

/// The FAT32 volume label of a boot sector (trailing spaces cut).
fn label(b: &[u8], out: &mut [u8; 11]) -> usize {
    out.copy_from_slice(&b[0x47..0x52]);
    let n = out.iter().rposition(|&c| c != b' ' && c != 0).map_or(0, |i| i + 1);
    if &out[..n] == b"NO NAME" { 0 } else { n }
}

/// The label of the NTFS volume at `first`, read from its file table.
fn ntfs_label(disks: &mut Disks, disk: usize, first: u64, boot: &Boot) -> Option<String> {
    let sector = first + boot.record_at(ntfs::LABEL_RECORD) / SECTOR as u64;
    let count = boot.record.div_ceil(SECTOR);
    let record = disks.read(disk, sector, count).ok()?;
    ntfs::label_of(boot, record.to_vec())
}

/// Describes the area at `first`: a FAT32, FoddiFS or NTFS volume (with
/// its label) or another kind.
fn probe(
    disks: &mut Disks,
    disk: usize,
    first: u64,
    sectors: u64,
    kind: u64,
    entry: usize,
    name: &str,
) -> Item {
    let mut l = [0u8; 11];
    if let Ok(b) = disks.read(disk, first, foddi_foddifs::PROBE_SECTORS.min(sectors as usize)) {
        if is_fat32(b) {
            let n = label(b, &mut l);
            let shown = if n > 0 { core::str::from_utf8(&l[..n]).unwrap_or(name) } else { name };
            return Item::new(first, sectors, stg::KIND_FAT32, entry, shown);
        }
        if let Some(v) = foddi_foddifs::find(b) {
            let shown = if v.label().is_empty() { name } else { v.label() };
            return Item::new(first, sectors, stg::KIND_FODDIFS, entry, shown);
        }
        if let Some(boot) = Boot::parse(b).filter(|v| v.bytes() <= sectors * SECTOR as u64) {
            let label = ntfs_label(disks, disk, first, &boot).filter(|l| !l.is_empty());
            let shown = label.as_deref().unwrap_or(name);
            return Item::new(first, sectors, stg::KIND_NTFS, entry, shown);
        }
    }
    Item::new(first, sectors, kind, entry, name)
}

/// Reads the layout of `disk`.
pub fn read(disks: &mut Disks, disk: usize, sectors: u64) -> Layout {
    let mut l = Layout { sectors, ..Layout::EMPTY };
    let mut first = [0u8; SECTOR];
    match disks.read(disk, 0, 1) {
        Ok(b) => first.copy_from_slice(b),
        Err(_) => return l,
    }
    if is_fat32(&first) {
        // A volume on the whole disk, without a partition table.
        l.push(probe(disks, disk, 0, sectors, stg::KIND_FAT32, 0xff, ""));
        return l;
    }
    if foddi_part::is_protective_mbr(&first) {
        read_gpt(disks, disk, &mut l);
        return l;
    }
    if let Some(entries) = foddi_part::mbr_entries(&first)
        && entries.iter().any(|e| e.kind != 0)
    {
        l.table = Table::Mbr;
        let mut parts: [(u64, u64, u8); 4] = [(0, 0, 0); 4];
        let mut n = 0;
        for e in entries.iter().filter(|e| e.kind != 0 && e.sectors != 0) {
            parts[n] = (e.first_lba as u64, e.sectors as u64, e.kind);
            n += 1;
        }
        parts[..n].sort_unstable();
        let mut at = 1;
        for (i, &(start, count, kind)) in parts[..n].iter().enumerate() {
            if start >= at + MIN_FREE {
                l.push(Item::new(at, start - at, stg::KIND_FREE, 0, ""));
            }
            l.push(match kind {
                MBR_WINDOWS_RECOVERY => Item::new(start, count, stg::KIND_OTHER, i, ""),
                _ => probe(disks, disk, start, count, stg::KIND_OTHER, i, ""),
            });
            at = at.max(start + count);
        }
        if sectors >= at + MIN_FREE {
            l.push(Item::new(at, sectors - at, stg::KIND_FREE, 0, ""));
        }
        return l;
    }
    // Empty: no table. One free area to show the size.
    l.push(Item::new(0, sectors, stg::KIND_FREE, 0, ""));
    l
}

fn read_gpt(disks: &mut Disks, disk: usize, l: &mut Layout) {
    let mut header = [0u8; SECTOR];
    match disks.read(disk, 1, 1) {
        Ok(b) => header.copy_from_slice(b),
        Err(_) => return,
    }
    let Ok(info) = foddi_part::parse_header(&header) else { return };
    let size = info.entry_size as usize;
    let bytes = info.entries_bytes();
    if bytes > BUF_SIZE || size < ENTRY_SIZE || info.last_usable >= l.sectors {
        return;
    }
    // Partitions in disk order: (first, last, entry). The entries are
    // read from the block buffer, so only what is needed is kept.
    let mut parts = [(0u64, 0u64, 0usize); MAX_ITEMS];
    let mut n = 0;
    {
        let Ok(entries) = disks.read(disk, info.entries_lba, info.entries_sectors() as usize)
        else {
            return;
        };
        if foddi_part::crc32(&entries[..bytes]) != info.entries_crc {
            return;
        }
        for i in 0..info.entry_count as usize {
            let e = &entries[i * size..i * size + ENTRY_SIZE];
            if e[..16].iter().all(|&b| b == 0) || n == MAX_ITEMS {
                continue;
            }
            parts[n] = (le64(e, 32), le64(e, 40), i);
            n += 1;
        }
    }
    l.table = Table::Gpt;
    parts[..n].sort_unstable();
    let mut at = info.first_usable;
    for &(first, last, i) in &parts[..n] {
        if first >= at + MIN_FREE {
            l.push(Item::new(at, first - at, stg::KIND_FREE, 0, ""));
        }
        // The entry again (the block buffer was reused meanwhile).
        let mut kind = Guid::ZERO;
        let mut units = [0u16; 36];
        let at_byte = i * size;
        let sector = info.entries_lba + (at_byte / SECTOR) as u64;
        if let Ok(b) = disks.read(disk, sector, 1) {
            let e = &b[at_byte % SECTOR..at_byte % SECTOR + ENTRY_SIZE];
            kind.0.copy_from_slice(&e[..16]);
            for (k, u) in units.iter_mut().enumerate() {
                *u = u16::from_le_bytes([e[56 + 2 * k], e[57 + 2 * k]]);
            }
        }
        let mut name = [0u8; 72];
        let name = utf8_name(&units, &mut name);
        let sectors = last.saturating_sub(first) + 1;
        let item = if kind == Guid::EFI_SYSTEM {
            // An EFI system partition stays one even though it holds FAT32.
            Item::new(first, sectors, stg::KIND_EFI, i, name)
        } else if kind == Guid::WINDOWS_RECOVERY {
            // Listed but not opened: Windows hides it too.
            Item::new(first, sectors, stg::KIND_OTHER, i, name)
        } else if kind == mirror::MEMBER {
            // A mirror member: named after the volume it holds.
            let mut item = probe(disks, disk, first + mirror::DATA_OFFSET, sectors, 0, i, name);
            item.first = first;
            item.kind = stg::KIND_MIRROR;
            item
        } else {
            probe(disks, disk, first, sectors, stg::KIND_OTHER, i, name)
        };
        l.push(item);
        at = at.max(last + 1);
    }
    if info.last_usable + 1 >= at + MIN_FREE {
        l.push(Item::new(at, info.last_usable + 1 - at, stg::KIND_FREE, 0, ""));
    }
}

fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// A GPT name (UTF-16) as UTF-8.
fn utf8_name<'a>(units: &[u16], out: &'a mut [u8; 72]) -> &'a str {
    let len = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    let mut n = 0;
    for c in char::decode_utf16(units[..len].iter().copied()) {
        let c = c.unwrap_or('?');
        if n + c.len_utf8() > out.len() {
            break;
        }
        n += c.encode_utf8(&mut out[n..]).len();
    }
    core::str::from_utf8(&out[..n]).unwrap_or("")
}
