//! NVMe disk driver, written from the NVM Express Base Specification 2.0
//! and the NVM Command Set Specification. It drives namespace 1 of one
//! controller (the usual layout of an NVMe SSD).
//!
//! Capabilities: 0 = the controller's registers (BAR0, device memory),
//! 1 = the block endpoint to serve (receive right). Requests follow the
//! BLK protocol in `libfoddi::fs` in 512-byte sectors; namespaces
//! formatted with 4096-byte blocks are translated (writes that do not
//! cover whole blocks read the block first). Start argument 0 = the size
//! of the register window in bytes.
//!
//! One admin queue pair and one I/O queue pair, one command at a time,
//! completion found by polling the completion queue's phase tag (no
//! interrupts yet). Without a usable namespace the driver answers every
//! request with "no device", so nobody waits on it.

#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};
use libfoddi::fs::{self, BUF_SIZE, Clients, DiskInfo, Health, Identity, Media, SECTOR};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::println;
use libfoddi::syscall::{self, EINVAL, EIO, ENODEV};

libfoddi::entry!(main);

const REGS: Handle = 0;
const ENDPOINT: Handle = 1;

const REGS_ADDR: u64 = 0x1000_0000;
const DMA_ADDR: u64 = 0x1100_0000;
const CLIENTS_BASE: u64 = 0x2000_0000;

// Controller registers.
const REG_CAP: usize = 0x00;
const REG_VS: usize = 0x08;
const REG_CC: usize = 0x14;
const REG_CSTS: usize = 0x1c;
const REG_AQA: usize = 0x24;
const REG_ASQ: usize = 0x28;
const REG_ACQ: usize = 0x30;
const DOORBELLS: usize = 0x1000;

const CC_EN: u32 = 1 << 0;
/// I/O submission and completion queue entry sizes: 64 (2^6) and 16 (2^4) bytes.
const CC_IOSQES: u32 = 6 << 16;
const CC_IOCQES: u32 = 4 << 20;
const CSTS_RDY: u32 = 1 << 0;
const CSTS_CFS: u32 = 1 << 1;

// Admin commands.
const ADMIN_CREATE_SQ: u8 = 0x01;
const ADMIN_CREATE_CQ: u8 = 0x05;
const ADMIN_IDENTIFY: u8 = 0x06;
const ADMIN_GET_LOG_PAGE: u8 = 0x02;
/// The SMART / Health Information log page (NVMe Base 5.16.1.3).
const LOG_HEALTH: u32 = 0x02;
// NVM commands.
/// Flush (NVM Command Set 3.2): the volatile write cache to the medium.
const IO_FLUSH: u8 = 0x00;
const IO_WRITE: u8 = 0x01;
const IO_READ: u8 = 0x02;
/// Dataset Management (NVM Command Set 3.2.3) with the deallocate
/// attribute: up to 256 ranges of 16 bytes.
const IO_DSM: u8 = 0x09;
const DSM_DEALLOCATE: u32 = 1 << 2;
const DSM_RANGES: usize = 256;

/// Entries per queue (each queue fits in one page).
const QUEUE: u16 = 16;
const PAGE: usize = 4096;

// DMA region (physically contiguous, page aligned): admin SQ, admin CQ,
// I/O SQ, I/O CQ, a PRP list, then the data area (one buffer plus one
// block of slack for 4K-block translation).
const ASQ_OFF: usize = 0;
const ACQ_OFF: usize = PAGE;
const IOSQ_OFF: usize = 2 * PAGE;
const IOCQ_OFF: usize = 3 * PAGE;
const PRP_LIST_OFF: usize = 4 * PAGE;
const DATA_OFF: usize = 5 * PAGE;
const DATA_SIZE: usize = BUF_SIZE + 2 * PAGE;
const DMA_SIZE: usize = DATA_OFF + DATA_SIZE;

/// How long a command may take before the controller counts as broken.
const TIMEOUT_MS: u64 = 10_000;

