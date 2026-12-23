//! Driver for Realtek gigabit Ethernet controllers (RTL8169, RTL8168 /
//! RTL8111 and the fast-Ethernet RTL8101/8102/8103 / 8105 family), the
//! cards on most desktop and many small-server boards. Written from
//! Realtek's public RTL8169S and RTL8111 datasheets: one receive and one
//! transmit ring of 16-byte descriptors, the same on every model.
//!
//! The device is polled every 10 ms (a timer notification), like e1000.
//! No emulator models these cards, so the driver is only checked on real
//! hardware; it does not touch the PHY and relies on the firmware having
//! left it powered, which boards do.
//!
//! Capabilities: 0 = the registers (the memory BAR, device memory), 1 =
//! the NIC endpoint to serve (receive right), 2 = netd's notification
//! (send right), signalled with bit 0 when frames arrive. Start arguments:
//! 0 = the size of the register window, 2 = the PCI device id (for the
//! log).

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

// Registers (byte offsets).
const IDR0: usize = 0x00;
const MAR0: usize = 0x08;
const TNPDS: usize = 0x20;
const CR: usize = 0x37;
const TPPOLL: usize = 0x38;
const IMR: usize = 0x3c;
const ISR: usize = 0x3e;
const TCR: usize = 0x40;
const RCR: usize = 0x44;
const CR9346: usize = 0x50;
const PHY_STATUS: usize = 0x6c;
const RMS: usize = 0xda;
const CPCR: usize = 0xe0;
const RDSAR: usize = 0xe4;
const MTPS: usize = 0xec;

const CR_RST: u8 = 1 << 4;
const CR_RE: u8 = 1 << 3;
const CR_TE: u8 = 1 << 2;
const TPPOLL_NPQ: u8 = 1 << 6;
const CR9346_UNLOCK: u8 = 0xc0;
/// Accept broadcast, multicast and frames for our address.
const RCR_ACCEPT: u32 = 1 << 3 | 1 << 2 | 1 << 1;
/// Accept frames for every address.
const RCR_ALL: u32 = 1 << 0;
/// No receive FIFO threshold (whole frames) and unlimited DMA bursts.
const RCR_DMA: u32 = 7 << 13 | 7 << 8;
/// Standard inter-frame gap and unlimited DMA bursts.
const TCR_VALUE: u32 = 3 << 24 | 7 << 8;
const PHY_LINK: u8 = 1 << 1;
const PHY_100: u8 = 1 << 3;
const PHY_1000: u8 = 1 << 4;

// Descriptor bits (first dword).
const OWN: u32 = 1 << 31;
const EOR: u32 = 1 << 30;
const FS: u32 = 1 << 29;
const LS: u32 = 1 << 28;
/// Receive error summary.
const RX_RES: u32 = 1 << 21;

const RX_COUNT: usize = 64;
const TX_COUNT: usize = 32;
const BUF: usize = 2048;
// DMA layout: rings (256-byte aligned), then the buffers.
const RX_RING_OFF: usize = 0;
const TX_RING_OFF: usize = 0x1000;
const RX_BUF_OFF: usize = 0x2000;
const TX_BUF_OFF: usize = RX_BUF_OFF + RX_COUNT * BUF;
const DMA_SIZE: usize = TX_BUF_OFF + TX_COUNT * BUF;

const POLL: u64 = 1 << 1;
const POLL_MS: u64 = 10;

struct Nic {
    regs: *mut u8,
    dma: *mut u8,
    dma_phys: u64,
    mac: [u8; 6],
    rx_next: usize,
    tx_next: usize,
    link: bool,
}

impl Nic {
    fn r8(&self, off: usize) -> u8 {
        // SAFETY: offsets are inside the mapped register window (256 bytes).
        unsafe { read_volatile(self.regs.add(off)) }
    }

    fn w8(&self, off: usize, v: u8) {
        // SAFETY: as above.
        unsafe { write_volatile(self.regs.add(off), v) }
    }

    fn w16(&self, off: usize, v: u16) {
        // SAFETY: as above; the offset is 2-byte aligned.
        unsafe { write_volatile(self.regs.add(off) as *mut u16, v) }
    }

