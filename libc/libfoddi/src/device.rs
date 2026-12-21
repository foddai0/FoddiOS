//! Access to devices for userspace drivers: I/O ports and interrupts, both
//! guarded by capabilities.

use crate::ipc::Handle;
use crate::syscall::*;

/// Reads a byte from an I/O port covered by the capability `ports`.
pub fn port_in(ports: Handle, port: u16) -> Result<u8, i64> {
    let r = syscall2(PORT_IN, ports as u64, port as u64);
    if r < 0 { Err(r) } else { Ok(r as u8) }
}

/// Writes a byte to an I/O port covered by the capability `ports`.
pub fn port_out(ports: Handle, port: u16, value: u8) -> Result<(), i64> {
    let r = syscall3(PORT_OUT, ports as u64, port as u64, value as u64);
    if r < 0 { Err(r) } else { Ok(()) }
}

/// Delivers the interrupt `irq` as `bits` on the notification `n`.
pub fn irq_bind(irq: Handle, n: Handle, bits: u64) -> Result<(), i64> {
    let r = syscall3(IRQ_BIND, irq as u64, n as u64, bits);
    if r < 0 { Err(r) } else { Ok(()) }
}

/// Re-enables the interrupt line after the device has been serviced.
pub fn irq_ack(irq: Handle) -> Result<(), i64> {
    let r = syscall1(IRQ_ACK, irq as u64);
    if r < 0 { Err(r) } else { Ok(()) }
}

/// Reads a 32-bit value from an I/O port.
pub fn port_in32(ports: Handle, port: u16) -> Result<u32, i64> {
    let r = syscall2(PORT_IN, ports as u64, port as u64 | (4 << 16));
    if r < 0 { Err(r) } else { Ok(r as u32) }
}

/// Writes a 32-bit value to an I/O port.
pub fn port_out32(ports: Handle, port: u16, value: u32) -> Result<(), i64> {
    let r = syscall3(PORT_OUT, ports as u64, port as u64 | (4 << 16), value as u64);
    if r < 0 { Err(r) } else { Ok(()) }
}

/// Reads a 16-bit value from an I/O port.
pub fn port_in16(ports: Handle, port: u16) -> Result<u16, i64> {
    let r = syscall2(PORT_IN, ports as u64, port as u64 | (2 << 16));
    if r < 0 { Err(r) } else { Ok(r as u16) }
}

/// Writes a 16-bit value to an I/O port.
pub fn port_out16(ports: Handle, port: u16, value: u16) -> Result<(), i64> {
    let r = syscall3(PORT_OUT, ports as u64, port as u64 | (2 << 16), value as u64);
    if r < 0 { Err(r) } else { Ok(()) }
}

/// Makes a copy of an I/O port capability limited to `[base, base + count)`,
/// which must lie inside the original range.
pub fn ports_narrow(ports: Handle, base: u16, count: u16) -> Result<Handle, i64> {
    let r = syscall3(PORTS_NARROW, ports as u64, base as u64, count as u64);
    if r < 0 { Err(r) } else { Ok(r as Handle) }
}

/// Allocates an MSI vector (needs the IRQ-control root capability).
/// Returns an interrupt capability usable with [`irq_bind`].
pub fn msi_alloc(control: Handle) -> Result<Handle, i64> {
    let r = syscall1(MSI_ALLOC, control as u64);
    if r < 0 { Err(r) } else { Ok(r as Handle) }
}

/// Claims the legacy INTx line of a PCI device whose Interrupt Line
/// register holds the ISA IRQ `line`, for devices without MSI. Returns an
/// IRQ capability (level-triggered: `irq_ack` after each interrupt).
pub fn irq_line(control: Handle, line: u8) -> Result<Handle, i64> {
    let r = syscall2(IRQ_LINE, control as u64, line as u64);
    if r < 0 { Err(r) } else { Ok(r as Handle) }
}

/// What a device must send to raise an MSI: `(message address, data)`.
pub fn msi_message(msi: Handle) -> Result<(u64, u32), i64> {
    let r = syscall1(MSI_INFO, msi as u64);
    if r < 0 {
        return Err(r);
    }
    let apic = (r as u64 >> 32) & 0xff;
    Ok((0xfee0_0000 | apic << 12, (r & 0xff) as u32))
}

/// How `devmgr` set up a device's interrupt (start argument of drivers).
pub const IRQ_NONE: u64 = 0;
pub const IRQ_MSIX: u64 = 1;
pub const IRQ_MSI: u64 = 2;
pub const IRQ_INTX: u64 = 3;

/// A device interrupt that may not work, with a polling fallback.
///
/// Message-signalled interrupts can be accepted by a device and still never
/// arrive (a hypervisor chipset without MSI), and a legacy INTx line may be
/// the wrong one, or have the wrong polarity on a real chipset (the kernel
/// cannot read the ACPI routing tables yet). So drivers also poll on a
/// timer: quickly until an interrupt proves the line works, slowly after.
/// An INTx line that keeps firing while the device reports nothing is not
/// ours (or is inverted): it is left masked and the driver polls.
pub struct DeviceIrq {
    name: &'static str,
    handle: Option<Handle>,
    kind: u64,
    working: bool,
    spurious: u32,
}

impl DeviceIrq {
    /// `name` prefixes the driver's log lines.
    pub fn new(name: &'static str, handle: Option<Handle>, kind: u64) -> DeviceIrq {
        let kind = if handle.is_some() { kind } else { IRQ_NONE };
        DeviceIrq { name, handle, kind, working: false, spurious: 0 }
    }

    /// Binds the interrupt to `n` (setting `bits`). False when there is no
    /// interrupt or it cannot be bound: the driver then only polls.
    pub fn bind(&mut self, n: Handle, bits: u64) -> bool {
        match self.handle {
            Some(h) if irq_bind(h, n, bits).is_ok() => true,
            _ => {
                self.handle = None;
                self.kind = IRQ_NONE;
                false
            }
        }
    }

    /// Call after handling an interrupt; `ours` tells whether the device
    /// had something to report. Re-enables a level-triggered line.
    pub fn serviced(&mut self, ours: bool) {
        if ours {
            if !self.working {
                crate::println!("{}: interrupts arrive", self.name);
            }
            self.working = true;
            self.spurious = 0;
        } else {
            self.spurious += 1;
        }
        if self.kind == IRQ_INTX
            && let Some(h) = self.handle
        {
            if self.spurious >= 500 {
                crate::println!("{}: the INTx line fires without the device; polling", self.name);
                self.handle = None;
                self.kind = IRQ_NONE;
                self.working = false;
                return;
            }
            let _ = irq_ack(h);
        }
    }

    /// Whether an interrupt has proved that the line works.
    pub fn working(&self) -> bool {
        self.working
    }

    /// How long to wait before the next poll, in milliseconds.
    pub fn poll_ms(&self) -> u64 {
        if self.working { 250 } else { 10 }
    }
}
