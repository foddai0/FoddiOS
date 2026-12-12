//! `storaged`: disk management (ADR-0022, protocol in `docs/abi/storage.md`).
//!
//! It lists the disks of the block driver and their partitions, creates
//! and deletes GPT partitions, formats them as FAT32, and mounts the FAT32
//! volumes of every disk but the system one: for each it starts a `fat`
//! server bound to that partition and registers it with vfs as `/volN`.
//!
//! The disk FoddiOS runs from (the one holding `/disk` or `/system`) is
//! never changed, and MBR disks are only listed. Every change is logged.
//!
//! Capabilities: 0 = the storaged endpoint (receive), 1 = the block
//! endpoint (send + grant, unbadged: each volume's fat gets a badge of its
//! own), 2 = vfs (send, badged as storaged's).

#![no_std]
#![no_main]

mod layout;

use foddi_part::{ENTRY_SECTORS, ENTRY_SIZE, Entry, Gpt, Guid, MAX_ENTRIES, SECTOR};
use layout::{Layout, Table};
use libfoddi::fs::{self, BUF_SIZE, Mount};
use libfoddi::ipc::{self, Handle, Message, rights};
use libfoddi::println;
use libfoddi::process::{self, Grant};
use libfoddi::storage as stg;
use libfoddi::syscall::{self, EINVAL, EIO, ENOENT, ENOSPC, EPERM};

libfoddi::entry!(main);

const ENDPOINT: Handle = 0;
const BLOCK: Handle = 1;
const VFS: Handle = 2;

const MAX_DISKS: usize = 16;
const MAX_VOLUMES: usize = 15;
/// Block badges: storaged's own, then one per volume slot (the installer
/// uses 0x10-0x12, init 1 and 2).
const BADGE_SELF: u64 = 0x20;
const BADGE_VOLUME: u64 = 0x21;

const BLK_BUF: u64 = 0x1000_0000;
const MOUNT_BUF: u64 = 0x2000_0000;

/// The block driver, through our shared buffer.
pub struct Disks {
    block: Handle,
    buf: &'static mut [u8],
    selected: usize,
}

impl Disks {
    fn open() -> Result<Disks, i64> {
        let own = ipc::cap_mint(BLOCK, rights::SEND, BADGE_SELF)?;
        let mem = ipc::mem_create(BUF_SIZE as u64)?;
        ipc::mem_map(mem, BLK_BUF)?;
        let mut msg = Message::new(fs::BLK_ATTACH);
        msg.cap = mem as u64;
        ipc::call(own, &mut msg)?;
        fs::check(&msg)?;
        // SAFETY: mapped just above, writable, BUF_SIZE bytes, used only here.
        let buf = unsafe { core::slice::from_raw_parts_mut(BLK_BUF as *mut u8, BUF_SIZE) };
        Ok(Disks { block: own, buf, selected: 0 })
    }

    fn select(&mut self, disk: usize) -> Result<(), i64> {
        if self.selected != disk {
            fs::disk_select(self.block, disk)?;
            self.selected = disk;
        }
        Ok(())
    }

    fn info(&mut self, disk: usize) -> Result<fs::DiskInfo, i64> {
        self.select(disk)?;
        fs::disk_info(self.block)
    }

    /// The disk's health; a driver without self-monitoring gives an
    /// unmonitored report.
    fn health(&mut self, disk: usize) -> Result<fs::Health, i64> {
        self.select(disk)?;
        match fs::disk_health(self.block) {
            Err(EINVAL) => Ok(fs::Health::default()),
            r => r,
        }
    }

    /// Reads `count` sectors (at most a buffer) of `disk` at `lba`.
    pub fn read(&mut self, disk: usize, lba: u64, count: usize) -> Result<&[u8], i64> {
        self.select(disk)?;
        let mut msg = Message::new(fs::BLK_READ);
        msg.data[0] = lba;
        msg.data[1] = count as u64;
        ipc::call(self.block, &mut msg)?;
        fs::check(&msg)?;
        Ok(&self.buf[..count * SECTOR])
    }