    fn r16(&self, off: usize) -> u16 {
        // SAFETY: as above.
        unsafe { read_volatile(self.regs.add(off) as *const u16) }
    }

    fn w32(&self, off: usize, v: u32) {
        // SAFETY: as above; the offset is 4-byte aligned.
        unsafe { write_volatile(self.regs.add(off) as *mut u32, v) }
    }

    /// The first dword of descriptor `i` of the ring at `ring`.
    fn desc(&self, ring: usize, i: usize) -> *mut u32 {
        // SAFETY: the rings lie in the DMA region; i is below their size.
        unsafe { self.dma.add(ring + i * 16) as *mut u32 }
    }

    fn set_desc(&self, ring: usize, i: usize, opts: u32, buf: u64) {
        let d = self.desc(ring, i);
        // SAFETY: a 16-byte descriptor in the DMA region; the address
        // words are written before the ownership word.
        unsafe {
            write_volatile(d.add(1), 0);
            write_volatile(d.add(2), buf as u32);
            write_volatile(d.add(3), (buf >> 32) as u32);
            fence(Ordering::SeqCst);
            write_volatile(d, opts);
        }
    }

    fn opts(&self, ring: usize, i: usize) -> u32 {
        // SAFETY: as above.
        unsafe { read_volatile(self.desc(ring, i)) }
    }

    fn give_rx(&self, i: usize) {
        let eor = if i == RX_COUNT - 1 { EOR } else { 0 };
        let buf = self.dma_phys + (RX_BUF_OFF + i * BUF) as u64;
        self.set_desc(RX_RING_OFF, i, OWN | eor | BUF as u32, buf);
    }

    fn init() -> Result<Nic, i64> {
        let mem = ipc::mem_create_dma(DMA_SIZE as u64)?;
        ipc::mem_map(mem, DMA_ADDR)?;
        let dma_phys = ipc::mem_phys(mem, 0)?;
        let mut nic = Nic {
            regs: REGS_ADDR as *mut u8,
            dma: DMA_ADDR as *mut u8,
            dma_phys,
            mac: [0; 6],
            rx_next: 0,
            tx_next: 0,
            link: false,
        };
        // Reset and wait for the bit to clear.
        nic.w8(CR, CR_RST);
        let start = syscall::uptime_ms();
        while nic.r8(CR) & CR_RST != 0 {
            if syscall::uptime_ms() - start > 1000 {
                return Err(EIO);
            }
            syscall::yield_now();
        }
        for i in 0..6 {
            nic.mac[i] = nic.r8(IDR0 + i);
        }
        // SAFETY: the rings are at the start of the DMA region.
        unsafe { core::ptr::write_bytes(nic.dma, 0, RX_BUF_OFF) };
        for i in 0..RX_COUNT {
            nic.give_rx(i);
        }
        for i in 0..TX_COUNT {
            let eor = if i == TX_COUNT - 1 { EOR } else { 0 };
            nic.set_desc(TX_RING_OFF, i, eor, dma_phys + (TX_BUF_OFF + i * BUF) as u64);
        }
        // Configuration registers are writable only while unlocked.
        nic.w8(CR9346, CR9346_UNLOCK);
        nic.w16(CPCR, nic.r16(CPCR));
        nic.w16(RMS, BUF as u16);
        nic.w8(MTPS, 0x3b);
        let (rx, tx) = (dma_phys + RX_RING_OFF as u64, dma_phys + TX_RING_OFF as u64);
        nic.w32(TNPDS, tx as u32);
        nic.w32(TNPDS + 4, (tx >> 32) as u32);
        nic.w32(RDSAR, rx as u32);
        nic.w32(RDSAR + 4, (rx >> 32) as u32);
        // Transmit and receive on; their configuration goes after.
        nic.w8(CR, CR_RE | CR_TE);
        nic.w32(TCR, TCR_VALUE);
        nic.w32(RCR, RCR_DMA | RCR_ACCEPT);
        for i in 0..8 {
            nic.w8(MAR0 + i, 0xff);
        }
        nic.w8(CR9346, 0);
        // Polled: no interrupts; clear any pending status.
        nic.w16(IMR, 0);
        nic.w16(ISR, 0xffff);
        Ok(nic)
    }

