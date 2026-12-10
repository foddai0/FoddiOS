//! virtio GPU driver (2D commands only), modern virtio PCI interface over
//! memory-mapped registers. Written from the virtio 1.2 specification
//! (sections 4.1 "Virtio over PCI" and 5.7 "GPU device").
//!
//! Capabilities: 0 = the BAR holding the virtio structures (device memory),
//! 1 = the display server endpoint (SEND, GPU badge).
//! Start arguments: 0 = common config offset | notify offset << 32,
//! 1 = ISR offset | device config offset << 32, 2 = notify offset
//! multiplier, 3 = size of the mapped BAR.
//!
//! The driver registers with the display server and then serves the GPU
//! protocol (`libfoddi::display::gpu`): it reports the outputs, turns
//! memory the display server shares into scanout resources, and copies
//! dirty rectangles to the host. Commands are synchronous; completion is
//! polled (each takes microseconds on a virtual GPU). A flush is answered
//! before it is carried out, so the display server keeps composing while
//! the device copies.

#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};

use libfoddi::display::{GPU_REGISTER, gpu};
use libfoddi::ipc::{self, Handle, Message, NO_CAP, rights};
use libfoddi::println;
use libfoddi::syscall::{EINVAL, EIO, ENOMEM};

libfoddi::entry!(main);

const BAR: Handle = 0;
const DISPLAY: Handle = 1;

const BAR_ADDR: u64 = 0x1000_0000;
const QUEUE_ADDR: u64 = 0x1100_0000;
const CMD_ADDR: u64 = 0x1200_0000;
/// Memory shared by the display server for each output.
const SCANOUT_ADDR: u64 = 0x4000_0000;

// Common configuration structure (virtio 1.2, 4.1.4.3).
const DEVICE_FEATURE_SELECT: u64 = 0x00;
const DEVICE_FEATURE: u64 = 0x04;
const DRIVER_FEATURE_SELECT: u64 = 0x08;
const DRIVER_FEATURE: u64 = 0x0c;
const DEVICE_STATUS: u64 = 0x14;
const QUEUE_SELECT: u64 = 0x16;
const QUEUE_SIZE: u64 = 0x18;
const QUEUE_ENABLE: u64 = 0x1c;
const QUEUE_NOTIFY_OFF: u64 = 0x1e;
const QUEUE_DESC: u64 = 0x20;
const QUEUE_DRIVER: u64 = 0x28;
const QUEUE_DEVICE: u64 = 0x30;

const STATUS_ACKNOWLEDGE: u8 = 1;
const STATUS_DRIVER: u8 = 2;
const STATUS_DRIVER_OK: u8 = 4;
const STATUS_FEATURES_OK: u8 = 8;
/// VIRTIO_F_VERSION_1 is feature bit 32: bit 0 of feature word 1.
const VERSION_1: u32 = 1;

const QUEUE_LEN: u16 = 16;
const DESC_NEXT: u16 = 1;
const DESC_WRITE: u16 = 2;

// GPU commands and responses (5.7.6).
const CMD_GET_DISPLAY_INFO: u32 = 0x0100;
const CMD_RESOURCE_CREATE_2D: u32 = 0x0101;
const CMD_RESOURCE_UNREF: u32 = 0x0102;
const CMD_SET_SCANOUT: u32 = 0x0103;
const CMD_RESOURCE_FLUSH: u32 = 0x0104;
const CMD_TRANSFER_TO_HOST_2D: u32 = 0x0105;
const CMD_RESOURCE_ATTACH_BACKING: u32 = 0x0106;
const RESP_OK_NODATA: u32 = 0x1100;
const RESP_OK_DISPLAY_INFO: u32 = 0x1101;
/// B8G8R8X8: bytes B, G, R, X, i.e. a little-endian 0x00RRGGBB.
const FORMAT_B8G8R8X8: u32 = 2;

const MAX_SCANOUTS: usize = 16;
const MAX_OUTPUTS: usize = 5;
/// Command buffer: request at 0, response at RESPONSE.
const CMD_SIZE: u64 = 64 * 1024;
const RESPONSE: usize = 60 * 1024;
const HEADER: usize = 24;

struct Gpu {
    common: u64,
    notify: u64,
    queue_phys: u64,
    cmd_phys: u64,
    avail_idx: u16,
    used_seen: u16,
    /// Resource id and size of each output's current buffer.
    resources: [Option<(u32, u32, u32)>; MAX_OUTPUTS],
    next_resource: u32,
    next_map: u64,
}

