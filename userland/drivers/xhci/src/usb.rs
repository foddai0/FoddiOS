//! USB devices on the controller: event dispatch, control transfers,
//! enumeration (addresses, descriptors, configuration) and removal.
//! Written from the Universal Serial Bus Specification, revision 2.0
//! (chapter 9) and the xHCI specification (chapter 4.3 and 6.2).

use crate::hc::{self, CC_SHORT, CC_STALL, CC_SUCCESS, Hc, MAX_SLOTS, Ring, TIMEOUT_MS, Trb};
use crate::hid::KeyState;
use crate::msc::Storage;
use libfoddi::ipc::Handle;
use libfoddi::println;
use libfoddi::syscall::{self, EINVAL, EIO, ENODEV, ENOSPC, EPIPE};

const TRB_STOP_EP: u32 = 15;

/// Offsets in the shared DMA region (see `main.rs`).
pub const DCBAA_OFF: usize = 0x0000;
pub const CMD_OFF: usize = 0x1000;
pub const EVENTS_OFF: usize = 0x2000;
pub const ERST_OFF: usize = 0x3000;
pub const SCRATCH_ARRAY_OFF: usize = 0x4000;
pub const CBW_OFF: usize = 0x6000;
pub const CSW_OFF: usize = 0x6040;
pub const SLOTS_OFF: usize = 0x8000;
/// Each device slot's DMA memory: input context, output context, control
/// data buffer, EP0 ring, then four rings with their report buffers.
pub const SLOT_SIZE: usize = 0x8000;
const INPUT_CTX: usize = 0x0000;
const OUTPUT_CTX: usize = 0x1000;
const CTRL_BUF: usize = 0x2000;
pub const CTRL_BUF_SIZE: usize = 0x1000;
const EP0_RING: usize = 0x3000;
const EP_RINGS: usize = 0x4000;
/// TRBs of the rings of the other endpoints (the second half of each page
/// is that endpoint's report buffer).
const EP_RING_TRBS: usize = 128;
pub const DMA_SIZE: usize = SLOTS_OFF + MAX_SLOTS * SLOT_SIZE;

/// Endpoints per device we keep track of: EP0 and four more.
pub const MAX_EPS: usize = 5;

/// Port speed IDs (default mapping, section 7.2.2.1.1).
pub const SPEED_FULL: u32 = 1;
pub const SPEED_LOW: u32 = 2;
pub const SPEED_HIGH: u32 = 3;
pub const SPEED_SUPER: u32 = 4;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EpKind {
    Unused,
    Control,
    Keyboard,
    Mouse,
    HubStatus,
    BulkIn,
    BulkOut,
}

#[derive(Clone, Copy)]
pub struct Ep {
    pub kind: EpKind,
    /// Device context index: endpoint number * 2, + 1 for IN (EP0 is 1).
    pub dci: u32,
    pub ring: Ring,
    /// Report buffer of interrupt endpoints.
    pub buf: (*mut u8, u64),
    /// Bytes asked for in each interrupt transfer.
    pub len: usize,
    pub interface: u8,
    /// Endpoint address (number, bit 7 for IN), for CLEAR_FEATURE.
    pub address: u8,
    pub mps: u32,
    pub interval: u32,
    pub burst: u32,
    /// The TRB whose completion ends the transfer we wait for.
    wait_ptr: u64,
    done: Option<(u32, u32)>,
    short: Option<u32>,
    /// An interrupt transfer failed; recovered by `service`.
    pub halted: bool,
    /// The previous keyboard report (to see which keys are new).
    pub prev: [u8; 8],
    /// The first report was logged.
    pub seen: bool,
}

