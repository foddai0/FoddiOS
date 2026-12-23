//! `storaged`: disk management (ADR-0024, protocol in `docs/abi/storage.md`).
//!
//! It lists the disks of the block driver and their partitions, creates
//! and deletes GPT partitions, formats them as FAT32 or FoddiFS (ADR-0091),
//! and mounts the volumes of every disk but the system one: for each it
//! starts a `fat` or `foddifs` server bound to that partition and registers
//! it with vfs as `/volN`. A volume never changes filesystem unless a
//! client asks to format it. NTFS volumes (Windows disks, ADR-0108) get an
//! `ntfs` server, which only reads; they are mounted from the system disk
//! and the USB disk too, whose other volumes are served as `/disk`,
//! `/system` and `/usb`.
//!
//! The disk FoddiOS runs from (the one holding `/disk` or `/system`) is
//! never changed, and MBR disks are only listed. Every change is logged.
//!
//! Capabilities: 0 = the storaged endpoint (receive), 1 = the block
//! endpoint (send + grant, unbadged: each volume's fat gets a badge of its
//! own), 2 = vfs (send, badged as storaged's), 3 = the USB disk's block
//! endpoint (send, storaged's badge), 4 = the same (send + grant, unbadged,
//! for the volumes).

#![no_std]
#![no_main]

extern crate alloc;

mod layout;

use foddi_part::{ENTRY_SECTORS, ENTRY_SIZE, Entry, Gpt, Guid, MAX_ENTRIES, SECTOR, mirror};
use layout::{Layout, Table};
use libfoddi::fs::{self, BUF_SIZE, Mount};
use libfoddi::ipc::{self, Handle, Message, rights};
use libfoddi::println;
use libfoddi::process::{self, Grant};
use libfoddi::storage as stg;
use libfoddi::syscall::{self, EINVAL, EIO, ENODEV, ENOENT, ENOSPC, EPERM};

libfoddi::entry!(main);
libfoddi::heap!();

const ENDPOINT: Handle = 0;
const BLOCK: Handle = 1;
const VFS: Handle = 2;
/// The USB disk's block endpoint (xhci), under storaged's own badge.
const USB_BLOCK: Handle = 3;
/// The same endpoint, to give each volume on it a badge of its own.
const USB_VOLUMES: Handle = 4;

const MAX_DISKS: usize = 16;
const MAX_VOLUMES: usize = 15;
/// Block badges: storaged's own, then one per volume slot (the installer
/// uses 0x10-0x12, init 1 and 2).
const BADGE_SELF: u64 = 0x20;
const BADGE_VOLUME: u64 = 0x21;
/// Badges of the mirror servers (one per volume slot).
const BADGE_MIRROR: u64 = 0x40;

const BLK_BUF: u64 = 0x1000_0000;
const MOUNT_BUF: u64 = 0x2000_0000;
/// The system volume's connection (kept for maintenance and usage).
const SYSTEM_BUF: u64 = 0x2800_0000;
/// Maintenance connections to the volumes, one window per slot.
const MAINT_BUF: u64 = 0x3000_0000;
const MAINT_WINDOW: u64 = 0x10_0000;
/// The badge storaged's maintenance connections use on a volume.
const BADGE_MAINT: u64 = 2;

/// The block driver, through our shared buffer.
pub struct Disks {
    block: Handle,
    buf: &'static mut [u8],
    selected: usize,
    /// The block driver's disks; a USB disk, when there is one, comes
    /// after them.
    fixed: usize,
    /// The USB driver, if storaged could attach to it.
    usb: Option<Handle>,
    /// The USB disk's size, while one is plugged in.
    usb_sectors: Option<u64>,
}

impl Disks {
    fn open() -> Result<Disks, i64> {
        let own = ipc::cap_mint(BLOCK, rights::SEND, BADGE_SELF)?;
        let mem = ipc::mem_create(BUF_SIZE as u64)?;
        ipc::mem_map(mem, BLK_BUF)?;
        let mut msg = Message::new(fs::BLK_ATTACH);
        msg.cap = mem as u64;
        // Without fixed disks storaged still runs: USB disks may come.
        let attached = ipc::call(own, &mut msg).is_ok() && fs::check(&msg).is_ok();
        let fixed = match attached {
            true => fs::disk_info(own).map(|i| i.disks).unwrap_or(0).min(MAX_DISKS - 1),
            false => 0,
        };
        // The USB driver shares the same buffer (one request at a time).
        let mut msg = Message::new(fs::BLK_ATTACH);
        msg.cap = mem as u64;
        let usb = (ipc::call(USB_BLOCK, &mut msg).is_ok() && fs::check(&msg).is_ok())
            .then_some(USB_BLOCK);
        // SAFETY: mapped just above, writable, BUF_SIZE bytes, used only here.
        let buf = unsafe { core::slice::from_raw_parts_mut(BLK_BUF as *mut u8, BUF_SIZE) };
        let mut disks = Disks { block: own, buf, selected: 0, fixed, usb, usb_sectors: None };
        disks.usb_changed();
        Ok(disks)
    }

    /// All disks, the USB disk included.
    fn count(&self) -> usize {
        self.fixed + self.usb_sectors.is_some() as usize
    }

    fn removable(&self, disk: usize) -> bool {
        disk == self.fixed && self.usb_sectors.is_some()
    }

    /// Asks the USB driver for its disk; true when it came, went or
    /// changed size.
    fn usb_changed(&mut self) -> bool {
        let Some(usb) = self.usb else { return false };
        let now = fs::disk_info(usb).ok().map(|i| i.sectors).filter(|&s| s > 0);
        let changed = now != self.usb_sectors;
        self.usb_sectors = now;
        changed
    }

    /// The endpoint that serves `disk`, made to point at it.
    fn select(&mut self, disk: usize) -> Result<Handle, i64> {
        if self.removable(disk) {
            return self.usb.ok_or(ENODEV);
        }
        if disk >= self.fixed {
            return Err(ENODEV);
        }
        if self.selected != disk {
            fs::disk_select(self.block, disk)?;
            self.selected = disk;
        }
        Ok(self.block)
    }

    fn info(&mut self, disk: usize) -> Result<fs::DiskInfo, i64> {
        let block = self.select(disk)?;
        fs::disk_info(block)
    }

    /// The disk's health; a driver without self-monitoring gives an
    /// unmonitored report.
    fn health(&mut self, disk: usize) -> Result<fs::Health, i64> {
        let block = self.select(disk)?;
        match fs::disk_health(block) {
            Err(EINVAL) => Ok(fs::Health::default()),
            r => r,
        }
    }

