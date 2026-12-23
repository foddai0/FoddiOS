//! Adding partitions to a table another system made (ADR-0098).
//!
//! [`Gpt`] rewrites a table the way FoddiOS makes them. Here the sectors
//! that are on the disk stay as they are, down to fields this crate does
//! not know, and only free entries (and the checksums over them) change.
//! Anything unusual is refused: both copies of the table must be sound and
//! agree with each other.

use super::*;

/// Bytes of the entry array this module works with: 128 entries of 128
/// bytes, which is what every common system writes.
pub const ARRAY: usize = MAX_ENTRIES * ENTRY_SIZE;

/// The sectors of a partition table, as read from the disk.
#[derive(Clone)]
pub struct Table {
    /// Sector 1 and the last sector.
    pub primary: [u8; SECTOR],
    pub backup: [u8; SECTOR],
    /// The entry array (the same in both copies).
    pub entries: [u8; ARRAY],
}

/// Why FoddiOS does not touch a table.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// The disk has no GPT (an old MBR table, or nothing).
    NotGpt,
    /// The first sector lists partitions of its own besides the GPT.
    Hybrid,
    /// A copy is damaged, the two differ, or the backup is not at the end
    /// of the disk.
    Damaged,
    /// Sound, but not laid out as usual.
    Unusual,
}

impl Table {
    pub const EMPTY: Table =
        Table { primary: [0; SECTOR], backup: [0; SECTOR], entries: [0; ARRAY] };

    /// Checks the table of a disk of `sectors` sectors. `mbr` is sector 0,
    /// `backup_entries` the backup's entry array. Fill `primary`, `backup`
    /// and `entries` first; [`entries_lba`] says where the arrays are.
    pub fn check(
        &self,
        sectors: u64,
        mbr: &[u8; SECTOR],
        backup_entries: &[u8; ARRAY],
    ) -> Result<(), Refusal> {
        let table = mbr_entries(mbr).ok_or(Refusal::NotGpt)?;
        if !table.iter().any(|e| e.kind == 0xee) {
            return Err(Refusal::NotGpt);
        }
        if table.iter().any(|e| e.kind != 0xee && e.kind != 0) {
            return Err(Refusal::Hybrid);
        }
        let damaged = |_| Refusal::Damaged;
        let first = parse_header(&self.primary).map_err(damaged)?;
        let second = parse_header(&self.backup).map_err(damaged)?;
        for info in [&first, &second] {
            if info.entry_count as usize != MAX_ENTRIES || info.entry_size as usize != ENTRY_SIZE {
                return Err(Refusal::Unusual);
            }
        }
        let last = sectors - 1;
        // Where each header says it is, and where the other one is.
        let places = |h: &[u8; SECTOR]| (le64(h, 24), le64(h, 32));
        if places(&self.primary) != (1, last)
            || places(&self.backup) != (last, 1)
            || first.first_usable != second.first_usable
            || first.last_usable != second.last_usable
            || first.disk_guid != second.disk_guid
            || first.entries_crc != second.entries_crc
            || crc32(&self.entries) != first.entries_crc
            || self.entries != *backup_entries
        {
            return Err(Refusal::Damaged);
        }
        // The arrays must not overlap the usable area or a header.
        let inside = |info: &HeaderInfo, from: u64, to: u64| {
            info.entries_lba >= from
                && info.entries_lba.checked_add(ENTRY_SECTORS).is_some_and(|end| end <= to)
        };
        if first.first_usable > first.last_usable
            || !inside(&first, 2, first.first_usable)
            || !inside(&second, first.last_usable + 1, last)
        {
            return Err(Refusal::Unusual);
        }
        // Partitions inside the usable area, none over another.
        for (i, e) in self.used() {
            if e.first_lba > e.last_lba
                || e.first_lba < first.first_usable
                || e.last_lba > first.last_usable
                || self
                    .used()
                    .any(|(k, o)| k > i && e.first_lba <= o.last_lba && o.first_lba <= e.last_lba)
            {
                return Err(Refusal::Damaged);
            }
        }
        Ok(())
    }

