//! Driver for the Broadcom NetXtreme II BCM5709 gigabit Ethernet
//! controller: the four built-in ports of Dell PowerEdge R610/R710/T610
//! servers and many other machines of 2009-2012 (ADR-0102). The chip
//! logic lives in `libc/bnx2` (tested on the host against a model of the
//! chip); this program maps the memory, serves netd and polls.
//!
//! No emulator models this chip, so the driver is only checked on real
//! hardware. It therefore logs every step of the start with what it read,
//! so one boot of the hardware report gives everything needed to fix it.
//! The first port (PCI function 0, "Gb1" on the R710's back panel) is the
//! one used.
//!
//! Capabilities: 0 = the registers (the memory BAR), 1 = the NIC endpoint
//! to serve (receive right), 2 = netd's notification (send right),
//! signalled with bit 0 when frames arrive. Start arguments: 0 = the size
//! of the register window, 1 = the PCI function, 2 = the PCI device id.

#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use foddi_bnx2::firmware::Firmware;
use foddi_bnx2::regs::PCI_SWAP_DIAG0;
use foddi_bnx2::{Bus, Error, Nic, Region};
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
const CTL_ADDR: u64 = 0x1200_0000;
const RX_ADDR: u64 = 0x1210_0000;
const TX_ADDR: u64 = 0x1220_0000;
const CLIENTS_BASE: u64 = 0x2000_0000;

const POLL: u64 = 1 << 1;
const POLL_MS: u64 = 10;
/// Polls between link checks (half a second) and bootcode pulses (one).
const LINK_EVERY: u32 = 50;
const PULSE_EVERY: u32 = 100;

static FIRMWARE: &[u8] = include_bytes!("../firmware/bcm5709.bin");

/// The memory BAR.
struct Mmio {
    base: *mut u8,
    size: u32,
}

impl Bus for Mmio {
    fn rd(&mut self, off: u32) -> u32 {
        assert!(off + 4 <= self.size);
        // SAFETY: inside the mapped register window (checked), aligned.
        unsafe { read_volatile(self.base.add(off as usize) as *const u32) }
    }

    fn wr(&mut self, off: u32, v: u32) {
        assert!(off + 4 <= self.size);
        // SAFETY: as above.
        unsafe { write_volatile(self.base.add(off as usize) as *mut u32, v) }
    }

    fn wr16(&mut self, off: u32, v: u16) {
        assert!(off + 2 <= self.size);
        // SAFETY: as above; 2-byte aligned.
        unsafe { write_volatile(self.base.add(off as usize) as *mut u16, v) }
    }

    fn delay_us(&mut self, us: u32) {
        if us >= 1000 {
            syscall::sleep_ms(us.div_ceil(1000) as u64);
            return;
        }
        // A read across PCI Express takes well over half a microsecond.
        for _ in 0..2 * us {
            self.rd(PCI_SWAP_DIAG0);
        }
    }
}

fn dma(size: usize, at: u64) -> Result<Region, i64> {
    let mem = ipc::mem_create_dma(size as u64)?;
    ipc::mem_map(mem, at)?;
    let phys = ipc::mem_phys(mem, 0)?;
    // SAFETY: just mapped at `at`, `size` bytes, physically contiguous
    // from `phys`, used only by this driver and the device.
    Ok(unsafe { Region::new(at as *mut u8, size, phys) })
}

fn error_text(e: Error) -> (&'static str, u32) {
    match e {
        Error::NotA5709(id) => ("not a BCM5709 (chip id)", id),
        Error::SerDes => ("the port is wired for fibre or a backplane (SerDes), not copper", 0),
        Error::NoBootcode(v) => ("the controller's bootcode is not running (signature)", v),
        Error::BadSwap(v) => ("register byte order wrong after the reset (diagnostic word)", v),
        Error::FirmwareTimeout(m) => ("the bootcode did not answer (message)", m),
        Error::ContextInit => ("context memory did not initialise", 0),
        Error::ContextPage(i) => ("a context page was not accepted (page)", i as u32),
        Error::BadFirmware => ("the firmware image is damaged", 0),
        Error::TooBig => ("frame too big", 0),
        Error::TxFull => ("transmit ring full", 0),
    }
}