impl Ep {
    pub const fn unused() -> Ep {
        Ep {
            kind: EpKind::Unused,
            dci: 0,
            ring: Ring::empty(),
            buf: (core::ptr::null_mut(), 0),
            len: 0,
            interface: 0,
            address: 0,
            mps: 0,
            interval: 0,
            burst: 0,
            wait_ptr: 0,
            done: None,
            short: None,
            halted: false,
            prev: [0; 8],
            seen: false,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Device {
    pub used: bool,
    pub speed: u32,
    pub root_port: usize,
    pub route: u32,
    /// Hubs between the root port and this device.
    pub tier: u32,
    /// Slot of the hub it hangs off (0: a root port) and the hub's port.
    pub parent: usize,
    pub parent_port: usize,
    /// The high-speed hub port whose transaction translator serves this
    /// low- or full-speed device (slot, port), or (0, 0).
    pub tt: (usize, usize),
    pub eps: [Ep; MAX_EPS],
    /// Ports, for hubs.
    pub hub_ports: usize,
    /// Hub ports with changes waiting (bit n = port n).
    pub hub_pending: u32,
    /// TT think time of a high-speed hub (slot context TTT field).
    pub hub_ttt: u32,
    /// A USB 3 hub.
    pub hub_super: bool,
    pub vendor: u16,
    pub product: u16,
}

impl Device {
    pub const fn empty() -> Device {
        Device {
            used: false,
            speed: 0,
            root_port: 0,
            route: 0,
            tier: 0,
            parent: 0,
            parent_port: 0,
            tt: (0, 0),
            eps: [Ep::unused(); MAX_EPS],
            hub_ports: 0,
            hub_pending: 0,
            hub_ttt: 0,
            hub_super: false,
            vendor: 0,
            product: 0,
        }
    }
}

/// Where a new device is: its root port, route string, tier, parent hub
/// and transaction translator.
#[derive(Clone, Copy)]
pub struct Place {
    pub root_port: usize,
    pub route: u32,
    pub tier: u32,
    pub parent: usize,
    pub parent_port: usize,
    pub tt: (usize, usize),
}

pub struct Usb {
    pub hc: Hc,
    pub dma: (*mut u8, u64),
    pub bulk: (*mut u8, u64),
    pub dev: [Device; MAX_SLOTS + 1],
    /// Root ports with changes waiting (bit n = port n + 1).
    pub port_pending: u64,
    /// Root ports whose device could not be set up (bit n = port n + 1).
    pub failed_ports: u64,
    pub storage: Option<Storage>,
    /// Disks set up so far (tells one disk from the next).
    pub disks_seen: u64,
    /// Whether this controller serves the USB disk (block endpoint).
    pub serves_storage: bool,
    pub kbd: KeyState,
    pub display: Handle,
}

/// What a configuration offers that we can use.
#[derive(Clone, Copy, Default)]
struct Function {
    kind: u8,
    interface: u8,
    eps: [(u8, u8, u16, u8, u8); 2],
    neps: usize,
}

const FN_KEYBOARD: u8 = 1;
const FN_MOUSE: u8 = 2;
const FN_STORAGE: u8 = 3;
const FN_HUB: u8 = 4;

impl Usb {
    pub fn at(&self, off: usize) -> (*mut u8, u64) {
        // SAFETY: callers pass offsets inside the DMA region.
        (unsafe { self.dma.0.add(off) }, self.dma.1 + off as u64)
    }

    fn slot_mem(&self, slot: usize, off: usize) -> (*mut u8, u64) {
        self.at(SLOTS_OFF + (slot - 1) * SLOT_SIZE + off)
    }

    /// A context of the input context: 0 control, 1 slot, 1 + dci for
    /// endpoints.
    fn input_ctx(&self, slot: usize, index: usize) -> *mut u32 {
        // SAFETY: index <= 32 contexts of at most 64 bytes, inside the
        // 4 KiB input context area.
        unsafe { self.slot_mem(slot, INPUT_CTX).0.add(index * self.hc.csz) as *mut u32 }
    }

    fn output_ctx(&self, slot: usize, index: usize) -> *const u32 {
        // SAFETY: as above, in the output context area.
        unsafe { self.slot_mem(slot, OUTPUT_CTX).0.add(index * self.hc.csz) as *const u32 }
    }

    pub fn ctrl_buf(&self, slot: usize) -> &'static mut [u8] {
        // SAFETY: the slot's control buffer, used by one transfer at a time.
        unsafe { core::slice::from_raw_parts_mut(self.slot_mem(slot, CTRL_BUF).0, CTRL_BUF_SIZE) }
    }

    fn clear_input(&self, slot: usize) {
        // SAFETY: the input context area is 4 KiB of DMA memory.
        unsafe { core::ptr::write_bytes(self.slot_mem(slot, INPUT_CTX).0, 0, 0x1000) };
    }

    // ---- Events ----

    /// Handles every event the controller has written.
    pub fn poll(&mut self) {
        let mut any = false;
        while let Some(ev) = self.hc.next_event() {
            any = true;
            if hc::is_port_event(&ev) {
                let port = (ev.param >> 24 & 0xff) as usize;
                if (1..=hc::MAX_PORTS).contains(&port) {
                    self.port_pending |= 1 << (port - 1);
                }
            } else if hc::is_transfer_event(&ev) {
                self.transfer_event(ev);
            }
        }
        if any {
            self.hc.events_done();
        }
    }

    fn transfer_event(&mut self, ev: Trb) {
        let slot = ev.slot();
        let dci = ev.control >> 16 & 0x1f;
        if slot == 0 || slot > MAX_SLOTS || !self.dev[slot].used {
            return;
        }
        let Some(i) =
            self.dev[slot].eps.iter().position(|e| e.kind != EpKind::Unused && e.dci == dci)
        else {
            return;
        };
        let (code, residual) = (ev.code(), ev.status & 0xff_ffff);
        let ep = &mut self.dev[slot].eps[i];
        let kind = ep.kind;
        match kind {
            EpKind::Keyboard | EpKind::Mouse | EpKind::HubStatus => {
                if code != CC_SUCCESS && code != CC_SHORT {
                    ep.halted = true;
                    return;
                }
                let n = ep.len.saturating_sub(residual as usize).min(8);
                let mut report = [0u8; 8];
                // SAFETY: the endpoint's report buffer holds `len` bytes.
                unsafe { core::ptr::copy_nonoverlapping(ep.buf.0, report.as_mut_ptr(), n) };
                match kind {
                    EpKind::Keyboard => {
                        self.keyboard_report(slot, i, &report[..n]);
                        self.queue_interrupt(slot, i);
                    }
                    EpKind::Mouse => {
                        // Ask for the next report first: the display
                        // server may take a while to answer.
                        self.queue_interrupt(slot, i);
                        self.mouse_report(slot, i, &report[..n]);
                    }
                    _ => {
                        // Handled (and queued again) by `service`.
                        let bits = u32::from_le_bytes([report[0], report[1], report[2], report[3]]);
                        self.dev[slot].hub_pending |= bits & !1;
                        self.dev[slot].eps[i].seen = true;
                    }
                }
            }
            _ => {
                if code == CC_SHORT {
                    ep.short = Some(residual);
                }
                if ev.param == ep.wait_ptr || (code != CC_SUCCESS && code != CC_SHORT) {
                    ep.done = Some((code, residual));
                }
            }
        }
    }

    /// Runs a command and waits for its completion.
    pub fn command(&mut self, param: u64, status: u32, control: u32) -> Result<Trb, i64> {
        self.hc.submit_command(param, status, control);
        let start = syscall::uptime_ms();
        loop {
            self.poll();
            if let Some(ev) = self.hc.command_result() {
                if ev.code() != CC_SUCCESS {
                    return Err(-(ev.code() as i64) - 1000);
                }
                return Ok(ev);
            }
            if syscall::uptime_ms() - start > TIMEOUT_MS {
                println!("xhci: command {} timed out", control >> 10 & 0x3f);
                return Err(EIO);
            }
            syscall::yield_now();
        }
    }

    // ---- Transfers ----

    /// Rings the endpoint's doorbell and waits until the TRB at `ptr`
    /// completes. Returns (completion code, bytes not transferred).
    fn run(&mut self, slot: usize, i: usize, ptr: u64, ms: u64) -> Result<(u32, u32), i64> {
        let ep = &mut self.dev[slot].eps[i];
        ep.wait_ptr = ptr;
        ep.done = None;
        ep.short = None;
        let dci = ep.dci;
        self.hc.ring_doorbell(slot, dci);
        let start = syscall::uptime_ms();
        loop {
            self.poll();
            let ep = &mut self.dev[slot].eps[i];
            if let Some((code, residual)) = ep.done.take() {
                let short = ep.short.take().unwrap_or(0);
                return Ok((
                    code,
                    if code == CC_SUCCESS || code == CC_SHORT {
                        short.max(residual)
                    } else {
                        residual
                    },
                ));
            }
            if !self.dev[slot].used || self.unplugged(slot) {
                // The transfer will never finish; the device is removed by
                // `service` once the request is answered.
                return Err(ENODEV);
            }
            if syscall::uptime_ms() - start > ms {
                // Stop the endpoint and skip what is left of the transfer.
                let _ = self.command(0, 0, TRB_STOP_EP << 10 | (slot as u32) << 24 | dci << 16);
                self.skip_to_enqueue(slot, i);
                return Err(EIO);
            }
            syscall::yield_now();
        }
    }

    /// Whether the device's port lost its connection (or, behind a hub,
    /// changed): transfers to it would wait for nothing.
    fn unplugged(&self, slot: usize) -> bool {
        let d = &self.dev[slot];
        if d.parent == 0 {
            return self.hc.portsc(d.root_port) & hc::PORT_CCS == 0;
        }
        let hub = &self.dev[d.parent];
        !hub.used || hub.hub_pending & 1 << d.parent_port != 0 || self.unplugged(d.parent)
    }

    /// Points the controller's dequeue pointer at our enqueue pointer, past
    /// a failed or abandoned transfer.
    fn skip_to_enqueue(&mut self, slot: usize, i: usize) {
        let ep = self.dev[slot].eps[i];
        let _ = self.command(
            ep.ring.dequeue_pointer(),
            0,
            hc::TRB_SET_DEQUEUE << 10 | (slot as u32) << 24 | ep.dci << 16,
        );
    }

    /// Recovers a halted endpoint: Reset Endpoint, then move past the
    /// failed transfer.
    pub fn recover(&mut self, slot: usize, i: usize) {
        let dci = self.dev[slot].eps[i].dci;
        let _ = self.command(0, 0, hc::TRB_RESET_EP << 10 | (slot as u32) << 24 | dci << 16);
        self.skip_to_enqueue(slot, i);
        self.dev[slot].eps[i].halted = false;
    }

    /// A control transfer on EP0. Data goes through the slot's control
    /// buffer: `out` is copied there first; IN data is left there.
    /// Returns the number of data bytes transferred.
    #[allow(clippy::too_many_arguments)]
    pub fn control(
        &mut self,
        slot: usize,
        request_type: u8,
        request: u8,
        value: u16,
        index: u16,
        len: usize,
        out: Option<&[u8]>,
    ) -> Result<usize, i64> {
        if len > CTRL_BUF_SIZE || !self.dev[slot].used {
            return Err(EINVAL);
        }
        let buf = self.slot_mem(slot, CTRL_BUF);
        if let Some(data) = out {
            self.ctrl_buf(slot)[..data.len()].copy_from_slice(data);
        }
        let dir_in = request_type & 0x80 != 0;
        let setup = request_type as u64
            | (request as u64) << 8
            | (value as u64) << 16
            | (index as u64) << 32
            | (len as u64) << 48;
        let trt = if len == 0 {
            0
        } else if dir_in {
            3
        } else {
            2
        };
        let ring = &mut self.dev[slot].eps[0].ring;
        ring.push(setup, 8, hc::TRB_SETUP << 10 | hc::TRB_IDT | trt << 16);
        if len > 0 {
            let dir = if dir_in { hc::TRB_DIR_IN } else { 0 };
            ring.push(buf.1, len as u32, hc::TRB_DATA << 10 | hc::TRB_ISP | dir);
        }
        // The status stage goes the other way (IN when there is no data).
        let status_in = if len == 0 || !dir_in { hc::TRB_DIR_IN } else { 0 };
        let ptr = ring.push(0, 0, hc::TRB_STATUS << 10 | hc::TRB_IOC | status_in);
        let (code, residual) = self.run(slot, 0, ptr, TIMEOUT_MS)?;
        match code {
            CC_SUCCESS | CC_SHORT => Ok(len - (residual as usize).min(len)),
            _ => {
                self.recover(slot, 0);
                Err(if code == CC_STALL { EPIPE } else { EIO })
            }
        }
    }

    /// One bulk transfer of `len` bytes (at most 64 KiB, not crossing a
    /// 64 KiB boundary) to or from `phys`. Returns the bytes moved; a
    /// stall leaves the endpoint halted for the caller to clear.
    pub fn bulk(&mut self, slot: usize, i: usize, phys: u64, len: usize) -> Result<usize, i64> {
        if !self.dev[slot].used {
            return Err(ENODEV);
        }
        let ring = &mut self.dev[slot].eps[i].ring;
        let ptr = ring.push(phys, len as u32, hc::TRB_NORMAL << 10 | hc::TRB_ISP | hc::TRB_IOC);
        let (code, residual) = self.run(slot, i, ptr, 10_000)?;
        match code {
            CC_SUCCESS | CC_SHORT => Ok(len - (residual as usize).min(len)),
            CC_STALL => Err(EPIPE),
            _ => {
                println!("usb: bulk transfer failed with completion code {code}");
                self.recover(slot, i);
                Err(EIO)
            }
        }
    }

    /// Queues the next report request of an interrupt IN endpoint.
    pub fn queue_interrupt(&mut self, slot: usize, i: usize) {
        let ep = &mut self.dev[slot].eps[i];
        let (phys, len) = (ep.buf.1, ep.len as u32);
        ep.ring.push(phys, len, hc::TRB_NORMAL << 10 | hc::TRB_ISP | hc::TRB_IOC);
        let dci = ep.dci;
        self.hc.ring_doorbell(slot, dci);
    }

    // ---- Enumeration ----

    /// Gives a newly reset device an address and sets it up.
    pub fn attach(&mut self, speed: u32, place: Place) -> Result<usize, i64> {
        let ev = self.command(0, 0, hc::TRB_ENABLE_SLOT << 10)?;
        let slot = ev.slot();
        if slot == 0 || slot > MAX_SLOTS {
            println!("usb: no free device slot");
            let _ = self.command(0, 0, hc::TRB_DISABLE_SLOT << 10 | (slot as u32) << 24);
            return Err(ENOSPC);
        }
        // SAFETY: the slot's whole DMA area belongs to this new device.
        unsafe { core::ptr::write_bytes(self.slot_mem(slot, 0).0, 0, SLOT_SIZE) };
        let out = self.slot_mem(slot, OUTPUT_CTX);
        self.hc.set_device_context(slot, out.1);
        let ep0 = self.slot_mem(slot, EP0_RING);
        let mut dev = Device::empty();
        dev.used = true;
        dev.speed = speed;
        dev.root_port = place.root_port;
        dev.route = place.route;
        dev.tier = place.tier;
        dev.parent = place.parent;
        dev.parent_port = place.parent_port;
        dev.tt = place.tt;
        dev.eps[0] = Ep { kind: EpKind::Control, dci: 1, ..Ep::unused() };
        dev.eps[0].ring = Ring::new(ep0.0, ep0.1, 256);
        dev.eps[0].mps = match speed {
            SPEED_LOW => 8,
            SPEED_FULL | SPEED_HIGH => 64,
            _ => 512,
        };
        self.dev[slot] = dev;

        // Input context: add the slot and EP0 contexts (section 4.3.3).
        self.clear_input(slot);
        let ctl = self.input_ctx(slot, 0);
        let sc = self.input_ctx(slot, 1);
        let ep = self.input_ctx(slot, 2);
        // SAFETY: contexts inside the slot's input context area.
        unsafe {
            ctl.add(1).write_volatile(0b11);
            sc.write_volatile(place.route | speed << 20 | 1 << 27);
            sc.add(1).write_volatile((place.root_port as u32) << 16);
            sc.add(2).write_volatile(place.tt.0 as u32 | (place.tt.1 as u32) << 8);
            self.write_ep_ctx(ep, 4, self.dev[slot].eps[0].mps, 0, 0, ep0.1, 8, 0);
        }
        let input = self.slot_mem(slot, INPUT_CTX).1;
        if let Err(e) = self.command(input, 0, hc::TRB_ADDRESS_DEVICE << 10 | (slot as u32) << 24) {
            println!("usb: port {}: Address Device failed: error {e}", place.root_port);
            self.free_slot(slot);
            return Err(e);
        }
        // SET_ADDRESS recovery interval.
        syscall::sleep_ms(2);
        if let Err(e) = self.setup_device(slot) {
            println!("usb: port {}: device setup failed: error {e}", place.root_port);
            self.free_slot(slot);
            return Err(e);
        }
        Ok(slot)
    }

    /// Writes an endpoint context.
    #[allow(clippy::too_many_arguments)]
    unsafe fn write_ep_ctx(
        &self,
        ctx: *mut u32,
        ep_type: u32,
        mps: u32,
        interval: u32,
        burst: u32,
        ring: u64,
        avg_trb: u32,
        esit: u32,
    ) {
        // SAFETY: the caller passes a context of the input context area.
        unsafe {
            ctx.write_volatile(interval << 16 | (esit >> 16) << 24);
            ctx.add(1).write_volatile(3 << 1 | ep_type << 3 | burst << 8 | mps << 16);
            ctx.add(2).write_volatile(ring as u32 | 1);
            ctx.add(3).write_volatile((ring >> 32) as u32);
            ctx.add(4).write_volatile(avg_trb | (esit & 0xffff) << 16);
        }
    }

    /// Releases a device slot on the controller and forgets the device.
    fn free_slot(&mut self, slot: usize) {
        let _ = self.command(0, 0, hc::TRB_DISABLE_SLOT << 10 | (slot as u32) << 24);
        self.hc.set_device_context(slot, 0);
        self.dev[slot] = Device::empty();
    }

    /// Reads the descriptors, picks what we drive, configures the device
    /// and starts its functions.
    fn setup_device(&mut self, slot: usize) -> Result<(), i64> {
        // The first 8 bytes of the device descriptor give EP0's packet size.
        self.control(slot, 0x80, 6, 0x0100, 0, 8, None)?;
        let b = self.ctrl_buf(slot);
        let mps = if self.dev[slot].speed >= SPEED_SUPER { 1 << b[7].min(9) } else { b[7] as u32 };
        if mps != 0 && mps != self.dev[slot].eps[0].mps {
            self.dev[slot].eps[0].mps = mps;
            self.clear_input(slot);
            let ctl = self.input_ctx(slot, 0);
            let ep = self.input_ctx(slot, 2);
            let ring = self.dev[slot].eps[0].ring.phys();
            // SAFETY: contexts inside the slot's input context area.
            unsafe {
                ctl.add(1).write_volatile(0b10);
                self.write_ep_ctx(ep, 4, mps, 0, 0, ring, 8, 0);
            }
            let input = self.slot_mem(slot, INPUT_CTX).1;
            self.command(input, 0, hc::TRB_EVALUATE << 10 | (slot as u32) << 24)?;
        }
        let n = self.control(slot, 0x80, 6, 0x0100, 0, 18, None)?;
        if n < 18 {
            return Err(EIO);
        }
        let d = self.ctrl_buf(slot);
        let vendor = u16::from_le_bytes([d[8], d[9]]);
        let product = u16::from_le_bytes([d[10], d[11]]);
        let class = d[4];
        self.dev[slot].vendor = vendor;
        self.dev[slot].product = product;

        // Configuration 1: header, then the whole thing.
        self.control(slot, 0x80, 6, 0x0200, 0, 9, None)?;
        let total = (u16::from_le_bytes([d[2], d[3]]) as usize).min(CTRL_BUF_SIZE);
        let config_value = d[5];
        let n = self.control(slot, 0x80, 6, 0x0200, 0, total, None)?;
        let (functions, count) = parse_config(&self.ctrl_buf(slot)[..n]);
        let place = self.describe(slot);
        let speed = speed_name(self.dev[slot].speed);
        if count == 0 {
            println!(
                "usb: {place}: device {vendor:04x}:{product:04x} ({speed}, class {class:#x}): nothing we can drive"
            );
            return Ok(());
        }

        // Endpoints for the functions we use.
        let mut used = [Function::default(); 4];
        let mut nused = 0;
        let mut next = 1;
        for f in &functions[..count] {
            if f.kind == FN_STORAGE && (self.storage.is_some() || !self.serves_storage) {
                if !self.serves_storage {
                    println!("usb: {place}: storage on a second USB controller is not served yet");
                }
                continue;
            }
            if next + f.neps > MAX_EPS || nused == used.len() {
                break;
            }
            for &(address, attributes, mps, interval, burst) in &f.eps[..f.neps] {
                let kind = match (f.kind, address & 0x80 != 0) {
                    (FN_KEYBOARD, _) => EpKind::Keyboard,
                    (FN_MOUSE, _) => EpKind::Mouse,
                    (FN_HUB, _) => EpKind::HubStatus,
                    (_, true) => EpKind::BulkIn,
                    (_, false) => EpKind::BulkOut,
                };
                let mem = self.slot_mem(slot, EP_RINGS + (next - 1) * 0x1000);
                let dci = (address as u32 & 0xf) * 2 + (address >> 7) as u32;
                let mut ep = Ep { kind, dci, ..Ep::unused() };
                ep.ring = Ring::new(mem.0, mem.1, EP_RING_TRBS);
                // SAFETY: the second half of the endpoint's page.
                ep.buf = (unsafe { mem.0.add(0x800) }, mem.1 + 0x800);
                ep.interface = f.interface;
                ep.address = address;
                ep.mps = (mps & 0x7ff) as u32;
                ep.burst = burst as u32;
                ep.len = (ep.mps as usize).clamp(1, 8);
                ep.interval = self.xhci_interval(slot, attributes & 3, interval);
                if self.dev[slot].speed == SPEED_HIGH && attributes & 3 == 3 {
                    ep.burst = (mps >> 11 & 3) as u32;
                }
                self.dev[slot].eps[next] = ep;
                next += 1;
            }
            used[nused] = *f;
            nused += 1;
        }

        self.configure_endpoints(slot)?;
        self.control(slot, 0x00, 9, config_value as u16, 0, 0, None)?;

        for f in &used[..nused] {
            let what = match f.kind {
                FN_KEYBOARD => "keyboard",
                FN_MOUSE => "mouse",
                FN_STORAGE => "storage",
                _ => "hub",
            };
            println!("usb: {place}: {what} {vendor:04x}:{product:04x} ({speed})");
            match f.kind {
                FN_KEYBOARD | FN_MOUSE => self.hid_start(slot, f.interface, f.kind == FN_KEYBOARD),
                FN_STORAGE => self.storage_start(slot, f.interface),
                _ => self.hub_start(slot),
            }
        }
        Ok(())
    }

    /// The xHCI interval (2^n * 125 us) of an endpoint descriptor's
    /// bInterval: frames (ms) for low and full speed interrupt endpoints,
    /// 2^(n-1) microframes otherwise.
    fn xhci_interval(&self, slot: usize, transfer: u8, interval: u8) -> u32 {
        if transfer != 3 {
            return 0;
        }
        if matches!(self.dev[slot].speed, SPEED_LOW | SPEED_FULL) {
            // floor(log2(frames * 8)), between 1 ms and 128 ms.
            let units = (interval.max(1) as u32) * 8;
            (31 - units.leading_zeros()).clamp(3, 10)
        } else {
            interval.clamp(1, 16) as u32 - 1
        }
    }

    /// Adds every endpoint of the device with a Configure Endpoint command.
    fn configure_endpoints(&mut self, slot: usize) -> Result<(), i64> {
        self.clear_input(slot);
        let dev = self.dev[slot];
        let mut add = 1u32; // the slot context
        let mut last = 1;
        for ep in dev.eps[1..].iter().filter(|e| e.kind != EpKind::Unused) {
            add |= 1 << ep.dci;
            last = last.max(ep.dci);
        }
        let ctl = self.input_ctx(slot, 0);
        let sc = self.input_ctx(slot, 1);
        let out = self.output_ctx(slot, 0);
        // SAFETY: contexts inside the slot's input and output areas.
        unsafe {
            ctl.add(1).write_volatile(add);
            for i in 0..4 {
                sc.add(i).write_volatile(out.add(i).read_volatile());
            }
            let mut dw0 = sc.read_volatile() & !(0x1f << 27) | last << 27;
            let mut dw1 = sc.add(1).read_volatile();
            let mut dw2 = sc.add(2).read_volatile();
            if dev.hub_ports > 0 {
                dw0 |= 1 << 26;
                dw1 = dw1 & 0x00ff_ffff | (dev.hub_ports as u32) << 24;
                dw2 = dw2 & !(3 << 16) | dev.hub_ttt << 16;
            }
            sc.write_volatile(dw0);
            sc.add(1).write_volatile(dw1);
            sc.add(2).write_volatile(dw2);
            sc.add(3).write_volatile(0);
            for ep in dev.eps[1..].iter().filter(|e| e.kind != EpKind::Unused) {
                let ctx = self.input_ctx(slot, 1 + ep.dci as usize);
                let (ty, avg, esit) = match ep.kind {
                    EpKind::BulkIn => (6, 1024, 0),
                    EpKind::BulkOut => (2, 1024, 0),
                    _ => {
                        let esit = ep.mps * (ep.burst + 1);
                        (7, esit, esit)
                    }
                };
                self.write_ep_ctx(
                    ctx,
                    ty,
                    ep.mps,
                    ep.interval,
                    ep.burst,
                    ep.ring.phys(),
                    avg,
                    esit,
                );
            }
        }
        let input = self.slot_mem(slot, INPUT_CTX).1;
        self.command(input, 0, hc::TRB_CONFIGURE_EP << 10 | (slot as u32) << 24).map(|_| ())
    }

    /// Marks a configured device as a hub in its slot context (Configure
    /// Endpoint with only the slot context: hub flag, ports, think time).
    pub fn update_hub_slot(&mut self, slot: usize) -> Result<(), i64> {
        self.clear_input(slot);
        let dev = self.dev[slot];
        let ctl = self.input_ctx(slot, 0);
        let sc = self.input_ctx(slot, 1);
        let out = self.output_ctx(slot, 0);
        // SAFETY: contexts inside the slot's input and output areas.
        unsafe {
            ctl.add(1).write_volatile(1);
            for i in 0..3 {
                sc.add(i).write_volatile(out.add(i).read_volatile());
            }
            sc.write_volatile(sc.read_volatile() | 1 << 26);
            sc.add(1).write_volatile(
                sc.add(1).read_volatile() & 0x00ff_ffff | (dev.hub_ports as u32) << 24,
            );
            sc.add(2).write_volatile(sc.add(2).read_volatile() & !(3 << 16) | dev.hub_ttt << 16);
        }
        let input = self.slot_mem(slot, INPUT_CTX).1;
        self.command(input, 0, hc::TRB_CONFIGURE_EP << 10 | (slot as u32) << 24).map(|_| ())
    }

    /// "port 3" or "port 3.2" (hub port 2 behind root port 3).
    pub fn describe(&self, slot: usize) -> PlaceName {
        let d = &self.dev[slot];
        PlaceName { root: d.root_port, route: d.route, tier: d.tier }
    }

    /// Removes a device (and everything behind it, for a hub).
    pub fn detach(&mut self, slot: usize) {
        for child in 1..=MAX_SLOTS {
            if self.dev[child].used && self.dev[child].parent == slot {
                self.detach(child);
            }
        }
        let place = self.describe(slot);
        let d = self.dev[slot];
        println!("usb: {place}: device {:04x}:{:04x} removed", d.vendor, d.product);
        if self.storage.as_ref().is_some_and(|s| s.slot == slot) {
            self.storage = None;
            println!("usb-storage: disk removed");
        }
        // Keys held on a keyboard that goes away must not repeat forever.
        self.kbd.release_all();
        self.free_slot(slot);
    }

    /// Compares the root ports with the devices we know (once a second): a
    /// lost port status change event must not hide a device plugged in or
    /// pulled out. Ports where setting a device up failed are left alone
    /// until it is unplugged.
    pub fn check_ports(&mut self) {
        for port in 1..=self.hc.ports {
            let sc = self.hc.portsc(port);
            let connected = sc & hc::PORT_CCS != 0;
            let known = (1..=MAX_SLOTS).any(|s| {
                self.dev[s].used && self.dev[s].parent == 0 && self.dev[s].root_port == port
            });
            let bit = 1u64 << (port - 1);
            if !connected {
                self.failed_ports &= !bit;
            }
            if connected != known && self.failed_ports & bit == 0 {
                self.port_pending |= bit;
            }
        }
    }

    /// Looks at a root port whose status changed: attaches a new device or
    /// removes the one that was there.
    pub fn root_port_changed(&mut self, port: usize) {
        let sc = self.hc.clear_port_changes(port);
        let present = (1..=MAX_SLOTS).find(|&s| {
            self.dev[s].used && self.dev[s].parent == 0 && self.dev[s].root_port == port
        });
        let connect_change = sc & 1 << 17 != 0;
        if let Some(slot) = present {
            if sc & hc::PORT_CCS != 0 && !connect_change {
                return;
            }
            self.detach(slot);
        }
        if sc & hc::PORT_CCS == 0 {
            return;
        }
        // Debounce (USB 2.0, 7.1.7.3): give the connection 100 ms.
        syscall::sleep_ms(100);
        let Some(speed) = self.hc.reset_port(port) else {
            self.failed_ports |= 1 << (port - 1);
            return;
        };
        let place =
            Place { root_port: port, route: 0, tier: 0, parent: 0, parent_port: 0, tt: (0, 0) };
        let _ = self.attach(speed, place);
    }
}

pub struct PlaceName {
    root: usize,
    route: u32,
    tier: u32,
}

impl core::fmt::Display for PlaceName {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "port {}", self.root)?;
        for t in 0..self.tier {
            write!(f, ".{}", self.route >> (4 * t) & 0xf)?;
        }
        Ok(())
    }
}

