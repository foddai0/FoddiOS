//! Driver for Intel gigabit Ethernet controllers, written from Intel's
//! public datasheets (PCI/PCI-X Family of Gigabit Ethernet Controllers
//! Software Developer's Manual for the 8254x; the 82574 and the 82576 /
//! I350 / I210 datasheets). One receive and one transmit queue with
//! legacy descriptors, which every family supports:
//!
//! - `Classic`: 82540, 82541, 82543-82547 (QEMU's and VirtualBox's
//!   "Intel PRO/1000" cards);
//! - `Pcie`: 82571, 82572, 82573, 82574, 82583 (QEMU's e1000e);
//! - `Igb`: 82575, 82576, 82580, I350, I210, I211 (server boards; QEMU's
//!   igb). Its queues must also be enabled in RXDCTL/TXDCTL.
//!
//! The PCH-integrated I217/I218/I219 are not supported yet: they need the
//! management engine handshake.
//!
//! The device is polled every 10 ms (a timer notification) instead of
//! interrupting: legacy interrupt lines need ACPI routing FoddiOS does
//! not do yet, and 10 ms is plenty for now.
//!
//! Capabilities: 0 = the registers (BAR0, device memory), 1 = the NIC
//! endpoint to serve (receive right), 2 = netd's notification (send
//! right), signalled with bit 0 when frames arrive. Start arguments:
//! 0 = the size of the register window, 1 = the family (0 classic,
//! 1 PCIe, 2 igb), 2 = the PCI device id (for the log).

#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};
use libfoddi::fs::Clients;
use libfoddi::ipc::{self, Handle, Message, NO_CAP, NOTIFICATION};
use libfoddi::net;
use libfoddi::println;
use libfoddi::syscall::{self, EINVAL, EIO};

libfoddi::entry!(main);

const REGS: Handle = 0;
const ENDPOINT: Handle = 1;
const NETD_EVENTS: Handle = 2;

const REGS_ADDR: u64 = 0x1000_0000;
const DMA_ADDR: u64 = 0x1100_0000;
const CLIENTS_BASE: u64 = 0x2000_0000;

// Registers.
const CTRL: usize = 0x0000;
const STATUS: usize = 0x0008;
const EERD: usize = 0x0014;
const MDIC: usize = 0x0020;
const ICR: usize = 0x00c0;
const IMC: usize = 0x00d8;
const RCTL: usize = 0x0100;
const TCTL: usize = 0x0400;
const TIPG: usize = 0x0410;
const RDBAL: usize = 0x2800;
const RDBAH: usize = 0x2804;
const RDLEN: usize = 0x2808;
const RDH: usize = 0x2810;
const RDT: usize = 0x2818;
const RXDCTL: usize = 0x2828;
const TDBAL: usize = 0x3800;
const TDBAH: usize = 0x3804;
const TDLEN: usize = 0x3808;
const TDH: usize = 0x3810;
const TDT: usize = 0x3818;
const TXDCTL: usize = 0x3828;
/// igb: split and replication receive control of queue 0.
const SRRCTL: usize = 0xc00c;
const MTA: usize = 0x5200;
const RAL0: usize = 0x5400;
const RAH0: usize = 0x5404;

const CTRL_SLU: u32 = 1 << 6;
const CTRL_RST: u32 = 1 << 26;
const STATUS_LU: u32 = 1 << 1;
const RCTL_EN: u32 = 1 << 1;
/// Unicast promiscuous: frames for every address.
const RCTL_UPE: u32 = 1 << 3;
/// Multicast promiscuous: IPv6 neighbour discovery needs the all-nodes and
/// solicited-node groups, and a filter table is not worth it for them.
const RCTL_MPE: u32 = 1 << 4;
const RCTL_BAM: u32 = 1 << 15;
const RCTL_SECRC: u32 = 1 << 26;
const TCTL_EN: u32 = 1 << 1;
const TCTL_PSP: u32 = 1 << 3;
const QUEUE_ENABLE: u32 = 1 << 25;
const RAH_AV: u32 = 1 << 31;

