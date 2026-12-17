//! The guest's PCI bus: configuration mechanism 1 (ports 0xcf8/0xcfc, PCI
//! Local Bus Specification 3.0, section 3.2.2.3.2) on bus 0, with a host
//! bridge in slot 0 and the virtio devices after it. Each device has one
//! I/O BAR the guest may move and an interrupt line wired to the PICs.

/// One device's configuration header (type 0).
pub struct Function {
    /// Vendor (low 16 bits) and device ID.
    pub id: u32,
    /// Class, subclass, programming interface, revision.
    pub class: u32,
    pub subsystem: u32,
    pub command: u16,
    /// I/O BAR: base port and size (a power of two); size 0: no BAR.
    pub io_base: u16,
    pub io_size: u16,
    /// The PIC line its INTA# is wired to (0xff: no interrupt).
    pub irq: u8,
}

pub struct Pci {
    address: u32,
    pub slots: [Option<Function>; 4],
}

impl Pci {
    pub fn new() -> Pci {
        // A host bridge: some systems (Linux among them) look for one
        // before they trust configuration mechanism 1. No driver binds to
        // it. The virtio vendor ID; device 0x10ff is in the range Red Hat
        // leaves for experimental use (QEMU docs/specs/pci-ids.rst): an
        // assigned ID is needed before the monitor leaves the experimental
        // stage.
        let bridge = Function {
            id: 0x10ff_1af4,
            class: 0x0600_0000,
            subsystem: 0,
            command: 0,
            io_base: 0,
            io_size: 0,
            irq: 0xff,
        };
        Pci { address: 0, slots: [Some(bridge), None, None, None] }
    }

    pub fn read_address(&self) -> u32 {
        self.address
    }

    pub fn write_address(&mut self, v: u32) {
        self.address = v & 0x80ff_fffc;
    }

    fn target(&mut self) -> Option<&mut Function> {
        let a = self.address;
        if a & 0x8000_0000 == 0 || (a >> 16) & 0xff != 0 || (a >> 8) & 7 != 0 {
            return None;
        }
        self.slots.get_mut(((a >> 11) & 0x1f) as usize)?.as_mut()
    }

    fn read_dword(&mut self) -> u32 {
        let reg = self.address & 0xfc;
        let Some(f) = self.target() else { return u32::MAX };
        match reg {
            0x00 => f.id,
            0x04 => f.command as u32,
            0x08 => f.class,
            0x0c => 0,
            0x10 if f.io_size != 0 => f.io_base as u32 | 1,
            0x2c => f.subsystem,
            0x3c if f.irq != 0xff => 0x100 | f.irq as u32, // INTA#
            _ => 0,
        }
    }

    /// A read of `size` bytes at byte `offset` (0-3) of the data port.
    pub fn read_data(&mut self, offset: u16, size: u32) -> u32 {
        let v = self.read_dword() >> (8 * offset as u32);
        if size == 4 { v } else { v & ((1 << (8 * size)) - 1) }
    }

    pub fn write_data(&mut self, offset: u16, size: u32, value: u32) {
        let reg = self.address & 0xfc;
        let Some(f) = self.target() else { return };
        let shift = 8 * offset as u32;
        let mask = if size == 4 { u32::MAX } else { ((1u32 << (8 * size)) - 1) << shift };
        let value = (value << shift) & mask;
        match reg {
            0x04 => f.command = ((f.command as u32 & !mask) | value) as u16,
            0x10 if f.io_size != 0 && size == 4 => {
                // Sizing writes all ones and reads back the size mask.
                let size_mask = !(f.io_size as u32 - 1) & 0xffff;
                f.io_base = (value & size_mask & 0xfffc) as u16;
            }
            0x3c => {} // the line is wired; what the guest writes there is a note
            _ => {}
        }
    }

    /// The slot whose I/O BAR contains `port`, and the offset in it.
    pub fn decode(&self, port: u16) -> Option<(usize, u16)> {
        self.slots.iter().enumerate().find_map(|(i, f)| {
            let f = f.as_ref()?;
            let inside = f.io_size != 0
                && f.io_base != 0
                && port >= f.io_base
                && port - f.io_base < f.io_size;
            inside.then(|| (i, port - f.io_base))
        })
    }
}