    fn write(&mut self, disk: usize, lba: u64, data: &[u8]) -> Result<(), i64> {
        self.select(disk)?;
        for (i, chunk) in data.chunks(BUF_SIZE).enumerate() {
            if !chunk.len().is_multiple_of(SECTOR) {
                return Err(EINVAL);
            }
            self.buf[..chunk.len()].copy_from_slice(chunk);
            let mut msg = Message::new(fs::BLK_WRITE);
            msg.data[0] = lba + (i * BUF_SIZE / SECTOR) as u64;
            msg.data[1] = (chunk.len() / SECTOR) as u64;
            ipc::call(self.block, &mut msg)?;
            fs::check(&msg)?;
        }
        Ok(())
    }

    fn zero(&mut self, disk: usize, mut lba: u64, mut count: u64) -> Result<(), i64> {
        self.select(disk)?;
        self.buf.fill(0);
        let per = (BUF_SIZE / SECTOR) as u64;
        while count > 0 {
            let n = count.min(per);
            let mut msg = Message::new(fs::BLK_WRITE);
            msg.data[0] = lba;
            msg.data[1] = n;
            ipc::call(self.block, &mut msg)?;
            fs::check(&msg)?;
            lba += n;
            count -= n;
        }
        Ok(())
    }
}

/// A partition of a disk seen by the FAT32 formatter.
struct Partition<'a> {
    disks: &'a mut Disks,
    disk: usize,
    start: u64,
}

impl foddi_fatfmt::Sectors for Partition<'_> {
    type Error = i64;
    fn write(&mut self, lba: u64, data: &[u8]) -> Result<(), i64> {
        self.disks.write(self.disk, self.start + lba, data)
    }

    fn zero(&mut self, lba: u64, count: u64) -> Result<(), i64> {
        self.disks.zero(self.disk, self.start + lba, count)
    }
}

/// A volume storaged serves: where it is and the fat server behind it.
#[derive(Clone, Copy)]
struct Volume {
    disk: usize,
    first: u64,
    number: u32,
    process: Handle,
    endpoint: Handle,
}

struct State {
    disks: Disks,
    count: usize,
    /// The disk FoddiOS runs from, if known.
    system: Option<usize>,
    layouts: &'static mut [Layout; MAX_DISKS],
    volumes: [Option<Volume>; MAX_VOLUMES],
}

/// Working memory for GPT edits, kept off the stack.
struct Scratch {
    gpt: Gpt,
    array: [u8; MAX_ENTRIES * ENTRY_SIZE],
}

static mut SCRATCH: Scratch = Scratch { gpt: Gpt::EMPTY, array: [0; MAX_ENTRIES * ENTRY_SIZE] };
static mut LAYOUTS: [Layout; MAX_DISKS] = [Layout::EMPTY; MAX_DISKS];

fn scratch() -> &'static mut Scratch {
    // SAFETY: single-threaded; each request finishes with it before the next.
    unsafe { &mut *core::ptr::addr_of_mut!(SCRATCH) }
}

fn random_guid() -> Guid {
    let mut b = [0u8; 16];
    syscall::random(&mut b);
    Guid::random(b)
}

/// Text from three message words.
fn text<'a>(words: &[u64], out: &'a mut [u8; 32]) -> &'a str {
    stg::unpack(words, out)
}

impl State {
    /// Reads every disk's layout again and mounts the FAT32 volumes that
    /// are not mounted yet.
    fn scan(&mut self) {
        for disk in 0..self.count {
            let sectors = self.disks.info(disk).map(|i| i.sectors).unwrap_or(0);
            let mut l = layout::read(&mut self.disks, disk, sectors);
            l.system = self.system == Some(disk);
            self.layouts[disk] = l;
        }
        for disk in 0..self.count {
            if self.layouts[disk].system {
                continue;
            }
            for i in 0..self.layouts[disk].count {
                let item = self.layouts[disk].items[i];
                if item.kind == stg::KIND_FAT32 && self.volume_at(disk, item.first).is_none() {
                    let _ = self.mount(disk, item.first);
                }
            }
        }
        self.mark_mounted();
    }

