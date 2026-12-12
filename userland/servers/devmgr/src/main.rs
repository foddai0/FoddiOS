//! Device manager. It enumerates the PCI bus through the legacy
//! configuration mechanism (ports 0xCF8/0xCFC), reports what it finds and
//! starts drivers for the devices it knows, giving each driver only its
//! device's I/O ports.
//!
//! Capabilities: 0 = I/O ports 0xCF8-0xCFF, 1 = all I/O ports (to hand out
//! device ranges), 2 = the block endpoint for the disk driver, 3 = MSI
//! allocation, 4 = device memory, 5 = the NIC endpoint for the network
//! driver, 6 = netd's event notification (passed to the network driver),
//! 7 = the display server endpoint with the GPU badge (for the GPU driver),
//! 8 = system control (to give the GPU driver the display's priority),
//! 9 = the display server endpoint with the input badge (for USB keyboards
//! and mice), 10 = the USB disk's block endpoint (for the USB driver).

#![no_std]
#![no_main]

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use libfoddi::device::ports_narrow;
use libfoddi::device::{port_in32, port_out32};
use libfoddi::ipc::{self, Handle, Message, rights};
use libfoddi::println;
use libfoddi::process::{self, Grant};
use libfoddi::syscall::ENODEV;

libfoddi::entry!(main);

const PCI: Handle = 0;
const ALL_PORTS: Handle = 1;
const BLOCK_ENDPOINT: Handle = 2;
const IRQ_CONTROL: Handle = 3;
const DEVICE_MEMORY: Handle = 4;
const NIC_ENDPOINT: Handle = 5;
const NETD_EVENTS: Handle = 6;
const DISPLAY_GPU: Handle = 7;
/// System control: the GPU driver gets the display server's priority.
const SYSTEM: Handle = 8;
const DISPLAY_INPUT: Handle = 9;
const USB_BLOCK_ENDPOINT: Handle = 10;
/// Where devmgr maps MSI-X tables while programming them.
const MSIX_WINDOW: u64 = 0x3000_0000;
static NEXT_WINDOW: AtomicU64 = AtomicU64::new(0);
/// Set once a block driver serves the block endpoint.
static DISK_STARTED: AtomicBool = AtomicBool::new(false);
/// Set once a network driver serves the NIC endpoint.
static NIC_STARTED: AtomicBool = AtomicBool::new(false);
/// USB controllers started so far (the first one serves the USB disk).
static USB_CONTROLLERS: AtomicU64 = AtomicU64::new(0);

const VIRTIO_VENDOR: u32 = 0x1af4;
/// Transitional virtio block device (legacy interface available).
const VIRTIO_BLK_LEGACY: u32 = 0x1001;
/// Transitional virtio network card.
const VIRTIO_NET_LEGACY: u32 = 0x1000;
/// Modern (virtio 1.x) GPU: 0x1040 + device type 16.
const VIRTIO_GPU: u32 = 0x1050;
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
            NIC_STARTED.store(true, Ordering::Relaxed);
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
            DISK_STARTED.store(true, Ordering::Relaxed);
            println!("devmgr: started virtio-blk (pid {}) for ports {base:#x}", process::pid(p))
        }
        Err(e) => println!("devmgr: cannot start virtio-blk: error {e}"),
    }
}

/// The size of memory BAR `index`, found by writing all ones and reading
/// back the mask (memory decoding should be off meanwhile; it is, before
/// the driver starts).
fn memory_bar_size(bus: u8, dev: u8, func: u8, index: u8) -> u64 {
    let off = 0x10 + 4 * index;
    let bar = read(bus, dev, func, off);
    write(bus, dev, func, off, u32::MAX);
    let mask = read(bus, dev, func, off) & !0xf;
    write(bus, dev, func, off, bar);
    (!mask).wrapping_add(1) as u64
}

