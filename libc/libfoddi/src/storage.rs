//! The STG protocol of `storaged` (disk management, ADR-0024) and a client
//! for it. See `docs/abi/storage.md`.
//!
//! Everything fits in message words: a disk or a partition per call. A
//! reply's label is 0 on success or a negative error code.

use crate::ipc::{self, Handle, Message};
use crate::syscall::ENOENT;

/// The number of disks. Reply: `data[0]`.
pub const STG_DISKS: u64 = 1;
/// Disk `data[0]`. Reply: `data[0]` sectors, `data[1]` [`DiskFlags`]
/// bits, `data[2..6]` the model name (32 bytes, zero padded).
pub const STG_DISK: u64 = 2;
/// Item `data[1]` (from 0) of disk `data[0]`'s layout, in disk order:
/// partitions and free areas. Reply: `data[0]` first sector, `data[1]`
/// sectors, `data[2]` kind | GPT entry << 8 | flags << 16 | volume
/// number << 24, `data[3..6]` the name (24 bytes, zero padded: the volume
/// label, else the partition name). `ENOENT` past the last item.
pub const STG_ITEM: u64 = 3;
/// Writes an empty GPT on disk `data[0]`, which must hold no partition
/// table or no partitions.
pub const STG_NEW_TABLE: u64 = 4;
/// Creates a partition on disk `data[0]` in the free area that starts at
/// sector `data[1]`, `data[2]` sectors long (0: the whole area), named
/// by `data[3..6]`. Reply: `data[0]` its GPT entry.
pub const STG_CREATE: u64 = 5;
/// Deletes the partition in GPT entry `data[1]` of disk `data[0]`.
pub const STG_DELETE: u64 = 6;
/// Formats the partition in GPT entry `data[1]` of disk `data[0]` as
/// FAT32, labelled by `data[3..6]` (11 characters at most), and mounts
/// it. `data[2]` picks the filesystem: [`FORMAT_FAT32`] or
/// [`FORMAT_FODDIFS`] (labels of up to 24 bytes, not on USB disks yet).
/// Reply: `data[0]` the volume number (`/volN`).
pub const STG_FORMAT: u64 = 7;
pub const FORMAT_FAT32: u64 = 0;
pub const FORMAT_FODDIFS: u64 = 1;
/// The health of disk `data[0]` from its self-monitoring. Reply: as
/// [`crate::fs::BLK_HEALTH`]; a disk whose driver cannot tell is reported
/// as not monitored.
pub const STG_HEALTH: u64 = 8;
/// Makes a mirrored volume (RAID1, ADR-0025) from the largest free area
/// of disk `data[0]` and of disk `data[1]` (the smaller size for both),
/// formats it with the filesystem `data[2]` (as [`STG_FORMAT`]), labelled
/// by `data[3..6]`, and mounts it. Reply:
/// `data[0]` the volume number.
pub const STG_MIRROR: u64 = 9;
/// Takes the mirror member in GPT entry `data[1]` of disk `data[0]` out
/// of its mirror (before replacing the disk); the mirror goes on with the
/// other member.
pub const STG_MIRROR_DETACH: u64 = 10;
/// Puts the mirror member in GPT entry `data[1]` of disk `data[0]` back
/// and copies the other member into it in the background.
pub const STG_MIRROR_REPAIR: u64 = 11;
/// Asks for a notification when the disk alerts change or a disk comes
/// or goes: `cap` = a notification (SEND), `data[0]` the bits to signal,
/// `data[1]` the watcher slot ([`WATCH_DESKTOP`], [`WATCH_SETTINGS`]),
/// which replaces the slot's earlier watcher.
pub const STG_WATCH: u64 = 12;
/// The disk alerts. Reply: `data[0]` the disks that are failing (bit per
/// disk), `data[1]` the disks that need attention, `data[2]` a number
/// that grows each time the alerts change, `data[3]` one that grows each
/// time a disk comes or goes.
pub const STG_ALERTS: u64 = 13;
/// Watcher slots.
pub const WATCH_DESKTOP: u64 = 0;
pub const WATCH_SETTINGS: u64 = 1;
/// Tests only, with the [`TEST_BADGE`]: reports disk `data[0]` as
/// healthy as read (`data[1]` = 0), failing (1) or needing attention (2).
pub const STG_TEST_HEALTH: u64 = 14;
/// The badge of the test program's capability (init gives it to
/// `disk-check`).
pub const TEST_BADGE: u64 = 0x7e57;

