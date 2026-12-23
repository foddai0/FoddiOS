//! USB driver (userspace): the xHCI host controller found on every PC made
//! in the last decade, with hubs, keyboards and mice (HID boot protocol)
//! and USB disks (mass storage, Bulk-Only Transport with SCSI commands).
//! Written from the public specifications: xHCI 1.2, USB 2.0 and 3.2, HID
//! 1.11 and the HID usage tables, Mass Storage Bulk-Only 1.0, SPC and SBC.
//!
//! Capabilities: 0 = the controller's registers (BAR0, device memory),
//! 1 = the display server endpoint (SEND, input badge) for keys and mouse
//! motion, 2 = the endpoint to serve (receive right): the USB disk's block
//! endpoint, or one of our own on a controller that does not serve
//! storage, 3 = the controller's interrupt (MSI or MSI-X), if it has one.
//! Start arguments: 0 = size of the register window, 1 = flags (bit 0 an
//! interrupt is in capability 3, bit 1 serve the USB disk), 2 = the
//! controller's number.
//!
//! Devices can come and go at any time (port status change events). The
//! USB disk speaks the BLK protocol of `libfoddi::fs`; after the disk
//! changes, reads and writes fail with "no device" until the client asks
//! for the size again (`BLK_INFO`), so a filesystem never writes its idea
//! of one stick onto another.

#![no_std]
#![no_main]

mod hc;
mod hid;
mod hub;
mod msc;
mod usb;

use hc::{Hc, HcMemory, MAX_SLOTS};
use hid::KeyState;
use libfoddi::device::{irq_ack, irq_bind};
use libfoddi::fs::{self, BUF_SIZE, Clients, SECTOR};
use libfoddi::ipc::{self, Handle, Message, NO_CAP, NOTIFICATION};
use libfoddi::println;
use libfoddi::syscall::{EINVAL, EIO, ENODEV, ENOMEM};
use usb::{Device, Usb};

libfoddi::entry!(main);

const REGS: Handle = 0;
const DISPLAY: Handle = 1;
const ENDPOINT: Handle = 2;
const IRQ: Handle = 3;

const REGS_ADDR: u64 = 0x1000_0000;
const DMA_ADDR: u64 = 0x1100_0000;
const BULK_ADDR: u64 = 0x1200_0000;
const SCRATCH_ADDR: u64 = 0x1300_0000;
const CLIENTS_BASE: u64 = 0x2000_0000;

/// Notification bits.
const BIT_IRQ: u64 = 1;
/// Once a second: look at the event ring even if an interrupt got lost.
const BIT_TICK: u64 = 2;
const BIT_REPEAT: u64 = 4;
/// Without an interrupt: poll every 10 ms.
const BIT_POLL: u64 = 8;

/// Largest scratchpad buffer count the controller may ask for (1023).
const MAX_SCRATCH: usize = 1023;

/// Clients that asked for the disk size since the disk last changed.
struct Validated {
    badges: [u64; 8],
    disk_generation: u64,
}

