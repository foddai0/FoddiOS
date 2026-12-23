//! AHCI (SATA) disk driver, written from the Serial ATA AHCI 1.3.1
//! specification and the ATA command set (ACS). It drives the SATA disks
//! of the controller (up to eight): the default disks of VirtualBox and of
//! most PCs. Each client works on one disk, the first until it selects
//! another (`BLK_SELECT`).
//!
//! Capabilities: 0 = the controller's registers (ABAR, BAR5, device
//! memory), 1 = the block endpoint to serve (receive right). Requests
//! follow the BLK protocol in `libfoddi::fs`. Start argument 0 = the size
//! of the register window in bytes.
//!
//! Like virtio-blk, one command is in flight at a time and completion is
//! found by polling the port's command-issue register. Without a disk the
//! driver answers every request with "no device", so nobody waits on it.

#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};
use libfoddi::fs::{
    self, BUF_SIZE, Clients, DiskInfo, Health, Identity, MAX_CLIENTS, Media, SECTOR,
};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::println;
use libfoddi::syscall::{self, EINVAL, EIO, ENODEV};

libfoddi::entry!(main);

const REGS: Handle = 0;
const ENDPOINT: Handle = 1;

const REGS_ADDR: u64 = 0x1000_0000;
const DMA_ADDR: u64 = 0x1100_0000;
const CLIENTS_BASE: u64 = 0x2000_0000;

// HBA (generic host control) registers.
const HBA_CAP: usize = 0x00;
const HBA_GHC: usize = 0x04;
const HBA_PI: usize = 0x0c;
const GHC_AE: u32 = 1 << 31;

// Port registers, at 0x100 + port * 0x80.
const PX_CLB: usize = 0x00;
const PX_CLBU: usize = 0x04;
const PX_FB: usize = 0x08;
const PX_FBU: usize = 0x0c;
const PX_IS: usize = 0x10;
const PX_IE: usize = 0x14;
const PX_CMD: usize = 0x18;
const PX_TFD: usize = 0x20;
const PX_SIG: usize = 0x24;
const PX_SSTS: usize = 0x28;
const PX_SERR: usize = 0x30;
const PX_CI: usize = 0x38;

const CMD_ST: u32 = 1 << 0;
const CMD_FRE: u32 = 1 << 4;
const CMD_FR: u32 = 1 << 14;
const CMD_CR: u32 = 1 << 15;
const TFD_ERR: u32 = 1 << 0;
const TFD_DRQ: u32 = 1 << 3;
const TFD_BSY: u32 = 1 << 7;
/// Task file error status in PxIS.
const IS_TFES: u32 = 1 << 30;
/// Signature of an ATA disk (ATAPI drives, such as the CD, differ).
const SIG_ATA: u32 = 0x0000_0101;

const ATA_IDENTIFY: u8 = 0xec;
const ATA_READ_DMA_EXT: u8 = 0x25;
const ATA_WRITE_DMA_EXT: u8 = 0x35;
/// DATA SET MANAGEMENT (ACS-3 7.5) with the TRIM bit in the feature: the
/// data is a list of 8-byte ranges (48-bit LBA, 16-bit count).
const ATA_DSM: u8 = 0x06;
/// FLUSH CACHE and FLUSH CACHE EXT: the disk may take 30 seconds or more
/// (ATA8-ACS 7.14).
const ATA_FLUSH: u8 = 0xe7;
const ATA_FLUSH_EXT: u8 = 0xea;
const FLUSH_TIMEOUT_MS: u64 = 60_000;
const DSM_TRIM: u8 = 0x01;
/// Ranges in one 512-byte block of a DATA SET MANAGEMENT list.
const DSM_RANGES: usize = SECTOR / 8;
/// Longest range one entry can hold.
const DSM_MAX: u64 = 0xffff;
/// S.M.A.R.T. (ATA8-ACS 7.52): the feature selects the function; the
/// LBA's middle bytes must hold the 0xC24F signature.
const ATA_SMART: u8 = 0xb0;
const SMART_READ_DATA: u8 = 0xd0;
const SMART_ENABLE: u8 = 0xd8;
const SMART_RETURN_STATUS: u8 = 0xda;
const SMART_LBA: u64 = 0xc2_4f00;
/// The D2H register FIS in the received FIS area.
const RFIS_OFF: usize = FIS_OFF + 0x40;
const FIS_H2D: u8 = 0x27;

