//! The FAT32 volume: boot sector, allocation table and clusters.
//!
//! Every change goes straight to the disk (write-through): FAT entries are
//! written to every copy of the table before the operation goes on (the
//! ones of one sector that change together are written once), so a crash
//! can lose at most the operation in progress.

use foddi_crypto::xts::Xts;
use libfoddi::fs::{self, BUF_SIZE, SECTOR};
use libfoddi::ipc::{self, Handle, Message};
use libfoddi::syscall::{EACCES, EIO, ENOSPC};

/// Cluster numbers at or above this end a chain.
const END_OF_CHAIN: u32 = 0x0fff_fff8;
/// Value written to mark the last cluster of a chain.
const CHAIN_END: u32 = 0x0fff_ffff;

/// The block device, through the buffer shared with its driver.
pub struct Disk {
    pub buf: &'static mut [u8],
    /// First sector of the volume (partition offset).
    pub start: u64,
    pub block: Handle,
}

impl Disk {
    /// Reads `count` sectors of the volume starting at `sector` into the
    /// shared buffer and returns them.
    pub fn read(&mut self, sector: u64, count: usize) -> Result<&[u8], i64> {
        let mut msg = Message::new(fs::BLK_READ);
        msg.data[0] = self.start + sector;
        msg.data[1] = count as u64;
        ipc::call(self.block, &mut msg)?;
        fs::check(&msg)?;
        Ok(&self.buf[..count * SECTOR])
    }

    /// Writes whole sectors of the volume from `data` at `sector`.
    pub fn write(&mut self, sector: u64, data: &[u8]) -> Result<(), i64> {
        let count = data.len() / SECTOR;
        if count == 0 || !data.len().is_multiple_of(SECTOR) || data.len() > self.buf.len() {
            return Err(EIO);
        }
        self.buf[..data.len()].copy_from_slice(data);
        self.send(sector, count)
    }

    /// Writes the first `count` sectors of the shared buffer at `sector`.
    fn send(&mut self, sector: u64, count: usize) -> Result<(), i64> {
        let mut msg = Message::new(fs::BLK_WRITE);
        msg.data[0] = self.start + sector;
        msg.data[1] = count as u64;
        ipc::call(self.block, &mut msg)?;
        fs::check(&msg)
    }
}

/// Which volume of a partitioned disk to serve.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Which {
    /// User files: `/disk`.
    Data,
    /// The boot partition (bootloader, system slots): `/system`.
    Boot,
}

/// Names of the partitions written by the installer.
pub const DATA_NAME: &str = "FoddiOS data";
pub const BOOT_NAME: &str = "FoddiOS boot";

/// Finds the partition for `which` in the disk's GPT; returns its first
/// sector. Only partitions the installer made count when `ours` is set
/// (always for the boot partition: another system's EFI partition is
/// never ours to use).
fn gpt_partition(disk: &mut Disk, which: Which, ours: bool) -> Result<u64, i64> {
    let mut header = [0u8; SECTOR];
    header.copy_from_slice(disk.read(1, 1)?);
    let info = foddi_part::parse_header(&header).map_err(|_| EIO)?;
    let bytes = info.entries_bytes();
    if bytes > BUF_SIZE {
        return Err(EIO);
    }
    let entries = disk.read(info.entries_lba, info.entries_sectors() as usize)?;
    // The size only bounds the usable area; any value past it will do.
    let gpt = foddi_part::Gpt::parse(u64::MAX, &header, entries).map_err(|_| EIO)?;
    let entry = match which {
        Which::Boot => gpt.find_name(BOOT_NAME),
        Which::Data if ours => gpt.find_name(DATA_NAME),
        // A disk another system starts from is left alone: the live system
        // must not keep its own files there (ADR-0098).
        Which::Data
            if gpt
                .used()
                .any(|(_, e)| e.kind == foddi_part::Guid::EFI_SYSTEM && !e.name_is(BOOT_NAME)) =>
        {
            gpt.find_name(DATA_NAME)
        }
        Which::Data => {
            gpt.find_name(DATA_NAME).or_else(|| gpt.find_kind(foddi_part::Guid::BASIC_DATA))
        }
    };
    entry.map(|e| e.first_lba).ok_or(EIO)
}

