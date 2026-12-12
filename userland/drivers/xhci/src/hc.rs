//! The xHCI host controller: registers, rings, commands and the event
//! ring. Written from the eXtensible Host Controller Interface for
//! Universal Serial Bus (xHCI) specification, revision 1.2.
//!
//! The driver is single-threaded and simple: one interrupter, one event
//! ring segment, one command at a time, and transfers that are waited for
//! by polling the event ring (except interrupt endpoints, whose reports are
//! handled as they arrive).

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};
use libfoddi::println;
use libfoddi::syscall::{self, EIO};

// Capability registers.
const CAPLENGTH: usize = 0x00;
const HCSPARAMS1: usize = 0x04;
const HCSPARAMS2: usize = 0x08;
const HCCPARAMS1: usize = 0x10;
const DBOFF: usize = 0x14;
const RTSOFF: usize = 0x18;

// Operational registers (from the operational base).
const USBCMD: usize = 0x00;
const USBSTS: usize = 0x04;
const PAGESIZE: usize = 0x08;
const CRCR: usize = 0x18;
const DCBAAP: usize = 0x30;
const CONFIG: usize = 0x38;
const PORTSC_BASE: usize = 0x400;

const CMD_RUN: u32 = 1 << 0;
const CMD_HCRST: u32 = 1 << 1;
const CMD_INTE: u32 = 1 << 2;
const STS_HCH: u32 = 1 << 0;
const STS_EINT: u32 = 1 << 3;
const STS_CNR: u32 = 1 << 11;

// Interrupter 0 registers (runtime base + 0x20).
const IMAN: usize = 0x20;
const IMOD: usize = 0x24;
const ERSTSZ: usize = 0x28;
const ERSTBA: usize = 0x30;
const ERDP: usize = 0x38;

// Port status and control bits.
pub const PORT_CCS: u32 = 1 << 0;
pub const PORT_PED: u32 = 1 << 1;
pub const PORT_PR: u32 = 1 << 4;
pub const PORT_PP: u32 = 1 << 9;
pub const PORT_PRC: u32 = 1 << 21;
/// The change bits (write 1 to clear): CSC, PEC, WRC, OCC, PRC, PLC, CEC.
pub const PORT_CHANGES: u32 = 0x7f << 17;
/// Bits kept when writing PORTSC: port power, indicator control and the
/// wake enables. Everything else is either write-1-to-clear (PED and the
/// change bits) or must be written as 0.
const PORT_KEEP: u32 = PORT_PP | 3 << 14 | 7 << 25;

// TRB types.
pub const TRB_NORMAL: u32 = 1;
pub const TRB_SETUP: u32 = 2;
pub const TRB_DATA: u32 = 3;
pub const TRB_STATUS: u32 = 4;
const TRB_LINK: u32 = 6;
pub const TRB_ENABLE_SLOT: u32 = 9;
pub const TRB_DISABLE_SLOT: u32 = 10;
pub const TRB_ADDRESS_DEVICE: u32 = 11;
pub const TRB_CONFIGURE_EP: u32 = 12;
pub const TRB_EVALUATE: u32 = 13;
pub const TRB_RESET_EP: u32 = 14;
pub const TRB_SET_DEQUEUE: u32 = 16;
const EVT_TRANSFER: u32 = 32;
const EVT_COMMAND: u32 = 33;
const EVT_PORT: u32 = 34;

// TRB control bits.
const TRB_TOGGLE: u32 = 1 << 1;
pub const TRB_ISP: u32 = 1 << 2;
pub const TRB_CHAIN: u32 = 1 << 4;
pub const TRB_IOC: u32 = 1 << 5;
pub const TRB_IDT: u32 = 1 << 6;
pub const TRB_DIR_IN: u32 = 1 << 16;

// Completion codes.
pub const CC_SUCCESS: u32 = 1;
pub const CC_STALL: u32 = 6;
pub const CC_SHORT: u32 = 13;

/// TRBs per ring (one segment). The last one is the link back to the start.
pub const EVENT_TRBS: usize = 256;
const CMD_TRBS: usize = 256;

