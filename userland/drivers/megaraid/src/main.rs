//! LSI MegaRAID SAS disk driver for the controllers that speak the MFI
//! ("MegaRAID firmware interface") message frames: the SAS1078 (Dell
//! PERC 6/i and 6/E) and the SAS2108 (Dell PERC H700 and H800, LSI
//! 9260/9280). These are the RAID controllers of Dell's 11th generation
//! servers (PowerEdge R610, R710, T610...). See ADR-0037.
//!
//! Provenance: the register offsets, firmware states, frame layouts, the
//! state handshake and the command codes are facts of the hardware
//! interface, taken from general knowledge of the MFI interface as the
//! open-source drivers use it (Linux megaraid_sas, FreeBSD mfi) and checked
//! against QEMU's `megasas` device model: `hw/scsi/megasas.c` (LGPL-2.1+)
//! and `hw/scsi/mfi.h` (BSD-2-Clause, from FreeBSD's mfireg.h) were read
//! as a description of the device; reading them corrected the LD_READ,
//! LD_WRITE and LD_SCSI_IO codes. Only interface facts were used; no code,
//! comments or structure definitions were copied. This driver is written
//! from scratch for FoddiOS.
//!
//! The controller does not show its physical disks: it shows "virtual
//! disks" (logical drives) made in its own set-up screen (Ctrl+R at
//! boot). Each one is a disk here, listed in the controller's order;
//! clients work on the first until they select another (`BLK_SELECT`).
//!
//! Capabilities: 0 = the controller's registers (its memory BAR), 1 = the
//! block endpoint to serve (receive right). Start argument 0 = the size
//! of the register window in bytes. Requests follow the BLK protocol in
//! `libfoddi::fs`.
//!
//! One frame is in flight at a time and its completion is found by
//! polling the status byte the firmware writes into the frame
//! ("don't post in reply queue"); the controller's interrupts stay
//! masked. Without a virtual disk the driver answers every request with
//! "no device", so nobody waits on it.

#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};
use libfoddi::fs::{self, BUF_SIZE, Clients, DiskInfo, MAX_CLIENTS, SECTOR};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::println;
use libfoddi::syscall::{self, EINVAL, EIO, ENODEV};

libfoddi::entry!(main);

const REGS: Handle = 0;
const ENDPOINT: Handle = 1;

const REGS_ADDR: u64 = 0x1000_0000;
const DMA_ADDR: u64 = 0x1100_0000;
const CLIENTS_BASE: u64 = 0x2000_0000;

// Registers (the same offsets on the SAS1078 and the SAS2108).
const REG_INBOUND_DOORBELL: usize = 0x20;
const REG_OUTBOUND_INTR_MASK: usize = 0x34;
const REG_INBOUND_QUEUE_PORT: usize = 0x40;
const REG_SCRATCH_PAD: usize = 0xb0;

// Firmware states (top nibble of the scratch pad).
const STATE_MASK: u32 = 0xf000_0000;
const STATE_WAIT_HANDSHAKE: u32 = 0x6000_0000;
const STATE_BOOT_MESSAGE_PENDING: u32 = 0x9000_0000;
const STATE_READY: u32 = 0xb000_0000;
const STATE_OPERATIONAL: u32 = 0xc000_0000;
const STATE_FAULT: u32 = 0xf000_0000;

// Inbound doorbell bits that move the firmware between states.
const DOORBELL_ABORT: u32 = 0x01;
const DOORBELL_READY: u32 = 0x02;
const DOORBELL_MFI_MODE: u32 = 0x04;
const DOORBELL_CLEAR_HANDSHAKE: u32 = 0x08;
const DOORBELL_HOTPLUG: u32 = 0x10;

// Frame commands.
const CMD_INIT: u8 = 0x00;
const CMD_LD_READ: u8 = 0x01;
const CMD_LD_WRITE: u8 = 0x02;
const CMD_LD_SCSI_IO: u8 = 0x03;
const CMD_DCMD: u8 = 0x05;

// Frame flags.
const FLAG_DONT_POST: u16 = 0x0001;
const FLAG_DIR_WRITE: u16 = 0x0008;
const FLAG_DIR_READ: u16 = 0x0010;

/// The status byte before the firmware has answered.
const STATUS_PENDING: u8 = 0xff;
const STATUS_OK: u8 = 0x00;

// Firmware commands carried by DCMD frames.
const DCMD_LD_GET_LIST: u32 = 0x0301_0000;