// DMA region layout (physically contiguous): command list (1 KiB
// aligned), received FIS area (256 bytes), one command table (128-byte
// aligned) with one PRD entry, then the data buffer.
const CMD_LIST_OFF: usize = 0x0000;
const FIS_OFF: usize = 0x0400;
const TABLE_OFF: usize = 0x0800;
const DATA_OFF: usize = 0x1000;
const DMA_SIZE: usize = DATA_OFF + BUF_SIZE;
/// Each disk's DMA region is mapped in its own window from `DMA_ADDR`.
const DMA_WINDOW: u64 = 0x10_0000;
const MAX_DISKS: usize = 8;

/// How long a command may take before the disk counts as broken.
const TIMEOUT_MS: u64 = 5000;

struct Disk {
    regs: *mut u8,
    port: usize,
    dma: *mut u8,
    dma_phys: u64,
    sectors: u64,
    /// The model name from IDENTIFY DEVICE, space padded.
    model: [u8; 32],
    /// IDENTIFY word 82 bit 0: the disk has S.M.A.R.T.
    smart: bool,
    flush_ext: bool,
    /// Kind, TRIM support, serial number and firmware (ADR-0048).
    identity: Identity,
}

fn reg(regs: *mut u8, off: usize) -> u32 {
    // SAFETY: callers pass offsets inside the mapped register window.
    unsafe { read_volatile(regs.add(off) as *const u32) }
}

fn set_reg(regs: *mut u8, off: usize, value: u32) {
    // SAFETY: as above.
    unsafe { write_volatile(regs.add(off) as *mut u32, value) }
}

/// Waits until `done` holds, up to `TIMEOUT_MS`.
fn wait(done: impl FnMut() -> bool) -> Result<(), i64> {
    wait_for(TIMEOUT_MS, done)
}

fn wait_for(ms: u64, mut done: impl FnMut() -> bool) -> Result<(), i64> {
    let start = syscall::uptime_ms();
    while !done() {
        if syscall::uptime_ms() - start > ms {
            return Err(EIO);
        }
        syscall::yield_now();
    }
    Ok(())
}

impl Disk {
    fn port_reg(&self, off: usize) -> u32 {
        reg(self.regs, 0x100 + self.port * 0x80 + off)
    }

    fn set_port_reg(&self, off: usize, value: u32) {
        set_reg(self.regs, 0x100 + self.port * 0x80 + off, value)
    }

    fn at(&self, off: usize) -> *mut u8 {
        // SAFETY: callers pass offsets inside the DMA region.
        unsafe { self.dma.add(off) }
    }

    /// Stops the port's command engine and FIS reception (section 10.1.2).
    fn stop(&self) -> Result<(), i64> {
        let cmd = self.port_reg(PX_CMD);
        self.set_port_reg(PX_CMD, cmd & !CMD_ST);
        wait(|| self.port_reg(PX_CMD) & CMD_CR == 0)?;
        let cmd = self.port_reg(PX_CMD);
        self.set_port_reg(PX_CMD, cmd & !CMD_FRE);
        wait(|| self.port_reg(PX_CMD) & CMD_FR == 0)
    }

    /// Points the port at our command list and FIS area and starts it.
    fn start(&self) -> Result<(), i64> {
        self.stop()?;
        let clb = self.dma_phys + CMD_LIST_OFF as u64;
        let fb = self.dma_phys + FIS_OFF as u64;
        self.set_port_reg(PX_CLB, clb as u32);
        self.set_port_reg(PX_CLBU, (clb >> 32) as u32);
        self.set_port_reg(PX_FB, fb as u32);
        self.set_port_reg(PX_FBU, (fb >> 32) as u32);
        // Clear old errors and interrupt status; we poll, so no interrupts.
        self.set_port_reg(PX_SERR, u32::MAX);
        self.set_port_reg(PX_IS, u32::MAX);
        self.set_port_reg(PX_IE, 0);
        let cmd = self.port_reg(PX_CMD);
        self.set_port_reg(PX_CMD, cmd | CMD_FRE);
        wait(|| self.port_reg(PX_TFD) & (TFD_BSY | TFD_DRQ) == 0)?;
        let cmd = self.port_reg(PX_CMD);
        self.set_port_reg(PX_CMD, cmd | CMD_ST);
        Ok(())
    }

    /// Runs one ATA command in slot 0. `write` moves `bytes` from the data
    /// area to the disk, otherwise from the disk into it.
    fn command(
        &mut self,
        command: u8,
        lba: u64,
        count: u16,
        bytes: usize,
        write: bool,
    ) -> Result<(), i64> {
        self.command_with(command, 0, lba, count, bytes, write)
    }

