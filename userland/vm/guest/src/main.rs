//! A tiny guest operating system for FoddiOS virtual machines, used to test
//! the virtual machine monitor (`vmm`) and the virtual switch (ADR-0015).
//!
//! The monitor loads this ELF at 2 MiB and enters `_start` in 64-bit mode
//! with the first GiB identity-mapped, `rdi` and `rsi` holding IPv4
//! addresses to ping besides the gateway (0 for none), and `rdx` the
//! address of its 800x600 screen (0 for none). The guest:
//! 1. prints on the serial port (16550 at 0x3f8) and on the screen;
//! 2. finds the virtio network card on PCI (configuration mechanism 1) and
//!    drives it through the legacy virtio interface, polling its queues;
//! 3. asks for an address with DHCP, pings the gateway and those
//!    addresses (through the gateway when they are off its subnet), prints
//!    the results and answers pings from others for a few seconds;
//! 4. if its machine has several processors, tests them (`smp.rs`), and
//!    halts.
//!
//! It is written for this test only, from the virtio 1.2 specification
//! (legacy interface, section 4.1.4.8) and RFCs 826, 791, 792, 768, 2131.

#![no_std]
#![no_main]

use core::arch::asm;
use core::fmt::{self, Write};
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};

mod screen;

// ------------------------------------------------------------------ ports

fn outb(port: u16, v: u8) {
    // SAFETY: port I/O in the guest only reaches the monitor's devices.
    unsafe { asm!("out dx, al", in("dx") port, in("al") v, options(nomem, nostack)) };
}
fn outw(port: u16, v: u16) {
    // SAFETY: as for `outb`.
    unsafe { asm!("out dx, ax", in("dx") port, in("ax") v, options(nomem, nostack)) };
}
fn outl(port: u16, v: u32) {
    // SAFETY: as for `outb`.
    unsafe { asm!("out dx, eax", in("dx") port, in("eax") v, options(nomem, nostack)) };
}
fn inb(port: u16) -> u8 {
    let v: u8;
    // SAFETY: as for `outb`.
    unsafe { asm!("in al, dx", in("dx") port, out("al") v, options(nomem, nostack)) };
    v
}
fn inw(port: u16) -> u16 {
    let v: u16;
    // SAFETY: as for `outb`.
    unsafe { asm!("in ax, dx", in("dx") port, out("ax") v, options(nomem, nostack)) };
    v
}
fn inl(port: u16) -> u32 {
    let v: u32;
    // SAFETY: as for `outb`.
    unsafe { asm!("in eax, dx", in("dx") port, out("eax") v, options(nomem, nostack)) };
    v
}

fn rdtsc() -> u64 {
    let (lo, hi): (u32, u32);
    // SAFETY: reads the time-stamp counter only.
    unsafe { asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack)) };
    (hi as u64) << 32 | lo as u64
}

fn halt() -> ! {
    loop {
        // SAFETY: stops the virtual CPU; the monitor ends the VM.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) };
    }
}

// ----------------------------------------------------------------- serial

struct Serial;

impl Write for Serial {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            while inb(0x3fd) & 0x20 == 0 {}
            outb(0x3f8, b);
            screen::put(b);
        }
        Ok(())
    }
}

macro_rules! println {
    ($($arg:tt)*) => {{
        use core::fmt::Write;
        let _ = writeln!(crate::Serial, $($arg)*);
    }};
}

// After the macro, which it uses.
mod smp;

struct Ip(u32);

impl fmt::Display for Ip {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let [a, b, c, d] = self.0.to_be_bytes();
        write!(f, "{a}.{b}.{c}.{d}")
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    println!("panic: {}", info.message());
    halt()
}

// -------------------------------------------------------------------- PCI

fn pci_read(dev: u8, reg: u8) -> u32 {
    outl(0xcf8, 0x8000_0000 | (dev as u32) << 11 | (reg as u32 & 0xfc));
    inl(0xcfc)
}

fn pci_write(dev: u8, reg: u8, v: u32) {
    outl(0xcf8, 0x8000_0000 | (dev as u32) << 11 | (reg as u32 & 0xfc));
    outl(0xcfc, v);
}

// ----------------------------------------------------------------- virtio

const QSIZE: usize = 16;
const BUF: usize = 2048;
const HDR: usize = 10;

/// A legacy virtqueue of 16 entries: descriptors and available ring in the
/// first page, used ring in the second.
#[repr(C, align(4096))]
struct Ring([u8; 8192]);

