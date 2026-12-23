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
//! and mice), 10 = the USB disk's block endpoint (for the USB driver),
//! 11 = netd with the NVIDIA driver's badge and 12 = the NVIDIA driver's
//! endpoint (RECV), both for the NVIDIA driver (ADR-0049), 13 = the sound
//! card endpoint (for the HD Audio driver, ADR-0083), 14 = the Wi-Fi
//! card's endpoint (ADR-0097).
//!
//! Start arguments: 1 = text mode (a short device list), 2 = the internal
//! disks are read only (the hardware test session), 3 = 1 under the
//! network boot test (the NVIDIA driver is started without a card,
//! against the test firmware server), 2 in the Wi-Fi boot test (the
//! wired card carries the frames of a stand-in Wi-Fi card).
//!
//! Disks: one driver per disk controller (virtio-blk, AHCI, NVMe). With a
//! single controller its driver serves the block endpoint itself; with
//! several, each driver gets an endpoint of its own and a copy of devmgr
//! in multiplexer mode (`blkmux`) serves the block endpoint.

#![no_std]
#![no_main]

mod blkmux;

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
const NVGPU_NET: Handle = 11;
const NVGPU_ENDPOINT: Handle = 12;
const AUDIO_ENDPOINT: Handle = 13;
const WIFI_ENDPOINT: Handle = 14;
/// Where devmgr maps MSI-X tables while programming them.
const MSIX_WINDOW: u64 = 0x3000_0000;
static NEXT_WINDOW: AtomicU64 = AtomicU64::new(0);
/// Set once a block driver serves the block endpoint.
static DISK_STARTED: AtomicBool = AtomicBool::new(false);
/// Set once a network driver serves the NIC endpoint.
static NIC_STARTED: AtomicBool = AtomicBool::new(false);
/// In the Wi-Fi boot test, the endpoint and the notification the wired
/// driver works for in place of netd's: the stand-in card's.
static STAND_IN: AtomicU64 = AtomicU64::new(0);
/// USB controllers started so far (the first one serves the USB disk).
static USB_CONTROLLERS: AtomicU64 = AtomicU64::new(0);

const VIRTIO_VENDOR: u32 = 0x1af4;
/// Transitional virtio block device (legacy interface available).
const VIRTIO_BLK_LEGACY: u32 = 0x1001;
/// Transitional virtio network card.
const VIRTIO_NET_LEGACY: u32 = 0x1000;
/// Modern (virtio 1.x) GPU: 0x1040 + device type 16.
const VIRTIO_GPU: u32 = 0x1050;
const NVIDIA_VENDOR: u32 = 0x10de;
const CONFIG_ADDRESS: u16 = 0xcf8;
const CONFIG_DATA: u16 = 0xcfc;

/// The endpoint the wired card's driver serves.
fn nic_endpoint() -> Handle {
    match STAND_IN.load(Ordering::Relaxed) {
        0 => NIC_ENDPOINT,
        both => both as u32 as Handle,
    }
}

/// The notification it signals.
fn nic_events() -> Handle {
    match STAND_IN.load(Ordering::Relaxed) {
        0 => NETD_EVENTS,
        both => (both >> 32) as Handle,
    }
}

/// The Wi-Fi boot test: makes the endpoint and the notification between
/// the wired card's driver and the stand-in card, and starts the latter.
fn start_wifi_sim() {
    let (Ok(ep), Ok(events)) = (ipc::endpoint_create(), ipc::notify_create()) else {
        return println!("devmgr: cannot start wifi-sim");
    };
    STAND_IN.store(ep as u64 | (events as u64) << 32, Ordering::Relaxed);
    let grants = [
        Grant::only(WIFI_ENDPOINT, rights::RECV),
        Grant::only(NETD_EVENTS, rights::SEND),
        Grant::only(ep, rights::SEND),
        Grant::all(events),
    ];
    match process::spawn("wifi-sim", &grants, [0; 4]) {
        Ok(p) => println!("devmgr: started wifi-sim (pid {}, boot test)", process::pid(p)),
        Err(e) => println!("devmgr: cannot start wifi-sim: error {e}"),
    }
}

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

/// How a device's interrupts reach its driver (start argument).
const IRQ_NONE: u64 = 0;
const IRQ_MSIX: u64 = 1;
const IRQ_MSI: u64 = 2;
const IRQ_INTX: u64 = 3;