/// Logical drives in the firmware's list.
const MAX_LD: usize = 64;
/// Virtual disks served (the first ones of the list).
const MAX_DISKS: usize = 8;
/// Reply queue entries (unused with "don't post", but the firmware wants one).
const REPLY_ENTRIES: u32 = 32;

// DMA region (physically contiguous, below 4 GiB): the frame, the sense
// buffer, the queue description and indexes, the reply queue, a page for
// firmware command answers, then the data area.
const PAGE: usize = 4096;
const FRAME_OFF: usize = 0;
const FRAME_SIZE: usize = 64;
const SENSE_OFF: usize = 0x100;
const SENSE_SIZE: u8 = 64;
const QUEUE_INFO_OFF: usize = 0x200;
const PRODUCER_OFF: usize = 0x240;
const CONSUMER_OFF: usize = 0x248;
const REPLY_OFF: usize = 0x400;
const ANSWER_OFF: usize = PAGE;
const ANSWER_SIZE: usize = 2 * PAGE;
const DATA_OFF: usize = 3 * PAGE;
const DMA_SIZE: usize = DATA_OFF + BUF_SIZE;

/// How long one frame may take.
const FRAME_TIMEOUT_MS: u64 = 30_000;
/// How long the firmware may take to become ready.
const READY_TIMEOUT_MS: u64 = 180_000;

#[derive(Clone, Copy)]
struct Disk {
    target: u8,
    sectors: u64,
    model: [u8; 32],
}

struct Mega {
    regs: *mut u8,
    dma: *mut u8,
    dma_phys: u64,
    disks: [Option<Disk>; MAX_DISKS],
    count: usize,
}

impl Mega {
    fn reg(&self, off: usize) -> u32 {
        // SAFETY: offsets are inside the mapped register window (checked
        // against its size at set-up).
        unsafe { read_volatile(self.regs.add(off) as *const u32) }
    }

    fn set_reg(&self, off: usize, v: u32) {
        // SAFETY: as above.
        unsafe { write_volatile(self.regs.add(off) as *mut u32, v) }
    }