/// Starts the AHCI driver for the SATA controller at bus/dev/func. Its
/// registers are in BAR5 (ABAR).
fn start_ahci(bus: u8, dev: u8, func: u8) {
    let command = read(bus, dev, func, 0x04) & 0xffff;
    write(bus, dev, func, 0x04, command & !0x2);
    let size = memory_bar_size(bus, dev, func, 5).clamp(0x1000, 0x10000).div_ceil(4096) * 4096;
    let Some(base) = memory_bar(bus, dev, func, 5) else {
        println!("devmgr: SATA controller without a register BAR, skipped");
        write(bus, dev, func, 0x04, command);
        return;
    };
    // Memory decoding and bus mastering on (the controller does DMA).
    write(bus, dev, func, 0x04, command | 0x2 | 0x4);
    let mem = match libfoddi::ipc::mem_device(DEVICE_MEMORY, base, size) {
        Ok(m) => m,
        Err(e) => {
            println!("devmgr: cannot map AHCI registers: error {e}");
            return;
        }
    };
    let grants = [Grant::all(mem), Grant::only(BLOCK_ENDPOINT, rights::RECV)];
    match process::spawn("ahci", &grants, [size, 0, 0, 0]) {
        Ok(p) => {
            DISK_STARTED.store(true, Ordering::Relaxed);
            println!(
                "devmgr: started ahci (pid {}) for {bus:02x}:{dev:02x}.{func}",
                process::pid(p)
            )
        }
        Err(e) => println!("devmgr: cannot start ahci: error {e}"),
    }
}

/// Starts the virtio GPU driver. The modern virtio interface describes its
/// register blocks with vendor capabilities (type 1 common, 2 notify,
/// 3 ISR, 4 device); QEMU puts them all in one memory BAR.
fn start_virtio_gpu(bus: u8, dev: u8, func: u8) {
    let mut offsets = [None::<(u8, u32, u32)>; 5];
    let mut multiplier = 0;
    if read(bus, dev, func, 0x04) >> 16 & 0x10 != 0 {
        let mut at = (read(bus, dev, func, 0x34) & 0xfc) as u8;
        for _ in 0..48 {
            if at == 0 {
                break;
            }
            let header = read(bus, dev, func, at);
            if header as u8 == 0x09 {
                let kind = (header >> 24) as u8;
                let bar = read(bus, dev, func, at + 4) as u8;
                let offset = read(bus, dev, func, at + 8);
                let length = read(bus, dev, func, at + 12);
                if (1..=4).contains(&kind) && offsets[kind as usize].is_none() {
                    offsets[kind as usize] = Some((bar, offset, length));
                    if kind == 2 {
                        multiplier = read(bus, dev, func, at + 16);
                    }
                }
            }
            at = (header >> 8) as u8 & 0xfc;
        }
    }
    let [_, Some(common), Some(notify), Some(isr), Some(device)] = offsets else {
        println!("devmgr: virtio-gpu has no modern interface, skipped");
        return;
    };
    let bar = common.0;
    if [notify.0, isr.0, device.0].iter().any(|b| *b != bar) {
        println!("devmgr: virtio-gpu registers span several BARs, skipped");
        return;
    }
    let Some(base) = memory_bar(bus, dev, func, bar) else { return };
    let end =
        [common, notify, isr, device].iter().map(|c| c.1 as u64 + c.2 as u64).max().unwrap_or(0);
    let size = end.div_ceil(4096) * 4096;
    // Memory decoding and bus mastering on.
    let command = read(bus, dev, func, 0x04) & 0xffff;
    write(bus, dev, func, 0x04, command | 0x2 | 0x4);
    let mem = match libfoddi::ipc::mem_device(DEVICE_MEMORY, base, size) {
        Ok(m) => m,
        Err(e) => {
            println!("devmgr: cannot map virtio-gpu registers: error {e}");
            return;
        }
    };
    let grants = [Grant::all(mem), Grant::only(DISPLAY_GPU, rights::SEND)];
    let args = [
        common.1 as u64 | (notify.1 as u64) << 32,
        isr.1 as u64 | (device.1 as u64) << 32,
        multiplier as u64,
        size,
    ];
    match process::spawn("virtio-gpu", &grants, args) {
        Ok(p) => {
            // The display server waits for this driver on every redraw,
            // so it must not queue behind ordinary programs.
            let _ = libfoddi::system::set_priority(
                SYSTEM,
                process::pid(p),
                libfoddi::system::PRIORITY_HIGH,
            );
            println!("devmgr: started virtio-gpu (pid {})", process::pid(p))
        }
        Err(e) => println!("devmgr: cannot start virtio-gpu: error {e}"),
    }
}