    fn mark_mounted(&mut self) {
        for disk in 0..self.count {
            let l = &mut self.layouts[disk];
            for item in l.items[..l.count].iter_mut() {
                item.flags &= !stg::ITEM_MOUNTED;
                item.volume = 0;
                if l.system && item.kind == stg::KIND_FAT32 {
                    // Served as /disk or /system.
                    item.flags |= stg::ITEM_MOUNTED;
                }
                let found =
                    self.volumes.iter().flatten().find(|v| v.disk == disk && v.first == item.first);
                if let Some(v) = found {
                    item.flags |= stg::ITEM_MOUNTED;
                    item.volume = v.number;
                }
            }
        }
    }

    fn volume_at(&self, disk: usize, first: u64) -> Option<usize> {
        self.volumes.iter().position(|v| v.is_some_and(|v| v.disk == disk && v.first == first))
    }

    /// Starts a fat server for the FAT32 volume at `first` on `disk` and
    /// mounts it as `/volN`.
    fn mount(&mut self, disk: usize, first: u64) -> Result<u32, i64> {
        let slot = self.volumes.iter().position(Option::is_none).ok_or(ENOSPC)?;
        let number = (1..=MAX_VOLUMES as u32)
            .find(|n| !self.volumes.iter().flatten().any(|v| v.number == *n))
            .ok_or(ENOSPC)?;
        let endpoint = ipc::endpoint_create()?;
        let blk = ipc::cap_mint(BLOCK, rights::SEND | rights::GRANT, BADGE_VOLUME + slot as u64)?;
        let grants = [Grant::only(endpoint, rights::RECV), Grant::only(blk, rights::SEND)];
        let spawned = process::spawn("fat", &grants, [3, disk as u64 + 1, first, 0]);
        let _ = ipc::cap_close(blk);
        let process = match spawned {
            Ok(p) => p,
            Err(e) => {
                let _ = ipc::cap_close(endpoint);
                return Err(e);
            }
        };
        let volume = Volume { disk, first, number, process, endpoint };
        // Check that it mounted before telling vfs.
        let checked = ipc::cap_mint(endpoint, fs::CLIENT_RIGHTS, 1).and_then(|client| {
            let r = Mount::attach(client, MOUNT_BUF).and_then(|mut m| {
                let root = m.open("")?;
                m.close(root);
                Ok(())
            });
            let _ = ipc::mem_unmap(MOUNT_BUF);
            let _ = ipc::cap_close(client);
            r
        });
        let mut name = [0u8; 8];
        let name = volume_name(number, &mut name);
        let registered = checked.and_then(|()| {
            let mut msg = Message::new(fs::VFS_MOUNT);
            fs::pack_name(name, &mut msg)?;
            msg.cap = ipc::cap_dup(endpoint, rights::SEND | rights::GRANT)? as u64;
            let sent = msg.cap as Handle;
            let r = ipc::call(VFS, &mut msg).and_then(|()| fs::check(&msg));
            let _ = ipc::cap_close(sent);
            r
        });
        if let Err(e) = registered {
            println!(
                "storaged: cannot mount the volume at sector {first} of disk {}: error {e}",
                disk + 1
            );
            stop(&volume);
            return Err(e);
        }
        self.volumes[slot] = Some(volume);
        println!("storaged: volume at sector {first} of disk {} mounted as /{name}", disk + 1);
        Ok(number)
    }

    /// Unmounts the volume in `slot`: vfs forgets the name, then its fat
    /// server stops.
    fn unmount(&mut self, slot: usize) {
        let Some(v) = self.volumes[slot].take() else { return };
        let mut name = [0u8; 8];
        let name = volume_name(v.number, &mut name);
        let mut msg = Message::new(fs::VFS_UNMOUNT);
        if fs::pack_name(name, &mut msg).is_ok() {
            let _ = ipc::call(VFS, &mut msg);
        }
        stop(&v);
        println!("storaged: /{name} unmounted");
    }

    /// The disk can be changed: known, not the system disk, GPT.
    fn editable(&self, disk: usize) -> Result<(), i64> {
        if disk >= self.count {
            return Err(EINVAL);
        }
        if self.layouts[disk].system {
            println!("storaged: refused: disk {} holds the running system", disk + 1);
            return Err(EPERM);
        }
        Ok(())
    }