/// Sets up the best interrupt the device offers: MSI-X, then plain MSI,
/// then its legacy INTx line (VirtualBox's default PIIX3 chipset has no
/// MSI at all). Returns the IRQ capability and its kind, or `IRQ_NONE`
/// when the driver must poll.
/// Without `msix`, MSI-X is skipped (the 82574L routes its causes to MSI-X
/// vectors only after extra set-up; plain MSI is simpler).
fn device_interrupt(bus: u8, dev: u8, func: u8, msix: bool) -> (Option<Handle>, u64) {
    if msix && let Some(irq) = enable_msix(bus, dev, func) {
        return (Some(irq), IRQ_MSIX);
    }
    if let Some(irq) = enable_msi(bus, dev, func) {
        return (Some(irq), IRQ_MSI);
    }
    // Legacy INTx: pin in byte 0x3d (0 = none), the firmware's IRQ number
    // in byte 0x3c (0xff = not connected).
    let reg = read(bus, dev, func, 0x3c);
    let (line, pin) = (reg as u8, (reg >> 8) as u8);
    let command = read(bus, dev, func, 0x04) & 0xffff;
    if pin != 0 && line != 0xff {
        // Interrupt Disable (bit 10) off: the pin may assert again.
        write(bus, dev, func, 0x04, command & !(1 << 10));
        match libfoddi::device::irq_line(IRQ_CONTROL, line) {
            Ok(irq) => return (Some(irq), IRQ_INTX),
            Err(e) => println!("devmgr: cannot claim IRQ {line}: error {e}"),
        }
    }
    (None, IRQ_NONE)
}

fn irq_kind(kind: u64) -> &'static str {
    match kind {
        IRQ_MSIX => "MSI-X",
        IRQ_MSI => "MSI",
        IRQ_INTX => "INTx",
        _ => "polling",
    }
}

/// Grants for a network driver: its device resource, the interrupt if
/// any, the NIC endpoint and netd's notification.
fn spawn_nic(name: &str, device: Handle, irq: Option<Handle>, args: [u64; 4]) {
    let mut grants = [
        Grant::all(device),
        Grant::only(nic_endpoint(), rights::RECV),
        Grant::only(nic_events(), rights::SEND),
        Grant::all(0),
    ];
    let mut count = 3;
    if let Some(irq) = irq {
        grants[3] = Grant::all(irq);
        count = 4;
    }
    match process::spawn(name, &grants[..count], args) {
        Ok(p) => {
            NIC_STARTED.store(true, Ordering::Relaxed);
            println!(
                "devmgr: started {name} (pid {}) with {} interrupts",
                process::pid(p),
                irq_kind(args[2])
            )
        }
        Err(e) => println!("devmgr: cannot start {name}: error {e}"),
    }
}

/// Starts the virtio network driver for the device at bus/dev/func.
fn start_virtio_net(bus: u8, dev: u8, func: u8) {
    let Some((base, size)) = io_bar0(bus, dev, func) else {
        println!("devmgr: virtio-net has no I/O BAR, skipped");
        return;
    };
    // I/O decoding and bus mastering (the device does DMA).
    let command = read(bus, dev, func, 0x04) & 0xffff;
    write(bus, dev, func, 0x04, command | 0x1 | 0x4);
    let (irq, kind) = device_interrupt(bus, dev, func, true);
    let Ok(ports) = ports_narrow(ALL_PORTS, base, size) else { return };
    spawn_nic("virtio-net", ports, irq, [base as u64, size as u64, kind, 0]);
}

/// The family of an Intel gigabit controller the e1000 driver knows
/// (0 8254x, 1 8257x/82583, 2 igb), from Intel's published device ids.
fn intel_nic_family(device: u32) -> Option<u64> {
    const CLASSIC: &[u32] = &[
        0x1000, 0x1001, 0x1004, 0x1008, 0x1009, 0x100c, 0x100d, 0x100e, 0x100f, 0x1010, 0x1011,
        0x1012, 0x1013, 0x1014, 0x1015, 0x1016, 0x1017, 0x1018, 0x1019, 0x101a, 0x101d, 0x101e,
        0x1026, 0x1027, 0x1028, 0x1075, 0x1076, 0x1077, 0x1078, 0x1079, 0x107a, 0x107b, 0x107c,
        0x108a, 0x1099, 0x10b5,
    ];
    const PCIE: &[u32] = &[
        0x105e, 0x105f, 0x1060, 0x107d, 0x107e, 0x107f, 0x108b, 0x108c, 0x109a, 0x10a4, 0x10a5,
        0x10b9, 0x10ba, 0x10bb, 0x10bc, 0x10d3, 0x10d5, 0x10f6, 0x150c,
    ];
    const IGB: &[u32] = &[
        0x10a7, 0x10a9, 0x10c9, 0x10d6, 0x10e6, 0x10e7, 0x10e8, 0x150a, 0x150d, 0x1518, 0x1526,
        0x150e, 0x150f, 0x1510, 0x1511, 0x1516, 0x1521, 0x1522, 0x1523, 0x1524, 0x1533, 0x1536,
        0x1537, 0x1538, 0x1539, 0x157b, 0x157c, 0x1f40, 0x1f41, 0x1f45, 0x0438, 0x043a, 0x043c,
        0x0440,
    ];
    if CLASSIC.contains(&device) {
        Some(0)
    } else if PCIE.contains(&device) {
        Some(1)
    } else if IGB.contains(&device) {
        Some(2)
    } else {
        None
    }
}

