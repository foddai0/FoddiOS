//! `mirror`: serves a mirrored volume (RAID1, ADR-0025) as a one-disk
//! block device, so a `fat` server can mount it as it would a partition.
//!
//! Reads go to one member, alternating per request; writes go to every
//! working member before the reply. A member that fails is dropped: the
//! other member's header is marked "degraded" with a higher generation,
//! and the mirror goes on with one disk.
//!
//! A member added back (`MIRROR_ADD`) is filled from the other one in
//! 1 MiB steps (`MIRROR_STEP`); a second `mirror` process started in
//! "pacer" mode sends the steps, so client requests are served between
//! them. Writes go to the member being filled too; reads do not, until
//! the copy ends and both headers say clean.
//!
//! Capabilities: 0 = own endpoint (receive), 1 = the block driver (a badge
//! of its own). Start arguments: 0 = member 0's disk | member 1's disk
//! << 8 | present members << 16 (bit 0: member 0, bit 1: member 1) |
//! members being filled << 18 (their headers say from where),
//! 1 and 2 = the first sector of each member's partition, 3 = data size
//! in sectors. In pacer mode (argument 0 = `PACER`), capability 0 is the
//! mirror's endpoint and the process sends steps until the copy ends.

#![no_std]
#![no_main]

use foddi_part::mirror::{DATA_OFFSET, Header, State};
use libfoddi::fs::{self, BUF_SIZE, Clients, DiskInfo, Identity, Media, SECTOR};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::println;
use libfoddi::syscall::{EINVAL, EIO, ENODEV};

libfoddi::entry!(main);

const ENDPOINT: Handle = 0;
const BLOCK: Handle = 1;
const BLK_BUF: u64 = 0x1000_0000;
const CLIENTS_BASE: u64 = 0x2000_0000;

/// Test aid: treat member `data[0]` as failed from now on (QEMU cannot
/// pull a disk out of a running AHCI controller).
pub const MIRROR_FAIL: u64 = 0x100;
/// Reply: `data[0]` bit K set when member K works, bit K + 2 when it is
/// being filled; `data[1]` the next sector to copy.
pub const MIRROR_STATUS: u64 = 0x101;
/// Member `data[0]` is back, as the partition at sector `data[2]` of
/// disk `data[1]`: its header says "resyncing" and the copy starts.
pub const MIRROR_ADD: u64 = 0x102;
/// Copies the next 1 MiB into the member being filled. Reply: `data[0]`
/// 1 while there is more to copy, 0 when done.
pub const MIRROR_STEP: u64 = 0x103;
/// Start argument 0 of a pacer.
const PACER: u64 = 1 << 63;
/// Sectors per step, and how often the header records progress.
const STEP: u64 = 2048;
const SAVE_EVERY: u64 = 64 * 2048;

struct Member {
    disk: usize,
    first: u64,
    ok: bool,
    /// Being filled: the next sector to copy.
    sync: Option<u64>,
}

struct Mirror {
    members: [Member; 2],
    sectors: u64,
    buf: &'static mut [u8],
    selected: usize,
    next_read: usize,
    /// Members that failed during the current request; their headers are
    /// updated once the data is out of the shared buffer.
    failed: [bool; 2],
}

impl Mirror {
    fn select(&mut self, disk: usize) -> Result<(), i64> {
        if self.selected != disk {
            fs::disk_select(BLOCK, disk)?;
            self.selected = disk;
        }
        Ok(())
    }

    /// One transfer between the shared buffer and member `m`, at sector
    /// `at` of its partition.
    fn io(&mut self, m: usize, write: bool, at: u64, count: usize) -> Result<(), i64> {
        self.select(self.members[m].disk)?;
        let mut msg = Message::new(if write { fs::BLK_WRITE } else { fs::BLK_READ });
        msg.data[0] = self.members[m].first + at;
        msg.data[1] = count as u64;
        ipc::call(BLOCK, &mut msg)?;
        fs::check(&msg)
    }