pub fn speed_name(speed: u32) -> &'static str {
    match speed {
        SPEED_LOW => "low speed",
        SPEED_FULL => "full speed",
        SPEED_HIGH => "high speed",
        SPEED_SUPER => "SuperSpeed",
        _ => "SuperSpeedPlus",
    }
}

/// Finds the interfaces (alternate setting 0) we have drivers for.
fn parse_config(c: &[u8]) -> ([Function; 4], usize) {
    let mut out = [Function::default(); 4];
    let mut n = 0;
    let mut cur: Option<Function> = None;
    let mut at = 0;
    let flush = |cur: &mut Option<Function>, out: &mut [Function; 4], n: &mut usize| {
        if let Some(f) = cur.take() {
            let complete = match f.kind {
                FN_STORAGE => f.neps == 2,
                _ => f.neps == 1,
            };
            if complete && *n < out.len() {
                out[*n] = f;
                *n += 1;
            }
        }
    };
    while at + 2 <= c.len() {
        let len = c[at] as usize;
        if len < 2 || at + len > c.len() {
            break;
        }
        let d = &c[at..at + len];
        match d[1] {
            4 if len >= 9 => {
                flush(&mut cur, &mut out, &mut n);
                let (alt, class, sub, proto) = (d[3], d[5], d[6], d[7]);
                let kind = match (class, sub, proto) {
                    (3, 1, 1) => FN_KEYBOARD,
                    (3, 1, 2) => FN_MOUSE,
                    (8, 6, 0x50) => FN_STORAGE,
                    (9, _, _) => FN_HUB,
                    _ => 0,
                };
                if alt == 0 && kind != 0 {
                    cur = Some(Function { kind, interface: d[2], ..Function::default() });
                }
            }
            5 if len >= 7 => {
                if let Some(f) = cur.as_mut() {
                    let (address, attributes) = (d[2], d[3]);
                    let mps = u16::from_le_bytes([d[4], d[5]]);
                    let wanted = match f.kind {
                        FN_STORAGE => attributes & 3 == 2,
                        _ => attributes & 3 == 3 && address & 0x80 != 0,
                    };
                    let dup = f.eps[..f.neps].iter().any(|e| e.0 & 0x80 == address & 0x80);
                    if wanted && !dup && f.neps < 2 {
                        f.eps[f.neps] = (address, attributes, mps, d[6], 0);
                        f.neps += 1;
                    }
                }
            }
            0x30 if len >= 6 => {
                // SuperSpeed endpoint companion: max burst of the last one.
                if let Some(f) = cur.as_mut()
                    && f.neps > 0
                {
                    f.eps[f.neps - 1].4 = d[2];
                }
            }
            _ => {}
        }
        at += len;
    }
    flush(&mut cur, &mut out, &mut n);
    (out, n)
}