const RX_DD: u8 = 1 << 0;
const RX_EOP: u8 = 1 << 1;
const TX_EOP: u8 = 1 << 0;
const TX_IFCS: u8 = 1 << 1;
const TX_RS: u8 = 1 << 3;
const TX_DD: u8 = 1 << 0;

const RX_COUNT: usize = 128;
const TX_COUNT: usize = 64;
const BUF: usize = 2048;
const RX_RING_OFF: usize = 0;
const TX_RING_OFF: usize = RX_COUNT * 16;
const RX_BUF_OFF: usize = 8192;
const TX_BUF_OFF: usize = RX_BUF_OFF + RX_COUNT * BUF;
const DMA_SIZE: usize = TX_BUF_OFF + TX_COUNT * BUF;

const POLL: u64 = 1 << 1;
const POLL_MS: u64 = 10;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Family {
    Classic,
    Pcie,
    Igb,
}

struct Nic {
    regs: *mut u8,
    dma: *mut u8,
    dma_phys: u64,
    family: Family,
    mac: [u8; 6],
    /// Next receive descriptor to look at.
    rx_next: usize,
    /// Next transmit descriptor to fill.
    tx_next: usize,
    link: bool,
}

impl Nic {
    fn read(&self, reg: usize) -> u32 {
        // SAFETY: `reg` is a register offset inside the mapped BAR0 window.
        unsafe { read_volatile(self.regs.add(reg) as *const u32) }
    }

    fn write(&self, reg: usize, value: u32) {
        // SAFETY: as in `read`.
        unsafe { write_volatile(self.regs.add(reg) as *mut u32, value) }
    }

    fn wait(&self, mut done: impl FnMut(&Nic) -> bool, ms: u64) -> bool {
        let start = syscall::uptime_ms();
        while !done(self) {
            if syscall::uptime_ms() - start > ms {
                return false;
            }
            syscall::yield_now();
        }
        true
    }

    /// Reads word `addr` of the EEPROM (8254x layout of EERD).
    fn eeprom(&self, addr: u16) -> Option<u16> {
        let (start, done, shift) = match self.family {
            Family::Classic => (1u32, 1u32 << 4, 8),
            _ => (1, 1 << 1, 2),
        };
        self.write(EERD, start | (addr as u32) << shift);
        if !self.wait(|n| n.read(EERD) & done != 0, 10) {
            return None;
        }
        Some((self.read(EERD) >> 16) as u16)
    }

    /// Reads (`value` None) or writes PHY register `reg` through MDIC.
    fn phy(&self, reg: u32, value: Option<u16>) -> Option<u16> {
        let op = match value {
            Some(v) => 1 << 26 | v as u32,
            None => 2 << 26,
        };
        self.write(MDIC, op | reg << 16 | 1 << 21);
        if !self.wait(|n| n.read(MDIC) & (1 << 28 | 1 << 30) != 0, 10)
            || self.read(MDIC) & 1 << 30 != 0
        {
            return None;
        }
        Some(self.read(MDIC) as u16)
    }

    /// Powers the copper PHY up and restarts auto-negotiation (the PHY
    /// can come out of reset powered down, as on igb parts).
    fn phy_up(&self) {
        // Basic mode control: bit 11 power down, 12 auto-negotiation,
        // 9 restart it.
        if let Some(bmcr) = self.phy(0, None) {
            let _ = self.phy(0, Some((bmcr & !(1 << 11)) | 1 << 12 | 1 << 9));
        }
    }

    fn rx_desc(&self, i: usize) -> *mut u8 {
        // SAFETY: descriptor i < RX_COUNT lies in the receive ring.
        unsafe { self.dma.add(RX_RING_OFF + i * 16) }
    }

    fn tx_desc(&self, i: usize) -> *mut u8 {
        // SAFETY: descriptor i < TX_COUNT lies in the transmit ring.
        unsafe { self.dma.add(TX_RING_OFF + i * 16) }
    }

