//! virtio network card driver, legacy ("transitional") PCI interface
//! through I/O ports. `devmgr` sets up MSI-X, plain MSI or the legacy INTx
//! line, whichever the machine offers (VirtualBox's default chipset has no
//! MSI); the driver also polls (see `DeviceIrq`). Written from the virtio
//! specification.
//!
//! Capabilities: 0 = the device's I/O ports (BAR0), 1 = the NIC endpoint
//! to serve (receive right), 2 = netd's notification (send right),
//! signalled with bit 0 when frames arrive, 3 = the interrupt, if any.
//! Start arguments: I/O base, size, interrupt kind (`device::IRQ_*`).
//!
//! Requests follow the NIC protocol in `libfoddi::net`. Frames received by
//! the device wait in their receive buffers until netd fetches them.

#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};
use libfoddi::device::{
    DeviceIrq, IRQ_MSIX, IRQ_NONE, port_in, port_in16, port_out, port_out16, port_out32,
};
use libfoddi::fs::Clients;
use libfoddi::ipc::{self, Handle, Message, NO_CAP, NOTIFICATION};
use libfoddi::net;
use libfoddi::println;
use libfoddi::syscall::{EINVAL, EIO};

libfoddi::entry!(main);

const PORTS: Handle = 0;
const ENDPOINT: Handle = 1;
const NETD_EVENTS: Handle = 2;
const IRQ: Handle = 3;
const EV_IRQ: u64 = 1;
const EV_POLL: u64 = 2;

// Legacy registers (offsets in BAR0). With MSI-X enabled two vector
// registers follow the common header and the device config moves from
// 0x14 to 0x18.
const REG_DEVICE_FEATURES: u16 = 0x00;
const REG_GUEST_FEATURES: u16 = 0x04;
const REG_QUEUE_ADDRESS: u16 = 0x08;
const REG_QUEUE_SIZE: u16 = 0x0c;
const REG_QUEUE_SELECT: u16 = 0x0e;
const REG_QUEUE_NOTIFY: u16 = 0x10;
const REG_STATUS: u16 = 0x12;
const REG_ISR: u16 = 0x13;
const REG_CONFIG_VECTOR: u16 = 0x14;
const REG_QUEUE_VECTOR: u16 = 0x16;
const REG_MAC_MSIX: u16 = 0x18;
const REG_MAC: u16 = 0x14;
const NO_VECTOR: u16 = 0xffff;

const STATUS_ACKNOWLEDGE: u8 = 1;
const STATUS_DRIVER: u8 = 2;
const STATUS_DRIVER_OK: u8 = 4;
const STATUS_FAILED: u8 = 0x80;
const FEATURE_MAC: u32 = 1 << 5;

const DESC_NEXT: u16 = 1;
const DESC_WRITE: u16 = 2;

/// Legacy virtio-net header (without mergeable buffers).
const HEADER: usize = 10;
const BUF: usize = 2048;
const RX_BUFFERS: usize = 32;
const TX_BUFFERS: usize = 16;
const MAX_QUEUE: u16 = 256;
/// One queue: descriptors, available ring, used ring (legacy layout).
const QUEUE_BYTES: usize = 0x3000;

const DMA_ADDR: u64 = 0x1000_0000;
const RX_QUEUE_OFF: usize = 0;
const TX_QUEUE_OFF: usize = QUEUE_BYTES;
const RX_BUF_OFF: usize = 2 * QUEUE_BYTES;
const TX_BUF_OFF: usize = RX_BUF_OFF + RX_BUFFERS * BUF;
const DMA_SIZE: usize = TX_BUF_OFF + TX_BUFFERS * BUF;
const CLIENTS_BASE: u64 = 0x2000_0000;

/// A virtqueue in the DMA region.
struct Queue {
    index: u16,
    base: *mut u8,
    size: u16,
    avail_idx: u16,
    used_idx: u16,
}