/// One submission/completion queue pair.
struct Queue {
    id: u16,
    sq: usize,
    cq: usize,
    tail: u16,
    head: u16,
    phase: bool,
    cid: u16,
}

struct Nvme {
    regs: *mut u8,
    dma: *mut u8,
    dma_phys: u64,
    /// Doorbell stride in bytes.
    stride: usize,
    admin: Queue,
    io: Queue,
    /// Namespace size in its own blocks, and the block size.
    blocks: u64,
    block_size: usize,
    model: [u8; 32],
    identity: Identity,
}

fn wait(mut done: impl FnMut() -> bool) -> Result<(), i64> {
    let start = syscall::uptime_ms();
    while !done() {
        if syscall::uptime_ms() - start > TIMEOUT_MS {
            return Err(EIO);
        }
        syscall::yield_now();
    }
    Ok(())
}

impl Nvme {
    fn reg32(&self, off: usize) -> u32 {
        // SAFETY: offsets are inside the mapped register window.
        unsafe { read_volatile(self.regs.add(off) as *const u32) }
    }

    fn set_reg32(&self, off: usize, v: u32) {
        // SAFETY: as above.
        unsafe { write_volatile(self.regs.add(off) as *mut u32, v) }
    }

    fn reg64(&self, off: usize) -> u64 {
        self.reg32(off) as u64 | (self.reg32(off + 4) as u64) << 32
    }

    fn set_reg64(&self, off: usize, v: u64) {
        self.set_reg32(off, v as u32);
        self.set_reg32(off + 4, (v >> 32) as u32);
    }

    fn at(&self, off: usize) -> *mut u8 {
        // SAFETY: callers pass offsets inside the DMA region.
        unsafe { self.dma.add(off) }
    }

    fn phys(&self, off: usize) -> u64 {
        self.dma_phys + off as u64
    }