    fn bytes(&self, off: usize, len: usize) -> &'static mut [u8] {
        // SAFETY: callers pass ranges inside the DMA region, which this
        // process owns and the controller only touches during a frame.
        unsafe { core::slice::from_raw_parts_mut(self.dma.add(off), len) }
    }

    fn phys(&self, off: usize) -> u32 {
        (self.dma_phys + off as u64) as u32
    }

    fn data(&self) -> &'static mut [u8] {
        self.bytes(DATA_OFF, BUF_SIZE)
    }

    fn answer(&self) -> &'static mut [u8] {
        self.bytes(ANSWER_OFF, ANSWER_SIZE)
    }

    fn put16(&self, off: usize, v: u16) {
        self.bytes(off, 2).copy_from_slice(&v.to_le_bytes());
    }

    fn put32(&self, off: usize, v: u32) {
        self.bytes(off, 4).copy_from_slice(&v.to_le_bytes());
    }

    /// Clears the frame and fills its common header.
    fn frame(&self, cmd: u8, flags: u16, data_len: u32) {
        self.bytes(FRAME_OFF, FRAME_SIZE).fill(0);
        let f = self.bytes(FRAME_OFF, FRAME_SIZE);
        f[0] = cmd;
        f[2] = STATUS_PENDING;
        self.put16(FRAME_OFF + 16, flags | FLAG_DONT_POST);
        self.put32(FRAME_OFF + 20, data_len);
    }

    /// One 32-bit scatter-gather entry at `at` (frame offset).
    fn sge(&self, at: usize, phys: u32, len: u32) {
        self.bytes(FRAME_OFF + 7, 1)[0] = 1;
        self.put32(FRAME_OFF + at, phys);
        self.put32(FRAME_OFF + at + 4, len);
    }

    /// Hands the frame to the firmware and waits for its status byte.
    fn issue(&self) -> Result<(), u8> {
        fence(Ordering::SeqCst);
        // Frame address (32-byte aligned) | extra frames << 1 | 1.
        self.set_reg(REG_INBOUND_QUEUE_PORT, self.phys(FRAME_OFF) | 1);
        let status = self.dma as *const u8;
        let start = syscall::uptime_ms();
        loop {
            // SAFETY: byte 2 of the frame, in the DMA region.
            let s = unsafe { read_volatile(status.add(FRAME_OFF + 2)) };
            if s != STATUS_PENDING {
                fence(Ordering::SeqCst);
                // Keep the reply queue empty in case the firmware posts
                // anyway (QEMU does): consumer = producer.
                let producer =
                    u32::from_le_bytes(self.bytes(PRODUCER_OFF, 4)[..].try_into().unwrap());
                self.put32(CONSUMER_OFF, producer);
                return if s == STATUS_OK { Ok(()) } else { Err(s) };
            }
            if syscall::uptime_ms() - start > FRAME_TIMEOUT_MS {
                return Err(STATUS_PENDING);
            }
            syscall::yield_now();
        }
    }

    /// Brings the firmware to the "ready" state, from wherever the BIOS
    /// left it (usually ready, or operational after the option ROM).
    fn make_ready(&self) -> Result<(), i64> {
        let start = syscall::uptime_ms();
        let mut last = 0;
        loop {
            let state = self.reg(REG_SCRATCH_PAD) & STATE_MASK;
            if state != last {
                last = state;
                match state {
                    STATE_READY => return Ok(()),
                    STATE_FAULT => {
                        println!("megaraid: the controller's firmware reports a fault");
                        return Err(EIO);
                    }
                    STATE_WAIT_HANDSHAKE => self
                        .set_reg(REG_INBOUND_DOORBELL, DOORBELL_CLEAR_HANDSHAKE | DOORBELL_HOTPLUG),
                    STATE_BOOT_MESSAGE_PENDING => {
                        self.set_reg(REG_INBOUND_DOORBELL, DOORBELL_HOTPLUG)
                    }
                    STATE_OPERATIONAL => self.set_reg(
                        REG_INBOUND_DOORBELL,
                        DOORBELL_READY | DOORBELL_MFI_MODE | DOORBELL_ABORT,
                    ),
                    _ => {}
                }
            }
            if syscall::uptime_ms() - start > READY_TIMEOUT_MS {
                println!("megaraid: the firmware did not become ready (state {state:#x})");
                return Err(EIO);
            }
            syscall::sleep_ms(10);
        }
    }

    /// Tells the firmware where the reply queue and its indexes are.
    fn init(&self) -> Result<(), i64> {
        self.bytes(QUEUE_INFO_OFF, 0x200).fill(0);
        self.bytes(REPLY_OFF, (REPLY_ENTRIES as usize + 1) * 4).fill(0xff);
        let q = QUEUE_INFO_OFF;
        self.put32(q + 4, REPLY_ENTRIES);
        self.put32(q + 8, self.phys(REPLY_OFF));
        self.put32(q + 16, self.phys(PRODUCER_OFF));
        self.put32(q + 24, self.phys(CONSUMER_OFF));
        self.frame(CMD_INIT, 0, 32);
        self.put32(FRAME_OFF + 24, self.phys(QUEUE_INFO_OFF));
        self.issue().map_err(|s| {
            println!("megaraid: the firmware refused the queue set-up (status {s:#x})");
            EIO
        })
    }

    /// A firmware command whose answer (`len` bytes) lands in the answer page.
    fn dcmd(&self, opcode: u32, len: usize) -> Result<&'static [u8], u8> {
        self.answer()[..len].fill(0);
        self.frame(CMD_DCMD, FLAG_DIR_READ, len as u32);
        self.put32(FRAME_OFF + 24, opcode);
        self.sge(40, self.phys(ANSWER_OFF), len as u32);
        self.issue()?;
        Ok(&self.answer()[..len])
    }

    /// A SCSI command passed through to virtual disk `target`, reading
    /// `len` bytes into the answer page.
    fn scsi_in(&self, target: u8, cdb: &[u8], len: usize) -> Result<&'static [u8], u8> {
        self.answer()[..len].fill(0);
        self.frame(CMD_LD_SCSI_IO, FLAG_DIR_READ, len as u32);
        let f = self.bytes(FRAME_OFF, FRAME_SIZE);
        f[1] = SENSE_SIZE;
        f[4] = target;
        f[6] = cdb.len() as u8;
        f[32..32 + cdb.len()].copy_from_slice(cdb);
        self.put32(FRAME_OFF + 24, self.phys(SENSE_OFF));
        self.sge(48, self.phys(ANSWER_OFF), len as u32);
        self.issue()?;
        Ok(&self.answer()[..len])
    }

    /// Reads or writes `count` sectors of virtual disk `target` at
    /// `sector` from or into the data area.
    fn io(&self, write: bool, target: u8, sector: u64, count: usize) -> Result<(), i64> {
        let (cmd, dir) =
            if write { (CMD_LD_WRITE, FLAG_DIR_WRITE) } else { (CMD_LD_READ, FLAG_DIR_READ) };
        // For reads and writes the header's length field counts sectors.
        self.frame(cmd, dir, count as u32);
        let f = self.bytes(FRAME_OFF, FRAME_SIZE);
        f[1] = SENSE_SIZE;
        f[4] = target;
        // The firmware turns the frame into a 16-byte READ or WRITE
        // command for the virtual disk; QEMU takes the length from here.
        f[6] = 16;
        self.put32(FRAME_OFF + 24, self.phys(SENSE_OFF));
        self.put32(FRAME_OFF + 32, sector as u32);
        self.put32(FRAME_OFF + 36, (sector >> 32) as u32);
        self.sge(40, self.phys(DATA_OFF), (count * SECTOR) as u32);
        self.issue().map_err(|s| {
            let what = if write { "write" } else { "read" };
            let sense = self.bytes(SENSE_OFF, 18);
            println!(
                "megaraid: {what} of {count} sector(s) at {sector} failed (status {s:#x}, scsi {:#x}, sense key {:#x} asc {:#x}/{:#x})",
                self.bytes(FRAME_OFF + 3, 1)[0],
                sense[2] & 0xf,
                sense[12],
                sense[13]
            );
            EIO
        })
    }

    /// Lists the virtual disks.
    fn list(&mut self) -> Result<(), i64> {
        let list = self.dcmd(DCMD_LD_GET_LIST, 8 + MAX_LD * 16).map_err(|s| {
            println!("megaraid: cannot list the virtual disks (status {s:#x})");
            EIO
        })?;
        let n = (u32::from_le_bytes(list[0..4].try_into().unwrap()) as usize).min(MAX_LD);
        let mut found = [(0u8, 0u8, 0u64); MAX_LD];
        for (i, f) in found.iter_mut().enumerate().take(n) {
            let e = &list[8 + i * 16..8 + (i + 1) * 16];
            *f = (e[0], e[4], u64::from_le_bytes(e[8..16].try_into().unwrap()));
        }
        // In the order of their numbers, as the controller's set-up and
        // BIOS show them (the list itself may come in another order).
        found[..n].sort_unstable_by_key(|f| f.0);
        for &(target, state, sectors) in &found[..n] {
            // States: 0 offline, 1 partially degraded, 2 degraded, 3 optimal.
            let health = match state {
                3 => "optimal",
                1 | 2 => "degraded",
                _ => "offline",
            };
            println!(
                "megaraid: virtual disk {target}: {sectors} sectors ({} MiB), {health}",
                sectors / 2048
            );
            if state == 0 || sectors == 0 || self.count == MAX_DISKS {
                continue;
            }
            let model = self.model(target);
            self.disks[self.count] = Some(Disk { target, sectors, model });
            self.count += 1;
        }
        Ok(())
    }

    /// The model name of a virtual disk from SCSI INQUIRY ("DELL PERC
    /// H700"), with its number.
    fn model(&self, target: u8) -> [u8; 32] {
        let mut m = [0u8; 32];
        let mut at = 0;
        let mut push = |s: &[u8], at: &mut usize| {
            for &b in s {
                if *at < 32 {
                    m[*at] = b;
                    *at += 1;
                }
            }
        };
        let cdb = [0x12, 0, 0, 0, 36, 0];
        if let Ok(d) = self.scsi_in(target, &cdb, 36) {
            let vendor = trim(&d[8..16]);
            let product = trim(&d[16..32]);
            push(vendor, &mut at);
            if !vendor.is_empty() {
                push(b" ", &mut at);
            }
            push(product, &mut at);
        }
        if at == 0 {
            push(b"MegaRAID", &mut at);
        }
        push(b" VD ", &mut at);
        let mut digits = [0u8; 3];
        let mut n = target;
        let mut len = 0;
        loop {
            digits[len] = b'0' + n % 10;
            len += 1;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        digits[..len].reverse();
        push(&digits[..len], &mut at);
        m
    }
}