    fn has_frame(&self) -> bool {
        self.opts(RX_RING_OFF, self.rx_next) & OWN == 0
    }

    fn take_frame(&mut self, out: &mut [u8]) -> usize {
        loop {
            let i = self.rx_next;
            let opts = self.opts(RX_RING_OFF, i);
            if opts & OWN != 0 {
                return 0;
            }
            fence(Ordering::SeqCst);
            self.rx_next = (i + 1) % RX_COUNT;
            // Whole, error-free frames only; the length counts the CRC.
            let len = (opts & 0x3fff) as usize;
            let whole = opts & (FS | LS) == FS | LS && opts & RX_RES == 0 && len > 4;
            let n = len.saturating_sub(4).min(out.len());
            if whole {
                // SAFETY: the frame lies in receive buffer i.
                let src =
                    unsafe { core::slice::from_raw_parts(self.dma.add(RX_BUF_OFF + i * BUF), n) };
                out[..n].copy_from_slice(src);
            }
            self.give_rx(i);
            if whole {
                return n;
            }
        }
    }

    fn send(&mut self, frame: &[u8]) -> Result<(), i64> {
        if frame.is_empty() || frame.len() > BUF {
            return Err(EINVAL);
        }
        let i = self.tx_next;
        let start = syscall::uptime_ms();
        while self.opts(TX_RING_OFF, i) & OWN != 0 {
            if syscall::uptime_ms() - start > 100 {
                return Err(EIO);
            }
            syscall::yield_now();
        }
        // SAFETY: transmit buffer i in the DMA region, BUF bytes, not in
        // use by the device (it gave the descriptor back).
        unsafe {
            core::ptr::copy_nonoverlapping(
                frame.as_ptr(),
                self.dma.add(TX_BUF_OFF + i * BUF),
                frame.len(),
            )
        };
        // Frames shorter than 60 bytes are padded by the device.
        let eor = if i == TX_COUNT - 1 { EOR } else { 0 };
        let buf = self.dma_phys + (TX_BUF_OFF + i * BUF) as u64;
        self.set_desc(TX_RING_OFF, i, OWN | eor | FS | LS | frame.len() as u32, buf);
        self.w8(TPPOLL, TPPOLL_NPQ);
        self.tx_next = (i + 1) % TX_COUNT;
        Ok(())
    }

    /// Reads the state of the link; true when it changed.
    fn check_link(&mut self) -> bool {
        let phy = self.r8(PHY_STATUS);
        let up = phy & PHY_LINK != 0;
        let changed = up != self.link;
        if changed {
            self.link = up;
            let speed = if phy & PHY_1000 != 0 {
                1000
            } else if phy & PHY_100 != 0 {
                100
            } else {
                10
            };
            if up {
                println!("r8169: link up, {speed} Mb/s");
            } else {
                println!("r8169: link down");
            }
        }
        changed
    }
}

fn main() -> i32 {
    let [size, _, id, _] = libfoddi::start_args();
    if let Err(e) = ipc::mem_map(REGS, REGS_ADDR) {
        println!("r8169: cannot map the registers ({size} bytes): error {e}");
        return 1;
    }
    let mut nic = match Nic::init() {
        Ok(n) => n,
        Err(e) => {
            println!("r8169: initialisation failed: error {e}");
            return 1;
        }
    };
    let m = nic.mac;
    println!(
        "r8169: ready, 10ec:{id:04x}, MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        m[0], m[1], m[2], m[3], m[4], m[5]
    );
    nic.check_link();
    let events = ipc::notify_create().expect("r8169: notification");
    if ipc::notify_bind(ENDPOINT, events).is_err() {
        println!("r8169: cannot bind the poll timer");
        return 1;
    }
    let _ = ipc::notify_after(events, POLL, POLL_MS);

    let mut clients = Clients::new(CLIENTS_BASE);
    let mut msg = Message::new(0);
    loop {
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == NOTIFICATION {
            let _ = ipc::notify_after(events, POLL, POLL_MS);
            nic.w16(ISR, 0xffff);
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
                let all = if msg.data[0] != 0 { RCR_ALL } else { 0 };
                nic.w32(RCR, RCR_DMA | RCR_ACCEPT | all);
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