    /// Loads the disk's GPT into the scratch space.
    fn load_gpt(&mut self, disk: usize) -> Result<&'static mut Gpt, i64> {
        if self.layouts[disk].table != Table::Gpt {
            return Err(EINVAL);
        }
        let sectors = self.layouts[disk].sectors;
        let s = scratch();
        let mut header = [0u8; SECTOR];
        header.copy_from_slice(self.disks.read(disk, 1, 1)?);
        let info = foddi_part::parse_header(&header).map_err(|_| EIO)?;
        if info.entries_bytes() > BUF_SIZE {
            return Err(EIO);
        }
        let entries = self.disks.read(disk, info.entries_lba, info.entries_sectors() as usize)?;
        s.gpt.parse_in(sectors, &header, entries).map_err(|_| EIO)?;
        Ok(&mut s.gpt)
    }

    /// Writes both copies of the GPT in the scratch space, and the
    /// protective MBR.
    fn store_gpt(&mut self, disk: usize) -> Result<(), i64> {
        let s = scratch();
        let gpt = &s.gpt;
        gpt.entries_bytes(&mut s.array);
        self.disks.write(disk, 2, &s.array)?;
        self.disks.write(disk, gpt.backup_entries_lba(), &s.array)?;
        self.disks.write(disk, 1, &gpt.header(false))?;
        self.disks.write(disk, gpt.backup_header_lba(), &gpt.header(true))?;
        let mut mbr = [0u8; SECTOR];
        gpt.protective_mbr(&mut mbr);
        self.disks.write(disk, 0, &mbr)
    }

    fn new_table(&mut self, disk: usize) -> Result<(), i64> {
        self.editable(disk)?;
        let l = &self.layouts[disk];
        let has_parts = l.items[..l.count].iter().any(|i| i.kind != stg::KIND_FREE);
        if l.table != Table::None || has_parts {
            println!("storaged: refused: disk {} is not empty", disk + 1);
            return Err(EPERM);
        }
        let sectors = l.sectors;
        scratch().gpt.reset(sectors, random_guid()).map_err(|_| ENOSPC)?;
        // Clear what may be left at both ends.
        self.disks.zero(disk, 0, 2 + ENTRY_SECTORS)?;
        self.disks.zero(disk, sectors - 1 - ENTRY_SECTORS, ENTRY_SECTORS + 1)?;
        self.store_gpt(disk)?;
        println!("storaged: new GPT on disk {} ({sectors} sectors)", disk + 1);
        Ok(())
    }

    fn create(&mut self, disk: usize, first: u64, sectors: u64, name: &str) -> Result<usize, i64> {
        self.editable(disk)?;
        let l = &self.layouts[disk];
        let area = l.items[..l.count]
            .iter()
            .find(|i| i.kind == stg::KIND_FREE && i.first == first)
            .copied()
            .ok_or(ENOENT)?;
        // Partitions start on 1 MiB boundaries.
        let start = first.div_ceil(2048) * 2048;
        let end = area.first + area.sectors;
        if start >= end {
            return Err(ENOSPC);
        }
        let count = if sectors == 0 { end - start } else { sectors.min(end - start) };
        let gpt = self.load_gpt(disk)?;
        let id = random_guid();
        let entry = gpt
            .add(Entry::new(Guid::BASIC_DATA, id, start, start + count - 1, name))
            .map_err(|_| ENOSPC)?;
        // Nothing old may look like a volume at its start.
        self.disks.zero(disk, start, 1)?;
        self.store_gpt(disk)?;
        println!(
            "storaged: created partition {} '{name}' on disk {}: sectors {start}..{}",
            entry + 1,
            disk + 1,
            start + count - 1
        );
        Ok(entry)
    }

    /// The GPT entry `entry` of the disk, after unmounting its volume.
    fn take_partition(
        &mut self,
        disk: usize,
        entry: usize,
    ) -> Result<(&'static mut Gpt, Entry), i64> {
        self.editable(disk)?;
        let gpt = self.load_gpt(disk)?;
        let part = *gpt.entries.get(entry).filter(|e| e.is_used()).ok_or(ENOENT)?;
        if let Some(slot) = self.volume_at(disk, part.first_lba) {
            self.unmount(slot);
        }
        Ok((gpt, part))
    }

    fn delete(&mut self, disk: usize, entry: usize) -> Result<(), i64> {
        let (gpt, part) = self.take_partition(disk, entry)?;
        gpt.remove(entry).map_err(|_| ENOENT)?;
        self.store_gpt(disk)?;
        println!(
            "storaged: deleted partition {} on disk {}: sectors {}..{}",
            entry + 1,
            disk + 1,
            part.first_lba,
            part.last_lba
        );
        Ok(())
    }

    fn format(&mut self, disk: usize, entry: usize, label: &str) -> Result<u32, i64> {
        let (_, part) = self.take_partition(disk, entry)?;
        let mut serial = [0u8; 4];
        syscall::random(&mut serial);
        let mut upper = [b' '; 11];
        for (u, c) in
            upper.iter_mut().zip(label.bytes().filter(|c| c.is_ascii_graphic() || *c == b' '))
        {
            *u = c.to_ascii_uppercase();
        }
        let opts = foddi_fatfmt::Options {
            sectors: part.sectors(),
            hidden: u32::try_from(part.first_lba).unwrap_or(u32::MAX),
            label: &upper,
            serial: u32::from_le_bytes(serial),
            cluster_sectors: 0,
        };
        let mut dev = Partition { disks: &mut self.disks, disk, start: part.first_lba };
        foddi_fatfmt::format(&mut dev, &opts).map_err(|e| match e {
            foddi_fatfmt::Error::BadSize => ENOSPC,
            foddi_fatfmt::Error::Io(e) => e,
        })?;
        println!(
            "storaged: formatted partition {} on disk {} as FAT32 '{}'",
            entry + 1,
            disk + 1,
            label
        );
        self.mount(disk, part.first_lba)
    }
}