    /// The disk's reads and writes since its driver started.
    fn io(&mut self, disk: usize) -> Result<fs::IoStats, i64> {
        let block = self.select(disk)?;
        fs::disk_stats(block)
    }

    /// Reads `count` sectors (at most a buffer) of `disk` at `lba`.
    pub fn read(&mut self, disk: usize, lba: u64, count: usize) -> Result<&[u8], i64> {
        let block = self.select(disk)?;
        let mut msg = Message::new(fs::BLK_READ);
        msg.data[0] = lba;
        msg.data[1] = count as u64;
        ipc::call(block, &mut msg)?;
        fs::check(&msg)?;
        Ok(&self.buf[..count * SECTOR])
    }

    fn write(&mut self, disk: usize, lba: u64, data: &[u8]) -> Result<(), i64> {
        let block = self.select(disk)?;
        for (i, chunk) in data.chunks(BUF_SIZE).enumerate() {
            if !chunk.len().is_multiple_of(SECTOR) {
                return Err(EINVAL);
            }
            self.buf[..chunk.len()].copy_from_slice(chunk);
            let mut msg = Message::new(fs::BLK_WRITE);
            msg.data[0] = lba + (i * BUF_SIZE / SECTOR) as u64;
            msg.data[1] = (chunk.len() / SECTOR) as u64;
            ipc::call(block, &mut msg)?;
            fs::check(&msg)?;
        }
        Ok(())
    }

    /// Makes the writes to `disk` so far permanent (its cache is emptied).
    fn flush(&mut self, disk: usize) -> Result<(), i64> {
        let block = self.select(disk)?;
        fs::disk_flush(block)
    }

    fn zero(&mut self, disk: usize, mut lba: u64, mut count: u64) -> Result<(), i64> {
        let block = self.select(disk)?;
        self.buf.fill(0);
        let per = (BUF_SIZE / SECTOR) as u64;
        while count > 0 {
            let n = count.min(per);
            let mut msg = Message::new(fs::BLK_WRITE);
            msg.data[0] = lba;
            msg.data[1] = n;
            ipc::call(block, &mut msg)?;
            fs::check(&msg)?;
            lba += n;
            count -= n;
        }
        Ok(())
    }
}

/// The filesystems a volume can have.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Filesystem {
    Fat32,
    FoddiFs,
    /// Read only: it cannot be asked for in a format request.
    Ntfs,
}

impl Filesystem {
    /// From the word of a format request.
    fn from_word(word: u64) -> Result<Filesystem, i64> {
        match word {
            stg::FORMAT_FAT32 => Ok(Filesystem::Fat32),
            stg::FORMAT_FODDIFS => Ok(Filesystem::FoddiFs),
            _ => Err(EINVAL),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Filesystem::Fat32 => "FAT32",
            Filesystem::FoddiFs => "FoddiFS",
            Filesystem::Ntfs => "NTFS",
        }
    }
}

const PER_BLOCK: u64 = (foddi_foddifs::BLOCK / SECTOR) as u64;

/// Where a volume is made, seen by the formatters: a partition, or both
/// halves of a mirror.
struct Target<'a> {
    disks: &'a mut Disks,
    /// (disk, first sector) of each copy.
    copies: &'a [(usize, u64)],
    sectors: u64,
}

impl foddi_fatfmt::Sectors for Target<'_> {
    type Error = i64;
    fn write(&mut self, lba: u64, data: &[u8]) -> Result<(), i64> {
        for &(disk, start) in self.copies {
            self.disks.write(disk, start + lba, data)?;
        }
        Ok(())
    }

    fn zero(&mut self, lba: u64, count: u64) -> Result<(), i64> {
        for &(disk, start) in self.copies {
            self.disks.zero(disk, start + lba, count)?;
        }
        Ok(())
    }
}

impl foddi_foddifs::Device for Target<'_> {
    fn blocks(&self) -> u64 {
        self.sectors / PER_BLOCK
    }

    fn read(&mut self, block: u64, out: &mut [u8]) -> Result<(), foddi_foddifs::Error> {
        let (disk, start) = self.copies[0];
        for (i, part) in out.chunks_mut(BUF_SIZE).enumerate() {
            let lba = start + block * PER_BLOCK + (i * BUF_SIZE / SECTOR) as u64;
            let got = self.disks.read(disk, lba, part.len() / SECTOR);
            part.copy_from_slice(got.map_err(|_| foddi_foddifs::Error::Io)?);
        }
        Ok(())
    }

    fn write(&mut self, block: u64, data: &[u8]) -> Result<(), foddi_foddifs::Error> {
        foddi_fatfmt::Sectors::write(self, block * PER_BLOCK, data)
            .map_err(|_| foddi_foddifs::Error::Io)
    }

    fn flush(&mut self) -> Result<(), foddi_foddifs::Error> {
        for &(disk, _) in self.copies {
            self.disks.flush(disk).map_err(|_| foddi_foddifs::Error::Io)?;
        }
        Ok(())
    }
}

impl Target<'_> {
    /// Makes an empty `kind` volume, `hidden` sectors after the start of
    /// its disk.
    fn format(mut self, kind: Filesystem, hidden: u64, label: &str) -> Result<(), i64> {
        let mut random = [0u8; 32];
        syscall::random(&mut random);
        if kind == Filesystem::FoddiFs {
            let time = syscall::time_now_ms() as i64;
            return match foddi_foddifs::Volume::format(self, random, label, time) {
                Ok(_) => Ok(()),
                Err(foddi_foddifs::Error::Invalid) => Err(ENOSPC),
                Err(_) => Err(EIO),
            };
        }
        // What a FoddiFS volume here was known by.
        foddi_fatfmt::Sectors::zero(&mut self, 0, 2 * PER_BLOCK)?;
        let opts = foddi_fatfmt::Options {
            sectors: self.sectors,
            hidden: u32::try_from(hidden).unwrap_or(u32::MAX),
            label: &label_bytes(label),
            serial: u32::from_le_bytes([random[0], random[1], random[2], random[3]]),
            cluster_sectors: 0,
        };
        foddi_fatfmt::format(&mut self, &opts).map_err(|e| match e {
            foddi_fatfmt::Error::BadSize => ENOSPC,
            foddi_fatfmt::Error::Io(e) => e,
        })?;
        for &(disk, _) in self.copies {
            self.disks.flush(disk)?;
        }
        Ok(())
    }
}