/// Most device slots we use (and enable on the controller).
pub const MAX_SLOTS: usize = 16;
/// Most root ports we look after.
pub const MAX_PORTS: usize = 64;

/// How long a command or a control transfer may take.
pub const TIMEOUT_MS: u64 = 3000;

fn r32(base: *mut u8, off: usize) -> u32 {
    // SAFETY: callers pass offsets inside the mapped register window.
    unsafe { read_volatile(base.add(off) as *const u32) }
}

fn w32(base: *mut u8, off: usize, value: u32) {
    // SAFETY: as above.
    unsafe { write_volatile(base.add(off) as *mut u32, value) }
}

/// 64-bit registers are written as two halves, low first (section 5.1).
fn w64(base: *mut u8, off: usize, value: u64) {
    w32(base, off, value as u32);
    w32(base, off + 4, (value >> 32) as u32);
}

/// One event (or any TRB): parameter, status and control words.
#[derive(Clone, Copy, Default, Debug)]
pub struct Trb {
    pub param: u64,
    pub status: u32,
    pub control: u32,
}

impl Trb {
    pub fn kind(&self) -> u32 {
        self.control >> 10 & 0x3f
    }
    pub fn code(&self) -> u32 {
        self.status >> 24
    }
    pub fn slot(&self) -> usize {
        (self.control >> 24) as usize
    }
}

/// A producer ring (command or transfer ring) of one segment closed by a
/// link TRB that toggles the cycle bit.
#[derive(Clone, Copy)]
pub struct Ring {
    va: *mut u32,
    phys: u64,
    size: usize,
    enq: usize,
    cycle: u32,
}

impl Ring {
    pub const fn empty() -> Ring {
        Ring { va: core::ptr::null_mut(), phys: 0, size: 0, enq: 0, cycle: 1 }
    }

    /// A ring of `size` TRBs in zeroed DMA memory at `va` / `phys`.
    pub fn new(va: *mut u8, phys: u64, size: usize) -> Ring {
        // SAFETY: the caller hands over `size` TRBs of DMA memory.
        unsafe { core::ptr::write_bytes(va, 0, size * 16) };
        let ring = Ring { va: va as *mut u32, phys, size, enq: 0, cycle: 1 };
        ring.write(size - 1, phys, 0, TRB_LINK << 10 | TRB_TOGGLE);
        ring
    }

    fn write(&self, i: usize, param: u64, status: u32, control: u32) {
        // SAFETY: `i` < size, inside the ring's memory.
        unsafe {
            let p = self.va.add(i * 4);
            write_volatile(p, param as u32);
            write_volatile(p.add(1), (param >> 32) as u32);
            write_volatile(p.add(2), status);
            // The control word (with the cycle bit) goes last: once it is
            // written the controller may consume the TRB.
            fence(Ordering::SeqCst);
            write_volatile(p.add(3), control);
        }
    }

    /// Queues one TRB (the cycle bit is added here) and returns its
    /// physical address, which events quote.
    pub fn push(&mut self, param: u64, status: u32, control: u32) -> u64 {
        let at = self.phys + self.enq as u64 * 16;
        self.write(self.enq, param, status, control | self.cycle);
        self.enq += 1;
        if self.enq == self.size - 1 {
            // Hand the link TRB over too (chained if the TD goes on).
            let chain = control & TRB_CHAIN;
            self.write(self.enq, self.phys, 0, TRB_LINK << 10 | TRB_TOGGLE | chain | self.cycle);
            self.enq = 0;
            self.cycle ^= 1;
        }
        at
    }

    /// Where the controller should continue after a halted TD: our
    /// enqueue pointer with the current cycle state (for Set TR Dequeue).
    pub fn dequeue_pointer(&self) -> u64 {
        (self.phys + self.enq as u64 * 16) | self.cycle as u64
    }

    pub fn phys(&self) -> u64 {
        self.phys
    }
}