    fn give_rx(&self, i: usize) {
        let d = self.rx_desc(i);
        let phys = self.dma_phys + (RX_BUF_OFF + i * BUF) as u64;
        // SAFETY: d points at a 16-byte descriptor in the DMA region.
        unsafe {
            write_volatile(d as *mut u64, phys);
            write_volatile(d.add(8) as *mut u64, 0);
        }
    }

    fn init(family: Family) -> Result<Nic, i64> {
        let mem = ipc::mem_create_dma(DMA_SIZE as u64)?;
        ipc::mem_map(mem, DMA_ADDR)?;
        let dma_phys = ipc::mem_phys(mem, 0)?;
        let mut nic = Nic {
            regs: REGS_ADDR as *mut u8,
            dma: DMA_ADDR as *mut u8,
            dma_phys,
            family,
            mac: [0; 6],
            rx_next: 0,
            tx_next: 0,
            link: false,
        };
        // Reset, then keep every interrupt masked (we poll).
        nic.write(IMC, u32::MAX);
        nic.write(CTRL, nic.read(CTRL) | CTRL_RST);
        syscall::sleep_ms(2);
        if !nic.wait(|n| n.read(CTRL) & CTRL_RST == 0, 100) {
            println!("e1000: the reset did not finish");
            return Err(EIO);
        }
        syscall::sleep_ms(10);
        nic.write(IMC, u32::MAX);
        let _ = nic.read(ICR);
        nic.write(CTRL, nic.read(CTRL) | CTRL_SLU);
        if family != Family::Classic {
            nic.phy_up();
        }

        // The address the hardware loaded from its EEPROM, else the EEPROM.
        let (lo, hi) = (nic.read(RAL0), nic.read(RAH0));
        if hi & RAH_AV != 0 && (lo != 0 || hi & 0xffff != 0) {
            nic.mac[..4].copy_from_slice(&lo.to_le_bytes());
            nic.mac[4..].copy_from_slice(&(hi as u16).to_le_bytes());
        } else {
            for i in 0..3 {
                let w = nic.eeprom(i as u16).ok_or(EIO)?;
                nic.mac[2 * i..2 * i + 2].copy_from_slice(&w.to_le_bytes());
            }
            let m = nic.mac;
            nic.write(RAL0, u32::from_le_bytes([m[0], m[1], m[2], m[3]]));
            nic.write(RAH0, u16::from_le_bytes([m[4], m[5]]) as u32 | RAH_AV);
        }
        for i in 0..128 {
            nic.write(MTA + 4 * i, 0);
        }

        // Receive ring: every descriptor owns a buffer.
        for i in 0..RX_COUNT {
            nic.give_rx(i);
        }
        for i in 0..TX_COUNT {
            // SAFETY: descriptor in the transmit ring; DD set = free.
            unsafe {
                let d = nic.tx_desc(i);
                write_volatile(d as *mut u64, 0);
                write_volatile(d.add(8) as *mut u64, 0);
                write_volatile(d.add(12), TX_DD);
            }
        }
        fence(Ordering::SeqCst);
        let rx = dma_phys + RX_RING_OFF as u64;
        let tx = dma_phys + TX_RING_OFF as u64;
        nic.write(RDBAL, rx as u32);
        nic.write(RDBAH, (rx >> 32) as u32);
        nic.write(RDLEN, (RX_COUNT * 16) as u32);
        nic.write(RDH, 0);
        nic.write(TDBAL, tx as u32);
        nic.write(TDBAH, (tx >> 32) as u32);
        nic.write(TDLEN, (TX_COUNT * 16) as u32);
        nic.write(TDH, 0);
        nic.write(TDT, 0);
        if family == Family::Igb {
            // Queue 0: 2 KiB buffers, advanced one-buffer receive
            // descriptors (QEMU's igb writes these back whatever the
            // type; real parts do as asked).
            nic.write(SRRCTL, 2 | 1 << 25);
            // igb queues start disabled.
            nic.write(RXDCTL, nic.read(RXDCTL) | QUEUE_ENABLE);
            nic.write(TXDCTL, nic.read(TXDCTL) | QUEUE_ENABLE);
            if !nic.wait(|n| n.read(RXDCTL) & n.read(TXDCTL) & QUEUE_ENABLE != 0, 100) {
                println!("e1000: the queues did not start");
                return Err(EIO);
            }
        }
        // 2 KiB buffers (BSIZE 0), broadcast, strip the CRC.
        nic.write(RCTL, RCTL_EN | RCTL_MPE | RCTL_BAM | RCTL_SECRC);
        nic.write(RDT, (RX_COUNT - 1) as u32);
        // Pad short frames, collision threshold 15, distance 64 (full duplex).
        nic.write(TCTL, TCTL_EN | TCTL_PSP | 0x0f << 4 | 0x40 << 12);
        if family == Family::Classic {
            nic.write(TIPG, 10 | 8 << 10 | 6 << 20);
        }
        nic.rx_next = 0;
        Ok(nic)
    }