    /// Trims `count` data sectors from `sector` on both members. Only
    /// when both work, are in step and can trim: the copies must stay the
    /// same, also in free space.
    fn trim(&mut self, sector: u64, count: u64) -> Result<(), i64> {
        for m in 0..2 {
            let member = &self.members[m];
            if !member.ok || member.sync.is_some() {
                return Err(EINVAL);
            }
            self.select(self.members[m].disk)?;
            if !fs::disk_identify(BLOCK).is_ok_and(|i| i.trim()) {
                return Err(EINVAL);
            }
        }
        for m in 0..2 {
            let at = self.members[m].first + DATA_OFFSET + sector;
            self.select(self.members[m].disk)?;
            fs::disk_trim(BLOCK, at, count)?;
        }
        Ok(())
    }

    /// Flushes the disks of both members; one that cannot is out, as after
    /// a failed write.
    fn flush(&mut self) -> Result<(), i64> {
        let mut done = false;
        for m in 0..2 {
            if !self.members[m].ok {
                continue;
            }
            let r = self.select(self.members[m].disk).and_then(|()| fs::disk_flush(BLOCK));
            match r {
                Ok(()) => done |= self.members[m].sync.is_none(),
                Err(_) => self.fail(m),
            }
        }
        if done { Ok(()) } else { Err(EIO) }
    }

    fn working(&self) -> u64 {
        let mut bits = 0;
        for (i, m) in self.members.iter().enumerate() {
            if m.ok {
                bits |= 1 << i;
                if m.sync.is_some() {
                    bits |= 1 << (i + 2);
                }
            }
        }
        bits
    }

    /// Reads member `m`'s header.
    fn header(&mut self, m: usize) -> Option<Header> {
        self.io(m, false, 0, 1).ok()?;
        Header::decode(self.buf).ok()
    }

    fn put_header(&mut self, m: usize, h: &Header) -> Result<(), i64> {
        self.buf[..SECTOR].copy_from_slice(&h.encode());
        self.io(m, true, 0, 1)
    }

    /// Takes member `m` back at `disk`/`first` and starts filling it.
    fn add(&mut self, m: usize, disk: usize, first: u64) -> Result<(), i64> {
        let source = m ^ 1;
        if self.members[m].ok || !self.members[source].ok || self.members[source].sync.is_some() {
            return Err(EINVAL);
        }
        let mut h = self.header(source).ok_or(EIO)?;
        h.generation += 1;
        self.put_header(source, &h)?;
        self.members[m] = Member { disk, first, ok: true, sync: Some(0) };
        let mine = Header { member: m as u32, state: State::Resyncing { next: 0 }, ..h };
        if let Err(e) = self.put_header(m, &mine) {
            self.fail(m);
            return Err(e);
        }
        println!("mirror: filling member {} on disk {}", m + 1, disk + 1);
        Ok(())
    }

    /// One step of the copy into the member being filled; true while
    /// there is more to do.
    fn step(&mut self) -> Result<bool, i64> {
        let Some(m) = (0..2).find(|&m| self.members[m].ok && self.members[m].sync.is_some()) else {
            return Ok(false);
        };
        let source = m ^ 1;
        let next = self.members[m].sync.unwrap_or(0);
        let per = (BUF_SIZE / SECTOR) as u64;
        let end = (next + STEP).min(self.sectors);
        let mut at = next;
        while at < end {
            let n = per.min(end - at) as usize;
            if self.io(source, false, DATA_OFFSET + at, n).is_err() {
                self.fail(source);
                return Err(EIO);
            }
            if self.io(m, true, DATA_OFFSET + at, n).is_err() {
                self.fail(m);
                return Err(EIO);
            }
            at += n as u64;
        }
        self.members[m].sync = Some(end);
        if end >= self.sectors {
            // Done: both clean, one generation on.
            let mut h = self.header(source).ok_or(EIO)?;
            h.generation += 1;
            h.state = State::Clean;
            self.put_header(source, &h)?;
            self.put_header(m, &Header { member: m as u32, ..h })?;
            self.members[m].sync = None;
            println!("mirror: member {} is a full copy again", m + 1);
            return Ok(false);
        }
        if end.is_multiple_of(SAVE_EVERY)
            && let Some(mut h) = self.header(m)
        {
            h.state = State::Resyncing { next: end };
            let _ = self.put_header(m, &h);
        }
        Ok(true)
    }

