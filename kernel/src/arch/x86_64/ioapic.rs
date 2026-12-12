//! I/O APIC: routes device interrupt lines (GSIs) to CPU vectors.
//! (Intel 82093AA datasheet; ACPI MADT for discovery.)

use crate::acpi::{IoApicInfo, Override};
use crate::mm::paging;
use crate::sync::SpinLock;
use alloc::vec::Vec;

/// First CPU vector used for device IRQs: GSI n uses vector IRQ_VECTOR_BASE + n.
pub const IRQ_VECTOR_BASE: u8 = 64;
/// Number of GSIs we route (vectors 64..=127).
pub const MAX_GSI: u32 = 64;

struct IoApic {
    base: u64,
    gsi_base: u32,
    lines: u32,
}

impl IoApic {
    fn read(&self, reg: u32) -> u32 {
        // SAFETY: `base` maps the I/O APIC registers (IOREGSEL at 0, IOWIN at 0x10).
        unsafe {
            ((self.base) as *mut u32).write_volatile(reg);
            ((self.base + 0x10) as *const u32).read_volatile()
        }
    }

    fn write(&self, reg: u32, value: u32) {
        // SAFETY: see `read`.
        unsafe {
            ((self.base) as *mut u32).write_volatile(reg);
            ((self.base + 0x10) as *mut u32).write_volatile(value);
        }
    }
}

struct State {
    apics: Vec<IoApic>,
    overrides: Vec<Override>,
    /// Low word of each routed line's redirection entry, as last written,
    /// so masking needs no register read (every access to the I/O APIC is
    /// two slow traps under a hypervisor).
    low: [u32; MAX_GSI as usize],
}

static STATE: SpinLock<State> = SpinLock::new(State {
    apics: Vec::new(),
    overrides: Vec::new(),
    low: [MASKED; MAX_GSI as usize],
});

const MASKED: u32 = 1 << 16;
const LEVEL: u32 = 1 << 15;

/// Maps every I/O APIC and masks all of its lines.
pub fn init(apics: &[IoApicInfo], overrides: &[Override]) {
    let mut st = STATE.lock();
    for info in apics {
        let base = paging::map_mmio(info.address, 0x20).expect("cannot map I/O APIC");
        let apic = IoApic { base, gsi_base: info.gsi_base, lines: 0 };
        let lines = ((apic.read(1) >> 16) & 0xff) + 1;
        let apic = IoApic { lines, ..apic };
        for i in 0..lines {
            apic.write(0x10 + 2 * i, 1 << 16); // Masked.
            apic.write(0x11 + 2 * i, 0);
        }
        st.apics.push(apic);
    }
    st.overrides.extend_from_slice(overrides);
}

/// Translates an ISA IRQ number to its GSI and redirection flags.
pub fn isa_to_gsi(irq: u8) -> (u32, u16) {
    let st = STATE.lock();
    st.overrides.iter().find(|o| o.irq == irq).map_or((irq as u32, 0), |o| (o.gsi, o.flags))
}

fn with_line(gsi: u32, f: impl FnOnce(&IoApic, u32, &mut u32)) {
    let mut st = STATE.lock();
    let st = &mut *st;
    if gsi >= MAX_GSI {
        return;
    }
    if let Some(apic) = st.apics.iter().find(|a| gsi >= a.gsi_base && gsi < a.gsi_base + a.lines) {
        f(apic, gsi - apic.gsi_base, &mut st.low[gsi as usize]);
    }
}

/// Routes `gsi` to its vector on the bootstrap CPU, leaving it masked.
/// `flags` are MPS INTI flags (0 = bus default: ISA edge/high).
pub fn route(gsi: u32, flags: u16, apic_id: u32) {
    let vector = IRQ_VECTOR_BASE as u32 + gsi;
    let active_low = flags & 0b11 == 0b11;
    let level = (flags >> 2) & 0b11 == 0b11;
    with_line(gsi, |apic, line, cached| {
        let low = vector | (u32::from(active_low) << 13) | (u32::from(level) << 15) | MASKED;
        apic.write(0x11 + 2 * line, apic_id << 24);
        apic.write(0x10 + 2 * line, low);
        *cached = low;
    });
}

pub fn set_masked(gsi: u32, masked: bool) {
    with_line(gsi, |apic, line, cached| {
        let low = if masked { *cached | MASKED } else { *cached & !MASKED };
        if low != *cached {
            apic.write(0x10 + 2 * line, low);
            *cached = low;
        }
    });
}

/// Masks `gsi` while its driver services the device, if the line needs it.
/// A level-triggered line keeps interrupting until the device is quiet, so
/// it stays masked until the driver's `irq_ack`. An edge-triggered line
/// (the ISA devices: keyboard, mouse) interrupts once per event and is left
/// open: that saves two register writes per interrupt, which matters under
/// a hypervisor, where each one is a trap.
pub fn mask_for_service(gsi: u32) {
    with_line(gsi, |apic, line, cached| {
        if *cached & LEVEL != 0 && *cached & MASKED == 0 {
            *cached |= MASKED;
            apic.write(0x10 + 2 * line, *cached);
        }
    });
}