/// A volume storaged serves: where it is and the `fat` or `foddifs` server
/// behind it.
/// A mirrored volume is found by either member's partition and has a
/// `mirror` server between that one and the disks.
#[derive(Clone, Copy)]
struct Volume {
    disk: usize,
    first: u64,
    /// The other member of a mirror.
    other: Option<(usize, u64)>,
    number: u32,
    process: Handle,
    endpoint: Handle,
    /// A mirror's server.
    mirror: Option<MirrorRef>,
}

/// The `mirror` server of a mirrored volume and where its members are
/// (`NOWHERE` for a member that was never found).
#[derive(Clone, Copy)]
struct MirrorRef {
    process: Handle,
    endpoint: Handle,
    members: [(usize, u64); 2],
}

const NOWHERE: (usize, u64) = (usize::MAX, 0);

// Requests of the `mirror` server (see its documentation).
const MIRROR_FAIL: u64 = 0x100;
const MIRROR_STATUS: u64 = 0x101;
const MIRROR_ADD: u64 = 0x102;
const PACER: u64 = 1 << 63;

impl Volume {
    fn at(&self, disk: usize, first: u64) -> bool {
        (self.disk, self.first) == (disk, first) || self.other == Some((disk, first))
    }
}

/// A mirror member found on a disk: (disk, partition's first sector, its
/// header).
type Found = (usize, u64, mirror::Header);

struct State {
    disks: Disks,
    count: usize,
    /// The disk FoddiOS runs from, if known.
    system: Option<usize>,
    layouts: &'static mut [Layout; MAX_DISKS],
    volumes: [Option<Volume>; MAX_VOLUMES],
    alerts: Alerts,
    /// The system's data volume (`/disk`) and where it starts.
    system_volume: Option<Mount>,
    system_first: Option<u64>,
    /// Maintenance connections, by volume slot.
    maint: [Option<Mount>; MAX_VOLUMES],
    /// Disks prepared for removal (a bit per disk).
    ejected: u64,
}

/// Disk health alerts: what the last check found and who wants to know.
struct Alerts {
    now: stg::Alerts,
    /// The watchers' notifications and bits, by slot ([`stg::STG_WATCH`]).
    watchers: [Option<(Handle, u64)>; WATCHERS],
    /// Grows each time a disk comes or goes.
    disks_generation: u64,
    /// Verdicts set by the test program ([`stg::STG_TEST_HEALTH`]).
    forced: [Option<stg::Verdict>; MAX_DISKS],
}

