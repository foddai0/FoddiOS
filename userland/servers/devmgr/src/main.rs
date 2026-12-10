//! Device manager. It enumerates the PCI bus through the legacy
//! configuration mechanism (ports 0xCF8/0xCFC), reports what it finds and
//! starts drivers for the devices it knows, giving each driver only its
//! device's I/O ports.
//!
//! Capabilities: 0 = I/O ports 0xCF8-0xCFF, 1 = all I/O ports (to hand out
//! device ranges), 2 = the block endpoint for the disk driver, 3 = MSI
//! allocation, 4 = device memory, 5 = the NIC endpoint for the network
//! driver, 6 = netd's event notification (passed to the network driver).

#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU64, Ordering};
use libfoddi::device::ports_narrow;
use libfoddi::device::{port_in32, port_out32};
use libfoddi::ipc::{Handle, rights};
use libfoddi::println;
use libfoddi::process::{self, Grant};

libfoddi::entry!(main);

const PCI: Handle = 0;
const ALL_PORTS: Handle = 1;
const BLOCK_ENDPOINT: Handle = 2;
const IRQ_CONTROL: Handle = 3;
const DEVICE_MEMORY: Handle = 4;
const NIC_ENDPOINT: Handle = 5;
const NETD_EVENTS: Handle = 6;
/// Where devmgr maps MSI-X tables while programming them.
const MSIX_WINDOW: u64 = 0x3000_0000;
static NEXT_WINDOW: AtomicU64 = AtomicU64::new(0);

const VIRTIO_VENDOR: u32 = 0x1af4;
/// Transitional virtio block device (legacy interface available).
const VIRTIO_BLK_LEGACY: u32 = 0x1001;
/// Transitional virtio network card.
const VIRTIO_NET_LEGACY: u32 = 0x1000;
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

/// Finds the capability with `id` in the device's capability list; returns
/// its offset in configuration space.
fn find_capability(bus: u8, dev: u8, func: u8, id: u8) -> Option<u8> {
    if read(bus, dev, func, 0x04) >> 16 & 0x10 == 0 {
        return None;
    }
    let mut at = (read(bus, dev, func, 0x34) & 0xfc) as u8;
    for _ in 0..48 {
        if at == 0 {
            return None;
        }
        let header = read(bus, dev, func, at);
        if header as u8 == id {
            return Some(at);
        }
        at = (header >> 8) as u8 & 0xfc;
    }
    None
}

/// Physical address of memory BAR `index`, if it is one.
fn memory_bar(bus: u8, dev: u8, func: u8, index: u8) -> Option<u64> {
    let off = 0x10 + 4 * index;
    let bar = read(bus, dev, func, off);
    if bar & 1 != 0 {
        return None;
    }
    let mut base = (bar & !0xf) as u64;
    if bar >> 1 & 3 == 2 {
        base |= (read(bus, dev, func, off + 4) as u64) << 32;
    }
    (base != 0).then_some(base)
}

/// Sets up MSI-X entry 0 of the device to raise a freshly allocated vector,
/// enables MSI-X and turns legacy INTx off. Returns the interrupt capability.
fn enable_msix(bus: u8, dev: u8, func: u8) -> Option<Handle> {
    let cap = find_capability(bus, dev, func, 0x11)?;
    let table = read(bus, dev, func, cap + 4);
    let bar = memory_bar(bus, dev, func, (table & 7) as u8)?;
    let table_phys = bar + (table & !7) as u64;
    let page = table_phys & !0xfff;
    // Memory decoding must be on before the table can be written.
    let command = read(bus, dev, func, 0x04) & 0xffff;
    write(bus, dev, func, 0x04, command | 0x7 | 1 << 10);
    let msi = libfoddi::device::msi_alloc(IRQ_CONTROL).ok()?;
    let (address, data) = libfoddi::device::msi_message(msi).ok()?;
    let mem = libfoddi::ipc::mem_device(DEVICE_MEMORY, page, 4096).ok()?;
    // Each device's table gets its own page in the window.
    let window = MSIX_WINDOW + NEXT_WINDOW.fetch_add(1, Ordering::Relaxed) * 4096;
    libfoddi::ipc::mem_map(mem, window).ok()?;
    let entry = (window + (table_phys - page)) as *mut u32;
    // SAFETY: entry 0 of the MSI-X table, mapped uncached just above; each
    // entry is address low, address high, data, vector control.
    unsafe {
        core::ptr::write_volatile(entry, address as u32);
        core::ptr::write_volatile(entry.add(1), (address >> 32) as u32);
        core::ptr::write_volatile(entry.add(2), data);
        core::ptr::write_volatile(entry.add(3), 0);
    }
    let control = read(bus, dev, func, cap);
    write(bus, dev, func, cap, (control | 1 << 31) & !(1 << 30));
    Some(msi)
}

/// Starts the virtio network driver for the device at bus/dev/func.
fn start_virtio_net(bus: u8, dev: u8, func: u8) {
    let Some((base, size)) = io_bar0(bus, dev, func) else {
        println!("devmgr: virtio-net has no I/O BAR, skipped");
        return;
    };
    let Some(irq) = enable_msix(bus, dev, func) else {
        println!("devmgr: cannot set up MSI-X for virtio-net");
        return;
    };
    let Ok(ports) = ports_narrow(ALL_PORTS, base, size) else { return };
    let grants = [
        Grant::all(ports),
        Grant::all(irq),
        Grant::only(NIC_ENDPOINT, rights::RECV),
        Grant::only(NETD_EVENTS, rights::SEND),
    ];
    match process::spawn("virtio-net", &grants, [base as u64, size as u64, 0, 0]) {
        Ok(p) => {
            println!("devmgr: started virtio-net (pid {}) for ports {base:#x}", process::pid(p))
        }
        Err(e) => println!("devmgr: cannot start virtio-net: error {e}"),
    }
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
                if id & 0xffff == VIRTIO_VENDOR && id >> 16 == VIRTIO_NET_LEGACY {
                    start_virtio_net(bus, dev, func);
                }
            }
        }
    }
    println!("devmgr: {count} PCI devices found");
    0
}