fn stop(v: &Volume) {
    let _ = process::terminate(v.process, 0);
    let _ = ipc::cap_close(v.process);
    let _ = ipc::cap_close(v.endpoint);
}

fn volume_name(number: u32, out: &mut [u8; 8]) -> &str {
    out[..3].copy_from_slice(b"vol");
    let mut n = 3;
    if number >= 10 {
        out[n] = b'0' + (number / 10) as u8;
        n += 1;
    }
    out[n] = b'0' + (number % 10) as u8;
    n += 1;
    core::str::from_utf8(&out[..n]).unwrap_or("vol")
}

/// The disk a fixed mount (`disk`, `system`) lies on, if it has a volume.
fn mount_disk(name: &str, buf: u64) -> Option<usize> {
    let mut msg = Message::new(fs::VFS_LOOKUP);
    fs::pack_name(name, &mut msg).ok()?;
    ipc::call(VFS, &mut msg).ok()?;
    fs::check(&msg).ok()?;
    let client = msg.cap as Handle;
    let at = Mount::attach(client, buf).and_then(|mut m| m.location());
    let _ = ipc::mem_unmap(buf);
    let _ = ipc::cap_close(client);
    at.ok().flatten().map(|(disk, _)| disk)
}

/// One line about a disk's health, so failing disks show in the log.
fn log_health(disk: usize, health: Result<fs::Health, i64>) {
    let n = disk + 1;
    match health {
        Ok(h) if !h.monitored => println!("storaged: disk {n} health: not monitored"),
        Ok(h) => {
            let state = if h.failing { "FAILING" } else { "good" };
            let t = h.temperature.map_or(-1, |t| t as i32);
            let hours = h.power_on_hours.map_or(-1, |v| v as i64);
            let moved = h.reallocated.map_or(-1, |v| v as i64);
            println!(
                "storaged: disk {n} health: {state} (temperature {t} C, powered on {hours} h, {moved} sectors reallocated)"
            );
        }
        Err(e) => println!("storaged: disk {n} health: error {e}"),
    }
}