/// The controller.
pub struct Hc {
    op: *mut u8,
    rt: *mut u8,
    db: *mut u8,
    pub ports: usize,
    pub slots: usize,
    /// Context size: 32 or 64 bytes.
    pub csz: usize,
    pub ac64: bool,
    /// Bit `n` set: root port `n + 1` speaks USB 3.
    pub usb3_ports: u64,
    cmd: Ring,
    events: *const u32,
    events_phys: u64,
    evt_idx: usize,
    evt_cycle: u32,
    dcbaa: *mut u64,
    /// Result of the command in flight: (completion event).
    cmd_done: Option<Trb>,
    cmd_ptr: u64,
}

/// Physical memory the controller works with, set up by the caller.
pub struct HcMemory {
    pub dcbaa: (*mut u8, u64),
    pub cmd: (*mut u8, u64),
    pub events: (*mut u8, u64),
    pub erst: (*mut u8, u64),
    pub scratchpad_array: (*mut u8, u64),
}

impl Hc {
    /// Reads the capability registers; does not touch the controller.
    pub fn probe(mmio: *mut u8) -> (usize, usize) {
        let hcs2 = r32(mmio, HCSPARAMS2);
        let scratch = ((hcs2 >> 27 & 0x1f) | (hcs2 >> 21 & 0x1f) << 5) as usize;
        let ports = (r32(mmio, HCSPARAMS1) >> 24) as usize;
        (scratch, ports)
    }

    /// Takes the controller from the firmware (USB legacy support
    /// capability), learns which ports are USB 3, and returns the offset of
    /// the extended capabilities.
    fn take_ownership(mmio: *mut u8) -> u64 {
        let mut usb3 = 0u64;
        let mut at = ((r32(mmio, HCCPARAMS1) >> 16) as usize) * 4;
        for _ in 0..64 {
            if at == 0 {
                break;
            }
            let header = r32(mmio, at);
            match header & 0xff {
                1 => {
                    // USB Legacy Support (section 7.1): set "OS owned" and
                    // wait for the firmware to let go.
                    if header & 1 << 16 != 0 {
                        w32(mmio, at, header | 1 << 24);
                        let start = syscall::uptime_ms();
                        while r32(mmio, at) & 1 << 16 != 0 {
                            if syscall::uptime_ms() - start > 1000 {
                                println!("xhci: the firmware did not hand over the controller");
                                // Take it anyway (as the spec allows).
                                w32(mmio, at, (r32(mmio, at) & !(1 << 16)) | 1 << 24);
                                break;
                            }
                            syscall::sleep_ms(10);
                        }
                        println!("xhci: took the controller over from the firmware");
                    }
                    // No more SMIs: clear the enables, acknowledge the
                    // status bits (write 1 to clear).
                    let ctl = r32(mmio, at + 4);
                    w32(mmio, at + 4, (ctl & !0xe011) | 0xe000_0000);
                }
                2 => {
                    // Supported protocol: major revision, then the range
                    // of ports it covers.
                    let major = header >> 24;
                    let ports = r32(mmio, at + 8);
                    let (first, count) = ((ports & 0xff) as usize, (ports >> 8 & 0xff) as usize);
                    if major == 3 {
                        for p in first..first + count {
                            if (1..=MAX_PORTS).contains(&p) {
                                usb3 |= 1 << (p - 1);
                            }
                        }
                    }
                }
                _ => {}
            }
            let next = (header >> 8 & 0xff) as usize * 4;
            if next == 0 {
                break;
            }
            at += next;
        }
        usb3
    }

