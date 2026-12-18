//! The guest's disk: a virtio block device with the legacy PCI interface,
//! written from the virtio 1.2 specification (sections 4.1.4.8 and 5.2),
//! backed by an image file on a FoddiOS volume through the vfs.
//!
//! Requests are served at once, while the virtual CPU waits: a request is
//! a header (type, sector), data buffers and a status byte, each checked
//! against the guest's memory and the image size.

use crate::guest::Memory;
use crate::virtq::{DESC_WRITE, Desc, Queue};
use libfoddi::fs::{FileInfo, Mount};

const QUEUE_SIZE: u16 = 128;
const SECTOR: u64 = 512;
/// Feature bits: the most data segments per request (seg_max), flush.
const FEATURE_SEG_MAX: u32 = 1 << 2;
const FEATURE_FLUSH: u32 = 1 << 9;
const FEATURES: u32 = FEATURE_SEG_MAX | FEATURE_FLUSH;
const T_IN: u32 = 0;
const T_OUT: u32 = 1;
const T_FLUSH: u32 = 4;
const T_GET_ID: u32 = 8;
const S_OK: u8 = 0;
const S_IOERR: u8 = 1;
const S_UNSUPP: u8 = 2;
/// The size of the register block (the common header and the device
/// configuration up to seg_max), as a power of two for the BAR.
pub const REGISTERS: u16 = 0x40;

pub struct Disk {
    mount: Mount,
    file: FileInfo,
    sectors: u64,
    guest_features: u32,
    select: u16,
    status: u8,
    isr: u8,
    queue: Queue,
    pub reads: u64,
    pub writes: u64,
}

impl Disk {
    /// A disk over the image `file` of `mount` (its size is rounded down
    /// to whole sectors).
    pub fn new(mount: Mount, file: FileInfo) -> Disk {
        Disk {
            mount,
            sectors: file.size / SECTOR,
            file,
            guest_features: 0,
            select: 0,
            status: 0,
            isr: 0,
            queue: Queue::new(QUEUE_SIZE),
            reads: 0,
            writes: 0,
        }
    }

    pub fn sectors(&self) -> u64 {
        self.sectors
    }

    pub fn irq(&self) -> bool {
        self.isr != 0
    }

    fn registers(&self) -> [u8; REGISTERS as usize] {
        let mut r = [0u8; REGISTERS as usize];
        r[0..4].copy_from_slice(&FEATURES.to_le_bytes());
        r[4..8].copy_from_slice(&self.guest_features.to_le_bytes());
        let first = self.select == 0;
        let pfn = if first { self.queue.pfn } else { 0 };
        r[8..12].copy_from_slice(&pfn.to_le_bytes());
        let size = if first { QUEUE_SIZE } else { 0 };
        r[12..14].copy_from_slice(&size.to_le_bytes());
        r[14..16].copy_from_slice(&self.select.to_le_bytes());
        r[0x12] = self.status;
        r[0x13] = self.isr;
        // Device configuration: capacity (sectors), size_max, seg_max.
        r[0x14..0x1c].copy_from_slice(&self.sectors.to_le_bytes());
        r[0x20..0x24].copy_from_slice(&(QUEUE_SIZE as u32 - 2).to_le_bytes());
        r
    }

    pub fn read(&mut self, offset: u16, size: u32) -> u32 {
        let r = self.registers();
        let mut v = 0u32;
        for i in 0..size as usize {
            v |= (*r.get(offset as usize + i).unwrap_or(&0xff) as u32) << (8 * i);
        }
        if offset == 0x13 {
            self.isr = 0; // reading the ISR clears it
        }
        v
    }

    pub fn write(&mut self, mem: &mut Memory, offset: u16, v: u32) {
        match offset {
            0x04 => self.guest_features = v & FEATURES,
            0x08 if self.select == 0 => self.queue.set_pfn(v),
            0x0e => self.select = v as u16,
            0x10 if v == 0 => self.serve(mem),
            0x12 => {
                self.status = v as u8;
                if v as u8 == 0 {
                    self.guest_features = 0;
                    self.select = 0;
                    self.isr = 0;
                    self.queue.set_pfn(0);
                }
            }
            _ => {}
        }
    }

    /// Serves every request the guest queued.
    fn serve(&mut self, mem: &mut Memory) {
        let mut q = self.queue;
        let mut chain = [Desc { addr: 0, len: 0, flags: 0, next: 0 }; QUEUE_SIZE as usize];
        while let Some(head) = q.take(mem) {
            let n = q.chain(mem, head, &mut chain);
            let written = self.request(mem, &chain[..n]);
            q.give_back(mem, head, written);
            self.isr |= 1;
        }
        self.queue = q;
    }

    /// One request: header, data, status. Returns the bytes written to the
    /// guest (data read plus the status byte).
    fn request(&mut self, mem: &mut Memory, chain: &[Desc]) -> u32 {
        let (Some(header), Some(status)) = (chain.first(), chain.last()) else { return 0 };
        if chain.len() < 2 || status.flags & DESC_WRITE == 0 || status.len < 1 || header.len < 16 {
            return 0;
        }
        let data = &chain[1..chain.len() - 1];
        let (kind, sector) = match (mem.read32(header.addr), mem.read64(header.addr + 8)) {
            (Some(k), Some(s)) => (k, s),
            _ => return 0,
        };
        let mut written = 0u32;
        let result = match kind {
            T_IN | T_OUT => self.transfer(mem, kind == T_IN, sector, data, &mut written),
            T_FLUSH => S_OK, // writes reach the volume before they complete
            T_GET_ID => {
                const ID: &[u8] = b"foddios-vm-disk";
                match data.first() {
                    Some(d) if d.flags & DESC_WRITE != 0 => {
                        let n = (d.len as usize).min(20);
                        if let Some(dst) = mem.slice_mut(d.addr as usize, n) {
                            dst.fill(0);
                            let k = ID.len().min(n);
                            dst[..k].copy_from_slice(&ID[..k]);
                            written = n as u32;
                        }
                        S_OK
                    }
                    _ => S_IOERR,
                }
            }
            _ => S_UNSUPP,
        };
        let _ = mem.slice_mut(status.addr as usize, 1).map(|s| s[0] = result);
        written + 1
    }

    fn transfer(
        &mut self,
        mem: &mut Memory,
        is_read: bool,
        sector: u64,
        data: &[Desc],
        written: &mut u32,
    ) -> u8 {
        let total: u64 = data.iter().map(|d| d.len as u64).sum();
        let end = sector.checked_mul(SECTOR).and_then(|s| s.checked_add(total));
        if end.is_none_or(|e| e > self.sectors * SECTOR) {
            return S_IOERR;
        }
        let mut at = sector * SECTOR;
        for d in data {
            // A read fills buffers the device writes, a write reads them.
            if (d.flags & DESC_WRITE != 0) != is_read {
                return S_IOERR;
            }
            let Some(buf) = mem.slice_mut(d.addr as usize, d.len as usize) else {
                return S_IOERR;
            };
            let mut done = 0;
            while done < buf.len() {
                let r = if is_read {
                    self.mount.read(&self.file, at + done as u64, &mut buf[done..])
                } else {
                    self.mount.write(&mut self.file, at + done as u64, &buf[done..])
                };
                match r {
                    Ok(n) if n > 0 => done += n,
                    _ => return S_IOERR,
                }
            }
            if is_read {
                *written += d.len;
            }
            at += d.len as u64;
        }
        if is_read {
            self.reads += 1;
        } else {
            self.writes += 1;
        }
        S_OK
    }
}