fn main() -> i32 {
    let mut disks = match Disks::open() {
        Ok(d) => d,
        Err(e) => {
            println!("storaged: no block driver: error {e}");
            return 1;
        }
    };
    // After a restart, the names of the previous run are taken: free them.
    for number in 1..=MAX_VOLUMES as u32 {
        let mut name = [0u8; 8];
        let mut msg = Message::new(fs::VFS_UNMOUNT);
        if fs::pack_name(volume_name(number, &mut name), &mut msg).is_ok() {
            let _ = ipc::call(VFS, &mut msg);
        }
    }
    let count = disks.info(0).map(|i| i.disks.min(MAX_DISKS)).unwrap_or(0);
    let system = mount_disk("disk", MOUNT_BUF).or_else(|| mount_disk("system", MOUNT_BUF));
    // SAFETY: the only reference to LAYOUTS, taken once (single thread).
    let layouts = unsafe { &mut *core::ptr::addr_of_mut!(LAYOUTS) };
    let mut s = State { disks, count, system, layouts, volumes: [None; MAX_VOLUMES] };
    s.scan();
    match system {
        Some(d) => println!("storaged: ready, {count} disk(s), system on disk {}", d + 1),
        None => println!("storaged: ready, {count} disk(s)"),
    }
    for disk in 0..count {
        log_health(disk, s.disks.health(disk));
    }

    let mut msg = Message::new(0);
    let Ok(mut token) = ipc::recv(ENDPOINT, &mut msg) else { return 1 };
    loop {
        let mut reply = Message::new(0);
        let disk = msg.data[0] as usize;
        let mut buf = [0u8; 32];
        let result: Result<(), i64> = match msg.label {
            stg::STG_DISKS => {
                reply.data[0] = s.count as u64;
                Ok(())
            }
            stg::STG_DISK if disk < s.count => s.disks.info(disk).map(|info| {
                let l = &s.layouts[disk];
                reply.data[0] = info.sectors;
                reply.data[1] = match l.table {
                    Table::Gpt => stg::DISK_GPT,
                    Table::Mbr => stg::DISK_MBR,
                    Table::None => 0,
                } | if l.system { stg::DISK_SYSTEM } else { 0 };
                let mut words = [0u64; 4];
                let model = info.model();
                let mut raw = [0u8; 32];
                raw[..model.len().min(32)]
                    .copy_from_slice(&model.as_bytes()[..model.len().min(32)]);
                for (w, c) in words.iter_mut().zip(raw.chunks_exact(8)) {
                    *w = u64::from_le_bytes(c.try_into().unwrap());
                }
                reply.data[2..6].copy_from_slice(&words);
            }),
            stg::STG_ITEM if disk < s.count => {
                let l = &s.layouts[disk];
                match l.items[..l.count].get(msg.data[1] as usize) {
                    Some(item) => {
                        item.encode(&mut reply);
                        Ok(())
                    }
                    None => Err(ENOENT),
                }
            }
            stg::STG_HEALTH if disk < s.count => s.disks.health(disk).map(|h| h.encode(&mut reply)),
            stg::STG_NEW_TABLE => s.new_table(disk),
            stg::STG_CREATE => {
                let name = text(&msg.data[3..6], &mut buf);
                let name = if name.is_empty() { "Data" } else { name };
                s.create(disk, msg.data[1], msg.data[2], name).map(|e| reply.data[0] = e as u64)
            }
            stg::STG_DELETE => s.delete(disk, msg.data[1] as usize),
            stg::STG_FORMAT => {
                let label = text(&msg.data[3..6], &mut buf);
                s.format(disk, msg.data[1] as usize, label).map(|n| reply.data[0] = n as u64)
            }
            _ => Err(EINVAL),
        };
        if matches!(
            msg.label,
            stg::STG_NEW_TABLE | stg::STG_CREATE | stg::STG_DELETE | stg::STG_FORMAT
        ) {
            s.scan();
        }
        if let Err(e) = result {
            reply = Message::new(e as u64);
        }
        let _ = ipc::reply(token, &reply);
        match ipc::recv(ENDPOINT, &mut msg) {
            Ok(t) => token = t,
            Err(_) => return 1,
        }
    }
}