    fn data(&self) -> &'static mut [u8] {
        // SAFETY: the data area is DATA_SIZE bytes of the DMA region,
        // used by one command at a time.
        unsafe { core::slice::from_raw_parts_mut(self.at(DATA_OFF), DATA_SIZE) }
    }

    /// Submits a command on `admin` or the I/O queue and waits for its
    /// completion. `cdw` are command dwords 10-15. The data, if any, is
    /// `bytes` long at the start of the data area, or at `prp1` when
    /// given (queue creation names the queue's page there).
    fn submit(
        &mut self,
        admin: bool,
        opcode: u8,
        nsid: u32,
        bytes: usize,
        cdw: [u32; 6],
        prp1: Option<u64>,
    ) -> Result<(), i64> {
        let data = prp1.unwrap_or(self.phys(DATA_OFF));
        // PRP 1: the first page; PRP 2: the second page, or a list of the
        // pages after the first when there are more than two.
        let pages = bytes.div_ceil(PAGE);
        let prp2 = match pages {
            0 | 1 => 0,
            2 => data + PAGE as u64,
            _ => {
                let list = self.at(PRP_LIST_OFF) as *mut u64;
                for i in 1..pages {
                    // SAFETY: the list page holds 512 entries; a buffer
                    // has at most DATA_SIZE / PAGE of them.
                    unsafe { write_volatile(list.add(i - 1), data + (i * PAGE) as u64) };
                }
                self.phys(PRP_LIST_OFF)
            }
        };
        let stride = self.stride;
        let q = if admin { &mut self.admin } else { &mut self.io };
        q.cid = q.cid.wrapping_add(1);
        let cid = q.cid;
        let entry = (q.sq + q.tail as usize * 64) as *mut u32;
        let words: [u32; 16] = [
            opcode as u32 | (cid as u32) << 16,
            nsid,
            0,
            0,
            0,
            0,
            data as u32,
            (data >> 32) as u32,
            prp2 as u32,
            (prp2 >> 32) as u32,
            cdw[0],
            cdw[1],
            cdw[2],
            cdw[3],
            cdw[4],
            cdw[5],
        ];
        for (i, w) in words.iter().enumerate() {
            // SAFETY: the entry is one of QUEUE 64-byte slots of the
            // queue's page in the DMA region.
            unsafe { write_volatile(entry.add(i), *w) };
        }
        q.tail = (q.tail + 1) % QUEUE;
        fence(Ordering::SeqCst);
        let (sq_bell, cq_bell) = (
            DOORBELLS + (2 * q.id as usize) * stride,
            DOORBELLS + (2 * q.id as usize + 1) * stride,
        );
        let tail = q.tail;
        let (cq, head, phase) = (q.cq, q.head, q.phase);
        // SAFETY: doorbells lie in the register window (checked at set-up).
        unsafe { write_volatile(self.regs.add(sq_bell) as *mut u32, tail as u32) };
        // The completion entry's dword 3: command id, phase tag, status.
        let slot = (cq + head as usize * 16 + 12) as *const u32;
        // SAFETY: a 16-byte slot of the completion queue's page.
        let read = || unsafe { read_volatile(slot) };
        let done = wait(|| (read() >> 16 & 1 != 0) == phase);
        if done.is_err() {
            println!("nvme: command {opcode:#x} timed out (csts {:#x})", self.reg32(REG_CSTS));
            return Err(EIO);
        }
        fence(Ordering::SeqCst);
        let dw3 = read();
        let q = if admin { &mut self.admin } else { &mut self.io };
        q.head = (q.head + 1) % QUEUE;
        if q.head == 0 {
            q.phase = !q.phase;
        }
        let head = q.head;
        // SAFETY: as above.
        unsafe { write_volatile(self.regs.add(cq_bell) as *mut u32, head as u32) };
        let status = dw3 >> 17 & 0x7fff;
        if dw3 & 0xffff != cid as u32 || status != 0 {
            println!("nvme: command {opcode:#x} failed: status {status:#x}");
            return Err(EIO);
        }
        Ok(())
    }

    /// Resets and enables the controller with the admin queues.
    fn enable(&mut self) -> Result<(), i64> {
        let cap = self.reg64(REG_CAP);
        let timeout_ms = ((cap >> 24) & 0xff).max(1) * 500;
        let ready = |nvme: &Nvme, want: bool| {
            let start = syscall::uptime_ms();
            loop {
                let csts = nvme.reg32(REG_CSTS);
                if csts & CSTS_CFS != 0 {
                    return Err(EIO);
                }
                if (csts & CSTS_RDY != 0) == want {
                    return Ok(());
                }
                if syscall::uptime_ms() - start > timeout_ms {
                    return Err(EIO);
                }
                syscall::yield_now();
            }
        };
        let cc = self.reg32(REG_CC);
        if cc & CC_EN != 0 {
            self.set_reg32(REG_CC, cc & !CC_EN);
        }
        ready(self, false)?;
        // SAFETY: the queue pages are in the DMA region.
        unsafe { core::ptr::write_bytes(self.dma, 0, DATA_OFF) };
        let n = QUEUE as u32 - 1;
        self.set_reg32(REG_AQA, n | n << 16);
        self.set_reg64(REG_ASQ, self.phys(ASQ_OFF));
        self.set_reg64(REG_ACQ, self.phys(ACQ_OFF));
        // NVM command set, 4 KiB pages (MPS 0), round robin.
        self.set_reg32(REG_CC, CC_EN | CC_IOSQES | CC_IOCQES);
        ready(self, true)
    }

    fn identify(&mut self) -> Result<(), i64> {
        // Controller (CNS 1): model number in bytes 24-63.
        self.submit(true, ADMIN_IDENTIFY, 0, PAGE, [1, 0, 0, 0, 0, 0], None)?;
        let d = self.data();
        for (i, c) in self.model.iter_mut().enumerate() {
            let b = d[24 + i];
            *c = if (0x20..0x7f).contains(&b) { b } else { b' ' };
        }
        // Bytes 4-23: serial number; 64-71: firmware revision; ONCS
        // (bytes 520-521) bit 2: Dataset Management.
        self.identity.media = Media::Nvme;
        self.identity.serial.copy_from_slice(&d[4..24]);
        self.identity.firmware.copy_from_slice(&d[64..72]);
        self.identity.features = fs::FEATURE_SMART;
        if u16::from_le_bytes([d[520], d[521]]) & 1 << 2 != 0 {
            self.identity.features |= fs::FEATURE_TRIM;
        }
        // Namespace 1 (CNS 0): size in blocks, formatted LBA format.
        self.submit(true, ADMIN_IDENTIFY, 1, PAGE, [0, 0, 0, 0, 0, 0], None)?;
        let d = self.data();
        self.blocks = u64::from_le_bytes(d[0..8].try_into().unwrap());
        let flbas = (d[26] & 0x0f | (d[26] >> 5 & 3) << 4) as usize;
        let lbaf = u32::from_le_bytes(d[128 + 4 * flbas..132 + 4 * flbas].try_into().unwrap());
        let lbads = (lbaf >> 16) & 0xff;
        let metadata = lbaf & 0xffff;
        if self.blocks == 0 || !(9..=12).contains(&lbads) || metadata != 0 {
            println!(
                "nvme: namespace 1 not usable (blocks {}, 2^{lbads}-byte blocks)",
                self.blocks
            );
            return Err(ENODEV);
        }
        self.block_size = 1 << lbads;
        Ok(())
    }

    fn create_io_queues(&mut self) -> Result<(), i64> {
        let size = (QUEUE as u32 - 1) << 16;
        // Completion queue 1: physically contiguous, no interrupts.
        let cq = Some(self.phys(IOCQ_OFF));
        self.submit(true, ADMIN_CREATE_CQ, 0, 0, [size | 1, 1, 0, 0, 0, 0], cq)?;
        // Submission queue 1, completing on queue 1.
        let sq = Some(self.phys(IOSQ_OFF));
        self.submit(true, ADMIN_CREATE_SQ, 0, 0, [size | 1, 1 | 1 << 16, 0, 0, 0, 0], sq)
    }

    /// The namespace size in 512-byte sectors.
    fn sectors(&self) -> u64 {
        self.blocks * (self.block_size / SECTOR) as u64
    }

    /// Moves `count` native blocks at `lba` between the disk and the start
    /// of the data area.
    fn io(&mut self, write: bool, lba: u64, count: usize) -> Result<(), i64> {
        let op = if write { IO_WRITE } else { IO_READ };
        let bytes = count * self.block_size;
        let cdw = [lba as u32, (lba >> 32) as u32, count as u32 - 1, 0, 0, 0];
        self.submit(false, op, 1, bytes, cdw, None)
    }

    fn flush(&mut self) -> Result<(), i64> {
        self.submit(false, IO_FLUSH, 1, 0, [0; 6], None)
    }

    /// The SMART / Health Information log (global, namespace FFFFFFFFh):
    /// byte 0 critical warning, 1-2 composite temperature (kelvin), 5
    /// percentage used, 128-143 power-on hours, 160-175 media errors.
    fn health(&mut self) -> Health {
        // Dwords of the log: 512 bytes = 128 dwords, so NUMDL = 127.
        let cdw10 = LOG_HEALTH | 127 << 16;
        if self
            .submit(true, ADMIN_GET_LOG_PAGE, 0xffff_ffff, 512, [cdw10, 0, 0, 0, 0, 0], None)
            .is_err()
        {
            return Health::default();
        }
        let d = self.data();
        let le128 = |at: usize| u64::from_le_bytes(d[at..at + 8].try_into().unwrap());
        let kelvin = u16::from_le_bytes([d[1], d[2]]) as i32;
        let clamp = |v: u64| v.min(u32::MAX as u64) as u32;
        Health {
            monitored: true,
            // Bits 0-4: spare below threshold, temperature, reliability
            // degraded, read only, volatile backup failed.
            failing: d[0] & 0x1d != 0,
            temperature: (kelvin > 0).then(|| (kelvin - 273).clamp(0, 255) as u8),
            power_on_hours: Some(clamp(le128(128))),
            reallocated: None,
            pending: None,
            wear: Some(d[5]),
            media_errors: Some(clamp(le128(160))),
        }
    }

    /// Deallocates `count` 512-byte sectors from `sector`: whole native
    /// blocks only (partial blocks at the ends are left alone).
    fn trim(&mut self, sector: u64, count: u64) -> Result<(), i64> {
        if !self.identity.trim() || sector.checked_add(count).is_none_or(|e| e > self.sectors()) {
            return Err(EINVAL);
        }
        let per = (self.block_size / SECTOR) as u64;
        let mut lba = sector.div_ceil(per);
        let end = (sector + count) / per;
        while lba < end {
            let ranges = &mut self.data()[..DSM_RANGES * 16];
            ranges.fill(0);
            let mut n = 0;
            while lba < end && n < DSM_RANGES {
                let len = (end - lba).min(u32::MAX as u64);
                ranges[n * 16 + 4..n * 16 + 8].copy_from_slice(&(len as u32).to_le_bytes());
                ranges[n * 16 + 8..n * 16 + 16].copy_from_slice(&lba.to_le_bytes());
                lba += len;
                n += 1;
            }
            let cdw = [n as u32 - 1, DSM_DEALLOCATE, 0, 0, 0, 0];
            self.submit(false, IO_DSM, 1, DSM_RANGES * 16, cdw, None)?;
        }
        Ok(())
    }

    /// Reads or writes `count` 512-byte sectors at `sector` from or into
    /// `buf`, translating to the namespace's block size.
    fn transfer(&mut self, write: bool, sector: u64, buf: &mut [u8]) -> Result<(), i64> {
        let per = (self.block_size / SECTOR) as u64;
        let first = sector / per;
        let last = (sector + (buf.len() / SECTOR) as u64).div_ceil(per);
        let count = (last - first) as usize;
        let skip = ((sector % per) as usize) * SECTOR;
        let aligned = skip == 0 && buf.len().is_multiple_of(self.block_size);
        if write {
            if !aligned {
                self.io(false, first, count)?;
            }
            self.data()[skip..skip + buf.len()].copy_from_slice(buf);
            self.io(true, first, count)
        } else {
            self.io(false, first, count)?;
            buf.copy_from_slice(&self.data()[skip..skip + buf.len()]);
            Ok(())
        }
    }
}