/// What the disk is: kind, TRIM, serial number, firmware (ADR-0048).
/// Reply: as [`crate::fs::Identity::encode`].
pub const STG_IDENTIFY: u64 = 15;
/// Space of the volumes on disk `data[0]`. Reply: `data[0]` total bytes,
/// `data[1]` free bytes, `data[2]` volumes counted.
pub const STG_USAGE: u64 = 16;
/// TRIM the free space of volume `data[0]` (0: the system's `/disk`).
/// Reply: `data[0]` sectors trimmed.
pub const STG_TRIM: u64 = 17;
/// Fragmentation of volume `data[0]`. Reply: as
/// [`crate::fs::Fragmentation::encode`].
pub const STG_ANALYZE: u64 = 18;
/// Defragments up to `data[1]` files of volume `data[0]`. Reply:
/// `data[0]` moved, `data[1]` fragmented files left, `data[2]` files that
/// found no room.
pub const STG_DEFRAG: u64 = 19;
/// Safe removal of disk `data[0]`: `data[1]` = 1 unmounts its volumes and
/// keeps them unmounted, 0 mounts them again.
pub const STG_EJECT: u64 = 20;
/// Space of volume `data[0]` (0: `/disk`). Reply: `data[0]` total bytes,
/// `data[1]` free bytes.
pub const STG_VOLUME_SPACE: u64 = 21;
/// Reads and writes of disk `data[0]` since its driver started (ADR-0072).
/// Reply: as [`crate::fs::BLK_STATS`]; `EINVAL` when the driver does not
/// count them.
pub const STG_IO: u64 = 40;

/// The badge of the optimization service's capability: it may look and
/// run maintenance (TRIM, analysis, defragmentation), never change
/// partitions, volumes or mirrors (ADR-0048).
pub const OPTIMIZE_BADGE: u64 = 0x0971;

/// Rights of a storaged client, by badge.
pub const RIGHT_VIEW: u8 = 1;
pub const RIGHT_MAINTAIN: u8 = 2;
pub const RIGHT_MANAGE: u8 = 4;

/// The badge of the Task Manager's capability: it may only look (ADR-0072).
pub const MONITOR_BADGE: u64 = 0x0972;

pub fn rights_of(badge: u64) -> u8 {
    match badge {
        OPTIMIZE_BADGE => RIGHT_VIEW | RIGHT_MAINTAIN,
        MONITOR_BADGE => RIGHT_VIEW,
        _ => RIGHT_VIEW | RIGHT_MAINTAIN | RIGHT_MANAGE,
    }
}

/// The right a request needs.
pub fn right_needed(label: u64) -> u8 {
    match label {
        STG_NEW_TABLE | STG_CREATE | STG_DELETE | STG_FORMAT | STG_MIRROR | STG_MIRROR_DETACH
        | STG_MIRROR_REPAIR | STG_EJECT => RIGHT_MANAGE,
        STG_TRIM | STG_DEFRAG => RIGHT_MAINTAIN,
        _ => RIGHT_VIEW,
    }
}

/// How storaged judges a disk's self-monitoring report.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    Good,
    /// Damaged sectors or a high temperature: worth watching.
    Attention,
    /// The disk predicts its own failure.
    Failing,
}

/// The temperature from which a disk needs attention (°C).
pub const HOT: u8 = 60;

/// The wear (percentage of the rated life used) from which an SSD needs
/// attention, and from which it counts as failing.
pub const WORN: u8 = 90;
pub const WORN_OUT: u8 = 100;

pub fn verdict(h: &crate::fs::Health) -> Verdict {
    if h.failing || h.wear.is_some_and(|w| w >= WORN_OUT) {
        Verdict::Failing
    } else if h.pending.unwrap_or(0) > 0
        || h.reallocated.unwrap_or(0) > 0
        || h.media_errors.unwrap_or(0) > 0
        || h.wear.is_some_and(|w| w >= WORN)
        || h.temperature.is_some_and(|t| t >= HOT)
    {
        Verdict::Attention
    } else {
        Verdict::Good
    }
}

/// The disk alerts ([`STG_ALERTS`]).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Alerts {
    pub failing: u64,
    pub attention: u64,
    pub generation: u64,
    /// Grows each time a disk comes or goes.
    pub disks: u64,
}

