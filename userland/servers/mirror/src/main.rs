//! `mirror`: serves a mirrored volume (RAID1, ADR-0024) as a one-disk
//! block device, so a `fat` server can mount it as it would a partition.
//!
//! Reads go to one member, alternating per request; writes go to every
//! working member before the reply. A member that fails is dropped: the
//! other member's header is marked "degraded" with a higher generation,
//! and the mirror goes on with one disk.
//!
//! Capabilities: 0 = own endpoint (receive), 1 = the block driver (a badge
//! of its own). Start arguments: 0 = member 0's disk | member 1's disk
//! << 8 | present members << 16 (bit 0: member 0, bit 1: member 1),
//! 1 and 2 = the first sector of each member's partition, 3 = data size
//! in sectors.

#![no_std]
#![no_main]

use foddi_part::mirror::{DATA_OFFSET, Header, State};
use libfoddi::fs::{self, BUF_SIZE, Clients, DiskInfo, SECTOR};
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
/// Reply: `data[0]` bit K set when member K works.
pub const MIRROR_STATUS: u64 = 0x101;

struct Member {
    disk: usize,
    first: u64,
    ok: bool,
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

    fn working(&self) -> u64 {
        self.members.iter().enumerate().filter(|(_, m)| m.ok).fold(0, |a, (i, _)| a | 1 << i)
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
            if !self.members[m].ok {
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
                Ok(()) => written = true,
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
            let other = missing ^ 1;
            if !self.members[other].ok {
                continue;
            }
            let header =
                self.io(other, false, 0, 1).ok().and_then(|()| Header::decode(self.buf).ok());
            if let Some(mut h) = header {
                h.generation += 1;
                h.state = State::Degraded { missing: missing as u32 };
                self.buf[..SECTOR].copy_from_slice(&h.encode());
                if self.io(other, true, 0, 1).is_err() {
                    println!("mirror: cannot update the header of member {}", other + 1);
                }
            }
        }
    }
}

fn main() -> i32 {
    let [disks, first0, first1, sectors] = libfoddi::start_args();
    let present = (disks >> 16) & 3;
    let member = |i: u64, first: u64| Member {
        disk: ((disks >> (8 * i)) & 0xff) as usize,
        first,
        ok: present & (1 << i) != 0,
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
            MIRROR_STATUS => Ok(mirror.working()),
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