    /// Resets and starts the controller (section 4.2).
    pub fn start(mmio: *mut u8, mem: HcMemory, scratch: &[u64], msi: bool) -> Result<Hc, i64> {
        let caplen = (r32(mmio, CAPLENGTH) & 0xff) as usize;
        // SAFETY: offsets read from the controller's own capability
        // registers, inside the register window (checked by the caller).
        let (op, rt, db) = unsafe {
            (
                mmio.add(caplen),
                mmio.add((r32(mmio, RTSOFF) & !0x1f) as usize),
                mmio.add((r32(mmio, DBOFF) & !0x3) as usize),
            )
        };
        let hcs1 = r32(mmio, HCSPARAMS1);
        let hcc1 = r32(mmio, HCCPARAMS1);
        let usb3_ports = Self::take_ownership(mmio);
        let slots = ((hcs1 & 0xff) as usize).min(MAX_SLOTS);
        let ports = ((hcs1 >> 24) as usize).min(MAX_PORTS);
        if r32(op, PAGESIZE) & 1 == 0 {
            println!("xhci: controller does not support 4 KiB pages");
            return Err(EIO);
        }
        // Stop, then reset.
        w32(op, USBCMD, r32(op, USBCMD) & !CMD_RUN);
        wait_ms(100, || r32(op, USBSTS) & STS_HCH != 0)?;
        w32(op, USBCMD, CMD_HCRST);
        wait_ms(1000, || r32(op, USBCMD) & CMD_HCRST == 0)?;
        wait_ms(1000, || r32(op, USBSTS) & STS_CNR == 0)?;

        w32(op, CONFIG, slots as u32);
        // Device context base address array; entry 0 points at the
        // scratchpad buffer array when the controller wants scratchpads.
        let dcbaa = mem.dcbaa.0 as *mut u64;
        // SAFETY: the DCBAA holds 256 entries of DMA memory.
        unsafe {
            core::ptr::write_bytes(dcbaa, 0, 256);
            if !scratch.is_empty() {
                let array = mem.scratchpad_array.0 as *mut u64;
                for (i, page) in scratch.iter().enumerate() {
                    write_volatile(array.add(i), *page);
                }
                write_volatile(dcbaa, mem.scratchpad_array.1);
            }
        }
        w64(op, DCBAAP, mem.dcbaa.1);
        let cmd = Ring::new(mem.cmd.0, mem.cmd.1, CMD_TRBS);
        w64(op, CRCR, mem.cmd.1 | 1);

        // One event ring segment for interrupter 0.
        // SAFETY: EVENT_TRBS TRBs and one ERST entry of DMA memory.
        unsafe {
            core::ptr::write_bytes(mem.events.0, 0, EVENT_TRBS * 16);
            let erst = mem.erst.0 as *mut u32;
            write_volatile(erst, mem.events.1 as u32);
            write_volatile(erst.add(1), (mem.events.1 >> 32) as u32);
            write_volatile(erst.add(2), EVENT_TRBS as u32);
            write_volatile(erst.add(3), 0);
        }
        w32(rt, ERSTSZ, 1);
        w64(rt, ERDP, mem.events.1);
        w64(rt, ERSTBA, mem.erst.1);
        // At most one interrupt every 0.25 ms (IMOD counts 250 ns steps).
        w32(rt, IMOD, 1000);
        w32(rt, IMAN, 0b11);

        w32(op, USBCMD, CMD_RUN | if msi { CMD_INTE } else { 0 });
        wait_ms(100, || r32(op, USBSTS) & STS_HCH == 0)?;

        let hc = Hc {
            op,
            rt,
            db,
            ports,
            slots,
            csz: if hcc1 & 1 << 2 != 0 { 64 } else { 32 },
            ac64: hcc1 & 1 != 0,
            usb3_ports,
            cmd,
            events: mem.events.0 as *const u32,
            events_phys: mem.events.1,
            evt_idx: 0,
            evt_cycle: 1,
            dcbaa,
            cmd_done: None,
            cmd_ptr: 0,
        };
        // Power the ports where software controls power.
        if hcc1 & 1 << 3 != 0 {
            for p in 1..=hc.ports {
                let sc = hc.portsc(p);
                if sc & PORT_PP == 0 {
                    hc.set_portsc(p, (sc & PORT_KEEP) | PORT_PP);
                }
            }
            syscall::sleep_ms(20);
        }
        Ok(hc)
    }

    pub fn portsc(&self, port: usize) -> u32 {
        r32(self.op, PORTSC_BASE + 0x10 * (port - 1))
    }

    fn set_portsc(&self, port: usize, value: u32) {
        w32(self.op, PORTSC_BASE + 0x10 * (port - 1), value)
    }