fn setup(serves_storage: bool, msi: bool) -> Result<Usb, i64> {
    let window = libfoddi::start_args()[0] as usize;
    ipc::mem_map(REGS, REGS_ADDR)?;
    let mmio = REGS_ADDR as *mut u8;
    if window < 0x1000 {
        return Err(EINVAL);
    }
    let (scratch_count, _) = Hc::probe(mmio);
    if scratch_count > MAX_SCRATCH {
        return Err(EINVAL);
    }

    let dma = ipc::mem_create_dma(usb::DMA_SIZE as u64)?;
    ipc::mem_map(dma, DMA_ADDR)?;
    let dma_phys = ipc::mem_phys(dma, 0)?;
    // The bulk buffer must not cross a 64 KiB boundary (one TRB moves at
    // most 64 KiB): take the aligned 64 KiB inside 128 KiB.
    let bulk = ipc::mem_create_dma(2 * msc::BULK_SIZE as u64)?;
    ipc::mem_map(bulk, BULK_ADDR)?;
    let bulk_phys = ipc::mem_phys(bulk, 0)?;
    let skip = (0x1_0000 - (bulk_phys & 0xffff)) & 0xffff;
    // Scratchpad buffers: pages the controller keeps for itself.
    let mut scratch = [0u64; MAX_SCRATCH];
    let mut done = 0;
    while done < scratch_count {
        let pages = (scratch_count - done).min(256);
        let mem = ipc::mem_create_dma(pages as u64 * 4096)?;
        ipc::mem_map(mem, SCRATCH_ADDR + done as u64 * 4096)?;
        let phys = ipc::mem_phys(mem, 0)?;
        for p in 0..pages {
            scratch[done + p] = phys + p as u64 * 4096;
        }
        done += pages;
    }
    let highest = [dma_phys + usb::DMA_SIZE as u64, bulk_phys + 2 * msc::BULK_SIZE as u64]
        .into_iter()
        .chain(scratch[..scratch_count].iter().map(|p| p + 4096))
        .max()
        .unwrap_or(0);

    let base = DMA_ADDR as *mut u8;
    let at = |off: usize| {
        // SAFETY: offsets inside the DMA region.
        (unsafe { base.add(off) }, dma_phys + off as u64)
    };
    let mem = HcMemory {
        dcbaa: at(usb::DCBAA_OFF),
        cmd: at(usb::CMD_OFF),
        events: at(usb::EVENTS_OFF),
        erst: at(usb::ERST_OFF),
        scratchpad_array: at(usb::SCRATCH_ARRAY_OFF),
    };
    let hc = Hc::start(mmio, mem, &scratch[..scratch_count], msi)?;
    if !hc.ac64 && highest > 1 << 32 {
        println!("xhci: controller cannot reach memory above 4 GiB");
        return Err(ENOMEM);
    }
    println!(
        "xhci: controller {} ready, {} ports ({} USB 3), {} slots, {} scratchpad pages{}",
        libfoddi::start_args()[2],
        hc.ports,
        hc.usb3_ports.count_ones(),
        hc.slots,
        scratch_count,
        if msi { "" } else { ", polling" }
    );
    let ports = hc.ports;
    Ok(Usb {
        hc,
        dma: (base, dma_phys),
        // SAFETY: `skip` < 64 KiB, inside the 128 KiB bulk object.
        bulk: (unsafe { (BULK_ADDR as *mut u8).add(skip as usize) }, bulk_phys + skip),
        dev: [Device::empty(); MAX_SLOTS + 1],
        failed_ports: 0,
        port_pending: if ports >= 64 { u64::MAX } else { (1 << ports) - 1 },
        storage: None,
        disks_seen: 0,
        serves_storage,
        kbd: KeyState::new(),
        display: DISPLAY,
    })
}

impl Usb {
    /// Handles everything the events asked for: new and removed devices,
    /// hub port changes, stalled interrupt endpoints, keyboard lights.
    fn service(&mut self) {
        self.poll();
        while self.port_pending != 0 {
            let p = self.port_pending.trailing_zeros() as usize;
            self.port_pending &= !(1 << p);
            if p < self.hc.ports {
                self.root_port_changed(p + 1);
            }
            self.poll();
        }
        for slot in 1..=MAX_SLOTS {
            if !self.dev[slot].used {
                continue;
            }
            let rearm =
                self.dev[slot].eps.iter().any(|e| e.kind == usb::EpKind::HubStatus && e.seen);
            if self.dev[slot].hub_ports > 0 && (self.dev[slot].hub_pending != 0 || rearm) {
                self.hub_service(slot);
            }
            for i in 1..usb::MAX_EPS {
                if self.dev[slot].used && self.dev[slot].eps[i].halted {
                    self.recover(slot, i);
                    self.queue_interrupt(slot, i);
                }
            }
        }
        if self.kbd.leds_dirty {
            self.update_leds();
        }
    }

    fn storage_generation(&self) -> u64 {
        if self.storage.is_some() { self.disks_seen } else { 0 }
    }
}