fn main() -> i32 {
    let [size, function, device, _] = libfoddi::start_args();
    if let Err(e) = ipc::mem_map(REGS, REGS_ADDR) {
        println!("bnx2: cannot map the registers ({size} bytes): error {e}");
        return 1;
    }
    let Some(fw) = Firmware::parse(FIRMWARE) else {
        println!("bnx2: the built-in firmware image is damaged");
        return 1;
    };
    let regions = (
        dma(foddi_bnx2::CONTROL_SIZE, CTL_ADDR),
        dma(foddi_bnx2::RX_BUFS_SIZE, RX_ADDR),
        dma(foddi_bnx2::TX_BUFS_SIZE, TX_ADDR),
    );
    let (Ok(ctl), Ok(rx), Ok(tx)) = regions else {
        println!("bnx2: cannot allocate DMA memory");
        return 1;
    };
    let bus = Mmio { base: REGS_ADDR as *mut u8, size: size as u32 };
    let mut nic = Nic::new(bus, function as u32, ctl, rx, tx);
    println!("bnx2: 14e4:{device:04x}, PCI function {function}, register window {size:#x} bytes");
    let info = match nic.probe() {
        Ok(i) => i,
        Err(e) => {
            let (what, v) = error_text(e);
            println!("bnx2: probe failed: {what} {v:#010x}");
            return 1;
        }
    };
    let [a, b, c] = foddi_bnx2::bootcode_version(info.bootcode);
    let m = info.mac;
    let rev = (b'A' + ((info.chip_id >> 12) & 0xf) as u8) as char;
    println!(
        "bnx2: chip {:#010x} (revision {rev}{}), bootcode {a}.{b}.{c}, shared memory {:#x}, media bond {:#x}, PHY id {:#010x}, management firmware {}",
        info.chip_id,
        (info.chip_id >> 4) & 0xff,
        info.shmem,
        info.bond_id,
        info.phy_id,
        if info.management_fw { "running" } else { "off" },
    );
    println!(
        "bnx2: MAC {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}, loading firmware {}",
        m[0],
        m[1],
        m[2],
        m[3],
        m[4],
        m[5],
        core::str::from_utf8(&fw.version()).unwrap_or("?").trim_end_matches('\0'),
    );
    if let Err(e) = nic.start(&fw) {
        let (what, v) = error_text(e);
        println!("bnx2: start failed: {what} {v:#010x}");
        return 1;
    }
    println!("bnx2: ready; waiting for the link on this port");
    if let Some(Some(l)) = nic.check_link() {
        println!(
            "bnx2: link up, {} Mb/s, {} duplex",
            l.speed,
            if l.full_duplex { "full" } else { "half" }
        );
    }
    serve(&mut nic)
}

fn serve(nic: &mut Nic<Mmio>) -> i32 {
    let events = ipc::notify_create().expect("bnx2: notification");
    if ipc::notify_bind(ENDPOINT, events).is_err() {
        println!("bnx2: cannot bind the poll timer");
        return 1;
    }
    let _ = ipc::notify_after(events, POLL, POLL_MS);
    let mut clients = Clients::new(CLIENTS_BASE);
    let mut msg = Message::new(0);
    let mut ticks = 0u32;
    let mut bootcode_sees_us = true;
    loop {
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == NOTIFICATION {
            let _ = ipc::notify_after(events, POLL, POLL_MS);
            ticks = ticks.wrapping_add(1);
            nic.refresh();
            if ticks.is_multiple_of(LINK_EVERY) {
                match nic.check_link() {
                    Some(Some(l)) => println!(
                        "bnx2: link up, {} Mb/s, {} duplex",
                        l.speed,
                        if l.full_duplex { "full" } else { "half" }
                    ),
                    Some(None) => println!("bnx2: link down"),
                    None => {}
                }
            }
            if ticks.is_multiple_of(PULSE_EVERY) {
                let seen = nic.pulse();
                if seen != bootcode_sees_us {
                    bootcode_sees_us = seen;
                    if !seen {
                        println!("bnx2: the bootcode no longer sees the driver's pulse");
                    }
                }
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
                for (i, b) in nic.info.mac.iter().enumerate() {
                    v |= (*b as u64) << (8 * i);
                }
                Ok(v)
            }
            net::NIC_SEND => match clients.buffer(badge) {
                Some(buf) if (msg.data[0] as usize) <= buf.len() => {
                    nic.send(&buf[..msg.data[0] as usize]).map(|_| 0).map_err(|e| match e {
                        Error::TooBig => EINVAL,
                        _ => EIO,
                    })
                }
                _ => Err(EINVAL),
            },
            net::NIC_RECV => match clients.buffer(badge) {
                Some(buf) => Ok(nic.take_frame(buf) as u64),
                None => Err(EINVAL),
            },
            net::NIC_ALL_FRAMES => {
                nic.set_rx_mode(msg.data[0] != 0);
                Ok(0)
            }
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