#[repr(C, align(4096))]
struct Buffers([[u8; BUF]; QSIZE]);

static mut RX_RING: Ring = Ring([0; 8192]);
static mut TX_RING: Ring = Ring([0; 8192]);
static mut RX_BUFS: Buffers = Buffers([[0; BUF]; QSIZE]);
static mut TX_BUFS: Buffers = Buffers([[0; BUF]; QSIZE]);

struct Queue {
    ring: *mut u8,
    avail: u16,
    used: u16,
}

impl Queue {
    fn desc(&self, i: usize, addr: u64, len: u32, flags: u16) {
        // SAFETY: `i` < QSIZE; the descriptor table starts the ring.
        unsafe {
            let d = self.ring.add(16 * i);
            write_volatile(d as *mut u64, addr);
            write_volatile(d.add(8) as *mut u32, len);
            write_volatile(d.add(12) as *mut u16, flags);
            write_volatile(d.add(14) as *mut u16, 0);
        }
    }

    fn push(&mut self, head: u16) {
        // SAFETY: the available ring follows the 16 descriptors.
        unsafe {
            let a = self.ring.add(16 * QSIZE);
            write_volatile(a.add(4 + 2 * (self.avail as usize % QSIZE)) as *mut u16, head);
            fence(Ordering::SeqCst);
            self.avail = self.avail.wrapping_add(1);
            write_volatile(a.add(2) as *mut u16, self.avail);
        }
        fence(Ordering::SeqCst);
    }

    fn pop(&mut self) -> Option<(u16, u32)> {
        // SAFETY: the used ring starts the second page.
        unsafe {
            let u = self.ring.add(4096);
            if read_volatile(u.add(2) as *const u16) == self.used {
                return None;
            }
            fence(Ordering::SeqCst);
            let e = u.add(4 + 8 * (self.used as usize % QSIZE));
            let id = read_volatile(e as *const u32) as u16;
            let len = read_volatile(e.add(4) as *const u32);
            self.used = self.used.wrapping_add(1);
            Some((id, len))
        }
    }
}

struct Nic {
    io: u16,
    mac: [u8; 6],
    rx: Queue,
    tx: Queue,
    tx_next: usize,
}

fn rx_buf(i: usize) -> *mut u8 {
    // SAFETY: only the address is taken.
    unsafe { (*core::ptr::addr_of_mut!(RX_BUFS)).0[i].as_mut_ptr() }
}
fn tx_buf(i: usize) -> *mut u8 {
    // SAFETY: only the address is taken.
    unsafe { (*core::ptr::addr_of_mut!(TX_BUFS)).0[i].as_mut_ptr() }
}

impl Nic {
    fn find() -> Option<Nic> {
        let dev = (0..32).find(|&d| pci_read(d, 0) == 0x1000_1af4)?;
        let bar = pci_read(dev, 0x10);
        pci_write(dev, 0x04, 0x5); // I/O space and bus mastering
        let io = (bar & 0xfffc) as u16;
        outb(io + 0x12, 0); // reset
        outb(io + 0x12, 1 | 2); // acknowledge, driver
        let features = inl(io);
        outl(io + 0x04, features & (1 << 5)); // only the MAC address
        let mut mac = [0u8; 6];
        for (i, b) in mac.iter_mut().enumerate() {
            *b = inb(io + 0x14 + i as u16);
        }
        let setup = |index: u16, ring: *mut u8| -> Option<Queue> {
            outw(io + 0x0e, index);
            if (inw(io + 0x0c) as usize) < QSIZE {
                return None;
            }
            outl(io + 0x08, (ring as u64 >> 12) as u32);
            Some(Queue { ring, avail: 0, used: 0 })
        };
        // SAFETY: only the addresses are taken.
        let (rx_ring, tx_ring) = unsafe {
            (
                (*core::ptr::addr_of_mut!(RX_RING)).0.as_mut_ptr(),
                (*core::ptr::addr_of_mut!(TX_RING)).0.as_mut_ptr(),
            )
        };
        let rx = setup(0, rx_ring)?;
        let tx = setup(1, tx_ring)?;
        let mut nic = Nic { io, mac, rx, tx, tx_next: 0 };
        for i in 0..QSIZE {
            nic.rx.desc(i, rx_buf(i) as u64, BUF as u32, 2); // device writes
            nic.rx.push(i as u16);
        }
        outb(io + 0x12, 1 | 2 | 4); // driver ready
        outw(io + 0x10, 0);
        Some(nic)
    }