    fn fail(&mut self, m: usize) {
        if self.members[m].ok {
            self.members[m].ok = false;
            self.failed[m] = true;
        }
    }

    /// Reads data sectors into the shared buffer, from the next member in
    /// turn, or from the other one if that fails.
    fn read(&mut self, sector: u64, count: usize) -> Result<(), i64> {
        let first = self.next_read;
        self.next_read ^= 1;
        for m in [first, first ^ 1] {
            if !self.members[m].ok || self.members[m].sync.is_some() {
                continue;
            }
            match self.io(m, false, DATA_OFFSET + sector, count) {
                Ok(()) => return Ok(()),
                Err(_) => self.fail(m),
            }
        }
        Err(EIO)
    }

    /// Writes the shared buffer to every working member.
    fn write(&mut self, sector: u64, count: usize) -> Result<(), i64> {
        let mut written = false;
        for m in 0..2 {
            if !self.members[m].ok {
                continue;
            }
            match self.io(m, true, DATA_OFFSET + sector, count) {
                Ok(()) => written |= self.members[m].sync.is_none(),
                Err(_) => self.fail(m),
            }
        }
        if written { Ok(()) } else { Err(EIO) }
    }

    /// Records the members that failed in the headers of the ones left.
    fn record_failures(&mut self) {
        for missing in 0..2 {
            if !core::mem::take(&mut self.failed[missing]) {
                continue;
            }
            println!(
                "mirror: member {} (disk {}) failed, going on with one disk",
                missing + 1,
                self.members[missing].disk + 1
            );
            self.members[missing].sync = None;
            let other = missing ^ 1;
            if !self.members[other].ok || self.members[other].sync.is_some() {
                continue;
            }
            if let Some(mut h) = self.header(other) {
                h.generation += 1;
                h.state = State::Degraded { missing: missing as u32 };
                if self.put_header(other, &h).is_err() {
                    println!("mirror: cannot update the header of member {}", other + 1);
                }
            }
        }
    }
}

/// Pacer mode: asks the mirror for copy steps until it is done.
fn pace() -> i32 {
    loop {
        let mut msg = Message::new(MIRROR_STEP);
        if ipc::call(ENDPOINT, &mut msg).is_err() || fs::check(&msg).is_err() {
            return 1;
        }
        if msg.data[0] == 0 {
            return 0;
        }
        libfoddi::syscall::yield_now();
    }
}