fn setup() -> Result<Nvme, i64> {
    let window = libfoddi::start_args()[0] as usize;
    ipc::mem_map(REGS, REGS_ADDR)?;
    let mem = ipc::mem_create_dma(DMA_SIZE as u64)?;
    ipc::mem_map(mem, DMA_ADDR)?;
    let dma_phys = ipc::mem_phys(mem, 0)?;
    let mut nvme = Nvme {
        regs: REGS_ADDR as *mut u8,
        dma: DMA_ADDR as *mut u8,
        dma_phys,
        stride: 4,
        admin: Queue { id: 0, sq: 0, cq: 0, tail: 0, head: 0, phase: true, cid: 0 },
        io: Queue { id: 1, sq: 0, cq: 0, tail: 0, head: 0, phase: true, cid: 0 },
        blocks: 0,
        block_size: SECTOR,
        model: [b' '; 32],
        identity: Identity::default(),
    };
    nvme.admin.sq = DMA_ADDR as usize + ASQ_OFF;
    nvme.admin.cq = DMA_ADDR as usize + ACQ_OFF;
    nvme.io.sq = DMA_ADDR as usize + IOSQ_OFF;
    nvme.io.cq = DMA_ADDR as usize + IOCQ_OFF;
    let cap = nvme.reg64(REG_CAP);
    nvme.stride = 4 << ((cap >> 32) & 0xf);
    // Doorbells of queues 0 and 1 must be inside the window; 4 KiB pages
    // must be allowed (CAP.MPSMIN = 0).
    if DOORBELLS + 4 * nvme.stride > window || (cap >> 48) & 0xf != 0 {
        println!("nvme: unsupported controller (cap {cap:#x})");
        return Err(ENODEV);
    }
    let vs = nvme.reg32(REG_VS);
    nvme.enable().inspect_err(|_| println!("nvme: the controller did not start"))?;
    nvme.identify()?;
    nvme.create_io_queues()?;
    let info = DiskInfo::new(nvme.sectors(), 1, &nvme.model);
    println!(
        "nvme: ready, NVMe {}.{}, {} sectors ({} MiB, {}-byte blocks), {}{}",
        vs >> 16,
        vs >> 8 & 0xff,
        nvme.sectors(),
        nvme.sectors() * SECTOR as u64 / (1024 * 1024),
        nvme.block_size,
        info.model(),
        if nvme.identity.trim() { ", TRIM" } else { "" }
    );
    Ok(nvme)
}