    fn send(&mut self, frame: &[u8]) {
        // Reclaim sent buffers.
        while self.tx.pop().is_some() {}
        let i = self.tx_next;
        self.tx_next = (i + 1) % QSIZE;
        let b = tx_buf(i);
        // SAFETY: the buffer holds BUF bytes; frames are at most 1514.
        unsafe {
            core::ptr::write_bytes(b, 0, HDR);
            core::ptr::copy_nonoverlapping(frame.as_ptr(), b.add(HDR), frame.len());
        }
        self.tx.desc(i, b as u64, (HDR + frame.len()) as u32, 0);
        self.tx.push(i as u16);
        outw(self.io + 0x10, 1);
    }

    /// The next received frame, copied into `out`.
    fn recv(&mut self, out: &mut [u8]) -> Option<usize> {
        let (id, len) = self.rx.pop()?;
        let id = id as usize % QSIZE;
        let n = (len as usize).saturating_sub(HDR).min(out.len());
        // SAFETY: the device wrote `len` bytes into this buffer.
        unsafe { core::ptr::copy_nonoverlapping(rx_buf(id).add(HDR), out.as_mut_ptr(), n) };
        self.rx.push(id as u16);
        outw(self.io + 0x10, 0);
        Some(n)
    }
}

// ---------------------------------------------------------------- network

