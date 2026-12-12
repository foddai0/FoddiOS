//! The guest's network card: a virtio network device with the legacy
//! ("transitional") PCI interface, written from the virtio 1.2
//! specification (sections 4.1.4.8 and 5.1), and its link to a port of
//! netd's virtual switch.
//!
//! The guest's queues live in guest memory; every descriptor the guest
//! hands over is checked against the guest's RAM before it is used.

use crate::guest::Memory;
use libfoddi::fs::BUF_SIZE;
use libfoddi::ipc::{self, Handle, Message, rights};
use libfoddi::net as proto;

/// Entries per queue. A legacy driver cannot choose the size, so the
/// queue layout follows from it.
const QUEUE_SIZE: u64 = 16;
/// The legacy virtio-net header without mergeable buffers.
const HEADER: usize = 10;
const FRAME: usize = 1514;
const FEATURE_MAC: u32 = 1 << 5;
const STATUS_DRIVER_OK: u8 = 4;
const DESC_NEXT: u16 = 1;
const DESC_WRITE: u16 = 2;

/// A port of the virtual switch in netd.
pub struct Port {
    netd: Handle,
    buf: &'static mut [u8],
}

impl Port {
    /// Attaches a buffer at `buf_at` and opens a switch port for `mac`;
    /// netd signals `wake` when frames wait.
    pub fn open(netd: Handle, buf_at: u64, mac: [u8; 6], wake: Handle) -> Option<Port> {
        let mem = ipc::mem_create(BUF_SIZE as u64).ok()?;
        ipc::mem_map(mem, buf_at).ok()?;
        let mut msg = Message::new(proto::NET_ATTACH);
        msg.cap = mem as u64;
        ipc::call(netd, &mut msg).ok()?;
        libfoddi::fs::check(&msg).ok()?;
        let signal = ipc::cap_dup(wake, rights::SEND | rights::GRANT).ok()?;
        let mut msg = Message::new(proto::PORT_OPEN);
        msg.data[0] = mac.iter().enumerate().fold(0, |a, (i, &b)| a | (b as u64) << (8 * i));
        msg.cap = signal as u64;
        ipc::call(netd, &mut msg).ok()?;
        let _ = ipc::cap_close(signal);
        libfoddi::fs::check(&msg).ok()?;
        // SAFETY: mapped above, writable, BUF_SIZE bytes, used only here.
        let buf = unsafe { core::slice::from_raw_parts_mut(buf_at as *mut u8, BUF_SIZE) };
        Some(Port { netd, buf })
    }

    /// FoddiOS's own IPv4 address, once its DHCP lease is there (waits up
    /// to 20 s; 0 if it never comes).
    pub fn host_address(&self) -> u32 {
        for _ in 0..100 {
            let mut msg = Message::new(proto::NET_INFO);
            if ipc::call(self.netd, &mut msg).is_ok() && msg.label == 0 && msg.data[0] != 0 {
                return msg.data[0] as u32;
            }
            libfoddi::syscall::sleep_ms(200);
        }
        0
    }

    fn send(&mut self, frame: &[u8]) {
        self.buf[..frame.len()].copy_from_slice(frame);
        let mut msg = Message::new(proto::PORT_SEND);
        msg.data[0] = frame.len() as u64;
        let _ = ipc::call(self.netd, &mut msg);
    }

    fn recv(&mut self, out: &mut [u8]) -> usize {
        let mut msg = Message::new(proto::PORT_RECV);
        if ipc::call(self.netd, &mut msg).is_err() || msg.label != 0 {
            return 0;
        }
        let n = (msg.data[0] as usize).min(out.len());
        out[..n].copy_from_slice(&self.buf[..n]);
        n
    }
}

#[derive(Default, Clone, Copy)]
struct Queue {
    /// Guest page number of the queue (0: not set up).
    pfn: u32,
    /// Next available-ring entry the device will take.
    next_avail: u16,
    /// The device's used-ring index.
    used: u16,
}

impl Queue {
    fn base(&self) -> u64 {
        (self.pfn as u64) << 12
    }

    fn avail_ring(&self) -> u64 {
        self.base() + 16 * QUEUE_SIZE
    }

    fn used_ring(&self) -> u64 {
        self.base() + (16 * QUEUE_SIZE + 6 + 2 * QUEUE_SIZE).next_multiple_of(4096)
    }

    /// The head of the next chain the guest made available.
    fn take(&mut self, mem: &Memory) -> Option<u16> {
        if self.pfn == 0 || mem.read16(self.avail_ring() + 2)? == self.next_avail {
            return None;
        }
        let slot = self.next_avail as u64 % QUEUE_SIZE;
        let head = mem.read16(self.avail_ring() + 4 + 2 * slot)?;
        self.next_avail = self.next_avail.wrapping_add(1);
        Some(head % QUEUE_SIZE as u16)
    }

    /// Descriptor `i`: (address, length, flags, next).
    fn desc(&self, mem: &Memory, i: u16) -> Option<(u64, u32, u16, u16)> {
        let d = self.base() + 16 * (i as u64 % QUEUE_SIZE);
        Some((mem.read64(d)?, mem.read32(d + 8)?, mem.read16(d + 12)?, mem.read16(d + 14)?))
    }

    fn give_back(&mut self, mem: &mut Memory, head: u16, len: u32) {
        let slot = self.used as u64 % QUEUE_SIZE;
        let e = self.used_ring() + 4 + 8 * slot;
        let _ = mem.write32(e, head as u32);
        let _ = mem.write32(e + 4, len);
        self.used = self.used.wrapping_add(1);
        let _ = mem.write16(self.used_ring() + 2, self.used);
    }
}