fn main() -> i32 {
    let mut nvme = setup().inspect_err(|e| {
        if *e != ENODEV {
            println!("nvme: initialisation failed: error {e}");
        }
    });
    let mut clients = Clients::new(CLIENTS_BASE);
    let mut msg = Message::new(0);
    let mut stats = fs::IoStats::default();
    let Ok((mut token, mut badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
    loop {
        let mut reply = Message::new(0);
        let result: Result<u64, i64> = match (&mut nvme, msg.label) {
            (Err(_), _) => Err(ENODEV),
            (Ok(_), fs::BLK_ATTACH) if msg.cap != NO_CAP => {
                clients.attach(badge, msg.cap as Handle).map(|_| 0)
            }
            (Ok(n), fs::BLK_INFO) => {
                DiskInfo::new(n.sectors(), 1, &n.model).encode(&mut reply);
                Ok(n.sectors())
            }
            (Ok(n), fs::BLK_HEALTH) => {
                n.health().encode(&mut reply);
                Ok(reply.data[0])
            }
            (Ok(n), fs::BLK_IDENTIFY) => {
                n.identity.encode(&mut reply);
                Ok(reply.data[0])
            }
            (Ok(n), fs::BLK_TRIM) => n.trim(msg.data[0], msg.data[1]).map(|_| msg.data[1]),
            (Ok(n), fs::BLK_FLUSH) => n.flush().map(|_| 0),
            (Ok(_), fs::BLK_STATS) => {
                stats.encode(&mut reply);
                Ok(reply.data[0])
            }
            (Ok(_), fs::BLK_SELECT) if msg.data[0] == 0 && clients.index(badge).is_some() => Ok(0),
            (Ok(_), fs::BLK_SELECT) => Err(ENODEV),
            (Ok(n), fs::BLK_READ | fs::BLK_WRITE) => {
                let write = msg.label == fs::BLK_WRITE;
                let (sector, count) = (msg.data[0], msg.data[1] as usize);
                let total = n.sectors();
                match clients.buffer(badge) {
                    Some(buf)
                        if count > 0
                            && count * SECTOR <= buf.len()
                            && sector.checked_add(count as u64).is_some_and(|e| e <= total) =>
                    {
                        let start = fs::tsc();
                        let r = n.transfer(write, sector, &mut buf[..count * SECTOR]);
                        if r.is_ok() {
                            stats.record(write, count * SECTOR, start);
                        }
                        r.map(|_| count as u64)
                    }
                    _ => Err(EINVAL),
                }
            }
            _ => Err(EINVAL),
        };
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