pub struct Volume {
    disk: Disk,
    pub sectors_per_cluster: u32,
    fat_start: u32,
    fat_size: u32,
    fats: u32,
    fsinfo: u32,
    data_start: u32,
    pub root_cluster: u32,
    pub cluster_count: u32,
    /// One cached FAT sector: (sector number, contents).
    fat_cache: Option<(u32, [u8; SECTOR])>,
    /// Where the search for a free cluster starts.
    free_hint: u32,
    /// The FSInfo counters were marked unknown (done before the first change).
    fsinfo_cleared: bool,
    /// Free clusters, counted on first request and kept up to date.
    free: Option<u32>,
    /// The volume label of the boot sector (space padded).
    pub label: [u8; 11],
    /// Opens encrypted files (ADR-0112), once `authd` sent their key.
    pub key: Option<Xts>,
    /// Where the last walk along a chain ended: (first cluster, index in
    /// the chain, cluster there), so reading a large file in order does not
    /// walk its chain from the start for every request. Forgotten at every
    /// change of the table.
    chain_cache: Option<(u32, u64, u32)>,
}

pub fn le16(b: &[u8], at: usize) -> u32 {
    u16::from_le_bytes([b[at], b[at + 1]]) as u32
}

pub fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

/// True if `b` looks like a FAT32 boot sector.
fn is_fat32(b: &[u8]) -> bool {
    b[510] == 0x55
        && b[511] == 0xaa
        && le16(b, 0x0b) == SECTOR as u32
        && b[0x0d].is_power_of_two()
        && le16(b, 0x16) == 0
        && le32(b, 0x24) != 0
}

impl Volume {
    /// Mounts the volume `which` of the disk: on a GPT disk the FoddiOS
    /// data partition (or, unless `ours` is set, the first basic data
    /// partition) for `Which::Data`, the FoddiOS boot partition for
    /// `Which::Boot`; on other disks the whole disk or the first MBR
    /// partition, data only and not with `ours`.
    pub fn mount(disk: Disk, which: Which, ours: bool) -> Result<Volume, i64> {
        Volume::mount_inner(disk, which, ours, false)
    }

    /// Mounts the FAT32 volume that starts at `disk.start` (a partition
    /// chosen by `storaged`), without looking at partition tables.
    pub fn mount_at(disk: Disk) -> Result<Volume, i64> {
        Volume::mount_inner(disk, Which::Data, false, true)
    }

    /// The volume's first sector on its disk.
    pub fn start(&self) -> u64 {
        self.disk.start
    }

    fn mount_inner(mut disk: Disk, which: Which, ours: bool, exact: bool) -> Result<Volume, i64> {
        let mut boot = [0u8; SECTOR];
        boot.copy_from_slice(disk.read(0, 1)?);
        if exact {
            if !is_fat32(&boot) {
                return Err(EIO);
            }
        } else if foddi_part::is_protective_mbr(&boot) {
            disk.start = gpt_partition(&mut disk, which, ours)?;
            boot.copy_from_slice(disk.read(0, 1)?);
            if !is_fat32(&boot) {
                return Err(EIO);
            }
        } else if which == Which::Boot || ours {
            return Err(EIO);
        } else if !is_fat32(&boot) {
            // Maybe a partitioned disk: try the first MBR partition.
            let lba = le32(&boot, 0x1be + 8) as u64;
            if boot[510] != 0x55 || boot[511] != 0xaa || lba == 0 {
                return Err(EIO);
            }
            disk.start = lba;
            boot.copy_from_slice(disk.read(0, 1)?);
            if !is_fat32(&boot) {
                return Err(EIO);
            }
        }
        let spc = boot[0x0d] as u32;
        let reserved = le16(&boot, 0x0e);
        let fats = boot[0x10] as u32;
        let total = le32(&boot, 0x20);
        let fat_size = le32(&boot, 0x24);
        let data_start = reserved + fats * fat_size;
        if spc as usize * SECTOR > BUF_SIZE || total <= data_start || fats == 0 {
            return Err(EIO);
        }
        // The table must be able to hold every cluster.
        let cluster_count = ((total - data_start) / spc).min(fat_size * (SECTOR as u32 / 4) - 2);
        Ok(Volume {
            disk,
            sectors_per_cluster: spc,
            fat_start: reserved,
            fat_size,
            fats,
            fsinfo: le16(&boot, 0x30),
            data_start,
            root_cluster: le32(&boot, 0x2c),
            cluster_count,
            fat_cache: None,
            free_hint: 2,
            fsinfo_cleared: false,
            free: None,
            label: boot[0x47..0x52].try_into().unwrap(),
            key: None,
            chain_cache: None,
        })
    }