fn r8(a: u64) -> u8 {
    // SAFETY: `a` is inside the mapped BAR (uncached device memory).
    unsafe { read_volatile(a as *const u8) }
}
fn w8(a: u64, v: u8) {
    // SAFETY: as above.
    unsafe { write_volatile(a as *mut u8, v) }
}
fn r16(a: u64) -> u16 {
    // SAFETY: as above.
    unsafe { read_volatile(a as *const u16) }
}
fn w16(a: u64, v: u16) {
    // SAFETY: as above.
    unsafe { write_volatile(a as *mut u16, v) }
}
fn r32(a: u64) -> u32 {
    // SAFETY: as above.
    unsafe { read_volatile(a as *const u32) }
}
fn w32(a: u64, v: u32) {
    // SAFETY: as above.
    unsafe { write_volatile(a as *mut u32, v) }
}
fn w64(a: u64, v: u64) {
    // 64-bit fields are written as two 32-bit halves, low first.
    w32(a, v as u32);
    w32(a + 4, (v >> 32) as u32);
}

/// The command page as bytes.
fn cmd() -> &'static mut [u8] {
    // SAFETY: CMD_SIZE bytes of DMA memory are mapped at CMD_ADDR, used
    // only by this single-threaded driver.
    unsafe { core::slice::from_raw_parts_mut(CMD_ADDR as *mut u8, CMD_SIZE as usize) }
}