/// Disk flags ([`STG_DISK`]).
pub const DISK_SYSTEM: u64 = 1 << 0;
pub const DISK_GPT: u64 = 1 << 1;
pub const DISK_MBR: u64 = 1 << 2;
/// A removable (USB) disk; its volume is `/usb`.
pub const DISK_REMOVABLE: u64 = 1 << 3;
/// Prepared for removal ([`STG_EJECT`]): its volumes are not mounted.
pub const DISK_EJECTED: u64 = 1 << 4;

/// Item kinds ([`STG_ITEM`]).
pub const KIND_FREE: u64 = 0;
pub const KIND_FAT32: u64 = 1;
pub const KIND_EFI: u64 = 2;
pub const KIND_OTHER: u64 = 3;
/// A member of a mirrored volume.
pub const KIND_MIRROR: u64 = 4;
/// A FoddiFS volume (ADR-0091).
pub const KIND_FODDIFS: u64 = 5;
/// An NTFS volume (a Windows disk), mounted read-only (ADR-0108).
pub const KIND_NTFS: u64 = 6;
/// Item flags.
pub const ITEM_MOUNTED: u64 = 1 << 0;
/// A mirror member whose mirror runs on one disk (or is being repaired).
pub const ITEM_DEGRADED: u64 = 1 << 1;
/// A mirror member being filled from the other one.
pub const ITEM_SYNCING: u64 = 1 << 2;
/// A mirror member taken out of its mirror (it can be repaired).
pub const ITEM_OUT: u64 = 1 << 3;
/// The system's data volume, `/disk` (maintenance names it as volume 0).
pub const ITEM_SYSTEM_VOLUME: u64 = 1 << 4;

/// Packs up to 24 bytes of text into three message words.
pub fn pack24(text: &str, words: &mut [u64]) {
    let mut raw = [0u8; 24];
    let mut n = 0;
    // Whole characters only.
    for (i, c) in text.char_indices() {
        if i + c.len_utf8() > 24 {
            break;
        }
        n = i + c.len_utf8();
    }
    raw[..n].copy_from_slice(&text.as_bytes()[..n]);
    for (w, chunk) in words.iter_mut().zip(raw.chunks_exact(8)) {
        *w = u64::from_le_bytes(chunk.try_into().unwrap());
    }
}

/// Unpacks text packed by [`pack24`] (or a model name) into `out`.
pub fn unpack<'a>(words: &[u64], out: &'a mut [u8; 32]) -> &'a str {
    let mut n = 0;
    for (w, chunk) in words.iter().zip(out.chunks_exact_mut(8)) {
        chunk.copy_from_slice(&w.to_le_bytes());
        n += 8;
    }
    let end = out[..n].iter().position(|&b| b == 0).unwrap_or(n);
    core::str::from_utf8(&out[..end]).unwrap_or("").trim_end()
}

#[derive(Clone, Copy)]
pub struct Disk {
    pub sectors: u64,
    pub flags: u64,
    model: [u8; 32],
}

impl Disk {
    pub fn model(&self) -> &str {
        let n = self.model.iter().position(|&c| c == 0).unwrap_or(32);
        core::str::from_utf8(&self.model[..n]).unwrap_or("").trim()
    }
}

#[derive(Clone, Copy)]
pub struct Item {
    pub first: u64,
    pub sectors: u64,
    pub kind: u64,
    /// GPT entry (meaningless for free areas and MBR partitions).
    pub entry: usize,
    pub flags: u64,
    /// `/volN`, 0 if not mounted as a volume.
    pub volume: u32,
    name: [u8; 32],
}

impl Item {
    pub const EMPTY: Item =
        Item { first: 0, sectors: 0, kind: 0, entry: 0, flags: 0, volume: 0, name: [0; 32] };

    pub fn name(&self) -> &str {
        let n = self.name.iter().position(|&c| c == 0).unwrap_or(24);
        core::str::from_utf8(&self.name[..n]).unwrap_or("")
    }

    pub fn encode(&self, msg: &mut Message) {
        msg.data[0] = self.first;
        msg.data[1] = self.sectors;
        msg.data[2] =
            self.kind | (self.entry as u64) << 8 | self.flags << 16 | (self.volume as u64) << 24;
        let name = self.name();
        let mut words = [0u64; 3];
        pack24(name, &mut words);
        msg.data[3..6].copy_from_slice(&words);
    }