/// Starts the Intel gigabit driver; its registers are in memory BAR0.
fn start_e1000(bus: u8, dev: u8, func: u8, device: u32, family: u64) {
    let command = read(bus, dev, func, 0x04) & 0xffff;
    write(bus, dev, func, 0x04, command & !0x2);
    let size = memory_bar_size(bus, dev, func, 0).clamp(0x1000, 0x20000).div_ceil(4096) * 4096;
    let Some(base) = memory_bar(bus, dev, func, 0) else {
        println!("devmgr: Intel network card without a register BAR, skipped");
        write(bus, dev, func, 0x04, command);
        return;
    };
    // Memory decoding and bus mastering on (the card does DMA); legacy
    // interrupts off (the driver polls).
    write(bus, dev, func, 0x04, command | 0x2 | 0x4 | 1 << 10);
    let mem = match libfoddi::ipc::mem_device(DEVICE_MEMORY, base, size) {
        Ok(m) => m,
        Err(e) => {
            println!("devmgr: cannot map the network card's registers: error {e}");
            return;
        }
    };
    let grants = [
        Grant::all(mem),
        Grant::only(nic_endpoint(), rights::RECV),
        Grant::only(nic_events(), rights::SEND),
    ];
    match process::spawn("e1000", &grants, [size, family, device as u64, 0]) {
        Ok(p) => {
            NIC_STARTED.store(true, Ordering::Relaxed);
            println!("devmgr: started e1000 (pid {}) for 8086:{device:04x}", process::pid(p))
        }
        Err(e) => println!("devmgr: cannot start e1000: error {e}"),
    }
}

/// Starts the Intel High Definition Audio driver for the controller at
/// bus/dev/func; its registers are in memory BAR0.
fn start_hda(bus: u8, dev: u8, func: u8, id: u32) -> bool {
    let command = read(bus, dev, func, 0x04) & 0xffff;
    let size = memory_bar_size(bus, dev, func, 0).clamp(0x1000, 0x4000).div_ceil(4096) * 4096;
    let Some(base) = memory_bar(bus, dev, func, 0) else {
        println!("devmgr: sound card without a register BAR, skipped");
        return false;
    };
    // Memory decoding and bus mastering on (the streams are DMA).
    write(bus, dev, func, 0x04, command | 0x2 | 0x4 | 1 << 10);
    let mem = match libfoddi::ipc::mem_device(DEVICE_MEMORY, base, size) {
        Ok(m) => m,
        Err(e) => {
            println!("devmgr: cannot map the sound card's registers: error {e}");
            return false;
        }
    };
    let (irq, kind) = device_interrupt(bus, dev, func, false);
    let grants = [
        Grant::all(mem),
        Grant::only(AUDIO_ENDPOINT, rights::RECV),
        Grant::all(irq.unwrap_or(mem)),
    ];
    let grants = &grants[..if irq.is_some() { 3 } else { 2 }];
    let ids = ((id & 0xffff) << 16 | id >> 16) as u64;
    match process::spawn("hda", grants, [size, ids, kind, 0]) {
        Ok(p) => {
            println!(
                "devmgr: started hda (pid {}) for {:04x}:{:04x} with {} interrupts",
                process::pid(p),
                id & 0xffff,
                id >> 16,
                irq_kind(kind)
            );
            true
        }
        Err(e) => {
            println!("devmgr: cannot start hda: error {e}");
            false
        }
    }
}

/// Realtek cards with the RTL8169 descriptor interface: RTL8169 (8169,
/// 8167), RTL8168/8111 (8168, 8161) and the fast-Ethernet RTL8101/8102
/// family (8136).
fn is_realtek_gigabit(device: u32) -> bool {
    matches!(device, 0x8169 | 0x8167 | 0x8168 | 0x8161 | 0x8136)
}