/// `s` without trailing spaces or zeros and only printable ASCII.
fn trim(s: &[u8]) -> &[u8] {
    let end = s.iter().rposition(|&b| b != b' ' && b != 0).map_or(0, |p| p + 1);
    let s = &s[..end];
    let start = s.iter().position(|&b| b != b' ').unwrap_or(s.len());
    let s = &s[start..];
    if s.iter().all(|b| (0x20..0x7f).contains(b)) { s } else { &[] }
}

fn setup() -> Result<Mega, i64> {
    let window = libfoddi::start_args()[0] as usize;
    if window < REG_SCRATCH_PAD + 4 {
        println!("megaraid: register window too small ({window} bytes)");
        return Err(ENODEV);
    }
    ipc::mem_map(REGS, REGS_ADDR)?;
    let mem = ipc::mem_create_dma(DMA_SIZE as u64)?;
    ipc::mem_map(mem, DMA_ADDR)?;
    let dma_phys = ipc::mem_phys(mem, 0)?;
    // Frames, queues and buffers are given to the firmware as 32-bit
    // addresses.
    if dma_phys + DMA_SIZE as u64 > 1 << 32 {
        println!("megaraid: no DMA memory below 4 GiB");
        return Err(EIO);
    }
    let mut mega = Mega {
        regs: REGS_ADDR as *mut u8,
        dma: DMA_ADDR as *mut u8,
        dma_phys,
        disks: [None; MAX_DISKS],
        count: 0,
    };
    // Interrupts off: this driver polls.
    mega.set_reg(REG_OUTBOUND_INTR_MASK, u32::MAX);
    mega.make_ready()?;
    let state = mega.reg(REG_SCRATCH_PAD);
    mega.init()?;
    println!(
        "megaraid: firmware ready ({} commands, {} scatter-gather entries)",
        state & 0xffff,
        state >> 16 & 0xff
    );
    mega.list()?;
    if mega.count == 0 {
        println!("megaraid: no virtual disk; make one in the controller's set-up (Ctrl+R at boot)");
        return Err(ENODEV);
    }
    for d in mega.disks.iter().flatten() {
        println!("megaraid: disk {}: {}", d.target, DiskInfo::new(d.sectors, 1, &d.model).model());
    }
    Ok(mega)
}