fn put16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_be_bytes());
}
fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_be_bytes());
}
fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}
fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn checksum(data: &[u8]) -> u16 {
    let mut sum = 0u32;
    for c in data.chunks(2) {
        sum += (c[0] as u32) << 8 | *c.get(1).unwrap_or(&0) as u32;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

struct Net {
    nic: Nic,
    ip: u32,
    mask: u32,
    gateway: u32,
    frame: [u8; 1600],
    /// Another test machine on our subnet that pings this one (0: none),
    /// and whether it has.
    peer: u32,
    peer_pinged: bool,
}

impl Net {
    /// Builds Ethernet + IPv4 headers and sends `payload`.
    fn send_ip(&mut self, dst_mac: [u8; 6], dst: u32, proto: u8, payload: &[u8]) {
        let mut f = [0u8; 1514];
        f[0..6].copy_from_slice(&dst_mac);
        f[6..12].copy_from_slice(&self.nic.mac);
        put16(&mut f, 12, 0x0800);
        let h = &mut f[14..34];
        h[0] = 0x45;
        put16(h, 2, (20 + payload.len()) as u16);
        h[8] = 64;
        h[9] = proto;
        put32(h, 12, self.ip);
        put32(h, 16, dst);
        let c = checksum(h);
        put16(h, 10, c);
        f[34..34 + payload.len()].copy_from_slice(payload);
        self.nic.send(&f[..34 + payload.len()]);
    }

    fn dhcp(&mut self, kind: u8, xid: u32, offer: u32, server: u32) {
        let mut d = [0u8; 8 + 300];
        put16(&mut d, 0, 68);
        put16(&mut d, 2, 67);
        put16(&mut d, 4, 308);
        let b = &mut d[8..];
        b[0] = 1;
        b[1] = 1;
        b[2] = 6;
        put32(b, 4, xid);
        put16(b, 10, 0x8000);
        b[28..34].copy_from_slice(&self.nic.mac);
        put32(b, 236, 0x6382_5363);
        let mut o = 240;
        for opt in [&[53u8, 1, kind][..], &[55, 3, 1, 3, 6]] {
            b[o..o + opt.len()].copy_from_slice(opt);
            o += opt.len();
        }
        if kind == 3 {
            b[o..o + 2].copy_from_slice(&[50, 4]);
            put32(b, o + 2, offer);
            b[o + 6..o + 8].copy_from_slice(&[54, 4]);
            put32(b, o + 8, server);
            o += 12;
        }
        b[o] = 255;
        self.send_ip([0xff; 6], 0xffff_ffff, 17, &d);
    }

    /// Waits up to `ticks` TSC ticks for a frame accepted by `want`.
    fn wait<T>(
        &mut self,
        ticks: u64,
        mut want: impl FnMut(&mut Net, usize) -> Option<T>,
    ) -> Option<T> {
        let end = rdtsc() + ticks;
        while rdtsc() < end {
            let mut buf = [0u8; 1600];
            if let Some(n) = self.nic.recv(&mut buf) {
                self.frame[..n].copy_from_slice(&buf[..n]);
                self.answer_arp(n);
                self.answer_ping(n);
                if let Some(v) = want(self, n) {
                    return Some(v);
                }
            }
        }
        None
    }

    /// Answers ARP requests for our address.
    fn answer_arp(&mut self, n: usize) {
        let f = self.frame;
        if n < 42 || be16(&f, 12) != 0x0806 || be16(&f, 20) != 1 || self.ip == 0 {
            return;
        }
        if be32(&f, 38) != self.ip {
            return;
        }
        let mut r = [0u8; 42];
        r[0..6].copy_from_slice(&f[6..12]);
        r[6..12].copy_from_slice(&self.nic.mac);
        put16(&mut r, 12, 0x0806);
        r[14..22].copy_from_slice(&[0, 1, 8, 0, 6, 4, 0, 2]);
        r[22..28].copy_from_slice(&self.nic.mac);
        put32(&mut r, 28, self.ip);
        r[32..42].copy_from_slice(&f[22..32]);
        self.nic.send(&r);
    }

    /// Answers echo requests for our address.
    fn answer_ping(&mut self, n: usize) {
        let f = self.frame;
        if n < 42 || be16(&f, 12) != 0x0800 || f[23] != 1 || f[34] != 8 || self.ip == 0 {
            return;
        }
        if be32(&f, 30) != self.ip || f[14] != 0x45 {
            return;
        }
        let end = (14 + be16(&f, 16) as usize).min(n);
        if end < 42 {
            return;
        }
        let mut m = [0u8; 1500];
        let len = end - 34;
        m[..len].copy_from_slice(&f[34..end]);
        m[0] = 0;
        put16(&mut m, 2, 0);
        let c = checksum(&m[..len]);
        put16(&mut m, 2, c);
        let mut mac = [0u8; 6];
        mac.copy_from_slice(&f[6..12]);
        if self.peer != 0 && be32(&f, 26) == self.peer {
            self.peer_pinged = true;
        }
        self.send_ip(mac, be32(&f, 26), 1, &m[..len]);
    }

    /// The MAC address to send to for `ip`: its own on our subnet, the
    /// gateway's otherwise.
    fn next_hop(&mut self, ip: u32) -> Option<[u8; 6]> {
        let on_link = ip & self.mask == self.ip & self.mask;
        self.arp(if on_link || self.gateway == 0 { ip } else { self.gateway })
    }

    fn arp(&mut self, ip: u32) -> Option<[u8; 6]> {
        for _ in 0..5 {
            let mut r = [0u8; 42];
            r[0..6].fill(0xff);
            r[6..12].copy_from_slice(&self.nic.mac);
            put16(&mut r, 12, 0x0806);
            r[14..22].copy_from_slice(&[0, 1, 8, 0, 6, 4, 0, 1]);
            r[22..28].copy_from_slice(&self.nic.mac);
            put32(&mut r, 28, self.ip);
            put32(&mut r, 38, ip);
            self.nic.send(&r);
            let got = self.wait(SECOND, |net, n| {
                let f = &net.frame[..n];
                if n >= 42 && be16(f, 12) == 0x0806 && be16(f, 20) == 2 && be32(f, 28) == ip {
                    let mut mac = [0u8; 6];
                    mac.copy_from_slice(&f[22..28]);
                    Some(mac)
                } else {
                    None
                }
            });
            if got.is_some() {
                return got;
            }
        }
        None
    }

    fn ping(&mut self, mac: [u8; 6], ip: u32, seq: u16) -> bool {
        let mut m = [0u8; 40];
        m[0] = 8;
        put16(&mut m, 4, 0x7667);
        put16(&mut m, 6, seq);
        let c = checksum(&m);
        put16(&mut m, 2, c);
        self.send_ip(mac, ip, 1, &m);
        self.wait(SECOND, |net, n| {
            let f = &net.frame[..n];
            let ok = n >= 42
                && be16(f, 12) == 0x0800
                && f[23] == 1
                && be32(f, 26) == ip
                && f[34] == 0
                && be16(f, 38) == 0x7667
                && be16(f, 40) == seq;
            ok.then_some(())
        })
        .is_some()
    }
}

/// Rough TSC ticks per second (QEMU's TSC runs at about 1-3 GHz).
const SECOND: u64 = 2_000_000_000;

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text._start")]
pub extern "C" fn _start(first: u64, second: u64, fb: u64) -> ! {
    screen::init(fb);
    println!("guest: hello, looking for a network card");
    let Some(nic) = Nic::find() else {
        println!("guest: no virtio network card");
        halt()
    };
    let m = nic.mac;
    println!(
        "guest: network card {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        m[0], m[1], m[2], m[3], m[4], m[5]
    );
    let mut net =
        Net { nic, ip: 0, mask: 0, gateway: 0, frame: [0; 1600], peer: 0, peer_pinged: false };
    let xid = 0x7667_0000 | m[5] as u32;
    let mut lease = None;
    for _ in 0..5 {
        net.dhcp(1, xid, 0, 0);
        let offer = net.wait(2 * SECOND, |net, n| dhcp_reply(&net.frame[..n], xid, 2));
        let Some((offer, server, ..)) = offer else { continue };
        net.dhcp(3, xid, offer, server);
        lease = net.wait(2 * SECOND, |net, n| dhcp_reply(&net.frame[..n], xid, 5));
        if lease.is_some() {
            break;
        }
    }
    let Some((ip, _, gateway, mask)) = lease else {
        println!("guest: no DHCP lease");
        halt()
    };
    net.ip = ip;
    net.mask = mask;
    net.gateway = gateway;
    println!("guest: DHCP lease {}, gateway {}, netmask {}", Ip(ip), Ip(gateway), Ip(mask));
    // A second address on our own subnet is another test machine, which
    // pings this one too: it may still be starting, so it gets more tries,
    // and this machine stays until that machine has pinged it.
    let peer = second as u32;
    let peer = if peer != 0 && peer & mask == ip & mask { peer } else { 0 };
    net.peer = peer;
    for (i, target) in [gateway, first as u32, second as u32].into_iter().enumerate() {
        if target == 0 {
            continue;
        }
        // Routed pings cross netd's NAT, which on a loaded build machine can
        // stay busy for seconds: they get a few rounds too.
        let rounds = if target == peer { 4 } else { 3 };
        let mut result = "no ARP reply";
        for r in 0..rounds {
            let Some(mac) = net.next_hop(target) else { continue };
            if (0..5).any(|s| net.ping(mac, target, ((i * 4 + r) * 5 + s) as u16)) {
                result = "reply";
                break;
            }
            result = "no reply";
        }
        println!("guest: ping {}: {}", Ip(target), result);
    }
    // Other machines may still be pinging this one: answer for 5 seconds,
    // and until the peer has pinged us. Waiting a fixed time was not
    // enough on a loaded build machine, where the peer can start late.
    net.wait(5 * SECOND, |_, _| None::<()>);
    if peer != 0 && !net.peer_pinged {
        net.wait(60 * SECOND, |net, _| net.peer_pinged.then_some(()));
    }
    if peer != 0 {
        // Keep answering: on a loaded machine the reply to the peer's first
        // ping can arrive after it gave up on that one, and it tries again.
        net.wait(20 * SECOND, |_, _| None::<()>);
    }
    smp::run();
    println!("guest: done");
    halt()
}

/// Parses a DHCP reply of `kind` for `xid`: (your address, server, router, netmask).
fn dhcp_reply(f: &[u8], xid: u32, kind: u8) -> Option<(u32, u32, u32, u32)> {
    if f.len() < 42 + 240 || be16(f, 12) != 0x0800 || f[23] != 17 || be16(f, 36) != 68 {
        return None;
    }
    let d = &f[42..];
    if d[0] != 2 || be32(d, 4) != xid || be32(d, 236) != 0x6382_5363 {
        return None;
    }
    let (mut k, mut server, mut router, mut mask) = (0, 0, 0, 0);
    let mut o = 240;
    while o + 1 < d.len() && d[o] != 255 {
        if d[o] == 0 {
            o += 1;
            continue;
        }
        let len = d[o + 1] as usize;
        let v = d.get(o + 2..o + 2 + len)?;
        match (d[o], len) {
            (53, 1) => k = v[0],
            (54, 4) => server = be32(v, 0),
            (3, l) if l >= 4 => router = be32(v, 0),
            (1, 4) => mask = be32(v, 0),
            _ => {}
        }
        o += 2 + len;
    }
    (k == kind).then_some((be32(d, 16), server, router, mask))
}