    /// Free clusters. The first call counts them in the table, reading
    /// many sectors at a time; later changes keep the count current.
    pub fn free_clusters(&mut self) -> Result<u32, i64> {
        if let Some(f) = self.free {
            return Ok(f);
        }
        let per_sector = SECTOR as u32 / 4;
        let end = self.cluster_count + 2;
        let sectors = end.div_ceil(per_sector);
        let chunk = (self.disk.buf.len() / SECTOR) as u32;
        let mut free = 0;
        let mut s = 0;
        while s < sectors {
            let n = chunk.min(sectors - s);
            let data = self.disk.read((self.fat_start + s) as u64, n as usize)?;
            for (i, e) in data.chunks_exact(4).enumerate() {
                let cluster = s * per_sector + i as u32;
                if cluster >= 2 && cluster < end && le32(e, 0) & 0x0fff_ffff == 0 {
                    free += 1;
                }
            }
            s += n;
        }
        self.free = Some(free);
        Ok(free)
    }

    pub fn cluster_bytes(&self) -> usize {
        self.sectors_per_cluster as usize * SECTOR
    }

    pub fn valid(&self, cluster: u32) -> bool {
        cluster >= 2 && cluster < self.cluster_count + 2
    }

    /// First sector of a cluster.
    pub fn cluster_sector(&self, cluster: u32) -> u64 {
        (self.data_start + (cluster - 2) * self.sectors_per_cluster) as u64
    }

    /// Loads the FAT sector holding `cluster` and returns its offset in it.
    fn fat_load(&mut self, cluster: u32) -> Result<(u32, usize), i64> {
        let sector = self.fat_start + cluster * 4 / SECTOR as u32;
        let at = (cluster * 4) as usize % SECTOR;
        if !matches!(self.fat_cache, Some((s, _)) if s == sector) {
            let mut copy = [0u8; SECTOR];
            copy.copy_from_slice(self.disk.read(sector as u64, 1)?);
            self.fat_cache = Some((sector, copy));
        }
        Ok((sector, at))
    }

    /// The raw FAT entry of `cluster` (28 bits).
    fn fat_get(&mut self, cluster: u32) -> Result<u32, i64> {
        let (_, at) = self.fat_load(cluster)?;
        let (_, data) = self.fat_cache.as_ref().unwrap();
        Ok(le32(data, at) & 0x0fff_ffff)
    }

    /// Sets the FAT entry of `cluster` in every copy of the table.
    fn fat_set(&mut self, cluster: u32, value: u32) -> Result<(), i64> {
        self.fat_put(cluster, value)?;
        self.fat_store()
    }

    /// Changes the FAT entry of `cluster` in the cached sector only: the
    /// caller must call [`Volume::fat_store`] before it touches an entry of
    /// another sector. The top four bits are reserved and kept.
    fn fat_put(&mut self, cluster: u32, value: u32) -> Result<(), i64> {
        self.chain_cache = None;
        self.clear_fsinfo()?;
        let (_, at) = self.fat_load(cluster)?;
        let (_, data) = self.fat_cache.as_mut().unwrap();
        let old = le32(data, at);
        let new = (old & 0xf000_0000) | (value & 0x0fff_ffff);
        if let Some(free) = self.free.as_mut() {
            match (old & 0x0fff_ffff == 0, value & 0x0fff_ffff == 0) {
                (true, false) => *free = free.saturating_sub(1),
                (false, true) => *free += 1,
                _ => {}
            }
        }
        data[at..at + 4].copy_from_slice(&new.to_le_bytes());
        Ok(())
    }