    fn entry(&self, i: usize) -> Entry {
        Entry::parse(&self.entries[i * ENTRY_SIZE..(i + 1) * ENTRY_SIZE])
    }

    /// The partitions, with their index (from 0).
    pub fn used(&self) -> impl Iterator<Item = (usize, Entry)> + '_ {
        (0..MAX_ENTRIES).map(|i| (i, self.entry(i))).filter(|(_, e)| e.is_used())
    }

    /// The first and the last usable sector.
    pub fn usable(&self) -> (u64, u64) {
        (le64(&self.primary, 40), le64(&self.primary, 48))
    }

    /// The largest free area, from a multiple of `align` sectors: its
    /// first sector and its size (0 when there is none).
    pub fn largest_free(&self, align: u64) -> (u64, u64) {
        let (first, last) = self.usable();
        let mut best = (0, 0);
        // Free areas start at the first usable sector or after a partition.
        for start in core::iter::once(first).chain(self.used().map(|(_, e)| e.last_lba + 1)) {
            let start = start.div_ceil(align) * align;
            if start > last || self.used().any(|(_, e)| (e.first_lba..=e.last_lba).contains(&start))
            {
                continue;
            }
            let end = self
                .used()
                .map(|(_, e)| e.first_lba)
                .filter(|&f| f > start)
                .min()
                .unwrap_or(last + 1);
            // Whole multiples, so what follows stays aligned too.
            let size = (end - start) / align * align;
            if size > best.1 {
                best = (start, size);
            }
        }
        best
    }

    /// Puts `new` into a free entry and corrects the checksums; returns
    /// the entry's index. No other byte changes.
    pub fn add(&mut self, new: &Entry) -> Result<usize, Error> {
        let (first, last) = self.usable();
        if !new.is_used()
            || new.first_lba > new.last_lba
            || new.first_lba < first
            || new.last_lba > last
            || self.used().any(|(_, e)| new.first_lba <= e.last_lba && e.first_lba <= new.last_lba)
        {
            return Err(Error::Overlap);
        }
        let index = (0..MAX_ENTRIES).find(|&i| !self.entry(i).is_used()).ok_or(Error::Full)?;
        new.write(&mut self.entries[index * ENTRY_SIZE..(index + 1) * ENTRY_SIZE]);
        let crc = crc32(&self.entries);
        for header in [&mut self.primary, &mut self.backup] {
            header[88..92].copy_from_slice(&crc.to_le_bytes());
            let size = le32(header, 12) as usize;
            header[16..20].fill(0);
            let own = crc32(&header[..size]);
            header[16..20].copy_from_slice(&own.to_le_bytes());
        }
        Ok(index)
    }
}