impl Queue {
    fn desc(&self, i: u16, addr: u64, len: u32, flags: u16, next: u16) {
        // SAFETY: descriptor `i` < size lies in this queue's table.
        unsafe {
            let d = self.base.add(i as usize * 16);
            write_volatile(d as *mut u64, addr);
            write_volatile(d.add(8) as *mut u32, len);
            write_volatile(d.add(12) as *mut u16, flags);
            write_volatile(d.add(14) as *mut u16, next);
        }
    }

    /// Makes the chain starting at descriptor `head` available.
    fn push(&mut self, head: u16) {
        let avail = 16 * self.size as usize;
        let slot = (self.avail_idx % self.size) as usize;
        // SAFETY: the available ring follows the descriptor table.
        unsafe {
            write_volatile(self.base.add(avail + 4 + slot * 2) as *mut u16, head);
            fence(Ordering::SeqCst);
            self.avail_idx = self.avail_idx.wrapping_add(1);
            write_volatile(self.base.add(avail + 2) as *mut u16, self.avail_idx);
        }
        fence(Ordering::SeqCst);
    }

    /// Next completed chain: (head descriptor, bytes written by the device).
    fn pop(&mut self) -> Option<(u16, u32)> {
        let used = (16 * self.size as usize + 6 + 2 * self.size as usize).next_multiple_of(4096);
        // SAFETY: the used ring is in this queue's region; the device writes it.
        unsafe {
            let idx = read_volatile(self.base.add(used + 2) as *const u16);
            if idx == self.used_idx {
                return None;
            }
            fence(Ordering::SeqCst);
            let slot = (self.used_idx % self.size) as usize;
            let e = self.base.add(used + 4 + slot * 8);
            let id = read_volatile(e as *const u32) as u16;
            let len = read_volatile(e.add(4) as *const u32);
            self.used_idx = self.used_idx.wrapping_add(1);
            Some((id, len))
        }
    }

    fn notify(&self, base: u16) -> Result<(), i64> {
        port_out16(PORTS, base + REG_QUEUE_NOTIFY, self.index)
    }
}

struct Device {
    base: u16,
    dma: *mut u8,
    dma_phys: u64,
    rx: Queue,
    tx: Queue,
    mac: [u8; 6],
    /// Received frames not yet fetched by netd: (rx buffer, length).
    ready: [(u16, u16); RX_BUFFERS],
    ready_head: usize,
    ready_len: usize,
    tx_free: [bool; TX_BUFFERS],
}

impl Device {
    fn setup_queue(
        base: u16,
        index: u16,
        dma: *mut u8,
        phys: u64,
        msix: bool,
    ) -> Result<Queue, i64> {
        port_out16(PORTS, base + REG_QUEUE_SELECT, index)?;
        let size = port_in16(PORTS, base + REG_QUEUE_SIZE)?;
        if size == 0 || size > MAX_QUEUE {
            return Err(EIO);
        }
        // Interrupts for this queue use MSI-X table entry 0.
        if msix {
            port_out16(PORTS, base + REG_QUEUE_VECTOR, 0)?;
            if port_in16(PORTS, base + REG_QUEUE_VECTOR)? != 0 {
                println!("virtio-net: queue {index} refused its MSI-X vector");
                return Err(EIO);
            }
        }
        port_out32(PORTS, base + REG_QUEUE_ADDRESS, (phys / 4096) as u32)?;
        let _ = phys;
        Ok(Queue { index, base: dma, size, avail_idx: 0, used_idx: 0 })
    }