/// How often the disks' self-monitoring is read again: every 6 hours.
const HEALTH_PERIOD_MS: u64 = 6 * 3600 * 1000;
/// The timers' bits on storaged's own notification.
const HEALTH_TIMER: u64 = 1;
const USB_TIMER: u64 = 2;
/// How often the USB driver is asked whether a disk came or went.
const USB_PERIOD_MS: u64 = 2000;
/// Watcher slots: 0 the desktop shell, 1 Settings, 2 and 3 spare.
const WATCHERS: usize = 4;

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
    /// Reads every disk's layout again and mounts the volumes that
    /// are not mounted yet.
    fn scan(&mut self) {
        for disk in 0..self.count {
            let sectors = self.disks.info(disk).map(|i| i.sectors).unwrap_or(0);
            let mut l = layout::read(&mut self.disks, disk, sectors);
            l.system = self.system == Some(disk);
            l.removable = self.disks.removable(disk);
            self.layouts[disk] = l;
        }
        for disk in 0..self.count {
            // An ejected disk's volumes stay unmounted.
            if self.ejected & 1 << disk != 0 {
                continue;
            }
            // Their FAT32 volumes are served elsewhere (/disk, /system,
            // /usb); only Windows volumes are mounted from here.
            let served = self.layouts[disk].system || self.layouts[disk].removable;
            for i in 0..self.layouts[disk].count {
                let item = self.layouts[disk].items[i];
                let kind = match item.kind {
                    stg::KIND_FAT32 => Filesystem::Fat32,
                    stg::KIND_FODDIFS => Filesystem::FoddiFs,
                    stg::KIND_NTFS => Filesystem::Ntfs,
                    _ => continue,
                };
                if served && kind != Filesystem::Ntfs {
                    continue;
                }
                if self.volume_at(disk, item.first).is_none() {
                    let _ = self.mount(disk, item.first, item.sectors, kind);
                }
            }
        }
        self.assemble();
        self.mark_mounted();
    }

    fn mark_mounted(&mut self) {
        for disk in 0..self.count {
            let l = &mut self.layouts[disk];
            for item in l.items[..l.count].iter_mut() {
                item.flags &=
                    !(stg::ITEM_MOUNTED | stg::ITEM_DEGRADED | stg::ITEM_SYNCING | stg::ITEM_OUT);
                item.volume = 0;
                if (l.system || l.removable) && item.kind == stg::KIND_FAT32 {
                    // Served as /disk, /system or /usb.
                    item.flags |= stg::ITEM_MOUNTED;
                    if l.system && self.system_first == Some(item.first) {
                        item.flags |= stg::ITEM_SYSTEM_VOLUME;
                    }
                }
                let found = self.volumes.iter().flatten().find(|v| v.at(disk, item.first));
                if let Some(v) = found {
                    item.flags |= stg::ITEM_MOUNTED;
                    item.volume = v.number;
                    if let Some(m) = v.mirror {
                        let (working, _) = mirror_status(&m);
                        let filling = working >> 2 & 3;
                        if working & 3 != 3 || filling != 0 {
                            item.flags |= stg::ITEM_DEGRADED;
                        }
                        let k = m.members.iter().position(|&p| p == (disk, item.first));
                        if k.is_some_and(|k| filling & (1 << k) != 0) {
                            item.flags |= stg::ITEM_SYNCING;
                        }
                        if k.is_some_and(|k| working & (1 << k) == 0) {
                            item.flags |= stg::ITEM_OUT;
                        }
                    }
                }
            }
        }
    }

    fn volume_at(&self, disk: usize, first: u64) -> Option<usize> {
        self.volumes.iter().position(|v| v.is_some_and(|v| v.at(disk, first)))
    }

    /// Starts a server for the volume at `first` on `disk` and mounts it as
    /// `/volN`.
    fn mount(
        &mut self,
        disk: usize,
        first: u64,
        sectors: u64,
        kind: Filesystem,
    ) -> Result<u32, i64> {
        let slot = self.volumes.iter().position(Option::is_none).ok_or(ENOSPC)?;
        let number = (1..=MAX_VOLUMES as u32)
            .find(|n| !self.volumes.iter().flatten().any(|v| v.number == *n))
            .ok_or(ENOSPC)?;
        // The USB driver has one disk: 0 says so to the server.
        let (from, number_on_driver) = match self.disks.removable(disk) {
            true => (USB_VOLUMES, 0),
            false => (BLOCK, disk as u64 + 1),
        };
        let blk = ipc::cap_mint(from, rights::SEND | rights::GRANT, BADGE_VOLUME + slot as u64)?;
        let volume =
            Volume { disk, first, other: None, number, process: 0, endpoint: 0, mirror: None };
        self.start_volume(slot, volume, blk, kind, [number_on_driver, first, sectors])
    }

    /// Starts the server of a `kind` volume on the block device `blk` (the
    /// disk from 1, the volume's first sector and its sectors in `at`),
    /// checks it, and registers it with vfs.
    fn start_volume(
        &mut self,
        slot: usize,
        mut volume: Volume,
        blk: Handle,
        kind: Filesystem,
        at: [u64; 3],
    ) -> Result<u32, i64> {
        let (disk, first, number) = (volume.disk, volume.first, volume.number);
        let endpoint = match ipc::endpoint_create() {
            Ok(e) => e,
            Err(e) => {
                let _ = ipc::cap_close(blk);
                stop(&volume);
                return Err(e);
            }
        };
        let grants = [Grant::only(endpoint, rights::RECV), Grant::only(blk, rights::SEND)];
        let spawned = match kind {
            Filesystem::Fat32 => process::spawn("fat", &grants, [3, at[0], at[1], 0]),
            Filesystem::FoddiFs => process::spawn("foddifs", &grants, [at[0], at[1], at[2], 0]),
            Filesystem::Ntfs => process::spawn("ntfs", &grants, [at[0], at[1], at[2], 0]),
        };
        let _ = ipc::cap_close(blk);
        match spawned {
            Ok(p) => volume.process = p,
            Err(e) => {
                let _ = ipc::cap_close(endpoint);
                stop(&volume);
                return Err(e);
            }
        }
        volume.endpoint = endpoint;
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

    /// Starts the mirrors whose members are on the disks and not served
    /// yet. When the members disagree, the one with the higher generation
    /// wins; a member its partner recorded as failed stays out.
    fn assemble(&mut self) {
        let mut found: [Option<Found>; 8] = [None; 8];
        let mut n = 0;
        for disk in 0..self.count {
            if self.layouts[disk].system || self.layouts[disk].removable {
                continue;
            }
            for i in 0..self.layouts[disk].count {
                let item = self.layouts[disk].items[i];
                if item.kind != stg::KIND_MIRROR || self.volume_at(disk, item.first).is_some() {
                    continue;
                }
                let header = self.disks.read(disk, item.first, 1).ok().map(mirror::Header::decode);
                if let (Some(Ok(h)), true) = (header, n < found.len()) {
                    found[n] = Some((disk, item.first, h));
                    n += 1;
                }
            }
        }
        for i in 0..n {
            let Some((disk, first, h)) = found[i].take() else { continue };
            let mut members: [Option<Found>; 2] = [None, None];
            if (h.member as usize) < 2 {
                members[h.member as usize] = Some((disk, first, h));
            }
            for other in found[i + 1..n].iter_mut() {
                if other.is_some_and(|o| o.2.mirror == h.mirror)
                    && let Some(o) = other.take()
                    && (o.2.member as usize) < 2
                {
                    members[o.2.member as usize] = Some(o);
                }
            }
            let newest = members.iter().flatten().map(|m| m.2.generation).max().unwrap_or(0);
            let mut present = 0u64;
            for (k, m) in members.iter().enumerate() {
                let Some(m) = m else { continue };
                let dropped = members.iter().flatten().any(|o| {
                    o.2.generation == newest
                        && o.2.state == mirror::State::Degraded { missing: k as u32 }
                });
                if m.2.generation == newest && !dropped {
                    present |= 1 << k;
                }
            }
            let mut filling = 0u64;
            for (k, m) in members.iter().enumerate() {
                if present & (1 << k) != 0
                    && m.is_some_and(|m| matches!(m.2.state, mirror::State::Resyncing { .. }))
                {
                    filling |= 1 << k;
                }
            }
            if filling == present {
                // No complete copy to fill from.
                present = 0;
            }
            if present != 0 {
                let _ = self.start_mirror(&members, present, filling);
            }
        }
    }

    /// Starts a `mirror` server for the members in `present` and mounts
    /// the volume it serves.
    fn start_mirror(
        &mut self,
        members: &[Option<Found>; 2],
        present: u64,
        filling: u64,
    ) -> Result<u32, i64> {
        let slot = self.volumes.iter().position(Option::is_none).ok_or(ENOSPC)?;
        let number = (1..=MAX_VOLUMES as u32)
            .find(|n| !self.volumes.iter().flatten().any(|v| v.number == *n))
            .ok_or(ENOSPC)?;
        let at = |k: usize| members[k].map_or((0, 0), |m| (m.0, m.1));
        let sectors = members.iter().flatten().map(|m| m.2.sectors).min().unwrap_or(0);
        let (main, other) = if present & 1 != 0 { (at(0), at(1)) } else { (at(1), at(0)) };
        let endpoint = ipc::endpoint_create()?;
        let blk = ipc::cap_mint(BLOCK, rights::SEND | rights::GRANT, BADGE_MIRROR + slot as u64)?;
        let grants = [Grant::only(endpoint, rights::RECV), Grant::only(blk, rights::SEND)];
        let args = [
            at(0).0 as u64 | (at(1).0 as u64) << 8 | present << 16 | filling << 18,
            at(0).1,
            at(1).1,
            sectors,
        ];
        let spawned = process::spawn("mirror", &grants, args);
        let _ = ipc::cap_close(blk);
        let process = match spawned {
            Ok(p) => p,
            Err(e) => {
                let _ = ipc::cap_close(endpoint);
                return Err(e);
            }
        };
        let both = present == 3;
        let volume = Volume {
            disk: main.0,
            first: main.1,
            other: members.iter().flatten().count().eq(&2).then_some(other),
            number,
            process: 0,
            endpoint: 0,
            mirror: Some(MirrorRef {
                process,
                endpoint,
                members: [
                    members[0].map_or(NOWHERE, |m| (m.0, m.1)),
                    members[1].map_or(NOWHERE, |m| (m.0, m.1)),
                ],
            }),
        };
        let start =
            self.disks.read(main.0, main.1 + mirror::DATA_OFFSET, foddi_foddifs::PROBE_SECTORS)?;
        let kind = match foddi_foddifs::find(start) {
            Some(_) => Filesystem::FoddiFs,
            None => Filesystem::Fat32,
        };
        let volume_blk = ipc::cap_mint(endpoint, rights::SEND | rights::GRANT, 1)?;
        let n = self.start_volume(slot, volume, volume_blk, kind, [1, 0, sectors])?;
        if filling != 0 {
            start_pacer(endpoint)?;
            println!("storaged: mirror /vol{n}: copying onto its second disk");
        }
        if both {
            println!(
                "storaged: mirror on disks {} and {} mounted as /vol{n}",
                at(0).0 + 1,
                at(1).0 + 1
            );
        } else {
            println!(
                "storaged: mirror on disk {} mounted as /vol{n}, DEGRADED (one disk missing)",
                main.0 + 1
            );
        }
        Ok(n)
    }

    /// The mirrored volume one of whose members is GPT entry `entry` of
    /// `disk`, with the member's index.
    fn mirror_of(&self, disk: usize, entry: usize) -> Result<(usize, usize), i64> {
        let l = self.layouts.get(disk).ok_or(EINVAL)?;
        let item = l.items[..l.count]
            .iter()
            .find(|i| i.kind == stg::KIND_MIRROR && i.entry == entry)
            .ok_or(ENOENT)?;
        self.volumes
            .iter()
            .enumerate()
            .find_map(|(slot, v)| {
                let m = v.as_ref()?.mirror?;
                let k = m.members.iter().position(|&p| p == (disk, item.first))?;
                Some((slot, k))
            })
            .ok_or(ENOENT)
    }

    /// Takes a member out of its mirror (to replace its disk): the
    /// mirror goes on with the other one.
    fn mirror_detach(&mut self, disk: usize, entry: usize) -> Result<(), i64> {
        self.editable(disk)?;
        let (slot, k) = self.mirror_of(disk, entry)?;
        let m = self.volumes[slot].and_then(|v| v.mirror).ok_or(ENOENT)?;
        let mut msg = Message::new(MIRROR_FAIL);
        msg.data[0] = k as u64;
        ipc::call(m.endpoint, &mut msg)?;
        fs::check(&msg)?;
        println!("storaged: member {} of the mirror taken out (disk {})", k + 1, disk + 1);
        Ok(())
    }

    /// Puts a member back into its mirror and starts copying into it.
    fn mirror_repair(&mut self, disk: usize, entry: usize) -> Result<(), i64> {
        self.editable(disk)?;
        let (slot, k) = self.mirror_of(disk, entry)?;
        let m = self.volumes[slot].and_then(|v| v.mirror).ok_or(ENOENT)?;
        let (disk, first) = m.members[k];
        let mut msg = Message::new(MIRROR_ADD);
        msg.data[0] = k as u64;
        msg.data[1] = disk as u64;
        msg.data[2] = first;
        ipc::call(m.endpoint, &mut msg)?;
        fs::check(&msg)?;
        start_pacer(m.endpoint)?;
        println!("storaged: repairing the mirror: copying onto disk {}", disk + 1);
        Ok(())
    }

    /// Makes a mirrored volume from the largest free area of disks `a` and
    /// `b` (ADR-0025), formats it and mounts it.
    fn make_mirror(
        &mut self,
        a: usize,
        b: usize,
        label: &str,
        kind: Filesystem,
    ) -> Result<u32, i64> {
        self.editable(a)?;
        self.editable(b)?;
        // A mirror half that can be pulled out at any time is no mirror.
        if a == b || self.layouts[a].removable || self.layouts[b].removable {
            return Err(EINVAL);
        }
        // The largest free area of each disk, from a 1 MiB boundary.
        let area = |l: &Layout| {
            l.items[..l.count]
                .iter()
                .filter(|i| i.kind == stg::KIND_FREE)
                .map(|i| {
                    let start = i.first.div_ceil(2048) * 2048;
                    (start, (i.first + i.sectors).saturating_sub(start))
                })
                .max_by_key(|&(_, n)| n)
        };
        let (Some((sa, na)), Some((sb, nb))) = (area(&self.layouts[a]), area(&self.layouts[b]))
        else {
            return Err(ENOSPC);
        };
        let size = na.min(nb) / 2048 * 2048;
        if size < 2 * 2048 {
            return Err(ENOSPC);
        }
        let id = random_guid();
        let data = mirror::Header::data_sectors(size);
        for (k, disk, start) in [(0u32, a, sa), (1, b, sb)] {
            let gpt = self.load_gpt(disk)?;
            gpt.add(Entry::new(
                mirror::MEMBER,
                random_guid(),
                start,
                start + size - 1,
                "FoddiOS mirror",
            ))
            .map_err(|_| ENOSPC)?;
            self.store_gpt(disk)?;
            let header = mirror::Header {
                member: k,
                mirror: id,
                sectors: data,
                generation: 1,
                // Member 1 is filled from member 0 in the background, so
                // the copies match in unused sectors too.
                state: if k == 0 {
                    mirror::State::Clean
                } else {
                    mirror::State::Resyncing { next: 0 }
                },
            };
            self.disks.write(disk, start, &header.encode())?;
        }
        let members = [(a, sa + mirror::DATA_OFFSET), (b, sb + mirror::DATA_OFFSET)];
        let to = Target { disks: &mut self.disks, copies: &members, sectors: data };
        to.format(kind, 0, label)?;
        println!(
            "storaged: mirror '{label}' created on disks {} and {}: {data} sectors",
            a + 1,
            b + 1
        );
        self.scan();
        let slot = self.volume_at(a, sa).ok_or(EIO)?;
        Ok(self.volumes[slot].map_or(0, |v| v.number))
    }

    /// Unmounts the volume in `slot`: vfs forgets the name, then its server
    /// makes the last changes permanent and stops.
    fn unmount(&mut self, slot: usize) {
        let number = self.volumes[slot].map_or(0, |v| v.number);
        if number != 0
            && let Err(e) = self.volume_mount(number).and_then(|m| m.sync())
        {
            println!("storaged: the last changes of /vol{number} may be lost: error {e}");
        }
        if let Some(m) = self.maint[slot].take() {
            m.detach();
        }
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
        let l = &self.layouts[disk];
        if l.system {
            println!("storaged: refused: disk {} holds the running system", disk + 1);
            return Err(EPERM);
        }
        if l.removable && l.items[..l.count].iter().any(|i| i.kind == stg::KIND_FAT32) {
            println!("storaged: refused: disk {} is in use as /usb", disk + 1);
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
        self.disks.write(disk, 0, &mbr)?;
        self.disks.flush(disk)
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
        self.disks.zero(disk, start, 2 * PER_BLOCK)?;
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

    fn format(
        &mut self,
        disk: usize,
        entry: usize,
        label: &str,
        kind: Filesystem,
    ) -> Result<u32, i64> {
        let l = self.layouts.get(disk).ok_or(EINVAL)?;
        if l.items[..l.count].iter().any(|i| i.kind == stg::KIND_MIRROR && i.entry == entry) {
            // Formatting one member would break the mirror.
            return Err(EINVAL);
        }
        if l.removable && kind != Filesystem::Fat32 {
            // USB disks are served by their own `fat` as /usb.
            println!("storaged: refused: {} on a USB disk", kind.name());
            return Err(EINVAL);
        }
        let (_, part) = self.take_partition(disk, entry)?;
        let copies = [(disk, part.first_lba)];
        let to = Target { disks: &mut self.disks, copies: &copies, sectors: part.sectors() };
        to.format(kind, part.first_lba, label)?;
        println!(
            "storaged: formatted partition {} on disk {} as {} '{label}'",
            entry + 1,
            disk + 1,
            kind.name(),
        );
        if self.layouts[disk].removable {
            // The USB disk's own fat server finds the new volume (/usb).
            return Ok(0);
        }
        self.mount(disk, part.first_lba, part.sectors(), kind)
    }
}

fn stop(v: &Volume) {
    if v.process != 0 {
        let _ = process::terminate(v.process, 0);
        let _ = ipc::cap_close(v.process);
        let _ = ipc::cap_close(v.endpoint);
    }
    if let Some(m) = v.mirror {
        let _ = process::terminate(m.process, 0);
        let _ = ipc::cap_close(m.process);
        let _ = ipc::cap_close(m.endpoint);
    }
}

/// Starts a `mirror` process in pacer mode for the mirror at `endpoint`:
/// it sends copy steps until the member being filled is complete.
fn start_pacer(endpoint: Handle) -> Result<(), i64> {
    let pacer = ipc::cap_mint(endpoint, rights::SEND | rights::GRANT, 0x7ace)?;
    let spawned = process::spawn("mirror", &[Grant::only(pacer, rights::SEND)], [PACER, 0, 0, 0]);
    let _ = ipc::cap_close(pacer);
    let _ = ipc::cap_close(spawned?);
    Ok(())
}

/// A mirror server's members: bit K when member K works, bit K + 2 when
/// it is being filled; and the copy's progress.
fn mirror_status(m: &MirrorRef) -> (u64, u64) {
    let mut msg = Message::new(MIRROR_STATUS);
    match ipc::call(m.endpoint, &mut msg).and_then(|()| fs::check(&msg)) {
        Ok(()) => (msg.data[0], msg.data[1]),
        Err(_) => (0, 0),
    }
}

/// A FAT32 label: up to 11 ASCII characters, upper case, space padded.
fn label_bytes(label: &str) -> [u8; 11] {
    let mut upper = [b' '; 11];
    for (u, c) in upper.iter_mut().zip(label.bytes().filter(|c| c.is_ascii_graphic() || *c == b' '))
    {
        *u = c.to_ascii_uppercase();
    }
    upper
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

/// A lasting connection to a fixed mount (`disk`).
fn connect_mount(name: &str, buf: u64) -> Option<Mount> {
    let mut msg = Message::new(fs::VFS_LOOKUP);
    fs::pack_name(name, &mut msg).ok()?;
    ipc::call(VFS, &mut msg).ok()?;
    fs::check(&msg).ok()?;
    let client = msg.cap as Handle;
    match Mount::attach(client, buf) {
        Ok(m) => Some(m),
        Err(_) => {
            let _ = ipc::mem_unmap(buf);
            let _ = ipc::cap_close(client);
            None
        }
    }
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

impl State {
    /// A connection to volume `number` (0: the system's `/disk`) for
    /// maintenance and usage, made on first use.
    fn volume_mount(&mut self, number: u32) -> Result<&mut Mount, i64> {
        if number == 0 {
            return self.system_volume.as_mut().ok_or(ENOENT);
        }
        let slot = self
            .volumes
            .iter()
            .position(|v| v.is_some_and(|v| v.number == number))
            .ok_or(ENOENT)?;
        if self.maint[slot].is_none() {
            let v = self.volumes[slot].ok_or(ENOENT)?;
            let client = ipc::cap_mint(v.endpoint, fs::CLIENT_RIGHTS, BADGE_MAINT)?;
            let addr = MAINT_BUF + slot as u64 * MAINT_WINDOW;
            match Mount::attach(client, addr) {
                Ok(m) => self.maint[slot] = Some(m),
                Err(e) => {
                    let _ = ipc::mem_unmap(addr);
                    let _ = ipc::cap_close(client);
                    return Err(e);
                }
            }
        }
        self.maint[slot].as_mut().ok_or(ENOENT)
    }

    /// The volume numbers on `disk` (a mirror counts on both disks); the
    /// system volume is 0.
    fn volumes_on(&self, disk: usize, out: &mut [u32; MAX_VOLUMES + 1]) -> usize {
        let mut n = 0;
        if self.system == Some(disk) && self.system_volume.is_some() {
            out[n] = 0;
            n += 1;
        }
        for v in self.volumes.iter().flatten() {
            let mirror_here = v.mirror.is_some_and(|m| m.members.iter().any(|&(d, _)| d == disk));
            if (v.disk == disk || mirror_here) && n < out.len() {
                out[n] = v.number;
                n += 1;
            }
        }
        n
    }

    /// (total, free, volumes) in bytes over the volumes on `disk`.
    fn usage(&mut self, disk: usize) -> (u64, u64, u64) {
        let mut list = [0u32; MAX_VOLUMES + 1];
        let n = self.volumes_on(disk, &mut list);
        let (mut total, mut free, mut count) = (0, 0, 0);
        for &number in &list[..n] {
            if let Ok((t, f)) = self.volume_mount(number).and_then(|m| m.statfs()) {
                total += t;
                free += f;
                count += 1;
            }
        }
        (total, free, count)
    }

    fn identify(&mut self, disk: usize) -> Result<fs::Identity, i64> {
        if self.disks.removable(disk) {
            return Ok(fs::Identity { media: fs::Media::Usb, ..fs::Identity::default() });
        }
        let block = self.disks.select(disk)?;
        match fs::disk_identify(block) {
            Err(EINVAL) => Ok(fs::Identity::default()),
            r => r,
        }
    }

    /// Prepares `disk` for removal: its volumes are unmounted and stay so
    /// until `eject` is false. The system disk and mirror members refuse.
    fn eject(&mut self, disk: usize, eject: bool) -> Result<(), i64> {
        if disk >= self.count {
            return Err(EINVAL);
        }
        let l = &self.layouts[disk];
        if l.system {
            println!("storaged: refused: disk {} holds the running system", disk + 1);
            return Err(EPERM);
        }
        if !eject {
            self.ejected &= !(1 << disk);
            println!("storaged: disk {} in use again", disk + 1);
            return Ok(());
        }
        let in_mirror = self.volumes.iter().flatten().any(|v| {
            v.mirror.is_some() && (v.disk == disk || v.other.is_some_and(|(d, _)| d == disk))
        });
        if in_mirror {
            println!(
                "storaged: refused: disk {} holds a mirror member (take it out first)",
                disk + 1
            );
            return Err(EPERM);
        }
        for slot in 0..MAX_VOLUMES {
            if self.volumes[slot].is_some_and(|v| v.disk == disk) {
                self.unmount(slot);
            }
        }
        self.ejected |= 1 << disk;
        println!("storaged: disk {} can be removed safely", disk + 1);
        Ok(())
    }
}

/// One line about a disk's health, so failing disks show in the log.
impl State {
    /// The verdict on disk `disk`: forced by a test, else from its
    /// self-monitoring (a disk that cannot tell counts as good).
    fn verdict(&mut self, disk: usize) -> stg::Verdict {
        if let Some(v) = self.alerts.forced[disk] {
            return v;
        }
        match self.disks.health(disk) {
            Ok(h) if h.monitored => stg::verdict(&h),
            _ => stg::Verdict::Good,
        }
    }

    /// Reads every disk's health again; on a change, logs it and signals
    /// the watcher.
    fn check_health(&mut self) {
        let mut failing = 0;
        let mut attention = 0;
        for disk in 0..self.count {
            match self.verdict(disk) {
                stg::Verdict::Failing => failing |= 1 << disk,
                stg::Verdict::Attention => attention |= 1 << disk,
                stg::Verdict::Good => {}
            }
        }
        let a = &mut self.alerts;
        if (failing, attention) == (a.now.failing, a.now.attention) {
            return;
        }
        for disk in 0..self.count {
            let bit = 1u64 << disk;
            let (was, now) = (
                (a.now.failing & bit != 0, a.now.attention & bit != 0),
                (failing & bit != 0, attention & bit != 0),
            );
            if was != now {
                let state = match now {
                    (true, _) => "failing",
                    (_, true) => "needs attention",
                    _ => "good again",
                };
                println!("storaged: alert: disk {} {state}", disk + 1);
            }
        }
        a.now = stg::Alerts { failing, attention, generation: a.now.generation + 1, disks: 0 };
        self.signal_watchers();
    }

    fn log_usb(&self) {
        match self.disks.usb_sectors {
            Some(sectors) => println!(
                "storaged: USB disk connected as disk {}, {} MiB",
                self.count,
                sectors / 2048
            ),
            None => println!("storaged: USB disk removed"),
        }
    }

    fn signal_watchers(&self) {
        for &(n, bits) in self.alerts.watchers.iter().flatten() {
            let _ = ipc::notify_signal(n, bits);
        }
    }

    /// A USB disk came or went: lists the disks again and tells the
    /// watchers.
    fn usb_changed(&mut self) {
        // A disk that went (or came) is no longer ejected.
        self.ejected &= !(1 << self.disks.fixed);
        // What was mounted from the disk that was there.
        for slot in 0..MAX_VOLUMES {
            if self.volumes[slot].is_some_and(|v| v.disk == self.disks.fixed) {
                self.unmount(slot);
            }
        }
        self.count = self.disks.count().min(MAX_DISKS);
        self.log_usb();
        self.scan();
        self.alerts.disks_generation += 1;
        self.signal_watchers();
    }
}

/// One line per maintenance run on a volume.
fn log_maintenance(what: &str, number: u32, result: &Result<u64, i64>, unit: &str) {
    let mut name = [0u8; 8];
    let name = if number == 0 { "disk" } else { volume_name(number, &mut name) };
    match result {
        Ok(n) => println!("storaged: {what} of /{name}: {n} {unit}"),
        Err(e) => println!("storaged: {what} of /{name}: error {e}"),
    }
}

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
    let disks = match Disks::open() {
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
    let count = disks.count().min(MAX_DISKS);
    let system = mount_disk("disk", MOUNT_BUF).or_else(|| mount_disk("system", MOUNT_BUF));
    let mut system_volume = connect_mount("disk", SYSTEM_BUF);
    let system_first = system_volume
        .as_mut()
        .and_then(|m| m.location().ok().flatten())
        .filter(|&(d, _)| Some(d) == system)
        .map(|(_, first)| first);
    // SAFETY: the only reference to LAYOUTS, taken once (single thread).
    let layouts = unsafe { &mut *core::ptr::addr_of_mut!(LAYOUTS) };
    let alerts = Alerts {
        now: stg::Alerts::default(),
        watchers: [None; WATCHERS],
        disks_generation: 0,
        forced: [None; MAX_DISKS],
    };
    let mut s = State {
        disks,
        count,
        system,
        layouts,
        volumes: [None; MAX_VOLUMES],
        alerts,
        system_volume,
        system_first,
        maint: [const { None }; MAX_VOLUMES],
        ejected: 0,
    };
    s.scan();
    match system {
        Some(d) => println!("storaged: ready, {count} disk(s), system on disk {}", d + 1),
        None => println!("storaged: ready, {count} disk(s)"),
    }
    if s.disks.usb_sectors.is_some() {
        s.log_usb();
    }
    for disk in 0..count {
        log_health(disk, s.disks.health(disk));
    }
    s.check_health();
    // A timer on the endpoint reads the disks' health again now and then.
    let timer = ipc::notify_create().and_then(|n| ipc::notify_bind(ENDPOINT, n).map(|_| n));
    match timer {
        Ok(n) => {
            let _ = ipc::notify_after(n, HEALTH_TIMER, HEALTH_PERIOD_MS);
            if s.disks.usb.is_some() {
                let _ = ipc::notify_after(n, USB_TIMER, USB_PERIOD_MS);
            }
        }
        Err(e) => println!("storaged: no health timer: error {e}"),
    }

    let mut msg = Message::new(0);
    let Ok((mut token, mut badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
    loop {
        if msg.label == ipc::NOTIFICATION {
            let bits = msg.data[0];
            if bits & USB_TIMER != 0 {
                if s.disks.usb_changed() {
                    s.usb_changed();
                }
                if let Ok(n) = timer {
                    let _ = ipc::notify_after(n, USB_TIMER, USB_PERIOD_MS);
                }
            }
            if bits & HEALTH_TIMER != 0 {
                s.check_health();
                if let Ok(n) = timer {
                    let _ = ipc::notify_after(n, HEALTH_TIMER, HEALTH_PERIOD_MS);
                }
            }
            match ipc::recv_badged(ENDPOINT, &mut msg) {
                Ok((t, b)) => (token, badge) = (t, b),
                Err(_) => return 1,
            }
            continue;
        }
        let mut reply = Message::new(0);
        let disk = msg.data[0] as usize;
        let mut buf = [0u8; 32];
        let allowed = stg::right_needed(msg.label) & !stg::rights_of(badge) == 0;
        let result: Result<(), i64> = match msg.label {
            _ if !allowed => {
                println!("storaged: refused request {} from a limited client", msg.label);
                Err(EPERM)
            }
            stg::STG_DISKS => {
                reply.data[0] = s.count as u64;
                Ok(())
            }
            stg::STG_DISK if disk < s.count => s.disks.info(disk).map(|info| {
                // Mirror states change without a scan.
                s.mark_mounted();
                let l = &s.layouts[disk];
                reply.data[0] = info.sectors;
                reply.data[1] = match l.table {
                    Table::Gpt => stg::DISK_GPT,
                    Table::Mbr => stg::DISK_MBR,
                    Table::None => 0,
                } | if l.system { stg::DISK_SYSTEM } else { 0 }
                    | if l.removable { stg::DISK_REMOVABLE } else { 0 }
                    | if s.ejected & 1 << disk != 0 { stg::DISK_EJECTED } else { 0 };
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
            stg::STG_IO if disk < s.count => s.disks.io(disk).map(|io| io.encode(&mut reply)),
            stg::STG_HEALTH if disk < s.count => s.disks.health(disk).map(|mut h| {
                match s.alerts.forced[disk] {
                    Some(stg::Verdict::Failing) => h.failing = true,
                    Some(stg::Verdict::Attention) => {
                        h.pending = Some(h.pending.unwrap_or(0).max(1))
                    }
                    _ => {}
                }
                h.encode(&mut reply)
            }),
            stg::STG_WATCH if msg.cap != ipc::NO_CAP => {
                match s.alerts.watchers.get_mut(msg.data[1] as usize) {
                    Some(slot) => {
                        if let Some((old, _)) = slot.replace((msg.cap as Handle, msg.data[0])) {
                            let _ = ipc::cap_close(old);
                        }
                        Ok(())
                    }
                    None => {
                        let _ = ipc::cap_close(msg.cap as Handle);
                        Err(EINVAL)
                    }
                }
            }
            stg::STG_ALERTS => {
                let a = s.alerts.now;
                reply.data[..4].copy_from_slice(&[
                    a.failing,
                    a.attention,
                    a.generation,
                    s.alerts.disks_generation,
                ]);
                Ok(())
            }
            stg::STG_TEST_HEALTH if badge == stg::TEST_BADGE && disk < s.count => {
                s.alerts.forced[disk] = match msg.data[1] {
                    1 => Some(stg::Verdict::Failing),
                    2 => Some(stg::Verdict::Attention),
                    _ => None,
                };
                s.check_health();
                Ok(())
            }
            stg::STG_IDENTIFY if disk < s.count => s.identify(disk).map(|id| id.encode(&mut reply)),
            stg::STG_USAGE if disk < s.count => {
                let (total, free, n) = s.usage(disk);
                reply.data[..3].copy_from_slice(&[total, free, n]);
                Ok(())
            }
            stg::STG_VOLUME_SPACE => s
                .volume_mount(msg.data[0] as u32)
                .and_then(|m| m.statfs())
                .map(|(t, f)| reply.data[..2].copy_from_slice(&[t, f])),
            stg::STG_TRIM => {
                let number = msg.data[0] as u32;
                let r = s.volume_mount(number).and_then(|m| m.trim());
                log_maintenance("TRIM", number, &r.map(|n| n / 2048), "MiB");
                r.map(|n| reply.data[0] = n)
            }
            stg::STG_ANALYZE => {
                let number = msg.data[0] as u32;
                s.volume_mount(number).and_then(|m| m.fragmentation()).map(|f| {
                    f.encode(&mut reply);
                })
            }
            stg::STG_DEFRAG => {
                let number = msg.data[0] as u32;
                let r = s.volume_mount(number).and_then(|m| m.defrag_step(msg.data[1]));
                log_maintenance("defragmentation", number, &r.map(|st| st.moved), "files moved");
                r.map(|st| reply.data[..3].copy_from_slice(&[st.moved, st.left, st.no_room]))
            }
            stg::STG_EJECT => s.eject(disk, msg.data[1] != 0),
            stg::STG_MIRROR => {
                let label = text(&msg.data[3..6], &mut buf);
                let label = if label.is_empty() { "MIRROR" } else { label };
                Filesystem::from_word(msg.data[2])
                    .and_then(|kind| s.make_mirror(disk, msg.data[1] as usize, label, kind))
                    .map(|n| reply.data[0] = n as u64)
            }
            stg::STG_MIRROR_DETACH => s.mirror_detach(disk, msg.data[1] as usize),
            stg::STG_MIRROR_REPAIR => s.mirror_repair(disk, msg.data[1] as usize),
            stg::STG_NEW_TABLE => s.new_table(disk),
            stg::STG_CREATE => {
                let name = text(&msg.data[3..6], &mut buf);
                let name = if name.is_empty() { "Data" } else { name };
                s.create(disk, msg.data[1], msg.data[2], name).map(|e| reply.data[0] = e as u64)
            }
            stg::STG_DELETE => s.delete(disk, msg.data[1] as usize),
            stg::STG_FORMAT => {
                let label = text(&msg.data[3..6], &mut buf);
                Filesystem::from_word(msg.data[2])
                    .and_then(|kind| s.format(disk, msg.data[1] as usize, label, kind))
                    .map(|n| reply.data[0] = n as u64)
            }
            _ => Err(EINVAL),
        };
        if matches!(
            msg.label,
            stg::STG_NEW_TABLE
                | stg::STG_CREATE
                | stg::STG_DELETE
                | stg::STG_FORMAT
                | stg::STG_MIRROR
                | stg::STG_MIRROR_DETACH
                | stg::STG_MIRROR_REPAIR
                | stg::STG_EJECT
        ) && allowed
        {
            s.scan();
        }
        if let Err(e) = result {
            reply = Message::new(e as u64);
        }
        let _ = ipc::reply(token, &reply);
        match ipc::recv_badged(ENDPOINT, &mut msg) {
            Ok((t, b)) => (token, badge) = (t, b),
            Err(_) => return 1,
        }
    }
}
