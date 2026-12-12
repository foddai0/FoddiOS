//! virtio block device driver, legacy (virtio 0.9.5 / "transitional")
//! PCI interface through I/O ports. Written from the virtio specification.
//!
//! Capabilities: 0 = the device's I/O port range (BAR0), 1 = the block
//! endpoint to serve (receive right). Requests follow the BLK protocol in
//! `libfoddi::fs`.
//!
//! One request is in flight at a time and completion is detected by polling
//! the used ring (interrupt routing for PCI devices comes later).

#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};
use libfoddi::device::{port_in, port_in16, port_in32, port_out, port_out16, port_out32};
use libfoddi::fs::{self, BUF_SIZE, Clients, SECTOR};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::syscall::{EINVAL, EIO};
use libfoddi::{println, syscall};

libfoddi::entry!(main);

const PORTS: Handle = 0;
const ENDPOINT: Handle = 1;

// Legacy register offsets from the start of BAR0.
const REG_GUEST_FEATURES: u16 = 0x04;
const REG_QUEUE_ADDRESS: u16 = 0x08;
const REG_QUEUE_SIZE: u16 = 0x0c;
const REG_QUEUE_SELECT: u16 = 0x0e;
const REG_QUEUE_NOTIFY: u16 = 0x10;
const REG_STATUS: u16 = 0x12;
/// Device-specific configuration (no MSI-X): capacity in sectors (u64).
const REG_CAPACITY: u16 = 0x14;

const STATUS_ACKNOWLEDGE: u8 = 1;
const STATUS_DRIVER: u8 = 2;
const STATUS_DRIVER_OK: u8 = 4;
const STATUS_FAILED: u8 = 0x80;

const DESC_NEXT: u16 = 1;
const DESC_WRITE: u16 = 2;

const REQ_IN: u32 = 0;
const REQ_OUT: u32 = 1;

// Layout of the DMA region (physically contiguous).
const DMA_ADDR: u64 = 0x1000_0000;
const DESC_OFF: usize = 0x0000;
const AVAIL_OFF: usize = 0x1000;
const USED_OFF: usize = 0x2000;
const HEADER_OFF: usize = 0x3000;
const STATUS_OFF: usize = 0x3010;
const DATA_OFF: usize = 0x4000;
const DMA_SIZE: usize = DATA_OFF + BUF_SIZE;
/// Largest queue the layout above has room for.
const MAX_QUEUE: u16 = 256;

/// Clients' shared buffers are mapped from here.
const CLIENTS_BASE: u64 = 0x2000_0000;

struct Device {
    base: u16,
    dma: *mut u8,
    dma_phys: u64,
    queue_size: u16,
    avail_idx: u16,
    used_idx: u16,
    sectors: u64,
}

impl Device {
    fn reg(&self, off: u16) -> u16 {
        self.base + off
    }

    fn at<T>(&self, off: usize) -> *mut T {
        // SAFETY: callers pass offsets inside the DMA region.
        unsafe { self.dma.add(off) as *mut T }
    }

    fn init(base: u16) -> Result<Device, i64> {
        let mem = ipc::mem_create_dma(DMA_SIZE as u64)?;
        ipc::mem_map(mem, DMA_ADDR)?;
        let dma_phys = ipc::mem_phys(mem, 0)?;
        let mut dev = Device {
            base,
            dma: DMA_ADDR as *mut u8,
            dma_phys,
            queue_size: 0,
            avail_idx: 0,
            used_idx: 0,
            sectors: 0,
        };
        // Reset, then announce ourselves.
        port_out(PORTS, dev.reg(REG_STATUS), 0)?;
        port_out(PORTS, dev.reg(REG_STATUS), STATUS_ACKNOWLEDGE)?;
        port_out(PORTS, dev.reg(REG_STATUS), STATUS_ACKNOWLEDGE | STATUS_DRIVER)?;
        // No optional features needed.
        port_out32(PORTS, dev.reg(REG_GUEST_FEATURES), 0)?;

        port_out16(PORTS, dev.reg(REG_QUEUE_SELECT), 0)?;
        let size = port_in16(PORTS, dev.reg(REG_QUEUE_SIZE))?;
        if size == 0 || size > MAX_QUEUE {
            port_out(PORTS, dev.reg(REG_STATUS), STATUS_FAILED)?;
            println!("virtio-blk: unsupported queue size {size}");
            return Err(EIO);
        }
        dev.queue_size = size;
        // The legacy interface takes the page number of the queue.
        port_out32(PORTS, dev.reg(REG_QUEUE_ADDRESS), (dma_phys / 4096) as u32)?;
        port_out(
            PORTS,
            dev.reg(REG_STATUS),
            STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_DRIVER_OK,
        )?;

        let lo = port_in32(PORTS, dev.reg(REG_CAPACITY))? as u64;
        let hi = port_in32(PORTS, dev.reg(REG_CAPACITY + 4))? as u64;
        dev.sectors = hi << 32 | lo;
        // Silence unused-read warnings on registers we only need for debugging.
        let _ = port_in(PORTS, dev.reg(REG_STATUS));
        Ok(dev)
    }