    pub fn new(first: u64, sectors: u64, kind: u64, entry: usize, name: &str) -> Item {
        let mut item = Item { first, sectors, kind, entry, flags: 0, volume: 0, name: [0; 32] };
        let mut words = [0u64; 3];
        pack24(name, &mut words);
        for (w, chunk) in words.iter().zip(item.name.chunks_exact_mut(8)) {
            chunk.copy_from_slice(&w.to_le_bytes());
        }
        item
    }
}

/// A client of `storaged`.
pub struct Storage(pub Handle);

impl Storage {
    fn call(&self, mut msg: Message) -> Result<Message, i64> {
        ipc::call(self.0, &mut msg)?;
        crate::fs::check(&msg)?;
        Ok(msg)
    }

    fn call1(&self, label: u64, a: u64, b: u64) -> Result<Message, i64> {
        let mut msg = Message::new(label);
        msg.data[0] = a;
        msg.data[1] = b;
        self.call(msg)
    }

    pub fn identify(&self, disk: usize) -> Result<crate::fs::Identity, i64> {
        Ok(crate::fs::Identity::decode(&self.call1(STG_IDENTIFY, disk as u64, 0)?))
    }

    /// Reads and writes of `disk` since its driver started ([`STG_IO`]).
    pub fn io(&self, disk: usize) -> Result<crate::fs::IoStats, i64> {
        let r = self.call1(STG_IO, disk as u64, 0)?;
        Ok(crate::fs::IoStats::decode(&r))
    }

    /// (total bytes, free bytes, volumes) of the volumes on `disk`.
    pub fn usage(&self, disk: usize) -> Result<(u64, u64, u64), i64> {
        let r = self.call1(STG_USAGE, disk as u64, 0)?;
        Ok((r.data[0], r.data[1], r.data[2]))
    }

    /// (total bytes, free bytes) of volume `volume` (0: `/disk`).
    pub fn volume_space(&self, volume: u32) -> Result<(u64, u64), i64> {
        let r = self.call1(STG_VOLUME_SPACE, volume as u64, 0)?;
        Ok((r.data[0], r.data[1]))
    }

    /// Trims volume `volume` (0: `/disk`); the sectors trimmed.
    pub fn trim(&self, volume: u32) -> Result<u64, i64> {
        Ok(self.call1(STG_TRIM, volume as u64, 0)?.data[0])
    }

    pub fn analyze(&self, volume: u32) -> Result<crate::fs::Fragmentation, i64> {
        Ok(crate::fs::Fragmentation::decode(&self.call1(STG_ANALYZE, volume as u64, 0)?))
    }

    pub fn defrag(&self, volume: u32, files: u64) -> Result<crate::fs::DefragStep, i64> {
        let r = self.call1(STG_DEFRAG, volume as u64, files)?;
        Ok(crate::fs::DefragStep { moved: r.data[0], left: r.data[1], no_room: r.data[2] })
    }

    /// Prepares `disk` for removal (`eject`) or mounts it again.
    pub fn eject(&self, disk: usize, eject: bool) -> Result<(), i64> {
        self.call1(STG_EJECT, disk as u64, eject as u64).map(|_| ())
    }

    pub fn disks(&self) -> Result<usize, i64> {
        Ok(self.call(Message::new(STG_DISKS))?.data[0] as usize)
    }

    pub fn disk(&self, index: usize) -> Result<Disk, i64> {
        let mut msg = Message::new(STG_DISK);
        msg.data[0] = index as u64;
        let r = self.call(msg)?;
        let mut model = [0u8; 32];
        unpack(&r.data[2..6], &mut model);
        Ok(Disk { sectors: r.data[0], flags: r.data[1], model })
    }