    fn init(base: u16, msix: bool) -> Result<Device, i64> {
        let mem = ipc::mem_create_dma(DMA_SIZE as u64)?;
        ipc::mem_map(mem, DMA_ADDR)?;
        let dma_phys = ipc::mem_phys(mem, 0)?;
        let dma = DMA_ADDR as *mut u8;

        port_out(PORTS, base + REG_STATUS, 0)?;
        port_out(PORTS, base + REG_STATUS, STATUS_ACKNOWLEDGE)?;
        port_out(PORTS, base + REG_STATUS, STATUS_ACKNOWLEDGE | STATUS_DRIVER)?;
        let features = libfoddi::device::port_in32(PORTS, base + REG_DEVICE_FEATURES)?;
        port_out32(PORTS, base + REG_GUEST_FEATURES, features & FEATURE_MAC)?;
        if msix {
            port_out16(PORTS, base + REG_CONFIG_VECTOR, NO_VECTOR)?;
        }

        // SAFETY: both queue regions lie inside the DMA object.
        let (rx_base, tx_base) = unsafe { (dma.add(RX_QUEUE_OFF), dma.add(TX_QUEUE_OFF)) };
        let setup = Self::setup_queue(base, 0, rx_base, dma_phys + RX_QUEUE_OFF as u64, msix)
            .and_then(|rx| {
                let tx = Self::setup_queue(base, 1, tx_base, dma_phys + TX_QUEUE_OFF as u64, msix)?;
                Ok((rx, tx))
            });
        let (rx, tx) = match setup {
            Ok(q) => q,
            Err(e) => {
                port_out(PORTS, base + REG_STATUS, STATUS_FAILED)?;
                return Err(e);
            }
        };
        let mut mac = [0u8; 6];
        let mac_at = if msix { REG_MAC_MSIX } else { REG_MAC };
        for (i, b) in mac.iter_mut().enumerate() {
            *b = port_in(PORTS, base + mac_at + i as u16)?;
        }
        let mut dev = Device {
            base,
            dma,
            dma_phys,
            rx,
            tx,
            mac,
            ready: [(0, 0); RX_BUFFERS],
            ready_head: 0,
            ready_len: 0,
            tx_free: [true; TX_BUFFERS],
        };
        for i in 0..RX_BUFFERS as u16 {
            dev.give_rx(i);
        }
        port_out(PORTS, base + REG_STATUS, STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_DRIVER_OK)?;
        dev.rx.notify(base)?;
        Ok(dev)
    }

    /// Hands receive buffer `i` to the device (descriptors 2i and 2i+1).
    fn give_rx(&mut self, i: u16) {
        let phys = self.dma_phys + (RX_BUF_OFF + i as usize * BUF) as u64;
        self.rx.desc(2 * i, phys, HEADER as u32, DESC_NEXT | DESC_WRITE, 2 * i + 1);
        self.rx.desc(2 * i + 1, phys + HEADER as u64, (BUF - HEADER) as u32, DESC_WRITE, 0);
        self.rx.push(2 * i);
    }

    /// Moves completed receive buffers to the ready list. True if any.
    fn collect_rx(&mut self) -> bool {
        let mut any = false;
        while let Some((head, len)) = self.rx.pop() {
            let i = head / 2;
            let frame = (len as usize).saturating_sub(HEADER) as u16;
            if self.ready_len == RX_BUFFERS || frame == 0 {
                self.give_rx(i);
                continue;
            }
            let slot = (self.ready_head + self.ready_len) % RX_BUFFERS;
            self.ready[slot] = (i, frame);
            self.ready_len += 1;
            any = true;
        }
        any
    }

    /// Copies the oldest received frame into `out`; returns its length.
    fn take_frame(&mut self, out: &mut [u8]) -> usize {
        if self.ready_len == 0 {
            self.collect_rx();
        }
        if self.ready_len == 0 {
            return 0;
        }
        let (i, len) = self.ready[self.ready_head];
        self.ready_head = (self.ready_head + 1) % RX_BUFFERS;
        self.ready_len -= 1;
        let n = (len as usize).min(out.len());
        let off = RX_BUF_OFF + i as usize * BUF + HEADER;
        // SAFETY: the frame lies in receive buffer i of the DMA region.
        let src = unsafe { core::slice::from_raw_parts(self.dma.add(off), n) };
        out[..n].copy_from_slice(src);
        self.give_rx(i);
        let _ = self.rx.notify(self.base);
        n
    }

    fn reclaim_tx(&mut self) {
        while let Some((head, _)) = self.tx.pop() {
            self.tx_free[(head / 2) as usize] = true;
        }
    }