    /// Writes the cached FAT sector to every copy of the table.
    fn fat_store(&mut self) -> Result<(), i64> {
        let Some((sector, copy)) = self.fat_cache else { return Ok(()) };
        for i in 0..self.fats {
            self.disk.write((sector + i * self.fat_size) as u64, &copy)?;
        }
        Ok(())
    }

    /// Marks the FSInfo free-cluster counters as unknown, once, before the
    /// first change. They are only hints (Microsoft FAT specification).
    fn clear_fsinfo(&mut self) -> Result<(), i64> {
        if self.fsinfo_cleared {
            return Ok(());
        }
        self.fsinfo_cleared = true;
        if self.fsinfo == 0 || self.fsinfo == 0xffff {
            return Ok(());
        }
        let mut s = [0u8; SECTOR];
        s.copy_from_slice(self.disk.read(self.fsinfo as u64, 1)?);
        if le32(&s, 0) != 0x4161_5252 || le32(&s, 484) != 0x6141_7272 {
            return Ok(());
        }
        s[488..496].fill(0xff);
        self.disk.write(self.fsinfo as u64, &s)
    }

    /// Cluster number `index` of the chain that starts at `first` (0 is
    /// `first` itself), or `None` past its end.
    pub fn cluster_at(&mut self, first: u32, index: u64) -> Result<Option<u32>, i64> {
        let (mut at, mut cluster) = match self.chain_cache {
            Some((f, i, c)) if f == first && i <= index => (i, c),
            _ => (0, first),
        };
        while at < index {
            match self.next(cluster)? {
                Some(c) => cluster = c,
                None => return Ok(None),
            }
            at += 1;
        }
        self.chain_cache = Some((first, index, cluster));
        Ok(Some(cluster))
    }

    /// Records that cluster number `index` of the chain starting at `first`
    /// is `cluster`, for the next [`Volume::cluster_at`].
    pub fn remember_chain(&mut self, first: u32, index: u64, cluster: u32) {
        self.chain_cache = Some((first, index, cluster));
    }

    /// The cluster after `cluster` in its chain, or `None` at the end.
    pub fn next(&mut self, cluster: u32) -> Result<Option<u32>, i64> {
        let next = self.fat_get(cluster)?;
        if next >= END_OF_CHAIN {
            return Ok(None);
        }
        if !self.valid(next) {
            return Err(EIO);
        }
        Ok(Some(next))
    }

    /// Takes a free cluster, marks it as the end of a chain and links it
    /// after `prev` (if any). The cluster's contents are not cleared.
    pub fn alloc(&mut self, prev: Option<u32>) -> Result<u32, i64> {
        let total = self.cluster_count;
        let mut c = self.free_hint;
        for _ in 0..total {
            if !self.valid(c) {
                c = 2;
            }
            if self.fat_get(c)? == 0 {
                self.fat_set(c, CHAIN_END)?;
                if let Some(p) = prev {
                    self.fat_set(p, c)?;
                }
                self.free_hint = c + 1;
                return Ok(c);
            }
            c += 1;
        }
        Err(ENOSPC)
    }

    /// Adds up to `want` (at least 1) free clusters after `last`, the end
    /// of a chain, and returns the first. They follow each other on the
    /// disk and their entries share one FAT sector, so the table is
    /// written once for all of them, not once for each.
    pub fn extend(&mut self, last: u32, want: usize) -> Result<u32, i64> {
        let first = self.alloc(None)?;
        let per_sector = SECTOR as u32 / 4;
        let mut end = first;
        while ((end - first + 1) as usize) < want
            && (end + 1) % per_sector != 0
            && self.valid(end + 1)
            && self.fat_get(end + 1)? == 0
        {
            self.fat_put(end + 1, CHAIN_END)?;
            self.fat_put(end, end + 1)?;
            end += 1;
        }
        if end != first {
            self.fat_store()?;
            self.free_hint = end + 1;
        }
        // Linked last: a crash before this only leaves lost clusters.
        self.fat_set(last, first)?;
        Ok(first)
    }

