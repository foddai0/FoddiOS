//! The guest's ACPI firmware tables and fixed hardware, written from the
//! ACPI Specification 6.5 (chapters 4, 5, 7, 19 and 20): what an operating
//! system needs to be asked to shut down and to turn the machine off.
//!
//! - Tables in the BIOS area: RSDP, XSDT, FADT, FACS and a DSDT with the
//!   PCI host bridge and its interrupt wiring, the serial port, the
//!   keyboard, the clock and the `\_S5` sleep type.
//! - Fixed hardware at port 0x600: the PM1a event and control registers
//!   and the 32-bit power management timer. The power button is the fixed
//!   one: [`Acpi::press_power_button`] sets its status bit, which raises
//!   the system control interrupt (IRQ 9) when the guest enabled it.
//! - The reset register is port 0xcf9 (handled in `main.rs`).
//!
//! The machine is always in ACPI mode (no SMI command port).

use crate::guest::Memory;

pub const IRQ: u8 = 9;
pub const BASE: u16 = 0x600;
pub const PORTS: u16 = 0x10;
const PM1_EVENT: u16 = BASE;
const PM1_CONTROL: u16 = BASE + 4;
const PM_TIMER: u16 = BASE + 8;
/// The reset register and the value that resets.
pub const RESET_PORT: u16 = 0xcf9;
const RESET_VALUE: u8 = 6;

/// PM1 status and enable: the power button.
const POWER_BUTTON: u16 = 1 << 8;
/// PM1 control: the guest owns the power management events; go to sleep.
const SCI_ENABLE: u16 = 1 << 0;
const SLEEP_ENABLE: u16 = 1 << 13;
/// The sleep type of S5 (soft off), as `\_S5` names it.
const SLEEP_OFF: u16 = 5;
const TIMER_HZ: u128 = 3_579_545;

pub struct Acpi {
    status: u16,
    enable: u16,
    control: u16,
    tsc_hz: u64,
    /// The guest turned the machine off (S5).
    pub off: bool,
}

impl Acpi {
    pub fn new(tsc_hz: u64) -> Acpi {
        Acpi { status: 0, enable: 0, control: SCI_ENABLE, tsc_hz: tsc_hz.max(1), off: false }
    }

    pub fn press_power_button(&mut self) {
        self.status |= POWER_BUTTON;
    }

    /// The level of the system control interrupt.
    pub fn irq(&self) -> bool {
        self.status & self.enable != 0
    }

    pub fn read(&self, offset: u16, size: u32, now: u64) -> u32 {
        let timer = (now as u128 * TIMER_HZ / self.tsc_hz as u128) as u32;
        let mut r = [0u8; PORTS as usize];
        r[0..2].copy_from_slice(&self.status.to_le_bytes());
        r[2..4].copy_from_slice(&self.enable.to_le_bytes());
        r[4..6].copy_from_slice(&self.control.to_le_bytes());
        r[8..12].copy_from_slice(&timer.to_le_bytes());
        (0..size as usize)
            .fold(0, |v, i| v | (*r.get(offset as usize + i).unwrap_or(&0) as u32) << (8 * i))
    }

    pub fn write(&mut self, offset: u16, size: u32, v: u32) {
        for i in 0..size as u16 {
            let b = (v >> (8 * i)) as u16 & 0xff;
            match offset + i {
                0 => self.status &= !b, // writing 1 clears a status bit
                1 => self.status &= !(b << 8),
                2 => self.enable = self.enable & 0xff00 | b,
                3 => self.enable = self.enable & 0x00ff | b << 8,
                4 => self.control = self.control & 0xff00 | b | SCI_ENABLE,
                5 => {
                    let v = b << 8;
                    self.off |= v & SLEEP_ENABLE != 0 && v >> 10 & 7 == SLEEP_OFF;
                    // SLP_EN reads as zero.
                    self.control = self.control & 0x00ff | v & !SLEEP_ENABLE;
                }
                _ => {}
            }
        }
    }
}

