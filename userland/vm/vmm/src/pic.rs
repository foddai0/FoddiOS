//! The guest's interrupt controllers: two cascaded 8259A PICs (master at
//! 0x20, slave at 0xa0 on the master's line 2) and the edge/level control
//! registers at 0x4d0/0x4d1, written from the Intel 8259A data sheet.
//!
//! Fully nested mode with fixed priorities (line 0 highest), which is what
//! PC operating systems use; rotation and special mask mode are not
//! emulated. Lines are edge-triggered unless their ELCR bit is set: an
//! edge-triggered request is latched on the rising edge, a level-triggered
//! one follows its line.

#[derive(Default)]
struct Chip {
    irr: u8,
    isr: u8,
    imr: u8,
    /// Vector of line 0 (ICW2).
    base: u8,
    /// The ICW expected next on the data port (2-4), 0 when initialized.
    expect: u8,
    single: bool,
    icw4: bool,
    auto_eoi: bool,
    read_isr: bool,
    /// Lines that are level-triggered.
    elcr: u8,
    /// Current level of each line.
    lines: u8,
}

/// Lowest set bit, the highest priority.
fn first(bits: u8) -> Option<u8> {
    if bits == 0 { None } else { Some(bits.trailing_zeros() as u8) }
}

impl Chip {
    fn set_line(&mut self, line: u8, high: bool) {
        let bit = 1 << line;
        if high {
            if self.lines & bit == 0 || self.elcr & bit != 0 {
                self.irr |= bit;
            }
            self.lines |= bit;
        } else {
            self.lines &= !bit;
            if self.elcr & bit != 0 {
                self.irr &= !bit;
            }
        }
    }

    /// The line that would interrupt now, given the extra requests in
    /// `extra` (the slave's output on the master).
    fn pending(&self, extra: u8) -> Option<u8> {
        let line = first((self.irr | extra) & !self.imr)?;
        match first(self.isr) {
            Some(busy) if busy <= line => None,
            _ => Some(line),
        }
    }

    fn accept(&mut self, line: u8) {
        let bit = 1 << line;
        if !self.auto_eoi {
            self.isr |= bit;
        }
        if self.elcr & bit == 0 {
            self.irr &= !bit;
        }
    }

    fn write_command(&mut self, v: u8) {
        if v & 0x10 != 0 {
            // ICW1: start initialization.
            self.single = v & 2 != 0;
            self.icw4 = v & 1 != 0;
            self.imr = 0;
            self.isr = 0;
            self.irr = self.lines & self.elcr;
            self.auto_eoi = false;
            self.read_isr = false;
            self.expect = 2;
        } else if v & 0x08 != 0 {
            // OCW3: which register a read of the command port returns.
            if v & 2 != 0 {
                self.read_isr = v & 1 != 0;
            }
        } else {
            // OCW2: end of interrupt (non-specific or for one line).
            match v >> 5 {
                1 | 5 => {
                    if let Some(line) = first(self.isr) {
                        self.isr &= !(1 << line);
                    }
                }
                3 | 7 => self.isr &= !(1 << (v & 7)),
                _ => {}
            }
        }
    }

    fn write_data(&mut self, v: u8) {
        match self.expect {
            2 => {
                self.base = v & 0xf8;
                self.expect = match (self.single, self.icw4) {
                    (false, _) => 3,
                    (true, true) => 4,
                    (true, false) => 0,
                };
            }
            3 => self.expect = if self.icw4 { 4 } else { 0 },
            4 => {
                self.auto_eoi = v & 2 != 0;
                self.expect = 0;
            }
            _ => self.imr = v,
        }
    }
}

pub struct Pic {
    master: Chip,
    slave: Chip,
}

impl Pic {
    /// `level` lists the lines (0-15) wired level-triggered by the "board",
    /// as a firmware would program the ELCR: the PCI interrupt lines.
    pub fn new(level: u16) -> Pic {
        let mut p = Pic { master: Chip::default(), slave: Chip::default() };
        // Lines 0, 1, 2 (timer, keyboard, cascade) are always edge-triggered.
        p.master.elcr = level as u8 & 0xf8;
        p.slave.elcr = (level >> 8) as u8;
        p.master.imr = 0xff;
        p.slave.imr = 0xff;
        p
    }

    pub fn set_irq(&mut self, irq: u8, high: bool) {
        if irq < 8 {
            self.master.set_line(irq, high);
        } else if irq < 16 {
            self.slave.set_line(irq - 8, high);
        }
    }

    /// A pulse on an edge-triggered line.
    pub fn pulse(&mut self, irq: u8) {
        self.set_irq(irq, true);
        self.set_irq(irq, false);
    }

    fn cascade(&self) -> u8 {
        if self.slave.pending(0).is_some() { 4 } else { 0 }
    }

    pub fn has_pending(&self) -> bool {
        self.master.pending(self.cascade()).is_some()
    }

    /// The interrupt acknowledge cycle: the vector for the processor.
    pub fn acknowledge(&mut self) -> u8 {
        let cascade = self.cascade();
        match self.master.pending(cascade) {
            Some(2) if cascade != 0 => {
                let line = self.slave.pending(0).unwrap_or(7);
                self.slave.accept(line);
                self.master.accept(2);
                self.slave.base + line
            }
            Some(line) => {
                self.master.accept(line);
                self.master.base + line
            }
            // Nothing any more: the spurious vector of line 7.
            None => self.master.base + 7,
        }
    }

    pub fn read(&mut self, port: u16) -> u8 {
        match port {
            0x20 | 0xa0 => {
                let c = if port == 0x20 { &self.master } else { &self.slave };
                if c.read_isr { c.isr } else { c.irr }
            }
            0x21 => self.master.imr,
            0xa1 => self.slave.imr,
            0x4d0 => self.master.elcr,
            0x4d1 => self.slave.elcr,
            _ => 0xff,
        }
    }

    pub fn write(&mut self, port: u16, v: u8) {
        match port {
            0x20 => self.master.write_command(v),
            0x21 => self.master.write_data(v),
            0xa0 => self.slave.write_command(v),
            0xa1 => self.slave.write_data(v),
            0x4d0 => self.master.elcr = v & 0xf8,
            0x4d1 => self.slave.elcr = v,
            _ => {}
        }
    }
}