    /// Takes a free cluster and fills it with zeros.
    pub fn alloc_zeroed(&mut self, prev: Option<u32>) -> Result<u32, i64> {
        let c = self.alloc(prev)?;
        let zero = crate::cluster_buf();
        let n = self.cluster_bytes();
        zero[..n].fill(0);
        self.write_cluster(c, &zero[..n])?;
        Ok(c)
    }

    /// Frees the chain starting at `first`. Each FAT sector is written once
    /// for all the entries of the chain it holds, not once per cluster: a
    /// file of thousands of small clusters is freed in seconds, not minutes.
    /// A crash part-way leaves the clusters not yet freed lost, as before.
    pub fn free_chain(&mut self, first: u32) -> Result<(), i64> {
        let per_sector = SECTOR as u32 / 4;
        // The FAT sector (as an index) with changes not yet written.
        let mut dirty: Option<u32> = None;
        let r = self.free_entries(first, per_sector, &mut dirty);
        // Written on errors too, so the disk matches the cached sector.
        let stored = if dirty.is_some() { self.fat_store() } else { Ok(()) };
        r.and(stored)
    }

    fn free_entries(
        &mut self,
        first: u32,
        per_sector: u32,
        dirty: &mut Option<u32>,
    ) -> Result<(), i64> {
        let mut cluster = Some(first);
        let mut guard = 0;
        while let Some(c) = cluster {
            if !self.valid(c) || guard > self.cluster_count {
                return Err(EIO);
            }
            guard += 1;
            // Before the cache moves to another sector, write this one.
            if dirty.is_some_and(|d| d != c / per_sector) {
                self.fat_store()?;
                *dirty = None;
            }
            cluster = self.next(c)?;
            self.fat_put(c, 0)?;
            *dirty = Some(c / per_sector);
            self.free_hint = self.free_hint.min(c);
        }
        Ok(())
    }

    /// Ends the chain at `cluster`, freeing everything after it.
    pub fn cut_after(&mut self, cluster: u32) -> Result<(), i64> {
        if let Some(rest) = self.next(cluster)? {
            self.fat_set(cluster, CHAIN_END)?;
            self.free_chain(rest)?;
        }
        Ok(())
    }

    /// Reads one whole cluster into `out`.
    pub fn read_cluster(&mut self, cluster: u32, out: &mut [u8]) -> Result<(), i64> {
        if !self.valid(cluster) {
            return Err(EIO);
        }
        let sector = self.cluster_sector(cluster);
        let n = self.cluster_bytes();
        let spc = self.sectors_per_cluster as usize;
        out[..n].copy_from_slice(self.disk.read(sector, spc)?);
        Ok(())
    }

    /// Reads `count` clusters that follow each other on the disk, from
    /// `cluster`, with one request to the disk driver; at most
    /// [`Volume::max_run`] of them.
    pub fn read_run(&mut self, cluster: u32, count: usize) -> Result<&[u8], i64> {
        if count == 0 || count > self.max_run() || !self.valid(cluster) {
            return Err(EIO);
        }
        let last = cluster.checked_add(count as u32 - 1).ok_or(EIO)?;
        if !self.valid(last) {
            return Err(EIO);
        }
        let sector = self.cluster_sector(cluster);
        let spc = self.sectors_per_cluster as usize;
        self.disk.read(sector, count * spc)
    }

    /// Encrypts or decrypts whole sectors of a file in memory; they are at
    /// the start of `cluster`.
    pub fn crypt(&self, cluster: u32, data: &mut [u8], encrypt: bool) -> Result<(), i64> {
        let key = self.key.as_ref().ok_or(EACCES)?;
        let sector = self.cluster_sector(cluster);
        if encrypt {
            key.encrypt(sector, data);
        } else {
            key.decrypt(sector, data);
        }
        Ok(())
    }