/// Where a header's entry array is, if the header is sound and the array
/// has the usual size.
pub fn entries_lba(header: &[u8; SECTOR]) -> Option<u64> {
    let info = parse_header(header).ok()?;
    (info.entries_bytes() == ARRAY).then_some(info.entries_lba)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::boxed::Box;

    const DISK: u64 = 8 * 1024 * 1024;

    fn disk() -> (Box<Table>, [u8; SECTOR], Box<[u8; ARRAY]>) {
        let mut g = Gpt::new(DISK, Guid([7; 16])).unwrap();
        for (kind, first, last, name) in [
            (Guid::EFI_SYSTEM, 2048, 206_847, "EFI system partition"),
            (Guid::BASIC_DATA, 239_616, 2_239_615, "Basic data partition"),
            (Guid::BASIC_DATA, DISK - 1_000_000, DISK - 40, "Recovery"),
        ] {
            let mut e = Entry::new(kind, Guid([first as u8 + 1; 16]), first, last, name);
            e.attributes = 1 << 63 | 1;
            g.add(e).unwrap();
        }
        let mut t = Box::new(Table::EMPTY);
        g.entries_bytes(&mut t.entries);
        t.primary = g.header(false);
        t.backup = g.header(true);
        // Another system's bytes after the header must survive.
        t.primary[300] = 0xab;
        let mut mbr = [0; SECTOR];
        g.protective_mbr(&mut mbr);
        let copy = Box::new(t.entries);
        (t, mbr, copy)
    }

    #[test]
    fn adds_in_the_free_area_only() {
        let (mut t, mbr, copy) = disk();
        t.check(DISK, &mbr, &copy).unwrap();
        assert_eq!(entries_lba(&t.primary), Some(2));
        let before = t.clone();
        let (start, size) = t.largest_free(2048);
        assert_eq!(start, 2_240_512); // the next MiB after the data partition
        assert_eq!(size, (DISK - 1_000_000 - 2_240_512) / 2048 * 2048);
        let new = Entry::new(Guid::BASIC_DATA, Guid([9; 16]), start, start + size - 1, "FoddiOS");
        assert_eq!(t.add(&new), Ok(3));
        // Sound for the ordinary reader, and for a second check.
        let g = Gpt::parse(DISK, &t.primary, &t.entries).unwrap();
        assert_eq!(g.used().count(), 4);
        assert!(Gpt::parse(DISK, &t.backup, &t.entries).is_ok());
        let entries = Box::new(t.entries);
        t.check(DISK, &mbr, &entries).unwrap();
        // The other entries and the rest of the headers are as they were.
        assert_eq!(t.entries[..3 * ENTRY_SIZE], before.entries[..3 * ENTRY_SIZE]);
        for (now, old) in [(&t.primary, &before.primary), (&t.backup, &before.backup)] {
            for i in (0..SECTOR).filter(|i| !(16..20).contains(i) && !(88..92).contains(i)) {
                assert_eq!(now[i], old[i], "byte {i}");
            }
        }
        // Over another partition, or outside: refused, nothing changes.
        let now = t.clone();
        for (a, b) in [(start, start + 9), (0, 9), (239_000, 239_616), (DISK - 40, DISK)] {
            let bad = Entry::new(Guid::BASIC_DATA, Guid([9; 16]), a, b, "x");
            assert_eq!(t.add(&bad), Err(Error::Overlap));
        }
        assert!(t.entries == now.entries && t.primary == now.primary);
    }

    #[test]
    fn refuses_what_it_does_not_understand() {
        let (t, mbr, copy) = disk();
        assert_eq!(t.check(DISK, &[0; SECTOR], &copy), Err(Refusal::NotGpt));
        let mut other = mbr;
        other[446 + 4] = 7;
        assert_eq!(t.check(DISK, &other, &copy), Err(Refusal::NotGpt));
        let mut other = mbr;
        other[462 + 4] = 7;
        assert_eq!(t.check(DISK, &other, &copy), Err(Refusal::Hybrid));
        // A disk that was made larger: the backup is not at its end.
        assert_eq!(t.check(DISK + 2048, &mbr, &copy), Err(Refusal::Damaged));
        let mut bad = copy.clone();
        bad[5] ^= 1;
        assert_eq!(t.check(DISK, &mbr, &bad), Err(Refusal::Damaged));
        for at in [40, 60, 90] {
            let mut bad = t.clone();
            bad.backup[at] ^= 1;
            assert_eq!(bad.check(DISK, &mbr, &copy), Err(Refusal::Damaged));
            let mut bad = t.clone();
            bad.primary[at] ^= 1;
            assert_eq!(bad.check(DISK, &mbr, &copy), Err(Refusal::Damaged));
        }
    }

    #[test]
    fn a_full_disk_has_no_free_area() {
        let mut g = Gpt::new(DISK, Guid([7; 16])).unwrap();
        g.add_in_free(Guid::BASIC_DATA, Guid([1; 16]), "all", 0, 2048).unwrap();
        let mut t = Box::new(Table::EMPTY);
        g.entries_bytes(&mut t.entries);
        t.primary = g.header(false);
        t.backup = g.header(true);
        assert_eq!(t.largest_free(2048).1, 0);
    }
}