/// Starts the Realtek driver. Its registers are in the first memory BAR
/// (BAR1 on the RTL8169, BAR2 on the RTL8168; BAR0 is I/O space).
fn start_r8169(bus: u8, dev: u8, func: u8, device: u32) {
    let command = read(bus, dev, func, 0x04) & 0xffff;
    write(bus, dev, func, 0x04, command & !0x2);
    let Some((bar, base)) = (0..6).find_map(|i| memory_bar(bus, dev, func, i).map(|b| (i, b)))
    else {
        println!("devmgr: Realtek network card without a register BAR, skipped");
        write(bus, dev, func, 0x04, command);
        return;
    };
    let size = memory_bar_size(bus, dev, func, bar).clamp(0x100, 0x1000).div_ceil(4096) * 4096;
    // Memory decoding and bus mastering on, legacy interrupts off.
    write(bus, dev, func, 0x04, command | 0x2 | 0x4 | 1 << 10);
    let mem = match libfoddi::ipc::mem_device(DEVICE_MEMORY, base, size) {
        Ok(m) => m,
        Err(e) => {
            println!("devmgr: cannot map the network card's registers: error {e}");
            return;
        }
    };
    let grants = [
        Grant::all(mem),
        Grant::only(nic_endpoint(), rights::RECV),
        Grant::only(nic_events(), rights::SEND),
    ];
    match process::spawn("r8169", &grants, [size, 0, device as u64, 0]) {
        Ok(p) => {
            NIC_STARTED.store(true, Ordering::Relaxed);
            println!("devmgr: started r8169 (pid {}) for 10ec:{device:04x}", process::pid(p))
        }
        Err(e) => println!("devmgr: cannot start r8169: error {e}"),
    }
}

/// The BCM5709 (copper and SerDes), the only NetXtreme II the bnx2 driver
/// supports: the four built-in ports of Dell's 11th generation servers.
fn is_bcm5709(vendor: u32, device: u32) -> bool {
    vendor == 0x14e4 && matches!(device, 0x1639 | 0x163a)
}

/// Starts the bnx2 driver for a BCM5709 port. Its registers are in BAR0
/// (64-bit, 32 MiB); the driver needs the first 128 KiB (the registers it
/// writes directly and the mailboxes). The register window and mailbox
/// word swap are switched on here through configuration space, as the
/// controller expects before any other register access (ADR-0102).
fn start_bnx2(bus: u8, dev: u8, func: u8, device: u32) {
    let command = read(bus, dev, func, 0x04) & 0xffff;
    let Some(base) = memory_bar(bus, dev, func, 0) else {
        println!("devmgr: Broadcom network card without a register BAR, skipped");
        return;
    };
    // Memory decoding and bus mastering on, legacy interrupts off.
    write(bus, dev, func, 0x04, command | 0x2 | 0x4 | 1 << 10);
    write(bus, dev, func, 0x68, 1 << 7 | 1 << 3);
    let size = 0x20000;
    let mem = match libfoddi::ipc::mem_device(DEVICE_MEMORY, base, size) {
        Ok(m) => m,
        Err(e) => {
            println!("devmgr: cannot map the network card's registers: error {e}");
            return;
        }
    };
    let grants = [
        Grant::all(mem),
        Grant::only(NIC_ENDPOINT, rights::RECV),
        Grant::only(NETD_EVENTS, rights::SEND),
    ];
    match process::spawn("bnx2", &grants, [size, func as u64, device as u64, 0]) {
        Ok(p) => {
            NIC_STARTED.store(true, Ordering::Relaxed);
            println!(
                "devmgr: started bnx2 (pid {}) for 14e4:{device:04x} at {bus:02x}:{dev:02x}.{func}",
                process::pid(p)
            )
        }
        Err(e) => println!("devmgr: cannot start bnx2: error {e}"),
    }
}

