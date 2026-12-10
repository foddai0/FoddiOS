//! Device manager. For now it enumerates the PCI bus through the legacy
//! configuration mechanism (ports 0xCF8/0xCFC) and reports what it finds.
//! Later it will start the matching drivers (disk, network).
//!
//! Capabilities: 0 = I/O ports 0xCF8-0xCFF.

#![no_std]
#![no_main]

use libfoddi::device::{port_in32, port_out32};
use libfoddi::ipc::Handle;
use libfoddi::println;

libfoddi::entry!(main);

const PCI: Handle = 0;
const CONFIG_ADDRESS: u16 = 0xcf8;
const CONFIG_DATA: u16 = 0xcfc;

fn read(bus: u8, dev: u8, func: u8, offset: u8) -> u32 {
    let address = 1 << 31
        | (bus as u32) << 16
        | (dev as u32) << 11
        | (func as u32) << 8
        | (offset as u32 & 0xfc);
    if port_out32(PCI, CONFIG_ADDRESS, address).is_err() {
        return u32::MAX;
    }
    port_in32(PCI, CONFIG_DATA).unwrap_or(u32::MAX)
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
            }
        }
    }
    println!("devmgr: {count} PCI devices found");
    0
}