    /// Item `index` of the disk's layout; `None` past the last one.
    pub fn item(&self, disk: usize, index: usize) -> Result<Option<Item>, i64> {
        let mut msg = Message::new(STG_ITEM);
        msg.data[0] = disk as u64;
        msg.data[1] = index as u64;
        let r = match self.call(msg) {
            Ok(r) => r,
            Err(ENOENT) => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut name = [0u8; 32];
        unpack(&r.data[3..6], &mut name);
        let w = r.data[2];
        Ok(Some(Item {
            first: r.data[0],
            sectors: r.data[1],
            kind: w & 0xff,
            entry: ((w >> 8) & 0xff) as usize,
            flags: (w >> 16) & 0xff,
            volume: (w >> 24) as u32,
            name,
        }))
    }

    pub fn new_table(&self, disk: usize) -> Result<(), i64> {
        let mut msg = Message::new(STG_NEW_TABLE);
        msg.data[0] = disk as u64;
        self.call(msg).map(|_| ())
    }

    /// Creates a partition; returns its GPT entry.
    pub fn create(&self, disk: usize, first: u64, sectors: u64, name: &str) -> Result<usize, i64> {
        let mut msg = Message::new(STG_CREATE);
        msg.data[0] = disk as u64;
        msg.data[1] = first;
        msg.data[2] = sectors;
        pack24(name, &mut msg.data[3..6]);
        Ok(self.call(msg)?.data[0] as usize)
    }

    pub fn delete(&self, disk: usize, entry: usize) -> Result<(), i64> {
        let mut msg = Message::new(STG_DELETE);
        msg.data[0] = disk as u64;
        msg.data[1] = entry as u64;
        self.call(msg).map(|_| ())
    }

    /// Makes a mirrored volume on two disks; returns its volume number.
    pub fn mirror(&self, a: usize, b: usize, label: &str) -> Result<u32, i64> {
        self.mirror_as(a, b, label, FORMAT_FAT32)
    }

    pub fn mirror_as(&self, a: usize, b: usize, label: &str, fs: u64) -> Result<u32, i64> {
        let mut msg = Message::new(STG_MIRROR);
        msg.data[0] = a as u64;
        msg.data[1] = b as u64;
        msg.data[2] = fs;
        pack24(label, &mut msg.data[3..6]);
        Ok(self.call(msg)?.data[0] as u32)
    }

    pub fn mirror_detach(&self, disk: usize, entry: usize) -> Result<(), i64> {
        let mut msg = Message::new(STG_MIRROR_DETACH);
        msg.data[0] = disk as u64;
        msg.data[1] = entry as u64;
        self.call(msg).map(|_| ())
    }

    pub fn mirror_repair(&self, disk: usize, entry: usize) -> Result<(), i64> {
        let mut msg = Message::new(STG_MIRROR_REPAIR);
        msg.data[0] = disk as u64;
        msg.data[1] = entry as u64;
        self.call(msg).map(|_| ())
    }

    pub fn health(&self, disk: usize) -> Result<crate::fs::Health, i64> {
        let mut msg = Message::new(STG_HEALTH);
        msg.data[0] = disk as u64;
        Ok(crate::fs::Health::decode(&self.call(msg)?))
    }

    /// Signals `bits` on `notification` when the disk alerts change.
    pub fn watch(&self, notification: Handle, bits: u64, slot: u64) -> Result<(), i64> {
        let send = ipc::cap_dup(notification, ipc::rights::SEND | ipc::rights::GRANT)?;
        let mut msg = Message::new(STG_WATCH);
        msg.cap = send as u64;
        msg.data[0] = bits;
        msg.data[1] = slot;
        let result = self.call(msg).map(|_| ());
        let _ = ipc::cap_close(send);
        result
    }

    pub fn alerts(&self) -> Result<Alerts, i64> {
        let r = self.call(Message::new(STG_ALERTS))?;
        Ok(Alerts {
            failing: r.data[0],
            attention: r.data[1],
            generation: r.data[2],
            disks: r.data[3],
        })
    }

    /// Tests only: see [`STG_TEST_HEALTH`].
    pub fn test_health(&self, disk: usize, verdict: Verdict) -> Result<(), i64> {
        let mut msg = Message::new(STG_TEST_HEALTH);
        msg.data[0] = disk as u64;
        msg.data[1] = match verdict {
            Verdict::Good => 0,
            Verdict::Failing => 1,
            Verdict::Attention => 2,
        };
        self.call(msg).map(|_| ())
    }

    /// Formats a partition as FAT32; returns the volume number it is
    /// mounted as.
    pub fn format(&self, disk: usize, entry: usize, label: &str) -> Result<u32, i64> {
        self.format_as(disk, entry, label, FORMAT_FAT32)
    }

    /// Formats a partition with the filesystem `fs` ([`FORMAT_FAT32`],
    /// [`FORMAT_FODDIFS`]); returns the volume number.
    pub fn format_as(&self, disk: usize, entry: usize, label: &str, fs: u64) -> Result<u32, i64> {
        let mut msg = Message::new(STG_FORMAT);
        msg.data[0] = disk as u64;
        msg.data[1] = entry as u64;
        msg.data[2] = fs;
        pack24(label, &mut msg.data[3..6]);
        Ok(self.call(msg)?.data[0] as u32)
    }
}