fn main() -> i32 {
    let [disks, first0, first1, sectors] = libfoddi::start_args();
    if disks == PACER {
        return pace();
    }
    let present = (disks >> 16) & 3;
    let filling = (disks >> 18) & 3;
    let member = |i: u64, first: u64| Member {
        disk: ((disks >> (8 * i)) & 0xff) as usize,
        first,
        ok: present & (1 << i) != 0,
        sync: None,
    };
    let setup = (|| {
        let mem = ipc::mem_create(BUF_SIZE as u64)?;
        ipc::mem_map(mem, BLK_BUF)?;
        let mut msg = Message::new(fs::BLK_ATTACH);
        msg.cap = mem as u64;
        ipc::call(BLOCK, &mut msg)?;
        fs::check(&msg)
    })();
    if let Err(e) = setup {
        println!("mirror: cannot reach the disks: error {e}");
        return 1;
    }
    // SAFETY: mapped just above, writable, BUF_SIZE bytes, used only here.
    let buf = unsafe { core::slice::from_raw_parts_mut(BLK_BUF as *mut u8, BUF_SIZE) };
    let mut mirror = Mirror {
        members: [member(0, first0), member(1, first1)],
        sectors,
        buf,
        selected: 0,
        next_read: 0,
        failed: [false; 2],
    };
    // Members being filled go on from where their header says.
    for m in 0..2 {
        if filling & (1 << m) != 0 && mirror.members[m].ok {
            let next = match mirror.header(m).map(|h| h.state) {
                Some(State::Resyncing { next }) => next,
                _ => 0,
            };
            mirror.members[m].sync = Some(next);
        }
    }
    let mut clients = Clients::new(CLIENTS_BASE);
    let mut msg = Message::new(0);
    let Ok((mut token, mut badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
    loop {
        let mut reply = Message::new(0);
        let result: Result<u64, i64> = match msg.label {
            fs::BLK_ATTACH if msg.cap != NO_CAP => {
                clients.attach(badge, msg.cap as Handle).map(|_| 0)
            }
            fs::BLK_INFO => {
                DiskInfo::new(mirror.sectors, 1, b"FoddiOS mirror").encode(&mut reply);
                Ok(mirror.sectors)
            }
            fs::BLK_IDENTIFY => {
                let mut id = Identity { media: Media::Mirror, ..Identity::default() };
                // Trimming works when both members' disks can.
                let both = (0..2).all(|m| {
                    let disk = mirror.members[m].disk;
                    mirror.select(disk).is_ok() && fs::disk_identify(BLOCK).is_ok_and(|i| i.trim())
                });
                if both {
                    id.features |= fs::FEATURE_TRIM;
                }
                id.encode(&mut reply);
                Ok(reply.data[0])
            }
            fs::BLK_TRIM if msg.data[0].checked_add(msg.data[1]).is_some_and(|e| e <= sectors) => {
                mirror.trim(msg.data[0], msg.data[1]).map(|()| msg.data[1])
            }
            fs::BLK_FLUSH => mirror.flush().map(|()| 0),
            fs::BLK_SELECT if msg.data[0] == 0 => Ok(0),
            fs::BLK_SELECT => Err(ENODEV),
            fs::BLK_READ | fs::BLK_WRITE => {
                let write = msg.label == fs::BLK_WRITE;
                let (sector, count) = (msg.data[0], msg.data[1] as usize);
                match clients.buffer(badge) {
                    Some(client)
                        if count > 0
                            && count * SECTOR <= client.len().min(BUF_SIZE)
                            && sector.checked_add(count as u64).is_some_and(|e| e <= sectors) =>
                    {
                        let bytes = count * SECTOR;
                        if write {
                            mirror.buf[..bytes].copy_from_slice(&client[..bytes]);
                            mirror.write(sector, count).map(|_| count as u64)
                        } else {
                            let r = mirror.read(sector, count);
                            if r.is_ok() {
                                client[..bytes].copy_from_slice(&mirror.buf[..bytes]);
                            }
                            r.map(|_| count as u64)
                        }
                    }
                    _ => Err(EINVAL),
                }
            }
            MIRROR_FAIL if msg.data[0] < 2 => {
                mirror.fail(msg.data[0] as usize);
                Ok(0)
            }
            MIRROR_STATUS => {
                reply.data[1] = mirror.members.iter().find_map(|m| m.sync).unwrap_or(0);
                Ok(mirror.working())
            }
            MIRROR_ADD if msg.data[0] < 2 => {
                mirror.add(msg.data[0] as usize, msg.data[1] as usize, msg.data[2]).map(|()| 0)
            }
            MIRROR_STEP => mirror.step().map(u64::from),
            _ => Err(EINVAL),
        };
        mirror.record_failures();
        match result {
            Ok(v) => reply.data[0] = v,
            Err(e) => reply.label = e as u64,
        }
        let _ = ipc::reply(token, &reply);
        match ipc::recv_badged(ENDPOINT, &mut msg) {
            Ok((t, b)) => (token, badge) = (t, b),
            Err(_) => return 1,
        }
    }
}
