//! The guest's network card: a virtio network device with the legacy
//! ("transitional") PCI interface, written from the virtio 1.2
//! specification (sections 4.1.4.8 and 5.1), and its link to a port of
//! netd's virtual switch.
//!
//! The guest's queues live in guest memory; every descriptor the guest
//! hands over is checked against the guest's RAM before it is used.

use crate::guest::Memory;
use crate::virtq::{DESC_WRITE, Desc, Queue};
use libfoddi::fs::BUF_SIZE;
use libfoddi::ipc::{self, Handle, Message, rights};
use libfoddi::net as proto;

/// Most entries per queue. A legacy driver cannot choose the size, so the
/// queue layout follows from the size the device gives: the monitor's own
/// test guest uses 16; Linux needs room for a whole fragmented packet
/// (19 descriptors) before it sends at all, and gets 256.
const QUEUE_MAX: u16 = 256;
/// The legacy virtio-net header without mergeable buffers.
const HEADER: usize = 10;
const FRAME: usize = 1514;
const FEATURE_MAC: u32 = 1 << 5;
const STATUS_DRIVER_OK: u8 = 4;

/// A port of the virtual switch in netd.
pub struct Port {
    netd: Handle,
    buf: &'static mut [u8],
}

impl Port {
    /// Attaches a buffer at `buf_at` and opens a port for `mac` on switch
    /// `switch` (0 external, 1 internal, 2 NAT); netd signals `wake` when
    /// frames wait.
    pub fn open(
        netd: Handle,
        buf_at: u64,
        mac: [u8; 6],
        switch: u64,
        wake: Handle,
    ) -> Option<Port> {
        let mem = ipc::mem_create(BUF_SIZE as u64).ok()?;
        ipc::mem_map(mem, buf_at).ok()?;
        let mut msg = Message::new(proto::NET_ATTACH);
        msg.cap = mem as u64;
        ipc::call(netd, &mut msg).ok()?;
        libfoddi::fs::check(&msg).ok()?;
        let signal = ipc::cap_dup(wake, rights::SEND | rights::GRANT).ok()?;
        let mut msg = Message::new(proto::PORT_OPEN);
        msg.data[0] = mac.iter().enumerate().fold(0, |a, (i, &b)| a | (b as u64) << (8 * i));
        msg.data[1] = switch;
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

pub struct Nic {
    queue_size: u16,
    mac: [u8; 6],
    port: Option<Port>,
    guest_features: u32,
    select: u16,
    status: u8,
    isr: u8,
    queues: [Queue; 2],
    pub sent: u64,
    pub received: u64,
}

impl Nic {
    pub fn new(mac: [u8; 6], port: Option<Port>, queue_size: u16) -> Nic {
        let queue_size = queue_size.clamp(1, QUEUE_MAX);
        Nic {
            queue_size,
            mac,
            port,
            guest_features: 0,
            select: 0,
            status: 0,
            isr: 0,
            queues: [Queue::new(queue_size); 2],
            sent: 0,
            received: 0,
        }
    }

    fn reset(&mut self) {
        self.guest_features = 0;
        self.select = 0;
        self.status = 0;
        self.isr = 0;
        self.queues = [Queue::new(self.queue_size); 2];
    }

    /// The legacy register block (common header, then the MAC address).
    fn registers(&mut self) -> [u8; 0x20] {
        let mut r = [0u8; 0x20];
        r[0..4].copy_from_slice(&FEATURE_MAC.to_le_bytes());
        r[4..8].copy_from_slice(&self.guest_features.to_le_bytes());
        let q = self.queues.get(self.select as usize);
        r[8..12].copy_from_slice(&q.map_or(0, |q| q.pfn).to_le_bytes());
        let size = if q.is_some() { self.queue_size } else { 0 };
        r[12..14].copy_from_slice(&size.to_le_bytes());
        r[14..16].copy_from_slice(&self.select.to_le_bytes());
        r[0x12] = self.status;
        r[0x13] = self.isr;
        r[0x14..0x1a].copy_from_slice(&self.mac);
        r
    }

    /// FoddiOS's own address (see [`Port::host_address`]); 0 without a port.
    pub fn host_address(&self) -> u32 {
        self.port.as_ref().map_or(0, |p| p.host_address())
    }

    /// The interrupt line: asserted while the ISR has a bit set.
    pub fn irq(&self) -> bool {
        self.isr != 0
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
                    q.set_pfn(v);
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
            let mut chain = [Desc { addr: 0, len: 0, flags: 0, next: 0 }; QUEUE_MAX as usize];
            let n = q.chain(mem, head, &mut chain);
            for d in &chain[..n] {
                let take = (d.len as usize).min(frame.len() - len);
                if let Some(src) = mem.slice(d.addr as usize, take) {
                    frame[len..len + take].copy_from_slice(src);
                    len += take;
                }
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
            let mut chain = [Desc { addr: 0, len: 0, flags: 0, next: 0 }; QUEUE_MAX as usize];
            let count = q.chain(mem, head, &mut chain);
            for d in &chain[..count] {
                if d.flags & DESC_WRITE == 0 {
                    break;
                }
                let k = (d.len as usize).min(total - written);
                if let Some(dst) = mem.slice_mut(d.addr as usize, k) {
                    dst.copy_from_slice(&frame[written..written + k]);
                    written += k;
                }
                if written == total {
                    break;
                }
            }
            q.give_back(mem, head, written as u32);
            self.isr |= 1;
            self.received += 1;
        }
        self.queues[0] = q;
    }
}
