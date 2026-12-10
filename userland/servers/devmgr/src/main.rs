//! Device manager. It enumerates the PCI bus through the legacy
//! configuration mechanism (ports 0xCF8/0xCFC), reports what it finds and
//! starts drivers for the devices it knows, giving each driver only its
//! device's I/O ports.
//!
//! Capabilities: 0 = I/O ports 0xCF8-0xCFF, 1 = all I/O ports (to hand out
//! device ranges), 2 = the block endpoint for the disk driver.

#![no_std]
#![no_main]

use libfoddi::device::ports_narrow;
use libfoddi::device::{port_in32, port_out32};
use libfoddi::ipc::{Handle, rights};
use libfoddi::println;
use libfoddi::process::{self, Grant};

libfoddi::entry!(main);

const PCI: Handle = 0;
const ALL_PORTS: Handle = 1;
const BLOCK_ENDPOINT: Handle = 2;

const VIRTIO_VENDOR: u32 = 0x1af4;
/// Transitional virtio block device (legacy interface available).
const VIRTIO_BLK_LEGACY: u32 = 0x1001;
const CONFIG_ADDRESS: u16 = 0xcf8;
const CONFIG_DATA: u16 = 0xcfc;

fn address(bus: u8, dev: u8, func: u8, offset: u8) -> u32 {
    1 << 31 | (bus as u32) << 16 | (dev as u32) << 11 | (func as u32) << 8 | (offset as u32 & 0xfc)
}

fn read(bus: u8, dev: u8, func: u8, offset: u8) -> u32 {
    if port_out32(PCI, CONFIG_ADDRESS, address(bus, dev, func, offset)).is_err() {
        return u32::MAX;
    }
    port_in32(PCI, CONFIG_DATA).unwrap_or(u32::MAX)
}

fn write(bus: u8, dev: u8, func: u8, offset: u8, value: u32) {
    if port_out32(PCI, CONFIG_ADDRESS, address(bus, dev, func, offset)).is_ok() {
        let _ = port_out32(PCI, CONFIG_DATA, value);
    }
}

/// The I/O port range of BAR0, if it is an I/O BAR: (base, size).
fn io_bar0(bus: u8, dev: u8, func: u8) -> Option<(u16, u16)> {
    let bar = read(bus, dev, func, 0x10);
    if bar & 1 == 0 {
        return None;
    }
    // Size the BAR: write all ones, read back the mask, restore.
    write(bus, dev, func, 0x10, u32::MAX);
    let mask = read(bus, dev, func, 0x10) & !3;
    write(bus, dev, func, 0x10, bar);
    let size = (!mask).wrapping_add(1) & 0xffff;
    let base = bar & 0xfffc;
    if size == 0 || base == 0 {
        return None;
    }
    Some((base as u16, size as u16))
}

/// Starts the virtio block driver for the device at bus/dev/func.
fn start_virtio_blk(bus: u8, dev: u8, func: u8) {
    let Some((base, size)) = io_bar0(bus, dev, func) else {
        println!("devmgr: virtio-blk has no I/O BAR, skipped");
        return;
    };
    // Enable I/O space decoding and bus mastering (the device does DMA).
    let command = read(bus, dev, func, 0x04);
    write(bus, dev, func, 0x04, command | 0x1 | 0x4);
    let ports = match ports_narrow(ALL_PORTS, base, size) {
        Ok(p) => p,
        Err(e) => {
            println!("devmgr: cannot hand out ports {base:#x}: error {e}");
            return;
        }
    };
    let grants = [Grant::all(ports), Grant::only(BLOCK_ENDPOINT, rights::RECV)];
    match process::spawn("virtio-blk", &grants, [base as u64, size as u64, 0, 0]) {
        Ok(p) => {
            println!("devmgr: started virtio-blk (pid {}) for ports {base:#x}", process::pid(p))
        }
        Err(e) => println!("devmgr: cannot start virtio-blk: error {e}"),
    }
}

fn class_name(class: u8, subclass: u8) -> &'static str {
    match (class, subclass) {
        (0x01, 0x01) => "IDE controller",
        (0x01, 0x06) => "SATA controller",
        (0x01, 0x08) => "NVMe controller",
        (0x01, _) => "storage controller",
        (0x02, 0x00) => "Ethernet controller",
        (0x02, _) => "network controller",
        (0x03, _) => "display controller",
        (0x04, _) => "multimedia controller",
        (0x06, 0x00) => "host bridge",
        (0x06, 0x01) => "ISA bridge",
        (0x06, 0x04) => "PCI bridge",
        (0x06, _) => "bridge",
        (0x0c, 0x03) => "USB controller",
        (0x0c, 0x05) => "SMBus controller",
        (0x0c, _) => "serial bus controller",
        _ => "other device",
    }
}

fn main() -> i32 {
    let mut count = 0;
    for bus in 0..=255u8 {
        for dev in 0..32u8 {
            let id = read(bus, dev, 0, 0);
            if id & 0xffff == 0xffff {
                continue;
            }
            let multi = read(bus, dev, 0, 0x0c) >> 16 & 0x80 != 0;
            for func in 0..if multi { 8 } else { 1 } {
                let id = read(bus, dev, func, 0);
                if id & 0xffff == 0xffff {
                    continue;
                }
                let class = read(bus, dev, func, 0x08);
                let (c, sc) = ((class >> 24) as u8, (class >> 16) as u8);
                println!(
                    "devmgr: {bus:02x}:{dev:02x}.{func} {:04x}:{:04x} {}",
                    id & 0xffff,
                    id >> 16,
                    class_name(c, sc)
                );
                count += 1;
                if id & 0xffff == VIRTIO_VENDOR && id >> 16 == VIRTIO_BLK_LEGACY {
                    start_virtio_blk(bus, dev, func);
                }
            }
        }
    }
    println!("devmgr: {count} PCI devices found");
    0
}