    /// [`Disk::command`] with a feature byte; `bytes` may be 0 for a
    /// command without data.
    fn command_with(
        &mut self,
        command: u8,
        feature: u8,
        lba: u64,
        count: u16,
        bytes: usize,
        write: bool,
    ) -> Result<(), i64> {
        wait(|| self.port_reg(PX_TFD) & (TFD_BSY | TFD_DRQ) == 0)?;
        let table = self.dma_phys + TABLE_OFF as u64;
        let data = self.dma_phys + DATA_OFF as u64;
        // SAFETY: the command header, command table and PRD entry all lie
        // in the DMA region, which only this driver and the HBA use.
        unsafe {
            // Command header 0: FIS length 5 dwords, write flag, one PRD.
            let header = self.at(CMD_LIST_OFF) as *mut u32;
            let prds = if bytes > 0 { 1 } else { 0 };
            write_volatile(header, 5 | (write as u32) << 6 | prds << 16);
            write_volatile(header.add(1), 0);
            write_volatile(header.add(2), table as u32);
            write_volatile(header.add(3), (table >> 32) as u32);
            // Command FIS (register, host to device).
            let fis = self.at(TABLE_OFF);
            core::ptr::write_bytes(fis, 0, 0x80);
            let bytes_fis = [
                FIS_H2D,
                0x80, // command, not control
                command,
                feature,
                lba as u8,
                (lba >> 8) as u8,
                (lba >> 16) as u8,
                0x40, // device: LBA mode
                (lba >> 24) as u8,
                (lba >> 32) as u8,
                (lba >> 40) as u8,
                0,
                count as u8,
                (count >> 8) as u8,
                0,
                0,
            ];
            for (i, b) in bytes_fis.iter().enumerate() {
                write_volatile(fis.add(i), *b);
            }
            // PRD entry 0 at offset 0x80 of the table.
            let prd = self.at(TABLE_OFF + 0x80) as *mut u32;
            write_volatile(prd, data as u32);
            write_volatile(prd.add(1), (data >> 32) as u32);
            write_volatile(prd.add(2), 0);
            write_volatile(prd.add(3), (bytes as u32 - 1) & 0x3f_ffff);
        }
        fence(Ordering::SeqCst);
        self.set_port_reg(PX_IS, u32::MAX);
        self.set_port_reg(PX_CI, 1);
        let flush = command == ATA_FLUSH || command == ATA_FLUSH_EXT;
        let limit = if flush { FLUSH_TIMEOUT_MS } else { TIMEOUT_MS };
        let done = wait_for(limit, || {
            self.port_reg(PX_CI) & 1 == 0 || self.port_reg(PX_IS) & IS_TFES != 0
        });
        fence(Ordering::SeqCst);
        let failed = self.port_reg(PX_IS) & IS_TFES != 0 || self.port_reg(PX_TFD) & TFD_ERR != 0;
        if done.is_err() || failed {
            println!(
                "ahci: command {command:#x} at {lba} failed (tfd {:#x}, is {:#x})",
                self.port_reg(PX_TFD),
                self.port_reg(PX_IS)
            );
            // Restart the port so the next command can run.
            let _ = self.start();
            return Err(EIO);
        }
        Ok(())
    }