fn put32(at: usize, v: u32) {
    cmd()[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(at: usize, v: u64) {
    cmd()[at..at + 8].copy_from_slice(&v.to_le_bytes());
}
fn get32(at: usize) -> u32 {
    u32::from_le_bytes(cmd()[at..at + 4].try_into().unwrap())
}

impl Gpu {
    fn init(args: [u64; 4]) -> Result<Gpu, &'static str> {
        ipc::mem_map(BAR, BAR_ADDR).map_err(|_| "cannot map the BAR")?;
        let common = BAR_ADDR + (args[0] & 0xffff_ffff);
        let notify_base = BAR_ADDR + (args[0] >> 32);
        let multiplier = args[2];

        w8(common + DEVICE_STATUS, 0);
        while r8(common + DEVICE_STATUS) != 0 {
            core::hint::spin_loop();
        }
        w8(common + DEVICE_STATUS, STATUS_ACKNOWLEDGE | STATUS_DRIVER);
        w32(common + DEVICE_FEATURE_SELECT, 1);
        if r32(common + DEVICE_FEATURE) & VERSION_1 == 0 {
            return Err("device is not virtio 1.x");
        }
        // Only VERSION_1: no 3D, no EDID, no extra features.
        w32(common + DRIVER_FEATURE_SELECT, 0);
        w32(common + DRIVER_FEATURE, 0);
        w32(common + DRIVER_FEATURE_SELECT, 1);
        w32(common + DRIVER_FEATURE, VERSION_1);
        w8(common + DEVICE_STATUS, STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK);
        if r8(common + DEVICE_STATUS) & STATUS_FEATURES_OK == 0 {
            return Err("features refused");
        }

        // Control queue (0): descriptors, driver area, device area in one page.
        let queue = ipc::mem_create_dma(4096).map_err(|_| "no queue memory")?;
        ipc::mem_map(queue, QUEUE_ADDR).map_err(|_| "cannot map the queue")?;
        let queue_phys = ipc::mem_phys(queue, 0).map_err(|_| "no queue address")?;
        let cmd = ipc::mem_create_dma(CMD_SIZE).map_err(|_| "no command memory")?;
        ipc::mem_map(cmd, CMD_ADDR).map_err(|_| "cannot map commands")?;
        let cmd_phys = ipc::mem_phys(cmd, 0).map_err(|_| "no command address")?;

        w16(common + QUEUE_SELECT, 0);
        let max = r16(common + QUEUE_SIZE);
        if max == 0 {
            return Err("no control queue");
        }
        w16(common + QUEUE_SIZE, QUEUE_LEN.min(max));
        w64(common + QUEUE_DESC, queue_phys);
        w64(common + QUEUE_DRIVER, queue_phys + 1024);
        w64(common + QUEUE_DEVICE, queue_phys + 2048);
        let notify_off = r16(common + QUEUE_NOTIFY_OFF) as u64;
        w16(common + QUEUE_ENABLE, 1);
        w8(
            common + DEVICE_STATUS,
            STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK,
        );
        Ok(Gpu {
            common,
            notify: notify_base + notify_off * multiplier,
            queue_phys,
            cmd_phys,
            avail_idx: 0,
            used_seen: 0,
            resources: [None; MAX_OUTPUTS],
            next_resource: 1,
            next_map: SCANOUT_ADDR,
        })
    }

    /// Sends the request of `len` bytes at the start of the command page
    /// and waits for the response (written at RESPONSE). Returns the
    /// response type.
    fn submit(&mut self, len: usize, response_len: usize) -> u32 {
        let q = QUEUE_ADDR;
        let desc = |i: u64, addr: u64, len: u32, flags: u16, next: u16| {
            let d = q + i * 16;
            // SAFETY: descriptor i of the mapped queue page.
            unsafe {
                write_volatile(d as *mut u64, addr);
                write_volatile((d + 8) as *mut u32, len);
                write_volatile((d + 12) as *mut u16, flags);
                write_volatile((d + 14) as *mut u16, next);
            }
        };
        desc(0, self.cmd_phys, len as u32, DESC_NEXT, 1);
        desc(1, self.cmd_phys + RESPONSE as u64, response_len as u32, DESC_WRITE, 0);
        let avail = q + 1024;
        let slot = self.avail_idx % QUEUE_LEN;
        // SAFETY: the driver area of the mapped queue page: flags, idx, ring.
        unsafe {
            write_volatile((avail + 4 + slot as u64 * 2) as *mut u16, 0);
            fence(Ordering::SeqCst);
            self.avail_idx = self.avail_idx.wrapping_add(1);
            write_volatile((avail + 2) as *mut u16, self.avail_idx);
        }
        fence(Ordering::SeqCst);
        w16(self.notify, 0);
        let used = q + 2048;
        // SAFETY: the device area's idx field.
        while unsafe { read_volatile((used + 2) as *const u16) } == self.used_seen {
            core::hint::spin_loop();
        }
        self.used_seen = self.used_seen.wrapping_add(1);
        fence(Ordering::SeqCst);
        get32(RESPONSE)
    }

    fn header(kind: u32) {
        cmd()[..HEADER].fill(0);
        put32(0, kind);
    }

    /// Preferred size and enabled flag of each scanout.
    fn outputs(&mut self) -> [(bool, u32, u32); MAX_SCANOUTS] {
        Self::header(CMD_GET_DISPLAY_INFO);
        let mut out = [(false, 0, 0); MAX_SCANOUTS];
        if self.submit(HEADER, HEADER + MAX_SCANOUTS * 24) != RESP_OK_DISPLAY_INFO {
            return out;
        }
        for (i, o) in out.iter_mut().enumerate() {
            let at = RESPONSE + HEADER + i * 24;
            *o = (get32(at + 16) != 0, get32(at + 8), get32(at + 12));
        }
        out
    }

    fn simple(&mut self, len: usize) -> Result<(), i64> {
        match self.submit(len, HEADER) {
            RESP_OK_NODATA => Ok(()),
            other => {
                println!("virtio-gpu: command {:#x} failed with {other:#x}", get32(0));
                Err(EIO)
            }
        }
    }

    fn set_scanout(&mut self, scanout: u32, resource: u32, w: u32, h: u32) -> Result<(), i64> {
        Self::header(CMD_SET_SCANOUT);
        put32(HEADER, 0);
        put32(HEADER + 4, 0);
        put32(HEADER + 8, w);
        put32(HEADER + 12, h);
        put32(HEADER + 16, scanout);
        put32(HEADER + 20, resource);
        self.simple(HEADER + 24)
    }

    /// Turns `mem` into the buffer shown on `scanout`.
    fn setup(&mut self, scanout: usize, mem: Handle, w: u32, h: u32) -> Result<(), i64> {
        if scanout >= MAX_OUTPUTS || w == 0 || h == 0 || w > 8192 || h > 8192 {
            return Err(EINVAL);
        }
        let bytes = w as u64 * h as u64 * 4;
        let addr = self.next_map;
        let size = ipc::mem_map(mem, addr)?;
        self.next_map += size.div_ceil(0x20_0000) * 0x20_0000;
        if size < bytes {
            return Err(EINVAL);
        }
        let id = self.next_resource;
        self.next_resource += 1;
        Self::header(CMD_RESOURCE_CREATE_2D);
        put32(HEADER, id);
        put32(HEADER + 4, FORMAT_B8G8R8X8);
        put32(HEADER + 8, w);
        put32(HEADER + 12, h);
        self.simple(HEADER + 16)?;

        // Backing pages, merging physically contiguous runs.
        Self::header(CMD_RESOURCE_ATTACH_BACKING);
        put32(HEADER, id);
        let max_entries = (RESPONSE - HEADER - 8) / 16;
        let mut n = 0usize;
        let mut offset = 0u64;
        while offset < bytes {
            let phys = ipc::mem_phys(mem, offset)?;
            let len = 4096.min(bytes - offset) as u32;
            let prev = HEADER + 8 + (n.max(1) - 1) * 16;
            if n > 0
                && u64::from_le_bytes(cmd()[prev..prev + 8].try_into().unwrap())
                    + get32(prev + 8) as u64
                    == phys
            {
                put32(prev + 8, get32(prev + 8) + len);
            } else {
                if n == max_entries {
                    return Err(ENOMEM);
                }
                let at = HEADER + 8 + n * 16;
                put64(at, phys);
                put32(at + 8, len);
                put32(at + 12, 0);
                n += 1;
            }
            offset += 4096;
        }
        put32(HEADER + 4, n as u32);
        self.simple(HEADER + 8 + n * 16)?;
        self.set_scanout(scanout as u32, id, w, h)?;
        if let Some((old, _, _)) = self.resources[scanout].replace((id, w, h)) {
            Self::header(CMD_RESOURCE_UNREF);
            put32(HEADER, old);
            put32(HEADER + 4, 0);
            let _ = self.simple(HEADER + 8);
        }
        let _ = ipc::cap_close(mem);
        self.flush(scanout, 0, 0, w, h)
    }

    fn flush(&mut self, scanout: usize, x: u32, y: u32, w: u32, h: u32) -> Result<(), i64> {
        let (id, rw, rh) = self.resources.get(scanout).copied().flatten().ok_or(EINVAL)?;
        let (x, y) = (x.min(rw), y.min(rh));
        let (w, h) = (w.min(rw - x), h.min(rh - y));
        if w == 0 || h == 0 {
            return Ok(());
        }
        Self::header(CMD_TRANSFER_TO_HOST_2D);
        put32(HEADER, x);
        put32(HEADER + 4, y);
        put32(HEADER + 8, w);
        put32(HEADER + 12, h);
        put64(HEADER + 16, (y as u64 * rw as u64 + x as u64) * 4);
        put32(HEADER + 24, id);
        self.simple(HEADER + 32)?;
        Self::header(CMD_RESOURCE_FLUSH);
        put32(HEADER, x);
        put32(HEADER + 4, y);
        put32(HEADER + 8, w);
        put32(HEADER + 12, h);
        put32(HEADER + 16, id);
        self.simple(HEADER + 24)
    }
}

fn main() -> i32 {
    let mut gpu = match Gpu::init(libfoddi::start_args()) {
        Ok(g) => g,
        Err(e) => {
            println!("virtio-gpu: {e}");
            return 1;
        }
    };
    let _ = gpu.common;
    let _ = gpu.queue_phys;
    let outputs = gpu.outputs();
    let count = outputs.iter().take(MAX_OUTPUTS).rposition(|o| o.0).map_or(1, |i| i + 1);
    for (i, (enabled, w, h)) in outputs.iter().take(count).enumerate() {
        println!("virtio-gpu: output {i}: {w}x{h}{}", if *enabled { "" } else { " (off)" });
    }

    let Ok(ep) = ipc::endpoint_create() else { return 1 };
    let Ok(send) = ipc::cap_dup(ep, rights::SEND | rights::GRANT) else { return 1 };
    let mut msg = Message::new(GPU_REGISTER);
    msg.cap = send as u64;
    if ipc::call(DISPLAY, &mut msg).is_err() || msg.label != 0 {
        println!("virtio-gpu: the display server refused the GPU");
        return 1;
    }
    let _ = ipc::cap_close(send);
    println!("virtio-gpu: ready, {count} output(s)");

    let mut msg = Message::new(0);
    loop {
        let Ok(token) = ipc::recv(ep, &mut msg) else { continue };
        let mut reply = Message::new(0);
        let result = match msg.label {
            gpu::GPU_OUTPUTS => {
                let outputs = gpu.outputs();
                reply.data[0] = count as u64;
                for (i, (enabled, w, h)) in outputs.iter().take(count).enumerate() {
                    reply.data[1 + i] = *enabled as u64 | (*w as u64) << 16 | (*h as u64) << 32;
                }
                Ok(())
            }
            gpu::GPU_SETUP if msg.cap != NO_CAP => gpu.setup(
                msg.data[0] as usize,
                msg.cap as Handle,
                msg.data[1] as u32,
                msg.data[2] as u32,
            ),
            gpu::GPU_FLUSH => {
                // Answer first: the display server goes on composing while
                // the device copies.
                let _ = ipc::reply(token, &reply);
                let [x, y, w, h] =
                    [msg.data[1], msg.data[2], msg.data[3], msg.data[4]].map(|v| v as u32);
                let _ = gpu.flush(msg.data[0] as usize, x, y, w, h);
                continue;
            }
            _ => Err(EINVAL),
        };
        if let Err(e) = result {
            reply.label = e as u64;
        }
        let _ = ipc::reply(token, &reply);
    }
}