/// Sets up plain MSI (for devices without MSI-X): one message, the
/// vector's address and data, INTx off. Returns the interrupt capability.
fn enable_msi(bus: u8, dev: u8, func: u8) -> Option<Handle> {
    let cap = find_capability(bus, dev, func, 0x05)?;
    let control = read(bus, dev, func, cap) >> 16;
    let msi = libfoddi::device::msi_alloc(IRQ_CONTROL).ok()?;
    let (address, data) = libfoddi::device::msi_message(msi).ok()?;
    write(bus, dev, func, cap + 4, address as u32);
    // 64-bit capable functions have the upper address next, then data.
    let data_at = if control & 1 << 7 != 0 {
        write(bus, dev, func, cap + 8, (address >> 32) as u32);
        cap + 12
    } else {
        cap + 8
    };
    let old = read(bus, dev, func, data_at);
    write(bus, dev, func, data_at, (old & 0xffff_0000) | (data & 0xffff));
    // Enable, one message (multiple message enable = 0).
    let header = read(bus, dev, func, cap);
    write(bus, dev, func, cap, (header & !(0x7 << 20)) | 1 << 16);
    let command = read(bus, dev, func, 0x04) & 0xffff;
    write(bus, dev, func, 0x04, command | 1 << 10);
    Some(msi)
}

/// Intel chipsets of the 7 and 8 series (and some later ones) share their
/// USB ports between an EHCI and the xHCI controller and give them to EHCI
/// at power-on. Hand every port that can switch to the xHCI controller
/// (Intel 7 Series / C216 Chipset datasheet: USB3_PSSEN, XUSB2PR and their
/// masks in the xHCI configuration space).
fn route_intel_ports(bus: u8, dev: u8, func: u8) {
    const XUSB2PR: u8 = 0xd0;
    const XUSB2PRM: u8 = 0xd4;
    const USB3_PSSEN: u8 = 0xd8;
    const USB3PRM: u8 = 0xdc;
    let usb3 = read(bus, dev, func, USB3PRM);
    let usb2 = read(bus, dev, func, XUSB2PRM);
    if usb3 == u32::MAX || usb2 == u32::MAX || usb3 | usb2 == 0 {
        return;
    }
    write(bus, dev, func, USB3_PSSEN, usb3);
    write(bus, dev, func, XUSB2PR, usb2);
    println!("devmgr: switched shared Intel USB ports to xHCI (USB 3 {usb3:#x}, USB 2 {usb2:#x})");
}