fn main() -> i32 {
    let mut mega = setup().inspect_err(|e| {
        if *e != ENODEV {
            println!("megaraid: initialisation failed: error {e}");
        }
    });
    let mut clients = Clients::new(CLIENTS_BASE);
    // The disk each client works on.
    let mut selected = [0usize; MAX_CLIENTS];
    let mut stats = [fs::IoStats::default(); MAX_DISKS];
    let mut msg = Message::new(0);
    let Ok((mut token, mut badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
    loop {
        let mut reply = Message::new(0);
        let result: Result<u64, i64> = (|| {
            let mega = mega.as_mut().map_err(|_| ENODEV)?;
            let slot = clients.index(badge);
            let current = slot.map_or(0, |i| selected[i]);
            let d = mega.disks[current].ok_or(ENODEV)?;
            match msg.label {
                fs::BLK_ATTACH if msg.cap != NO_CAP => {
                    clients.attach(badge, msg.cap as Handle).map(|_| 0)
                }
                fs::BLK_INFO => {
                    DiskInfo::new(d.sectors, mega.count, &d.model).encode(&mut reply);
                    Ok(d.sectors)
                }
                // The firmware answers for its virtual disks' caches: it
                // writes through unless the controller's own memory is
                // backed by a battery.
                fs::BLK_FLUSH => Ok(0),
                fs::BLK_STATS => {
                    stats[current].encode(&mut reply);
                    Ok(reply.data[0])
                }
                fs::BLK_SELECT => {
                    if msg.data[0] >= mega.count as u64 {
                        return Err(ENODEV);
                    }
                    selected[slot.ok_or(EINVAL)?] = msg.data[0] as usize;
                    Ok(0)
                }
                fs::BLK_READ | fs::BLK_WRITE => {
                    let write = msg.label == fs::BLK_WRITE;
                    let (sector, count) = (msg.data[0], msg.data[1] as usize);
                    match clients.buffer(badge) {
                        Some(buf)
                            if count > 0
                                && count * SECTOR <= buf.len()
                                && count * SECTOR <= BUF_SIZE
                                && sector
                                    .checked_add(count as u64)
                                    .is_some_and(|e| e <= d.sectors) =>
                        {
                            let bytes = count * SECTOR;
                            if write {
                                mega.data()[..bytes].copy_from_slice(&buf[..bytes]);
                            }
                            let start = fs::tsc();
                            mega.io(write, d.target, sector, count)?;
                            stats[current].record(write, bytes, start);
                            if !write {
                                buf[..bytes].copy_from_slice(&mega.data()[..bytes]);
                            }
                            Ok(count as u64)
                        }
                        _ => Err(EINVAL),
                    }
                }
                _ => Err(EINVAL),
            }
        })();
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