pub struct Nic {
    mac: [u8; 6],
    port: Option<Port>,
    pub pci_command: u16,
    pub bar0: u32,
    guest_features: u32,
    select: u16,
    status: u8,
    isr: u8,
    queues: [Queue; 2],
    pub sent: u64,
    pub received: u64,
}

impl Nic {
    pub fn new(mac: [u8; 6], port: Option<Port>) -> Nic {
        Nic {
            mac,
            port,
            pci_command: 0,
            bar0: crate::NET_IO_BASE as u32 | 1,
            guest_features: 0,
            select: 0,
            status: 0,
            isr: 0,
            queues: [Queue::default(); 2],
            sent: 0,
            received: 0,
        }
    }

    fn reset(&mut self) {
        self.guest_features = 0;
        self.select = 0;
        self.status = 0;
        self.isr = 0;
        self.queues = [Queue::default(); 2];
    }

    /// The legacy register block (common header, then the MAC address).
    fn registers(&mut self) -> [u8; 0x20] {
        let mut r = [0u8; 0x20];
        r[0..4].copy_from_slice(&FEATURE_MAC.to_le_bytes());
        r[4..8].copy_from_slice(&self.guest_features.to_le_bytes());
        let q = self.queues.get(self.select as usize);
        r[8..12].copy_from_slice(&q.map_or(0, |q| q.pfn).to_le_bytes());
        let size = if q.is_some() { QUEUE_SIZE as u16 } else { 0 };
        r[12..14].copy_from_slice(&size.to_le_bytes());
        r[14..16].copy_from_slice(&self.select.to_le_bytes());
        r[0x12] = self.status;
        r[0x13] = self.isr;
        r[0x14..0x1a].copy_from_slice(&self.mac);
        r
    }

    pub fn read(&mut self, _mem: &mut Memory, offset: u16, size: u32) -> u32 {
        let r = self.registers();
        let mut v = 0u32;
        for i in 0..size as usize {
            v |= (*r.get(offset as usize + i).unwrap_or(&0xff) as u32) << (8 * i);
        }
        if offset == 0x13 {
            self.isr = 0; // reading the ISR clears it
        }
        v
    }

    pub fn write(&mut self, mem: &mut Memory, offset: u16, _size: u32, v: u32) {
        match offset {
            0x04 => self.guest_features = v & FEATURE_MAC,
            0x08 => {
                if let Some(q) = self.queues.get_mut(self.select as usize) {
                    *q = Queue { pfn: v, ..Queue::default() };
                }
            }
            0x0e => self.select = v as u16,
            0x10 => match v {
                0 => self.deliver(mem),
                1 => self.transmit(mem),
                _ => {}
            },
            0x12 => {
                if v as u8 == 0 {
                    self.reset();
                } else {
                    self.status = v as u8;
                    self.deliver(mem);
                }
            }
            _ => {}
        }
    }

    /// Sends every frame the guest queued on the transmit queue.
    fn transmit(&mut self, mem: &mut Memory) {
        let mut q = self.queues[1];
        while let Some(head) = q.take(mem) {
            let mut frame = [0u8; HEADER + FRAME];
            let mut len = 0;
            let mut i = head;
            for _ in 0..QUEUE_SIZE {
                let Some((addr, n, flags, next)) = q.desc(mem, i) else { break };
                let take = (n as usize).min(frame.len() - len);
                if let Some(src) = mem.slice(addr as usize, take) {
                    frame[len..len + take].copy_from_slice(src);
                    len += take;
                }
                if flags & DESC_NEXT == 0 {
                    break;
                }
                i = next;
            }
            if len > HEADER + 14
                && let Some(port) = self.port.as_mut()
            {
                port.send(&frame[HEADER..len]);
                self.sent += 1;
            }
            q.give_back(mem, head, 0);
            self.isr |= 1;
        }
        self.queues[1] = q;
    }

    /// Moves frames waiting at the switch port into the guest's receive
    /// buffers, while it has some.
    pub fn deliver(&mut self, mem: &mut Memory) {
        if self.status & STATUS_DRIVER_OK == 0 {
            return;
        }
        let Some(port) = self.port.as_mut() else { return };
        let mut q = self.queues[0];
        loop {
            // Only take a frame from the switch when a buffer is ready.
            let snapshot = q;
            let Some(head) = q.take(mem) else { break };
            let mut frame = [0u8; HEADER + FRAME];
            let n = port.recv(&mut frame[HEADER..]);
            if n == 0 {
                q = snapshot; // leave the buffer for the next frame
                break;
            }
            let total = HEADER + n;
            let mut written = 0;
            let mut i = head;
            for _ in 0..QUEUE_SIZE {
                let Some((addr, len, flags, next)) = q.desc(mem, i) else { break };
                if flags & DESC_WRITE == 0 {
                    break;
                }
                let k = (len as usize).min(total - written);
                if let Some(dst) = mem.slice_mut(addr as usize, k) {
                    dst.copy_from_slice(&frame[written..written + k]);
                    written += k;
                }
                if written == total || flags & DESC_NEXT == 0 {
                    break;
                }
                i = next;
            }
            q.give_back(mem, head, written as u32);
            self.isr |= 1;
            self.received += 1;
        }
        self.queues[0] = q;
    }
}