/// Starts the USB driver for the xHCI controller at bus/dev/func. The
/// first controller serves the USB disk; others drive keyboards, mice and
/// hubs only, until the storage manager can take more disks.
fn start_xhci(bus: u8, dev: u8, func: u8, vendor: u32) {
    let command = read(bus, dev, func, 0x04) & 0xffff;
    write(bus, dev, func, 0x04, command & !0x2);
    let size = memory_bar_size(bus, dev, func, 0).clamp(0x1000, 0x10_0000).div_ceil(4096) * 4096;
    let Some(base) = memory_bar(bus, dev, func, 0) else {
        println!("devmgr: USB controller without a register BAR, skipped");
        write(bus, dev, func, 0x04, command);
        return;
    };
    // Memory decoding and bus mastering on (the controller does DMA).
    write(bus, dev, func, 0x04, command | 0x2 | 0x4);
    if vendor == 0x8086 {
        route_intel_ports(bus, dev, func);
    }
    let mem = match libfoddi::ipc::mem_device(DEVICE_MEMORY, base, size) {
        Ok(m) => m,
        Err(e) => {
            println!("devmgr: cannot map xHCI registers: error {e}");
            return;
        }
    };
    let irq = enable_msix(bus, dev, func).or_else(|| enable_msi(bus, dev, func));
    let index = USB_CONTROLLERS.fetch_add(1, Ordering::Relaxed);
    let endpoint = if index == 0 {
        USB_BLOCK_ENDPOINT
    } else {
        // A private endpoint: nobody sends to it, it only wakes the driver.
        match ipc::endpoint_create() {
            Ok(e) => e,
            Err(_) => return,
        }
    };
    let mut grants = [
        Grant::all(mem),
        Grant::only(DISPLAY_INPUT, rights::SEND),
        Grant::only(endpoint, rights::RECV),
        Grant::all(0),
    ];
    let mut count = 3;
    if let Some(irq) = irq {
        grants[3] = Grant::all(irq);
        count = 4;
    }
    let flags = u64::from(irq.is_some()) | u64::from(index == 0) << 1;
    match process::spawn("xhci", &grants[..count], [size, flags, index, 0]) {
        Ok(p) => {
            // It carries keys and mouse motion, like the PS/2 driver: it
            // must not queue behind ordinary programs.
            let _ = libfoddi::system::set_priority(
                SYSTEM,
                process::pid(p),
                libfoddi::system::PRIORITY_HIGH,
            );
            println!(
                "devmgr: started xhci (pid {}) for {bus:02x}:{dev:02x}.{func}{}",
                process::pid(p),
                if irq.is_some() { "" } else { " without an interrupt" }
            )
        }
        Err(e) => println!("devmgr: cannot start xhci: error {e}"),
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
    if libfoddi::start_args()[0] == NO_DEVICE {
        return serve_no_device();
    }
    let mut count = 0;
    let mut ahci = None;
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
                // AHCI: mass storage, SATA, programming interface 1.
                if (c, sc, (class >> 8) as u8) == (0x01, 0x06, 0x01) && ahci.is_none() {
                    ahci = Some((bus, dev, func));
                }
                if id & 0xffff == VIRTIO_VENDOR && id >> 16 == VIRTIO_NET_LEGACY {
                    start_virtio_net(bus, dev, func);
                }
                if id & 0xffff == VIRTIO_VENDOR && id >> 16 == VIRTIO_GPU {
                    start_virtio_gpu(bus, dev, func);
                }
                // xHCI: serial bus, USB, programming interface 0x30.
                if (c, sc, (class >> 8) as u8) == (0x0c, 0x03, 0x30) {
                    start_xhci(bus, dev, func, id & 0xffff);
                }
            }
        }
    }
    println!("devmgr: {count} PCI devices found");
    // One driver serves the block endpoint: a virtio disk if there is one
    // (QEMU), otherwise the SATA controller (VirtualBox and real PCs).
    if !DISK_STARTED.load(Ordering::Relaxed)
        && let Some((bus, dev, func)) = ahci
    {
        start_ahci(bus, dev, func);
    }
    if !DISK_STARTED.load(Ordering::Relaxed) {
        answer_no_device(BLOCK_ENDPOINT, "disk");
    }
    if !NIC_STARTED.load(Ordering::Relaxed) {
        answer_no_device(NIC_ENDPOINT, "network card");
    }
    if USB_CONTROLLERS.load(Ordering::Relaxed) == 0 {
        answer_no_device(USB_BLOCK_ENDPOINT, "USB controller");
    }
    0
}

/// Start argument that makes devmgr a "no device" responder instead.
const NO_DEVICE: u64 = 0x6e6f_6465_7669_6365;

/// Starts a copy of devmgr that answers every request on `endpoint` with
/// "no device". Without a disk (or a network card) nobody else receives on
/// that endpoint, and the first call of the filesystem server (or netd)
/// would wait forever, and with it every program that uses it.
fn answer_no_device(endpoint: Handle, what: &str) {
    let grants = [Grant::only(endpoint, rights::RECV)];
    match process::spawn("devmgr", &grants, [NO_DEVICE, 0, 0, 0]) {
        Ok(_) => println!("devmgr: no {what} found; its endpoint answers 'no device'"),
        Err(e) => println!("devmgr: cannot start the 'no device' responder: error {e}"),
    }
}

/// The responder: capability 0 is the endpoint to answer.
fn serve_no_device() -> i32 {
    let mut msg = Message::new(0);
    let Ok(mut token) = ipc::recv(0, &mut msg) else { return 1 };
    loop {
        let _ = ipc::reply(token, &Message::new(ENODEV as u64));
        match ipc::recv(0, &mut msg) {
            Ok(t) => token = t,
            Err(_) => return 1,
        }
    }
}