/// Where the tables go: the BIOS area below 1 MiB, which the memory map
/// reports as reserved.
pub const RSDP: u64 = 0xe_0000;
const XSDT: u64 = RSDP + 0x40;
const FACS: u64 = RSDP + 0x80;
const FADT: u64 = RSDP + 0x100;
/// Only with several processors.
const MADT: u64 = RSDP + 0x200;
const DSDT: u64 = RSDP + 0x400;

const HEADER: usize = 36;
const FADT_LEN: usize = 244;

/// Makes the byte at `at` complete the sum of `t` to zero.
fn checksum(t: &mut [u8], at: usize) {
    t[at] = 0;
    let sum = t.iter().fold(0u8, |a, &b| a.wrapping_add(b));
    t[at] = sum.wrapping_neg();
}

/// Fills in the header of system description table `t`.
fn finish(t: &mut [u8], signature: &[u8; 4], revision: u8) {
    let len = t.len() as u32;
    t[0..4].copy_from_slice(signature);
    t[4..8].copy_from_slice(&len.to_le_bytes());
    t[8] = revision;
    t[10..16].copy_from_slice(b"FODDI ");
    t[16..24].copy_from_slice(b"FODDIVMM");
    t[24..28].copy_from_slice(&1u32.to_le_bytes());
    t[28..32].copy_from_slice(b"FODD");
    t[32..36].copy_from_slice(&1u32.to_le_bytes());
    checksum(t, 9);
}

fn put(mem: &mut Memory, at: u64, bytes: &[u8]) {
    if let Some(s) = mem.slice_mut(at as usize, bytes.len()) {
        s.copy_from_slice(bytes);
    }
}

/// Writes the tables. `slots` lists the PCI slots with a device and the
/// interrupt line each is wired to. With several processors (`cpus`) there
/// is also the table of the APICs.
pub fn write_tables(mem: &mut Memory, slots: &[(u8, u8)], cpus: usize) {
    let mut aml = Aml { b: [0; 1024], n: HEADER };
    describe(&mut aml, slots);
    let dsdt = &mut aml.b[..aml.n];
    finish(dsdt, b"DSDT", 2);
    put(mem, DSDT, dsdt);

    let mut facs = [0u8; 64];
    facs[0..4].copy_from_slice(b"FACS");
    facs[4] = 64;
    facs[32] = 2; // version
    put(mem, FACS, &facs);

    let mut fadt = [0u8; FADT_LEN];
    fill_fadt(&mut fadt);
    finish(&mut fadt, b"FACP", 3);
    put(mem, FADT, &fadt);

    let mut xsdt = [0u8; HEADER + 16];
    xsdt[HEADER..HEADER + 8].copy_from_slice(&FADT.to_le_bytes());
    xsdt[HEADER + 8..].copy_from_slice(&MADT.to_le_bytes());
    let several = cpus > 1;
    if several {
        write_madt(mem, cpus);
    }
    let xsdt = &mut xsdt[..if several { HEADER + 16 } else { HEADER + 8 }];
    finish(xsdt, b"XSDT", 1);
    put(mem, XSDT, xsdt);

    let mut rsdp = [0u8; 36];
    rsdp[0..8].copy_from_slice(b"RSD PTR ");
    rsdp[9..15].copy_from_slice(b"FODDI ");
    rsdp[15] = 2; // revision; no RSDT, only the XSDT
    rsdp[20..24].copy_from_slice(&36u32.to_le_bytes());
    rsdp[24..32].copy_from_slice(&XSDT.to_le_bytes());
    checksum(&mut rsdp[..20], 8);
    checksum(&mut rsdp, 32);
    put(mem, RSDP, &rsdp);
}