    fn send(&mut self, frame: &[u8]) -> Result<(), i64> {
        if frame.len() > BUF - HEADER {
            return Err(EINVAL);
        }
        let mut tries = 0;
        let i = loop {
            self.reclaim_tx();
            if let Some(i) = self.tx_free.iter().position(|&f| f) {
                break i;
            }
            tries += 1;
            if tries > 1000 {
                return Err(EIO);
            }
            libfoddi::syscall::yield_now();
        };
        self.tx_free[i] = false;
        let off = TX_BUF_OFF + i * BUF;
        // SAFETY: transmit buffer i lies in the DMA region.
        unsafe {
            core::ptr::write_bytes(self.dma.add(off), 0, HEADER);
            core::ptr::copy_nonoverlapping(frame.as_ptr(), self.dma.add(off + HEADER), frame.len());
        }
        let phys = self.dma_phys + off as u64;
        let d = 2 * i as u16;
        self.tx.desc(d, phys, HEADER as u32, DESC_NEXT, d + 1);
        self.tx.desc(d + 1, phys + HEADER as u64, frame.len() as u32, 0, 0);
        self.tx.push(d);
        self.tx.notify(self.base)
    }
}

fn main() -> i32 {
    let args = libfoddi::start_args();
    let base = args[0] as u16;
    let mut irq = DeviceIrq::new("virtio-net", (args[2] != IRQ_NONE).then_some(IRQ), args[2]);
    let mut dev = match Device::init(base, args[2] == IRQ_MSIX) {
        Ok(d) => d,
        Err(e) => {
            println!("virtio-net: initialisation failed: error {e}");
            return 1;
        }
    };
    let m = dev.mac;
    println!(
        "virtio-net: ready, MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        m[0], m[1], m[2], m[3], m[4], m[5]
    );
    // Interrupts and poll timers arrive as notifications on our endpoint.
    let events = ipc::notify_create().expect("virtio-net: notification");
    if ipc::notify_bind(ENDPOINT, events).is_err() {
        println!("virtio-net: cannot bind the notification");
        return 1;
    }
    if args[2] != IRQ_NONE && !irq.bind(events, EV_IRQ) {
        println!("virtio-net: cannot bind the interrupt, polling");
    }
    let _ = ipc::notify_after(events, EV_POLL, irq.poll_ms());

    let mut clients = Clients::new(CLIENTS_BASE);
    let mut msg = Message::new(0);
    loop {
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == NOTIFICATION {
            let bits = msg.data[0];
            if bits & EV_IRQ != 0 {
                // Reading the ISR acknowledges the interrupt on the device
                // (and lowers an INTx line); bit 0 means a queue was used.
                let isr = port_in(PORTS, dev.base + REG_ISR).unwrap_or(0);
                // With MSI-X the ISR stays 0: the message itself was ours.
                irq.serviced(isr & 1 != 0 || args[2] == IRQ_MSIX);
            }
            if bits & EV_POLL != 0 {
                let _ = ipc::notify_after(events, EV_POLL, irq.poll_ms());
            }
            dev.reclaim_tx();
            if dev.collect_rx() || dev.ready_len > 0 {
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
                for (i, b) in dev.mac.iter().enumerate() {
                    v |= (*b as u64) << (8 * i);
                }
                Ok(v)
            }
            net::NIC_SEND => match clients.buffer(badge) {
                Some(buf) if (msg.data[0] as usize) <= buf.len() => {
                    dev.send(&buf[..msg.data[0] as usize]).map(|_| 0)
                }
                _ => Err(EINVAL),
            },
            net::NIC_RECV => match clients.buffer(badge) {
                Some(buf) => Ok(dev.take_frame(buf) as u64),
                None => Err(EINVAL),
            },
            // The driver does not take the control queue with which it could
            // set filters, so the device already passes on every frame.
            net::NIC_ALL_FRAMES => Ok(0),
            _ => Err(EINVAL),
        };
        let mut reply = Message::new(0);
        match result {
            Ok(v) => reply.data[0] = v,
            Err(e) => reply.label = e as u64,
        }
        let _ = ipc::reply(token, &reply);
    }
}