    fn set_desc(&self, i: usize, addr: u64, len: u32, flags: u16, next: u16) {
        let d = self.at::<u8>(DESC_OFF + i * 16);
        // SAFETY: descriptor `i` lies in the descriptor table of the DMA region.
        unsafe {
            write_volatile(d as *mut u64, addr);
            write_volatile(d.add(8) as *mut u32, len);
            write_volatile(d.add(12) as *mut u16, flags);
            write_volatile(d.add(14) as *mut u16, next);
        }
    }

    /// Runs one request: `write` sends `count` sectors from the data area,
    /// otherwise reads them into it.
    fn transfer(&mut self, write: bool, sector: u64, count: usize) -> Result<(), i64> {
        let len = (count * SECTOR) as u32;
        let header = self.at::<u8>(HEADER_OFF);
        // SAFETY: the header and status bytes are in the DMA region.
        unsafe {
            write_volatile(header as *mut u32, if write { REQ_OUT } else { REQ_IN });
            write_volatile(header.add(4) as *mut u32, 0);
            write_volatile(header.add(8) as *mut u64, sector);
            write_volatile(self.at::<u8>(STATUS_OFF), 0xff);
        }
        let phys = self.dma_phys;
        self.set_desc(0, phys + HEADER_OFF as u64, 16, DESC_NEXT, 1);
        let data_flags = if write { DESC_NEXT } else { DESC_NEXT | DESC_WRITE };
        self.set_desc(1, phys + DATA_OFF as u64, len, data_flags, 2);
        self.set_desc(2, phys + STATUS_OFF as u64, 1, DESC_WRITE, 0);

        let slot = (self.avail_idx % self.queue_size) as usize;
        // SAFETY: the avail ring is in the DMA region; slot < queue size.
        unsafe {
            write_volatile(self.at::<u16>(AVAIL_OFF + 4 + slot * 2), 0);
            fence(Ordering::SeqCst);
            self.avail_idx = self.avail_idx.wrapping_add(1);
            write_volatile(self.at::<u16>(AVAIL_OFF + 2), self.avail_idx);
        }
        fence(Ordering::SeqCst);
        port_out16(PORTS, self.reg(REG_QUEUE_NOTIFY), 0)?;

        // Wait for the device to put the request in the used ring.
        let used = self.at::<u16>(USED_OFF + 2);
        // SAFETY: the used index is in the DMA region; the device writes it.
        while unsafe { read_volatile(used) } == self.used_idx {
            syscall::yield_now();
        }
        fence(Ordering::SeqCst);
        self.used_idx = self.used_idx.wrapping_add(1);
        // SAFETY: as above.
        let status = unsafe { read_volatile(self.at::<u8>(STATUS_OFF)) };
        if status == 0 { Ok(()) } else { Err(EIO) }
    }

    fn data(&self) -> &'static mut [u8] {
        // SAFETY: the data area is BUF_SIZE bytes of the DMA region, used by
        // one request at a time.
        unsafe { core::slice::from_raw_parts_mut(self.at::<u8>(DATA_OFF), BUF_SIZE) }
    }
}

fn main() -> i32 {
    let base = libfoddi::start_args()[0] as u16;
    let mut dev = match Device::init(base) {
        Ok(d) => d,
        Err(e) => {
            println!("virtio-blk: initialisation failed: error {e}");
            return 1;
        }
    };
    println!(
        "virtio-blk: ready, {} sectors ({} MiB)",
        dev.sectors,
        dev.sectors * SECTOR as u64 / (1024 * 1024)
    );

    let mut clients = Clients::new(CLIENTS_BASE);
    let mut msg = Message::new(0);
    let Ok((mut token, mut badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
    loop {
        let result: Result<u64, i64> = match msg.label {
            fs::BLK_ATTACH if msg.cap != NO_CAP => {
                clients.attach(badge, msg.cap as Handle).map(|_| 0)
            }
            // One disk per driver: `data[1]` = 1 disk, no model name.
            fs::BLK_INFO => Ok(dev.sectors),
            fs::BLK_SELECT if msg.data[0] == 0 && clients.index(badge).is_some() => Ok(0),
            fs::BLK_SELECT => Err(libfoddi::syscall::ENODEV),
            fs::BLK_READ | fs::BLK_WRITE => {
                let write = msg.label == fs::BLK_WRITE;
                let (sector, count) = (msg.data[0], msg.data[1] as usize);
                match clients.buffer(badge) {
                    Some(buf)
                        if count > 0
                            && count * SECTOR <= buf.len()
                            && sector
                                .checked_add(count as u64)
                                .is_some_and(|e| e <= dev.sectors) =>
                    {
                        let bytes = count * SECTOR;
                        if write {
                            dev.data()[..bytes].copy_from_slice(&buf[..bytes]);
                        }
                        let r = dev.transfer(write, sector, count);
                        if r.is_ok() && !write {
                            buf[..bytes].copy_from_slice(&dev.data()[..bytes]);
                        }
                        r.map(|_| count as u64)
                    }
                    _ => Err(EINVAL),
                }
            }
            _ => Err(EINVAL),
        };
        let mut reply = Message::new(0);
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