/// The Multiple APIC Description Table (ACPI 6.5, 5.2.12).
fn write_madt(mem: &mut Memory, cpus: usize) {
    let mut t = [0u8; 0x200];
    let mut n = HEADER;
    let mut add = |bytes: &[u8]| {
        t[n..n + bytes.len()].copy_from_slice(bytes);
        n += bytes.len();
    };
    add(&(crate::apic::LOCAL as u32).to_le_bytes());
    add(&1u32.to_le_bytes()); // the PC's two PICs are there too
    for i in 0..cpus as u8 {
        add(&[0, 8, i, i, 1, 0, 0, 0]); // a processor: number, APIC ID, enabled
    }
    let id = 0u8;
    let mut io = [1, 12, id, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    io[4..8].copy_from_slice(&(crate::apic::IO as u32).to_le_bytes());
    add(&io);
    // ISA interrupt 0 is on input 2; the system control interrupt is
    // level-triggered and active high.
    add(&[2, 10, 0, 0, 2, 0, 0, 0, 0, 0]);
    add(&[2, 10, 0, IRQ, IRQ, 0, 0, 0, 0xd, 0]);
    add(&[4, 6, 0xff, 0, 0, 1]); // NMI on every processor's LINT1
    finish(&mut t[..n], b"APIC", 4);
    put(mem, MADT, &t[..n]);
}

/// The Fixed ACPI Description Table, revision 3 (ACPI 6.5, 5.2.9).
fn fill_fadt(t: &mut [u8; FADT_LEN]) {
    let mut w = |at: usize, bytes: &[u8]| t[at..at + bytes.len()].copy_from_slice(bytes);
    // A generic address in I/O space: width in bits, access size, port.
    let gas = |port: u16, bits: u8, access: u8| {
        let mut g = [1, bits, 0, access, 0, 0, 0, 0, 0, 0, 0, 0];
        g[4..6].copy_from_slice(&port.to_le_bytes());
        g
    };
    w(36, &(FACS as u32).to_le_bytes());
    w(40, &(DSDT as u32).to_le_bytes());
    w(45, &[1]); // preferred profile: desktop
    w(46, &(IRQ as u16).to_le_bytes());
    w(56, &(PM1_EVENT as u32).to_le_bytes());
    w(64, &(PM1_CONTROL as u32).to_le_bytes());
    w(76, &(PM_TIMER as u32).to_le_bytes());
    w(88, &[4, 2, 0, 4]); // register lengths: PM1 event, control, PM2, timer
    w(96, &0xfffu16.to_le_bytes()); // no C2
    w(98, &0xfffu16.to_le_bytes()); // no C3
    // Legacy devices and an 8042; no VGA, no MSI, no ASPM control.
    w(109, &0b1_1111u16.to_le_bytes());
    // WBINVD works, C1 works, no sleep button, no fixed clock wake-up,
    // 32-bit timer, reset register.
    let flags = 1u32 | 1 << 2 | 1 << 5 | 1 << 6 | 1 << 8 | 1 << 10;
    w(112, &flags.to_le_bytes());
    w(116, &gas(RESET_PORT, 8, 1));
    w(128, &[RESET_VALUE]);
    w(140, &DSDT.to_le_bytes());
    w(148, &gas(PM1_EVENT, 32, 2));
    w(172, &gas(PM1_CONTROL, 16, 2));
    w(208, &gas(PM_TIMER, 32, 3));
}

/// Writes ACPI Machine Language (ACPI 6.5, chapter 20) after a table
/// header. What does not fit is dropped; `describe`'s tables are far
/// smaller than the buffer.
struct Aml {
    b: [u8; 1024],
    n: usize,
}

impl Aml {
    fn raw(&mut self, bytes: &[u8]) {
        if let Some(s) = self.b.get_mut(self.n..self.n + bytes.len()) {
            s.copy_from_slice(bytes);
            self.n += bytes.len();
        }
    }

    /// `op`, a two-byte package length, then what `inside` writes.
    fn sized(&mut self, op: &[u8], inside: impl FnOnce(&mut Aml)) {
        self.raw(op);
        let at = self.n;
        self.raw(&[0, 0]);
        inside(self);
        let len = self.n - at;
        self.b[at] = 0x40 | (len & 0xf) as u8;
        self.b[at + 1] = (len >> 4) as u8;
    }

    fn name(&mut self, name: &[u8; 4]) {
        self.raw(&[0x08]);
        self.raw(name);
    }

    fn integer(&mut self, v: u32) {
        match v {
            0 => self.raw(&[0x00]),
            1 => self.raw(&[0x01]),
            2..=0xff => self.raw(&[0x0a, v as u8]),
            _ => {
                self.raw(&[0x0c]);
                self.raw(&v.to_le_bytes());
            }
        }
    }

    fn device(&mut self, name: &[u8; 4], inside: impl FnOnce(&mut Aml)) {
        self.sized(&[0x5b, 0x82], |a| {
            a.raw(name);
            inside(a);
        });
    }

    /// `_HID` from a "PNPxxxx" number: the letters packed five bits each.
    fn pnp_id(&mut self, number: u16) {
        self.name(b"_HID");
        let [hi, lo] = number.to_be_bytes();
        self.raw(&[0x0c, 0x41, 0xd0, hi, lo]);
    }

    fn package(&mut self, count: u8, inside: impl FnOnce(&mut Aml)) {
        self.sized(&[0x12], |a| {
            a.raw(&[count]);
            inside(a);
        });
    }

    /// `_CRS`: a buffer with resource descriptors and an end tag.
    fn resources(&mut self, descriptors: &[&[u8]]) {
        self.name(b"_CRS");
        let len: usize = descriptors.iter().map(|d| d.len()).sum::<usize>() + 2;
        self.sized(&[0x11], |a| {
            a.integer(len as u32);
            for d in descriptors {
                a.raw(d);
            }
            a.raw(&[0x79, 0]);
        });
    }
}

/// An I/O port descriptor (16-bit decode, fixed address).
fn io(port: u16, len: u8) -> [u8; 8] {
    let [lo, hi] = port.to_le_bytes();
    [0x47, 1, lo, hi, lo, hi, 1, len]
}

/// An interrupt descriptor: edge-triggered, active high.
fn irq(line: u8) -> [u8; 3] {
    let [lo, hi] = (1u16 << line).to_le_bytes();
    [0x22, lo, hi]
}

/// A window the host bridge passes on: `kind` 1 I/O ports, 2 buses.
fn word_window(kind: u8, first: u16, last: u16) -> [u8; 16] {
    let mut d = [0u8; 16];
    d[..6].copy_from_slice(&[0x88, 13, 0, kind, 0x0c, if kind == 1 { 3 } else { 0 }]);
    d[8..10].copy_from_slice(&first.to_le_bytes());
    d[10..12].copy_from_slice(&last.to_le_bytes());
    d[14..16].copy_from_slice(&(last - first).wrapping_add(1).to_le_bytes());
    d
}

/// The DSDT's contents.
fn describe(a: &mut Aml, slots: &[(u8, u8)]) {
    a.name(b"_S5_");
    a.package(4, |a| (0..4).for_each(|i| a.integer(if i < 2 { SLEEP_OFF as u32 } else { 0 })));
    a.sized(&[0x10], |a| {
        a.raw(b"\\_SB_");
        a.device(b"PCI0", |a| {
            a.pnp_id(0x0a03);
            a.name(b"_UID");
            a.integer(0);
            a.name(b"_BBN");
            a.integer(0);
            a.resources(&[
                &word_window(2, 0, 0),
                &io(0xcf8, 8),
                &word_window(1, 0, 0xcf7),
                &word_window(1, 0xd00, 0xffff),
            ]);
            // Interrupt routing: INTA# of each slot to its line.
            a.name(b"_PRT");
            a.package(slots.len() as u8, |a| {
                for &(slot, line) in slots {
                    a.package(4, |a| {
                        a.integer((slot as u32) << 16 | 0xffff);
                        a.integer(0);
                        a.integer(0);
                        a.integer(line as u32);
                    });
                }
            });
        });
        a.device(b"KBD_", |a| {
            a.pnp_id(0x0303);
            a.resources(&[
                &io(crate::kbd::DATA, 1),
                &io(crate::kbd::COMMAND, 1),
                &irq(crate::kbd::IRQ),
            ]);
        });
        a.device(b"COM1", |a| {
            a.pnp_id(0x0501);
            a.name(b"_UID");
            a.integer(1);
            a.resources(&[&io(crate::serial::BASE, 8), &irq(crate::serial::IRQ)]);
        });
        a.device(b"RTC_", |a| {
            a.pnp_id(0x0b00);
            a.resources(&[&io(0x70, 2)]);
        });
    });
}
