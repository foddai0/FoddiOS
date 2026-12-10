//! Legacy 8259 Programmable Interrupt Controllers.
//!
//! The PIC is only remapped and masked: interrupts are delivered through the
//! Local APIC (and, for devices, the I/O APIC in a later milestone).

use super::port::{inb, outb};

const PIC1_CMD: u16 = 0x20;
const PIC1_DATA: u16 = 0x21;
const PIC2_CMD: u16 = 0xa0;
const PIC2_DATA: u16 = 0xa1;
const EOI: u8 = 0x20;

/// First vector used by the PICs: IRQ 0..15 become vectors 32..47.
pub const IRQ_BASE: u8 = 32;

/// I/O delay: a write to an unused port gives the old PIC time to settle.
fn io_wait() {
    // SAFETY: port 0x80 is the POST diagnostic port, unused otherwise.
    unsafe { outb(0x80, 0) };
}

/// Remaps the PICs to vectors 32..47 and masks every IRQ line.
pub fn init() {
    // SAFETY: the PICs are standard PC devices owned by the kernel.
    unsafe {
        outb(PIC1_CMD, 0x11); // ICW1: initialize, expect ICW4.
        io_wait();
        outb(PIC2_CMD, 0x11);
        io_wait();
        outb(PIC1_DATA, IRQ_BASE); // ICW2: vector offset.
        io_wait();
        outb(PIC2_DATA, IRQ_BASE + 8);
        io_wait();
        outb(PIC1_DATA, 4); // ICW3: slave on IRQ2.
        io_wait();
        outb(PIC2_DATA, 2); // ICW3: slave identity.
        io_wait();
        outb(PIC1_DATA, 0x01); // ICW4: 8086 mode.
        io_wait();
        outb(PIC2_DATA, 0x01);
        io_wait();
        outb(PIC1_DATA, 0xff); // Mask everything.
        outb(PIC2_DATA, 0xff);
    }
}

/// Unmasks one IRQ line (0..15).
#[allow(dead_code)]
pub fn unmask(irq: u8) {
    let (port, bit) = if irq < 8 {
        (PIC1_DATA, irq)
    } else {
        (PIC2_DATA, irq - 8)
    };
    // SAFETY: read-modify-write of the PIC mask register.
    unsafe {
        let mask = inb(port) & !(1 << bit);
        outb(port, mask);
        if irq >= 8 {
            // The cascade line must be open for slave IRQs.
            outb(PIC1_DATA, inb(PIC1_DATA) & !(1 << 2));
        }
    }
}

/// Signals end of interrupt for `irq`.
pub fn end_of_interrupt(irq: u8) {
    // SAFETY: writing EOI to the PICs is always valid after an IRQ.
    unsafe {
        if irq >= 8 {
            outb(PIC2_CMD, EOI);
        }
        outb(PIC1_CMD, EOI);
    }
}

/// Returns true if `irq` is really in service (to filter spurious IRQ 7/15).
pub fn is_in_service(irq: u8) -> bool {
    // SAFETY: OCW3 0x0b selects the In-Service Register for the next read.
    unsafe {
        if irq < 8 {
            outb(PIC1_CMD, 0x0b);
            inb(PIC1_CMD) & (1 << irq) != 0
        } else {
            outb(PIC2_CMD, 0x0b);
            inb(PIC2_CMD) & (1 << (irq - 8)) != 0
        }
    }
}