    fn data(&self) -> &'static mut [u8] {
        // SAFETY: the data area is BUF_SIZE bytes of the DMA region, used by
        // one command at a time.
        unsafe { core::slice::from_raw_parts_mut(self.at(DATA_OFF), BUF_SIZE) }
    }

    /// Reads the disk size and model from IDENTIFY DEVICE (words 100-103:
    /// sectors addressable with 48-bit LBA, words 60-61 for 28-bit only
    /// disks; words 27-46: the model, two characters per word, high byte
    /// first).
    fn identify(&mut self) -> Result<(), i64> {
        self.command(ATA_IDENTIFY, 0, 0, SECTOR, false)?;
        let d = self.data();
        let word = |i: usize| u16::from_le_bytes([d[2 * i], d[2 * i + 1]]) as u64;
        let lba48 = word(100) | word(101) << 16 | word(102) << 32 | word(103) << 48;
        self.sectors = if lba48 != 0 { lba48 } else { word(60) | word(61) << 16 };
        for (i, c) in self.model.iter_mut().enumerate() {
            let b = d[54 + (i ^ 1)];
            *c = if (0x20..0x7f).contains(&b) { b } else { b' ' };
        }
        self.smart = word(82) & 1 != 0;
        // Word 83 bit 13: FLUSH CACHE EXT.
        self.flush_ext = word(83) & 1 << 13 != 0;
        // Words 10-19: serial number; 23-26: firmware revision (two
        // characters per word, high byte first, like the model).
        let id = &mut self.identity;
        for (i, c) in id.serial.iter_mut().enumerate() {
            *c = d[20 + (i ^ 1)];
        }
        for (i, c) in id.firmware.iter_mut().enumerate() {
            *c = d[46 + (i ^ 1)];
        }
        // Word 217: nominal media rotation rate (1: not rotating, an SSD;
        // 0x0401-0xfffe: revolutions per minute). Word 169 bit 0: TRIM.
        let rotation = word(217);
        id.media = match rotation {
            1 => Media::Ssd,
            _ => Media::Hdd,
        };
        id.rpm = if (0x401..0xffff).contains(&rotation) { rotation as u16 } else { 0 };
        id.features = 0;
        if word(169) & 1 != 0 {
            id.features |= fs::FEATURE_TRIM;
        }
        if self.smart {
            id.features |= fs::FEATURE_SMART;
        }
        Ok(())
    }

    /// Trims `count` sectors from `sector`, up to 64 ranges of 65,535
    /// sectors per command.
    fn trim(&mut self, mut sector: u64, mut count: u64) -> Result<(), i64> {
        if !self.identity.trim() {
            return Err(EINVAL);
        }
        if sector.checked_add(count).is_none_or(|e| e > self.sectors) {
            return Err(EINVAL);
        }
        while count > 0 {
            let block = &mut self.data()[..SECTOR];
            block.fill(0);
            let mut ranges = 0;
            while count > 0 && ranges < DSM_RANGES {
                let n = count.min(DSM_MAX);
                let entry = sector | n << 48;
                block[ranges * 8..ranges * 8 + 8].copy_from_slice(&entry.to_le_bytes());
                sector += n;
                count -= n;
                ranges += 1;
            }
            // The count field is the number of 512-byte blocks of ranges.
            self.command_with(ATA_DSM, DSM_TRIM, 0, 1, SECTOR, true)?;
        }
        Ok(())
    }

    /// Writes the disk's cache to the medium.
    fn flush(&mut self) -> Result<(), i64> {
        let command = if self.flush_ext { ATA_FLUSH_EXT } else { ATA_FLUSH };
        self.command_with(command, 0, 0, 0, 0, false)
    }

    /// The disk's health from S.M.A.R.T.: RETURN STATUS (the disk puts
    /// 0x2CF4 in the LBA's middle bytes when a threshold is exceeded) and
    /// the attributes from READ DATA.
    fn health(&mut self) -> Health {
        let mut h = Health::default();
        if !self.smart {
            return h;
        }
        // Turned on by default on most disks; asking again does no harm.
        let _ = self.command_with(ATA_SMART, SMART_ENABLE, SMART_LBA, 0, 0, false);
        if self.command_with(ATA_SMART, SMART_RETURN_STATUS, SMART_LBA, 0, 0, false).is_err() {
            return h;
        }
        h.monitored = true;
        // SAFETY: the received FIS area lies in the DMA region; the HBA
        // wrote the D2H register FIS before clearing the command bit.
        let (mid, high) =
            unsafe { (read_volatile(self.at(RFIS_OFF + 5)), read_volatile(self.at(RFIS_OFF + 6))) };
        h.failing = (mid, high) == (0xf4, 0x2c);
        if self.command_with(ATA_SMART, SMART_READ_DATA, SMART_LBA, 1, SECTOR, false).is_ok() {
            h.read_attributes(&self.data()[..SECTOR]);
        }
        h
    }

    fn info(&self, disks: usize) -> DiskInfo {
        DiskInfo::new(self.sectors, disks, &self.model)
    }
}

/// True if `port` has a working ATA disk.
fn has_disk(regs: *mut u8, port: usize) -> bool {
    let base = 0x100 + port * 0x80;
    let ssts = reg(regs, base + PX_SSTS);
    // Device present with communication established, interface active.
    ssts & 0xf == 3 && (ssts >> 8) & 0xf == 1 && reg(regs, base + PX_SIG) == SIG_ATA
}

/// The disks found, in port order.
struct Disks {
    list: [Option<Disk>; MAX_DISKS],
    count: usize,
}