/// Starts the virtio block driver for the device at bus/dev/func, serving
/// `endpoint`.
fn start_virtio_blk(bus: u8, dev: u8, func: u8, endpoint: Handle) {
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
    let grants = [Grant::all(ports), Grant::only(endpoint, rights::RECV)];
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

/// Starts the AHCI driver for the SATA controller at bus/dev/func, serving
/// `endpoint`. Its registers are in BAR5 (ABAR).
fn start_ahci(bus: u8, dev: u8, func: u8, endpoint: Handle) {
    start_mmio_disk(bus, dev, func, 5, "ahci", endpoint);
}

/// Starts the NVMe driver for the controller at bus/dev/func, serving
/// `endpoint`. Its registers are in BAR0 (64-bit).
fn start_nvme(bus: u8, dev: u8, func: u8, endpoint: Handle) {
    start_mmio_disk(bus, dev, func, 0, "nvme", endpoint);
}

/// Starts the MegaRAID driver for the RAID controller at bus/dev/func,
/// serving `endpoint`. Its registers are in the first memory BAR: BAR0 on
/// the SAS1078 (PERC 6), BAR1 on the SAS2108 (PERC H700), whose BAR0 is
/// an I/O port range.
fn start_megaraid(bus: u8, dev: u8, func: u8, endpoint: Handle) {
    let bar = if read(bus, dev, func, 0x10) & 1 != 0 { 1 } else { 0 };
    start_mmio_disk(bus, dev, func, bar, "megaraid", endpoint);
}

/// LSI MegaRAID SAS controllers that speak MFI frames through the inbound
/// queue port (megaraid driver): SAS1078 and SAS1078DE (Dell PERC 6/i,
/// 6/E; LSI 8888ELP), SAS2108 (Dell PERC H700, H800; LSI 9260, 9280).
/// The "skinny" low-end models (SAS2008 MegaRAID, Verde ZCR) post frames
/// another way, and the "Fusion" controllers (SAS2208 and up: PERC H710
/// and later) use another interface: not supported yet.
fn is_megaraid_mfi(vendor: u32, device: u32) -> bool {
    vendor == 0x1000 && matches!(device, 0x0060 | 0x007c | 0x0078 | 0x0079)
}

/// Broadcom NetXtreme II (bnx2) gigabit cards: BCM5706, 5708, 5709, 5716,
/// the built-in ports of Dell's 11th generation servers.
fn is_netxtreme2(vendor: u32, device: u32) -> bool {
    vendor == 0x14e4 && matches!(device, 0x164a | 0x164c | 0x1639 | 0x163b | 0x16aa | 0x16ac)
}

/// Starts disk driver `program` for a controller whose registers are in
/// memory BAR `bar`; its start argument 0 is the register window's size.
fn start_mmio_disk(bus: u8, dev: u8, func: u8, bar: u8, program: &str, endpoint: Handle) {
    let command = read(bus, dev, func, 0x04) & 0xffff;
    write(bus, dev, func, 0x04, command & !0x2);
    let size = memory_bar_size(bus, dev, func, bar).clamp(0x1000, 0x10000).div_ceil(4096) * 4096;
    let Some(base) = memory_bar(bus, dev, func, bar) else {
        println!("devmgr: {program}: controller without a register BAR, skipped");
        write(bus, dev, func, 0x04, command);
        return;
    };
    // Memory decoding and bus mastering on (the controller does DMA).
    write(bus, dev, func, 0x04, command | 0x2 | 0x4);
    let mem = match libfoddi::ipc::mem_device(DEVICE_MEMORY, base, size) {
        Ok(m) => m,
        Err(e) => {
            println!("devmgr: cannot map {program} registers: error {e}");
            return;
        }
    };
    let grants = [Grant::all(mem), Grant::only(endpoint, rights::RECV)];
    match process::spawn(program, &grants, [size, 0, 0, 0]) {
        Ok(p) => {
            DISK_STARTED.store(true, Ordering::Relaxed);
            println!(
                "devmgr: started {program} (pid {}) for {bus:02x}:{dev:02x}.{func}",
                process::pid(p)
            )
        }
        Err(e) => println!("devmgr: cannot start {program}: error {e}"),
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

/// Starts the NVIDIA driver (ADR-0049) with the first 64 KiB of BAR0, where
/// the boot registers are. The BAR is not sized (that would turn memory
/// decoding off while the firmware framebuffer in another BAR is on the
/// screen): every NVIDIA card's BAR0 is at least 16 MiB.
fn start_nvgpu(bus: u8, dev: u8, func: u8, device: u32) {
    if NVGPU_STARTED.load(Ordering::Relaxed) {
        println!("devmgr: nvgpu: only the first NVIDIA card is driven");
        return;
    }
    let Some(base) = memory_bar(bus, dev, func, 0) else {
        println!("devmgr: nvgpu: card without a register BAR, skipped");
        return;
    };
    let size = 0x10000u64;
    // Memory decoding on (it already is when the card drives the screen).
    let command = read(bus, dev, func, 0x04) & 0xffff;
    if command & 0x2 == 0 {
        write(bus, dev, func, 0x04, command | 0x2);
    }
    let mem = match libfoddi::ipc::mem_device(DEVICE_MEMORY, base, size) {
        Ok(m) => m,
        Err(e) => {
            println!("devmgr: cannot map nvgpu registers: error {e}");
            return;
        }
    };
    let address = (bus as u64) << 8 | (dev as u64) << 3 | func as u64;
    spawn_nvgpu(
        &[Grant::all(NVGPU_NET), Grant::only(NVGPU_ENDPOINT, rights::RECV), Grant::all(mem)],
        [size, device as u64, address, 0],
        &format_args!("for {bus:02x}:{dev:02x}.{func}"),
    );
}

static NVGPU_STARTED: AtomicBool = AtomicBool::new(false);

fn spawn_nvgpu(grants: &[Grant], args: [u64; 4], what: &core::fmt::Arguments) {
    match process::spawn("nvgpu", grants, args) {
        Ok(p) => {
            NVGPU_STARTED.store(true, Ordering::Relaxed);
            println!("devmgr: started nvgpu (pid {}) {what}", process::pid(p));
        }
        Err(e) => println!("devmgr: cannot start nvgpu: error {e}"),
    }
}

/// After the scan: under the network boot test, starts the NVIDIA driver
/// without a card (it stands in for one). Then drops devmgr's own hold
/// on the driver's endpoint, so that without a driver Settings' calls fail
/// at once (no NVIDIA card) instead of waiting.
fn finish_nvgpu(test: bool) {
    if test && !NVGPU_STARTED.load(Ordering::Relaxed) {
        spawn_nvgpu(
            &[Grant::all(NVGPU_NET), Grant::only(NVGPU_ENDPOINT, rights::RECV)],
            [0, 0, 0, 1],
            &format_args!("without a card (boot test)"),
        );
    }
    let _ = libfoddi::ipc::cap_close(NVGPU_ENDPOINT);
    let _ = libfoddi::ipc::cap_close(NVGPU_NET);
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
        (0x01, 0x04) => "RAID controller",
        (0x01, 0x06) => "SATA controller",
        (0x01, 0x07) => "SAS controller",
        (0x01, 0x08) => "NVMe controller",
        (0x01, _) => "storage controller",
        (0x02, 0x00) => "Ethernet controller",
        (0x02, _) => "network controller",
        (0x03, _) => "display controller",
        (0x04, 0x03) => "audio device (HD Audio)",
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

/// What FoddiOS does with a device, for the log: empty for devices that
/// need no driver here, otherwise the driver or its absence.
fn driver_note(vendor: u32, device: u32, class: u8, subclass: u8, interface: u8) -> &'static str {
    match (class, subclass) {
        _ if vendor == VIRTIO_VENDOR => "",
        (0x01, 0x06) if interface == 0x01 => " (AHCI: supported)",
        (0x01, 0x08) if interface == 0x02 => " (NVMe: supported)",
        (0x01, _) if is_megaraid_mfi(vendor, device) => " (MegaRAID / Dell PERC: supported)",
        (0x01, 0x06) => {
            " (not in AHCI mode: no driver yet; switch the controller to AHCI in the firmware setup)"
        }
        (0x01, 0x04) => {
            " (no driver yet; switch the controller to AHCI in the firmware setup if it can)"
        }
        (0x01, _) => " (no driver yet)",
        (0x02, 0x00) if vendor == 0x8086 && intel_nic_family(device).is_some() => {
            " (Intel gigabit: supported)"
        }
        (0x02, 0x00) if vendor == 0x10ec && is_realtek_gigabit(device) => {
            " (Realtek: supported, not yet tried on real hardware)"
        }
        (0x02, _) if is_bcm5709(vendor, device) => {
            " (Broadcom BCM5709: supported on the first port, not yet tried on real hardware)"
        }
        (0x02, _) if is_netxtreme2(vendor, device) => {
            " (Broadcom NetXtreme II: no driver for this model yet; use an Intel gigabit card)"
        }
        (0x02, _) => " (no driver yet)",
        (0x03, _) if vendor == NVIDIA_VENDOR => {
            " (NVIDIA: nvgpu identifies Turing and later cards; the screen stays on the firmware framebuffer)"
        }
        (0x0c, 0x03) => match interface {
            0x00 => " (UHCI, USB 1: no driver yet)",
            0x10 => " (OHCI, USB 1: no driver yet)",
            0x20 => " (EHCI, USB 2: no driver yet)",
            0x30 => " (xHCI, USB 3: supported)",
            _ => " (no driver yet)",
        },
        _ => "",
    }
}

fn main() -> i32 {
    let [mode, summary, readonly, net_test] = libfoddi::start_args();
    if mode == NO_DEVICE {
        return serve_no_device();
    }
    // Asked for by init in the Wi-Fi boot test, never by a release image.
    if mode == 0 && net_test == 2 && option_env!("FODDIOS_RELEASE").is_none() {
        start_wifi_sim();
    }
    if mode == DISK_MUX {
        return blkmux::serve(summary as usize, readonly != 0);
    }
    let readonly = readonly != 0;
    // In text mode the log is read on the screen: list only what matters
    // for running FoddiOS (storage, network, display, USB).
    let summary = summary != 0;
    let mut count = 0;
    let mut ahci = None;
    // Disk controllers, in the order their disks are listed.
    let mut disk_controllers = [None; MAX_DISK_CONTROLLERS];
    let mut add_disk = |c: DiskController| {
        if let Some(free) = disk_controllers.iter_mut().find(|c| c.is_none()) {
            *free = Some(c);
        }
    };
    let mut intel_nic = None;
    let mut realtek_nic = None;
    let mut broadcom_nic = None;
    // Bus, device, function, id, and whether it is part of a graphics card.
    let mut hda: Option<(u8, u8, u8, u32, bool)> = None;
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
                let interface = (class >> 8) as u8;
                if !summary || matches!((c, sc), (0x01..=0x03, _) | (0x0c, 0x03)) {
                    println!(
                        "devmgr: {bus:02x}:{dev:02x}.{func} {:04x}:{:04x} {}{}",
                        id & 0xffff,
                        id >> 16,
                        class_name(c, sc),
                        driver_note(id & 0xffff, id >> 16, c, sc, interface)
                    );
                }
                count += 1;
                if id & 0xffff == VIRTIO_VENDOR && id >> 16 == VIRTIO_BLK_LEGACY {
                    add_disk(DiskController::Virtio(bus, dev, func));
                }
                // NVMe: mass storage, non-volatile memory, NVM Express.
                if (c, sc, interface) == (0x01, 0x08, 0x02) {
                    add_disk(DiskController::Nvme(bus, dev, func));
                }
                if is_megaraid_mfi(id & 0xffff, id >> 16) {
                    add_disk(DiskController::Megaraid(bus, dev, func));
                }
                // AHCI: mass storage, SATA, programming interface 1.
                if (c, sc, (class >> 8) as u8) == (0x01, 0x06, 0x01) && ahci.is_none() {
                    ahci = Some((bus, dev, func));
                }
                if id & 0xffff == 0x8086
                    && c == 0x02
                    && intel_nic.is_none()
                    && let Some(family) = intel_nic_family(id >> 16)
                {
                    intel_nic = Some((bus, dev, func, id >> 16, family));
                }
                if id & 0xffff == 0x10ec
                    && c == 0x02
                    && realtek_nic.is_none()
                    && is_realtek_gigabit(id >> 16)
                {
                    realtek_nic = Some((bus, dev, func, id >> 16));
                }
                if c == 0x02 && broadcom_nic.is_none() && is_bcm5709(id & 0xffff, id >> 16) {
                    broadcom_nic = Some((bus, dev, func, id >> 16));
                }
                if id & 0xffff == VIRTIO_VENDOR && id >> 16 == VIRTIO_NET_LEGACY {
                    start_virtio_net(bus, dev, func);
                }
                if id & 0xffff == VIRTIO_VENDOR && id >> 16 == VIRTIO_GPU {
                    start_virtio_gpu(bus, dev, func);
                }
                if id & 0xffff == NVIDIA_VENDOR && c == 0x03 {
                    start_nvgpu(bus, dev, func, id >> 16);
                }
                // HD Audio: multimedia, audio device (subclass 3).
                // One on a graphics card (its function 0 is a display
                // controller) only serves that card's HDMI outputs: any
                // other comes first.
                if (c, sc) == (0x04, 0x03) {
                    let on_gpu = func != 0 && read(bus, dev, 0, 0x08) >> 24 == 0x03;
                    if hda.is_none_or(|h| h.4 && !on_gpu) {
                        hda = Some((bus, dev, func, id, on_gpu));
                    }
                }
                // xHCI: serial bus, USB, programming interface 0x30.
                if (c, sc, (class >> 8) as u8) == (0x0c, 0x03, 0x30) {
                    start_xhci(bus, dev, func, id & 0xffff);
                }
            }
        }
    }
    println!("devmgr: {count} PCI devices found");
    // The SATA controller counts unless there is a virtio disk (QEMU, whose
    // q35 machine always has an AHCI controller, usually empty).
    let virtio = disk_controllers.iter().flatten().any(|c| matches!(c, DiskController::Virtio(..)));
    if !virtio && let Some((bus, dev, func)) = ahci {
        // SATA disks come first: that is where the BIOS usually boots.
        disk_controllers.rotate_right(1);
        disk_controllers[0] = Some(DiskController::Ahci(bus, dev, func));
    }
    start_disks(&disk_controllers, readonly);
    // Release images (ADR-0050) have no test trust paths.
    finish_nvgpu(net_test == 1 && option_env!("FODDIOS_RELEASE").is_none());
    // One driver serves the NIC endpoint: virtio-net if there is one,
    // otherwise the first Intel gigabit card.
    if !NIC_STARTED.load(Ordering::Relaxed)
        && let Some((bus, dev, func, device, family)) = intel_nic
    {
        start_e1000(bus, dev, func, device, family);
    }
    // Then a Realtek card.
    if !NIC_STARTED.load(Ordering::Relaxed)
        && let Some((bus, dev, func, device)) = realtek_nic
    {
        start_r8169(bus, dev, func, device);
    }
    // Then the built-in Broadcom ports (an added Intel card comes first:
    // it is the better-tested driver).
    if !NIC_STARTED.load(Ordering::Relaxed)
        && let Some((bus, dev, func, device)) = broadcom_nic
    {
        start_bnx2(bus, dev, func, device);
    }
    // The first HD Audio controller serves the sound card endpoint. devmgr
    // keeps no receive right on it: without a driver (or once the driver
    // has ended) calls to it fail at once, and audiod answers "no device"
    // itself, without a responder process.
    if !hda.is_some_and(|(bus, dev, func, id, _)| start_hda(bus, dev, func, id)) {
        println!("devmgr: no sound card found");
    }
    let _ = ipc::cap_close(AUDIO_ENDPOINT);
    // The same for the Wi-Fi card: no driver yet but the stand-in's.
    let _ = ipc::cap_close(WIFI_ENDPOINT);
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

#[derive(Clone, Copy)]
enum DiskController {
    Virtio(u8, u8, u8),
    Ahci(u8, u8, u8),
    Nvme(u8, u8, u8),
    Megaraid(u8, u8, u8),
}

const MAX_DISK_CONTROLLERS: usize = 4;
/// Start argument that makes devmgr the disk multiplexer (argument 1:
/// the number of drivers).
const DISK_MUX: u64 = 0x6d75_7864_6973_6b73;

/// Starts a driver for each disk controller: the only one serves the
/// block endpoint, several are joined by the multiplexer. With `readonly`
/// (the hardware test session, ADR-0049) the multiplexer always stands in
/// front, even of one driver, and refuses every write.
fn start_disks(controllers: &[Option<DiskController>], readonly: bool) {
    let list = || controllers.iter().flatten();
    let n = list().count();
    let start = |c: &DiskController, ep: Handle| match *c {
        DiskController::Virtio(b, d, f) => start_virtio_blk(b, d, f, ep),
        DiskController::Ahci(b, d, f) => start_ahci(b, d, f, ep),
        DiskController::Nvme(b, d, f) => start_nvme(b, d, f, ep),
        DiskController::Megaraid(b, d, f) => start_megaraid(b, d, f, ep),
    };
    if n == 0 {
        return;
    }
    if readonly {
        println!("devmgr: hardware test session: the disks are read only");
    }
    if n == 1 && !readonly {
        if let Some(c) = list().next() {
            start(c, BLOCK_ENDPOINT);
        }
        return;
    }
    let mut grants = [Grant::only(BLOCK_ENDPOINT, rights::RECV); 1 + MAX_DISK_CONTROLLERS];
    let mut drivers = 0;
    for c in list() {
        let Ok(ep) = ipc::endpoint_create() else { continue };
        start(c, ep);
        drivers += 1;
        grants[drivers] = Grant::only(ep, rights::SEND | rights::GRANT);
    }
    match process::spawn(
        "devmgr",
        &grants[..1 + drivers],
        [DISK_MUX, drivers as u64, u64::from(readonly), 0],
    ) {
        Ok(p) => println!("devmgr: {drivers} disk controllers, joined by pid {}", process::pid(p)),
        Err(e) => println!("devmgr: cannot start the disk multiplexer: error {e}"),
    }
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
