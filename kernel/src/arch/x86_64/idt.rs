//! Interrupt Descriptor Table.

use super::gdt::{DOUBLE_FAULT_IST, KERNEL_CODE, NMI_IST, PAGE_FAULT_IST};
use super::isr::isr_stub_table;
use core::arch::asm;
use core::mem::size_of;

#[derive(Clone, Copy)]
#[repr(C)]
struct Entry {
    offset_low: u16,
    selector: u16,
    ist: u8,
    type_attr: u8,
    offset_mid: u16,
    offset_high: u32,
    _reserved: u32,
}

impl Entry {
    const MISSING: Entry = Entry {
        offset_low: 0,
        selector: 0,
        ist: 0,
        type_attr: 0,
        offset_mid: 0,
        offset_high: 0,
        _reserved: 0,
    };

    /// A present 64-bit interrupt gate (interrupts disabled on entry).
    fn interrupt_gate(handler: u64, ist: u8, dpl: u8) -> Entry {
        Entry {
            offset_low: handler as u16,
            selector: KERNEL_CODE,
            ist,
            type_attr: 0x80 | (dpl << 5) | 0x0e,
            offset_mid: (handler >> 16) as u16,
            offset_high: (handler >> 32) as u32,
            _reserved: 0,
        }
    }
}

static mut IDT: [Entry; 256] = [Entry::MISSING; 256];

#[repr(C, packed)]
struct DescriptorPointer {
    limit: u16,
    base: u64,
}

/// Fills the IDT with the entry stubs and loads it.
pub fn init() {
    // SAFETY: called once during single-threaded early boot with interrupts
    // disabled; the stub table is provided by `isr.rs`.
    unsafe {
        let idt = &raw mut IDT;
        for (vector, &stub) in isr_stub_table.iter().enumerate() {
            let ist = match vector as u64 {
                super::interrupts::DOUBLE_FAULT => DOUBLE_FAULT_IST,
                super::interrupts::PAGE_FAULT => PAGE_FAULT_IST,
                super::interrupts::NMI => NMI_IST,
                _ => 0,
            };
            // `int3` may be used from ring 3 later (debuggers), so DPL 3.
            let dpl = if vector == super::interrupts::BREAKPOINT as usize { 3 } else { 0 };
            (*idt)[vector] = Entry::interrupt_gate(stub, ist, dpl);
        }
    }
    load();
}

/// Loads the IDT that [`init`] built on this CPU. The table is shared by
/// every CPU (ADR-0141): it is never changed after `init`.
pub fn load() {
    let idt = &raw const IDT;
    let ptr = DescriptorPointer { limit: (size_of::<[Entry; 256]>() - 1) as u16, base: idt as u64 };
    // SAFETY: the table is a static filled in by `init` before any CPU
    // loads it, and stays valid and unchanged afterwards.
    unsafe { asm!("lidt [{}]", in(reg) &ptr, options(readonly, nostack, preserves_flags)) };
}