    /// Like [`Volume::read_run`] for an encrypted file: bytes `from` up to
    /// `to` of the run, decrypted.
    pub fn read_run_plain(
        &mut self,
        cluster: u32,
        count: usize,
        from: usize,
        to: usize,
    ) -> Result<&[u8], i64> {
        self.read_run(cluster, count)?;
        let key = self.key.as_ref().ok_or(EACCES)?;
        let first = from / SECTOR;
        let sector = self.cluster_sector(cluster) + first as u64;
        let end = to.next_multiple_of(SECTOR);
        key.decrypt(sector, &mut self.disk.buf[first * SECTOR..end]);
        Ok(&self.disk.buf[from..to])
    }

    /// The most clusters one [`Volume::read_run`] reads or
    /// [`Volume::write_run`] writes.
    pub fn max_run(&self) -> usize {
        (self.disk.buf.len() / self.cluster_bytes()).max(1)
    }

    /// Writes one whole cluster from `data` (exactly a cluster long).
    pub fn write_cluster(&mut self, cluster: u32, data: &[u8]) -> Result<(), i64> {
        if data.len() != self.cluster_bytes() {
            return Err(EIO);
        }
        self.write_run(cluster, data, false)
    }

    /// Writes `data`, whole clusters (at most [`Volume::max_run`]), to the
    /// clusters that follow each other on the disk from `cluster`, with
    /// one request. With `encrypt` they are encrypted on the way, in the
    /// buffer shared with the driver.
    pub fn write_run(&mut self, cluster: u32, data: &[u8], encrypt: bool) -> Result<(), i64> {
        let csize = self.cluster_bytes();
        let count = data.len() / csize;
        if count == 0 || !data.len().is_multiple_of(csize) || count > self.max_run() {
            return Err(EIO);
        }
        let last = cluster.checked_add(count as u32 - 1).ok_or(EIO)?;
        if !self.valid(cluster) || !self.valid(last) {
            return Err(EIO);
        }
        let sector = self.cluster_sector(cluster);
        if !encrypt {
            return self.disk.write(sector, data);
        }
        let key = self.key.as_ref().ok_or(EACCES)?;
        let buf = self.disk.buf.get_mut(..data.len()).ok_or(EIO)?;
        buf.copy_from_slice(data);
        key.encrypt(sector, buf);
        self.disk.send(sector, data.len() / SECTOR)
    }

    /// Calls `visit(cluster, entry)` for every cluster of the table, in
    /// order, reading many table sectors at a time. `visit` returns false
    /// to stop early.
    pub fn scan_fat(&mut self, mut visit: impl FnMut(u32, u32) -> bool) -> Result<(), i64> {
        let per_sector = SECTOR as u32 / 4;
        let end = self.cluster_count + 2;
        let sectors = end.div_ceil(per_sector);
        let chunk = (self.disk.buf.len() / SECTOR) as u32;
        let mut s = 0;
        while s < sectors {
            let n = chunk.min(sectors - s);
            let data = self.disk.read((self.fat_start + s) as u64, n as usize)?;
            for (i, e) in data.chunks_exact(4).enumerate() {
                let cluster = s * per_sector + i as u32;
                if (2..end).contains(&cluster) && !visit(cluster, le32(e, 0) & 0x0fff_ffff) {
                    return Ok(());
                }
            }
            s += n;
        }
        Ok(())
    }