    /// Copies the next received frame into `out`; 0 when none waits.
    fn take_frame(&mut self, out: &mut [u8]) -> usize {
        loop {
            let i = self.rx_next;
            let d = self.rx_desc(i);
            let (status, len) = self.rx_status(d);
            if status & RX_DD == 0 {
                return 0;
            }
            fence(Ordering::SeqCst);
            let n = (len as usize).min(out.len());
            let whole = status & RX_EOP != 0;
            if whole {
                // SAFETY: the frame lies in receive buffer i.
                let src =
                    unsafe { core::slice::from_raw_parts(self.dma.add(RX_BUF_OFF + i * BUF), n) };
                out[..n].copy_from_slice(src);
            }
            self.give_rx(i);
            fence(Ordering::SeqCst);
            // Hand the descriptor back: the tail is the last one we own.
            self.write(RDT, i as u32);
            self.rx_next = (i + 1) % RX_COUNT;
            // Frames larger than a buffer are dropped (we set no long
            // packet support, so they should not come).
            if whole {
                return n;
            }
        }
    }

    /// Status bits and length of a written-back receive descriptor:
    /// legacy layout (status at byte 12, length at 8) or, on igb, the
    /// advanced one (status at 8, length at 12).
    fn rx_status(&self, d: *mut u8) -> (u8, u16) {
        // SAFETY: d is a descriptor of the receive ring; the device writes it.
        unsafe {
            if self.family == Family::Igb {
                (read_volatile(d.add(8)), read_volatile(d.add(12) as *const u16))
            } else {
                (read_volatile(d.add(12)), read_volatile(d.add(8) as *const u16))
            }
        }
    }

    fn has_frame(&self) -> bool {
        self.rx_status(self.rx_desc(self.rx_next)).0 & RX_DD != 0
    }

    fn send(&mut self, frame: &[u8]) -> Result<(), i64> {
        if frame.is_empty() || frame.len() > BUF {
            return Err(EINVAL);
        }
        let i = self.tx_next;
        let d = self.tx_desc(i);
        // The descriptor is free once the device marked it done.
        let free = |d: *mut u8| unsafe { read_volatile(d.add(12)) } & TX_DD != 0;
        let start = syscall::uptime_ms();
        while !free(d) {
            if syscall::uptime_ms() - start > 100 {
                return Err(EIO);
            }
            syscall::yield_now();
        }
        let off = TX_BUF_OFF + i * BUF;
        // SAFETY: transmit buffer i and descriptor i lie in the DMA region.
        unsafe {
            core::ptr::copy_nonoverlapping(frame.as_ptr(), self.dma.add(off), frame.len());
            write_volatile(d as *mut u64, self.dma_phys + off as u64);
            write_volatile(d.add(8) as *mut u16, frame.len() as u16);
            write_volatile(d.add(10), 0);
            write_volatile(d.add(11), TX_EOP | TX_IFCS | TX_RS);
            write_volatile(d.add(12), 0);
        }
        fence(Ordering::SeqCst);
        self.tx_next = (i + 1) % TX_COUNT;
        self.write(TDT, self.tx_next as u32);
        Ok(())
    }

