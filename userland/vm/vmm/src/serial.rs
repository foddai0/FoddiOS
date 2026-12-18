//! The guest's serial port: a 16550A-style UART at 0x3f8 (IRQ 4), written
//! from the National Semiconductor PC16550D data sheet.
//!
//! Characters the guest sends go to the FoddiOS log one line at a time,
//! prefixed with the VM's name (terminal control sequences are dropped).
//! Characters for the guest come from an input queue: the monitor fills
//! it from a console script (one line each time the guest's shell shows
//! its prompt) and, later, from the VM's window.
//!
//! The transmitter is infinitely fast: a byte written to THR is out at
//! once, so THR is always empty and the "THR empty" interrupt is raised
//! again after every write, as the data sheet describes for a byte that
//! has left the holding register.

use libfoddi::println;

pub const BASE: u16 = 0x3f8;
pub const IRQ: u8 = 4;

const IER_RX: u8 = 1;
const IER_THRE: u8 = 2;
const MCR_OUT2: u8 = 1 << 3;
const MCR_LOOP: u8 = 1 << 4;
const LCR_DLAB: u8 = 1 << 7;
const LSR_DR: u8 = 1;
const LSR_THRE: u8 = 1 << 5;
const LSR_TEMT: u8 = 1 << 6;
const IIR_NONE: u8 = 1;
const IIR_THRE: u8 = 2;
const IIR_RX: u8 = 4;

const LINE: usize = 200;
const INPUT: usize = 512;

enum Escape {
    None,
    Started,
    Csi,
}

pub struct Serial {
    id: u64,
    ier: u8,
    lcr: u8,
    mcr: u8,
    scratch: u8,
    divisor: u16,
    fifo: bool,
    thre_pending: bool,
    rx: [u8; INPUT],
    rx_head: usize,
    rx_len: usize,
    line: [u8; LINE],
    len: usize,
    escape: Escape,
}

impl Serial {
    pub fn new(id: u64) -> Serial {
        Serial {
            id,
            ier: 0,
            lcr: 0,
            mcr: 0,
            scratch: 0,
            divisor: 12,
            fifo: false,
            thre_pending: false,
            rx: [0; INPUT],
            rx_head: 0,
            rx_len: 0,
            line: [0; LINE],
            len: 0,
            escape: Escape::None,
        }
    }

    /// The text of the line the guest is writing (not ended yet).
    pub fn partial_line(&self) -> &[u8] {
        &self.line[..self.len]
    }

    /// Queues bytes for the guest; returns how many fit.
    pub fn push_input(&mut self, bytes: &[u8]) -> usize {
        let mut n = 0;
        for &b in bytes {
            if self.rx_len == INPUT {
                break;
            }
            self.rx[(self.rx_head + self.rx_len) % INPUT] = b;
            self.rx_len += 1;
            n += 1;
        }
        n
    }

    pub fn input_empty(&self) -> bool {
        self.rx_len == 0
    }

    fn pop_input(&mut self) -> u8 {
        if self.rx_len == 0 {
            return 0;
        }
        let b = self.rx[self.rx_head];
        self.rx_head = (self.rx_head + 1) % INPUT;
        self.rx_len -= 1;
        b
    }

    /// The interrupt the UART would signal now (IIR bits 0-3).
    fn cause(&self) -> u8 {
        if self.ier & IER_RX != 0 && self.rx_len > 0 {
            IIR_RX
        } else if self.ier & IER_THRE != 0 && self.thre_pending {
            IIR_THRE
        } else {
            IIR_NONE
        }
    }

    /// The IRQ line: on a PC the OUT2 bit of the modem control register
    /// connects the UART's interrupt output to the interrupt controller.
    pub fn irq(&self) -> bool {
        self.mcr & MCR_OUT2 != 0 && self.cause() != IIR_NONE
    }

    pub fn read(&mut self, offset: u16) -> u8 {
        let dlab = self.lcr & LCR_DLAB != 0;
        match offset {
            0 if dlab => self.divisor as u8,
            0 => self.pop_input(),
            1 if dlab => (self.divisor >> 8) as u8,
            1 => self.ier,
            2 => {
                let cause = self.cause();
                if cause == IIR_THRE {
                    self.thre_pending = false; // reading IIR acknowledges it
                }
                cause | if self.fifo { 0xc0 } else { 0 }
            }
            3 => self.lcr,
            4 => self.mcr,
            5 => LSR_THRE | LSR_TEMT | if self.rx_len > 0 { LSR_DR } else { 0 },
            6 => {
                if self.mcr & MCR_LOOP != 0 {
                    // Loopback: DTR to DSR, RTS to CTS, OUT1 to RI, OUT2 to DCD.
                    let m = self.mcr;
                    (m & 2) << 3 | (m & 1) << 5 | (m & 4) << 4 | (m & 8) << 4
                } else {
                    0xb0 // carrier, data set ready, clear to send
                }
            }
            7 => self.scratch,
            _ => 0xff,
        }
    }

    pub fn write(&mut self, offset: u16, v: u8) {
        let dlab = self.lcr & LCR_DLAB != 0;
        match offset {
            0 if dlab => self.divisor = (self.divisor & 0xff00) | v as u16,
            0 => {
                if self.mcr & MCR_LOOP != 0 {
                    self.push_input(&[v]);
                } else {
                    self.out(v);
                }
                self.thre_pending = true;
            }
            1 if dlab => self.divisor = (self.divisor & 0xff) | (v as u16) << 8,
            1 => {
                let old = self.ier;
                self.ier = v & 0x0f;
                if self.ier & IER_THRE != 0 && old & IER_THRE == 0 {
                    self.thre_pending = true;
                }
            }
            2 => {
                self.fifo = v & 1 != 0;
                if v & 2 != 0 {
                    self.rx_len = 0;
                }
            }
            3 => self.lcr = v,
            4 => self.mcr = v & 0x1f,
            7 => self.scratch = v,
            _ => {}
        }
    }

    /// A byte from the guest: printable text is collected into lines.
    fn out(&mut self, b: u8) {
        match self.escape {
            Escape::Started => {
                self.escape = if b == b'[' { Escape::Csi } else { Escape::None };
                return;
            }
            Escape::Csi => {
                if (0x40..=0x7e).contains(&b) {
                    self.escape = Escape::None;
                }
                return;
            }
            Escape::None => {}
        }
        match b {
            0x1b => self.escape = Escape::Started,
            b'\n' => self.flush(),
            b'\t' => self.push(b' '),
            0x20..=0x7e | 0x80..=0xff => self.push(b),
            _ => {}
        }
    }

    fn push(&mut self, b: u8) {
        self.line[self.len] = b;
        self.len += 1;
        if self.len == LINE {
            self.flush();
        }
    }

    fn flush(&mut self) {
        let text = &self.line[..self.len];
        let text = match core::str::from_utf8(text) {
            Ok(t) => t,
            Err(e) => core::str::from_utf8(&text[..e.valid_up_to()]).unwrap_or(""),
        };
        println!("vm{}: {}", self.id, text.trim_end());
        self.len = 0;
    }
}