    /// Sends TRIM for every run of free clusters; returns the sectors
    /// trimmed. `EINVAL` when the disk cannot trim.
    pub fn trim_free(&mut self) -> Result<u64, i64> {
        let block = self.disk.block;
        let start = self.disk.start;
        let spc = self.sectors_per_cluster as u64;
        let data_start = self.data_start as u64;
        let mut trimmed = 0u64;
        let mut failure = None;
        let mut run: Option<(u32, u32)> = None;
        let flush = |run: (u32, u32), trimmed: &mut u64, failure: &mut Option<i64>| {
            let sector = start + data_start + (run.0 - 2) as u64 * spc;
            let count = run.1 as u64 * spc;
            match fs::disk_trim(block, sector, count) {
                Ok(()) => *trimmed += count,
                Err(e) => *failure = Some(e),
            }
            failure.is_none()
        };
        self.scan_fat(|cluster, entry| {
            if entry == 0 {
                run = Some(match run {
                    Some((first, n)) => (first, n + 1),
                    None => (cluster, 1),
                });
                return true;
            }
            match run.take() {
                Some(r) => flush(r, &mut trimmed, &mut failure),
                None => true,
            }
        })?;
        if let (Some(r), None) = (run, failure) {
            flush(r, &mut trimmed, &mut failure);
        }
        match failure {
            // Nothing trimmed yet: the disk cannot do it.
            Some(e) if trimmed == 0 => Err(e),
            Some(e) => {
                libfoddi::println!("fat: TRIM stopped after {trimmed} sectors: error {e}");
                Ok(trimmed)
            }
            None => Ok(trimmed),
        }
    }

    /// The number of runs of free clusters.
    pub fn free_runs(&mut self) -> Result<u64, i64> {
        let mut runs = 0;
        let mut in_run = false;
        self.scan_fat(|_, entry| {
            if entry == 0 && !in_run {
                runs += 1;
            }
            in_run = entry == 0;
            true
        })?;
        Ok(runs)
    }

    /// The first run of at least `count` free clusters; its first cluster.
    pub fn find_free_run(&mut self, count: u32) -> Result<Option<u32>, i64> {
        let mut run: Option<(u32, u32)> = None;
        let mut found = None;
        self.scan_fat(|cluster, entry| {
            if entry != 0 {
                run = None;
                return true;
            }
            let (first, n) = match run {
                Some((first, n)) => (first, n + 1),
                None => (cluster, 1),
            };
            run = Some((first, n));
            if n >= count {
                found = Some(first);
                return false;
            }
            true
        })?;
        Ok(found)
    }

    /// Links `count` clusters from `first` into one chain (each pointing to
    /// the next, the last ending it), writing each table sector once per
    /// copy of the table. The clusters must be free.
    pub fn link_run(&mut self, first: u32, count: u32) -> Result<(), i64> {
        if count == 0 || !self.valid(first) || !self.valid(first + count - 1) {
            return Err(EIO);
        }
        self.clear_fsinfo()?;
        self.fat_cache = None;
        let per_sector = SECTOR as u32 / 4;
        let mut c = first;
        let end = first + count;
        while c < end {
            let sector = self.fat_start + c / per_sector;
            let mut data = [0u8; SECTOR];
            data.copy_from_slice(self.disk.read(sector as u64, 1)?);
            while c < end && self.fat_start + c / per_sector == sector {
                let at = (c % per_sector) as usize * 4;
                let old = le32(&data, at);
                if old & 0x0fff_ffff != 0 {
                    return Err(EIO);
                }
                let value = if c + 1 == end { CHAIN_END } else { c + 1 };
                let new = (old & 0xf000_0000) | value;
                data[at..at + 4].copy_from_slice(&new.to_le_bytes());
                if let Some(free) = self.free.as_mut() {
                    *free = free.saturating_sub(1);
                }
                c += 1;
            }
            for i in 0..self.fats {
                self.disk.write((sector + i * self.fat_size) as u64, &data)?;
            }
        }
        Ok(())
    }

    /// Reads one sector of the volume.
    pub fn read_sector(&mut self, sector: u64, out: &mut [u8; SECTOR]) -> Result<(), i64> {
        out.copy_from_slice(self.disk.read(sector, 1)?);
        Ok(())
    }

    /// Writes one sector of the volume.
    pub fn write_sector(&mut self, sector: u64, data: &[u8; SECTOR]) -> Result<(), i64> {
        self.disk.write(sector, data)
    }
}