    /// Reads the state of the link; true when it changed.
    fn check_link(&mut self) -> bool {
        let up = self.read(STATUS) & STATUS_LU != 0;
        let changed = up != self.link;
        if changed {
            self.link = up;
            let speed = match self.read(STATUS) >> 6 & 3 {
                0 => 10,
                1 => 100,
                _ => 1000,
            };
            if up {
                println!("e1000: link up, {speed} Mb/s");
            } else {
                println!("e1000: link down");
            }
        }
        changed
    }
}

fn main() -> i32 {
    let [size, family, id, _] = libfoddi::start_args();
    let family = match family {
        0 => Family::Classic,
        1 => Family::Pcie,
        _ => Family::Igb,
    };
    if let Err(e) = ipc::mem_map(REGS, REGS_ADDR) {
        println!("e1000: cannot map the registers ({size} bytes): error {e}");
        return 1;
    }
    let mut nic = match Nic::init(family) {
        Ok(n) => n,
        Err(e) => {
            println!("e1000: initialisation failed: error {e}");
            return 1;
        }
    };
    let m = nic.mac;
    println!(
        "e1000: ready, 8086:{id:04x} ({family:?}), MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        m[0], m[1], m[2], m[3], m[4], m[5]
    );
    nic.check_link();
    let events = ipc::notify_create().expect("e1000: notification");
    if ipc::notify_bind(ENDPOINT, events).is_err() {
        println!("e1000: cannot bind the poll timer");
        return 1;
    }
    let _ = ipc::notify_after(events, POLL, POLL_MS);

    let mut clients = Clients::new(CLIENTS_BASE);
    let mut msg = Message::new(0);
    loop {
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == NOTIFICATION {
            let _ = ipc::notify_after(events, POLL, POLL_MS);
            let _ = nic.read(ICR);
            if nic.check_link() {
                let _ = ipc::notify_signal(NETD_EVENTS, net::NIC_LINK_EVENT);
            }
            if nic.has_frame() {
                let _ = ipc::notify_signal(NETD_EVENTS, 1);
            }
            continue;
        }
        let result: Result<u64, i64> = match msg.label {
            net::NIC_ATTACH if msg.cap != NO_CAP => {
                clients.attach(badge, msg.cap as Handle).map(|_| 0)
            }
            net::NIC_INFO => {
                let mut v = 0u64;
                for (i, b) in nic.mac.iter().enumerate() {
                    v |= (*b as u64) << (8 * i);
                }
                Ok(v)
            }
            net::NIC_SEND => match clients.buffer(badge) {
                Some(buf) if (msg.data[0] as usize) <= buf.len() => {
                    nic.send(&buf[..msg.data[0] as usize]).map(|_| 0)
                }
                _ => Err(EINVAL),
            },
            net::NIC_RECV => match clients.buffer(badge) {
                Some(buf) => Ok(nic.take_frame(buf) as u64),
                None => Err(EINVAL),
            },
            net::NIC_ALL_FRAMES => {
                let own = nic.read(RCTL) & !RCTL_UPE;
                nic.write(RCTL, if msg.data[0] != 0 { own | RCTL_UPE } else { own });
                Ok(0)
            }
            _ => Err(EINVAL),
        };
        let mut reply = Message::new(0);
        match result {
            Ok(v) => reply.data[0] = v,
            Err(e) => reply.label = e as u64,
        }
        if msg.label == net::NIC_INFO {
            reply.data[1] = net::LINK_KNOWN | if nic.link { net::LINK_UP } else { 0 };
        }
        let _ = ipc::reply(token, &reply);
    }
}