fn setup() -> Result<Disks, i64> {
    let window = libfoddi::start_args()[0] as usize;
    ipc::mem_map(REGS, REGS_ADDR)?;
    let regs = REGS_ADDR as *mut u8;
    set_reg(regs, HBA_GHC, reg(regs, HBA_GHC) | GHC_AE);
    let ports = (reg(regs, HBA_CAP) & 0x1f) + 1;
    let implemented = reg(regs, HBA_PI);
    let mut disks = Disks { list: [const { None }; MAX_DISKS], count: 0 };
    for port in (0..32).filter(|p| implemented & 1 << p != 0) {
        if disks.count == MAX_DISKS || 0x100 + (port + 1) * 0x80 > window {
            break;
        }
        if !has_disk(regs, port) {
            continue;
        }
        let dma = DMA_ADDR + disks.count as u64 * DMA_WINDOW;
        let mem = ipc::mem_create_dma(DMA_SIZE as u64)?;
        ipc::mem_map(mem, dma)?;
        let dma_phys = ipc::mem_phys(mem, 0)?;
        let mut disk = Disk {
            regs,
            port,
            dma: dma as *mut u8,
            dma_phys,
            sectors: 0,
            model: [b' '; 32],
            smart: false,
            flush_ext: false,
            identity: Identity::default(),
        };
        if let Err(e) = disk.start().and_then(|_| disk.identify()) {
            println!("ahci: the disk on port {port} does not answer: error {e}");
            continue;
        }
        let model = disk.info(0);
        println!(
            "ahci: {}, disk on port {port}, {} sectors ({} MiB), {} ({}{})",
            if disks.count == 0 { "ready" } else { "also" },
            disk.sectors,
            disk.sectors * SECTOR as u64 / (1024 * 1024),
            model.model(),
            if disk.identity.media == Media::Ssd { "SSD" } else { "hard disk" },
            if disk.identity.trim() { ", TRIM" } else { "" }
        );
        disks.list[disks.count] = Some(disk);
        disks.count += 1;
    }
    if disks.count == 0 {
        println!("ahci: {ports} port(s), no SATA disk");
        return Err(ENODEV);
    }
    Ok(disks)
}

fn main() -> i32 {
    let mut disks = setup().inspect_err(|e| {
        if *e != ENODEV {
            println!("ahci: initialisation failed: error {e}");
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
            let disks = disks.as_mut().map_err(|_| ENODEV)?;
            let slot = clients.index(badge);
            let current = slot.map_or(0, |i| selected[i]);
            let d = disks.list[current].as_mut().ok_or(ENODEV)?;
            match msg.label {
                fs::BLK_ATTACH if msg.cap != NO_CAP => {
                    clients.attach(badge, msg.cap as Handle).map(|_| 0)
                }
                fs::BLK_INFO => {
                    d.info(disks.count).encode(&mut reply);
                    Ok(d.sectors)
                }
                fs::BLK_HEALTH => {
                    d.health().encode(&mut reply);
                    Ok(reply.data[0])
                }
                fs::BLK_IDENTIFY => {
                    d.identity.encode(&mut reply);
                    Ok(reply.data[0])
                }
                fs::BLK_TRIM => d.trim(msg.data[0], msg.data[1]).map(|_| msg.data[1]),
                fs::BLK_FLUSH => d.flush().map(|_| 0),
                fs::BLK_STATS => {
                    stats[current].encode(&mut reply);
                    Ok(reply.data[0])
                }
                fs::BLK_SELECT => {
                    let index = msg.data[0] as usize;
                    if msg.data[0] >= disks.count as u64 {
                        return Err(ENODEV);
                    }
                    selected[slot.ok_or(EINVAL)?] = index;
                    Ok(0)
                }
                fs::BLK_READ | fs::BLK_WRITE => {
                    let write = msg.label == fs::BLK_WRITE;
                    let (sector, count) = (msg.data[0], msg.data[1] as usize);
                    match clients.buffer(badge) {
                        Some(buf)
                            if count > 0
                                && count * SECTOR <= buf.len()
                                && sector
                                    .checked_add(count as u64)
                                    .is_some_and(|e| e <= d.sectors) =>
                        {
                            let bytes = count * SECTOR;
                            if write {
                                d.data()[..bytes].copy_from_slice(&buf[..bytes]);
                            }
                            let op = if write { ATA_WRITE_DMA_EXT } else { ATA_READ_DMA_EXT };
                            let start = fs::tsc();
                            let r = d.command(op, sector, count as u16, bytes, write);
                            if r.is_ok() {
                                stats[current].record(write, bytes, start);
                            }
                            if r.is_ok() && !write {
                                buf[..bytes].copy_from_slice(&d.data()[..bytes]);
                            }
                            r.map(|_| count as u64)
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