    /// Acknowledges the port's change bits; returns the status as read.
    pub fn clear_port_changes(&self, port: usize) -> u32 {
        let sc = self.portsc(port);
        self.set_portsc(port, (sc & PORT_KEEP) | (sc & PORT_CHANGES));
        sc
    }

    /// Resets a root port with a device on it and returns the device's
    /// speed (port speed ID) once the port is enabled. USB 3 ports enable
    /// themselves when the link comes up; USB 2 ports need a reset.
    pub fn reset_port(&self, port: usize) -> Option<u32> {
        let sc = self.portsc(port);
        if sc & PORT_CCS == 0 {
            return None;
        }
        let usb3 = self.usb3_ports & 1 << (port - 1) != 0;
        if !(usb3 && sc & PORT_PED != 0) {
            self.set_portsc(port, (sc & PORT_KEEP) | PORT_PR);
            let ok = wait_ms(500, || self.portsc(port) & PORT_PRC != 0).is_ok();
            self.clear_port_changes(port);
            if !ok {
                println!("xhci: port {port} did not finish its reset");
                return None;
            }
            // Reset recovery time (USB 2.0, 7.1.7.5).
            syscall::sleep_ms(10);
        }
        let sc = self.portsc(port);
        (sc & PORT_PED != 0 && sc & PORT_CCS != 0).then_some(sc >> 10 & 0xf)
    }

    pub fn ring_doorbell(&self, slot: usize, target: u32) {
        fence(Ordering::SeqCst);
        w32(self.db, slot * 4, target);
    }

    pub fn set_device_context(&self, slot: usize, phys: u64) {
        // SAFETY: slot <= MAX_SLOTS < 256 entries of the DCBAA.
        unsafe { write_volatile(self.dcbaa.add(slot), phys) };
    }

    /// The next event, if the controller has written one.
    pub fn next_event(&mut self) -> Option<Trb> {
        // SAFETY: evt_idx < EVENT_TRBS, inside the event ring.
        let ev = unsafe {
            let p = self.events.add(self.evt_idx * 4);
            let control = read_volatile(p.add(3));
            if control & 1 != self.evt_cycle {
                return None;
            }
            fence(Ordering::SeqCst);
            Trb {
                param: read_volatile(p) as u64 | (read_volatile(p.add(1)) as u64) << 32,
                status: read_volatile(p.add(2)),
                control,
            }
        };
        self.evt_idx += 1;
        if self.evt_idx == EVENT_TRBS {
            self.evt_idx = 0;
            self.evt_cycle ^= 1;
        }
        // Command completions are kept here; the rest goes to the caller.
        if ev.kind() == EVT_COMMAND && ev.param == self.cmd_ptr {
            self.cmd_done = Some(ev);
        }
        Some(ev)
    }

    /// Tells the controller how far we have read the event ring and clears
    /// the interrupt status.
    pub fn events_done(&self) {
        w64(self.rt, ERDP, (self.events_phys + self.evt_idx as u64 * 16) | (1 << 3));
        w32(self.rt, IMAN, r32(self.rt, IMAN) | 1);
        w32(self.op, USBSTS, STS_EINT);
    }

    /// Queues a command and rings the command doorbell. The caller then
    /// polls events until [`Hc::command_result`] has the completion.
    pub fn submit_command(&mut self, param: u64, status: u32, control: u32) {
        self.cmd_done = None;
        self.cmd_ptr = self.cmd.push(param, status, control);
        self.ring_doorbell(0, 0);
    }

    pub fn command_result(&self) -> Option<Trb> {
        self.cmd_done
    }
}

pub fn is_transfer_event(ev: &Trb) -> bool {
    ev.kind() == EVT_TRANSFER
}

pub fn is_port_event(ev: &Trb) -> bool {
    ev.kind() == EVT_PORT
}

/// Waits up to `ms` milliseconds for `done`.
pub fn wait_ms(ms: u64, mut done: impl FnMut() -> bool) -> Result<(), i64> {
    let start = syscall::uptime_ms();
    while !done() {
        if syscall::uptime_ms() - start > ms {
            return Err(EIO);
        }
        syscall::yield_now();
    }
    Ok(())
}