fn main() -> i32 {
    let flags = libfoddi::start_args()[1];
    let msi = flags & 1 != 0;
    let serves_storage = flags & 2 != 0;
    let mut usb = match setup(serves_storage, msi) {
        Ok(u) => u,
        Err(e) => {
            println!("xhci: initialisation failed: error {e}");
            // Keep answering so the USB disk's users do not wait forever.
            return serve_without_controller();
        }
    };
    let Ok(events) = ipc::notify_create() else { return 1 };
    if (msi && irq_bind(IRQ, events, BIT_IRQ).is_err())
        || ipc::notify_bind(ENDPOINT, events).is_err()
    {
        println!("xhci: cannot bind the interrupt");
        return 1;
    }
    let _ = ipc::notify_after(events, BIT_TICK, 1000);
    if !msi {
        let _ = ipc::notify_after(events, BIT_POLL, 10);
    }
    usb.service();
    println!("xhci: devices attached at start handled");

    let mut clients = Clients::new(CLIENTS_BASE);
    // Reads and writes of the USB disk plugged in now.
    let mut stats = fs::IoStats::default();
    let mut valid = Validated { badges: [0; 8], disk_generation: usb.storage_generation() };
    let mut repeat_armed = false;
    let mut msg = Message::new(0);
    loop {
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == NOTIFICATION {
            let bits = msg.data[0];
            if bits & BIT_IRQ != 0 {
                let _ = irq_ack(IRQ);
            }
            if bits & BIT_TICK != 0 {
                let _ = ipc::notify_after(events, BIT_TICK, 1000);
                usb.check_ports();
            }
            if bits & BIT_POLL != 0 {
                let _ = ipc::notify_after(events, BIT_POLL, 10);
            }
            usb.service();
            if bits & BIT_REPEAT != 0 {
                repeat_armed = false;
                if let Some(ms) = usb.repeat_keys() {
                    repeat_armed = ipc::notify_after(events, BIT_REPEAT, ms).is_ok();
                }
            }
        } else {
            let gen_now = usb.storage_generation();
            if gen_now != valid.disk_generation {
                valid.disk_generation = gen_now;
                valid.badges = [0; 8];
                stats = fs::IoStats::default();
            }
            let mut stats_reply = None;
            let result: Result<u64, i64> = match msg.label {
                fs::BLK_ATTACH if msg.cap != NO_CAP => {
                    clients.attach(badge, msg.cap as Handle).map(|_| 0)
                }
                fs::BLK_INFO => match &usb.storage {
                    Some(s) => {
                        let sectors = s.sectors;
                        if !valid.badges.contains(&badge)
                            && let Some(free) = valid.badges.iter_mut().find(|b| **b == 0)
                        {
                            *free = badge;
                        }
                        Ok(sectors)
                    }
                    None => Err(ENODEV),
                },
                fs::BLK_STATS => {
                    let mut m = Message::new(0);
                    stats.encode(&mut m);
                    stats_reply = Some(m);
                    Ok(stats.reads)
                }
                fs::BLK_READ | fs::BLK_WRITE | fs::BLK_FLUSH
                    if usb.storage.is_none() || !valid.badges.contains(&badge) =>
                {
                    Err(ENODEV)
                }
                fs::BLK_FLUSH => usb.storage_flush().map(|_| 0),
                fs::BLK_READ | fs::BLK_WRITE => {
                    let write = msg.label == fs::BLK_WRITE;
                    let (sector, count) = (msg.data[0], msg.data[1] as usize);
                    match clients.buffer(badge) {
                        Some(buf) if count > 0 && count * SECTOR <= buf.len().min(BUF_SIZE) => {
                            let bytes = count * SECTOR;
                            if write {
                                usb.bulk_data()[..bytes].copy_from_slice(&buf[..bytes]);
                            }
                            let start = fs::tsc();
                            let r = usb.storage_rw(sector, count, write);
                            if r.is_ok() {
                                stats.record(write, bytes, start);
                            }
                            if r.is_ok() && !write {
                                buf[..bytes].copy_from_slice(&usb.bulk_data()[..bytes]);
                            }
                            r.map(|_| count as u64)
                                .map_err(|e| if usb.storage.is_none() { ENODEV } else { e })
                        }
                        _ => Err(EINVAL),
                    }
                }
                _ => Err(EINVAL),
            };
            let mut reply = stats_reply.unwrap_or(Message::new(0));
            match result {
                Ok(v) => reply.data[0] = v,
                Err(e) => reply.label = e as u64,
            }
            let _ = ipc::reply(token, &reply);
            // Devices may have come or gone meanwhile.
            usb.service();
        }
        if !repeat_armed && let Some(ms) = usb.repeat_keys() {
            repeat_armed = ipc::notify_after(events, BIT_REPEAT, ms).is_ok();
        }
    }
}

/// Without a working controller: answer "no device" for ever.
fn serve_without_controller() -> i32 {
    let mut msg = Message::new(0);
    loop {
        let Ok(token) = ipc::recv(ENDPOINT, &mut msg) else { return 1 };
        let label = if msg.label == fs::BLK_ATTACH { EIO } else { ENODEV };
        let _ = ipc::reply(token, &Message::new(label as u64));
    }
}
